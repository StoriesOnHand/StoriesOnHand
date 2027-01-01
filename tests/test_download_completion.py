"""Run the actual client adapters and import worker against loopback-only fixtures."""
from contextlib import closing
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from io import BytesIO
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs,urlsplit
from unittest.mock import patch
from zipfile import ZipFile
import json
import shutil
import sqlite3
import subprocess
import tempfile
import unittest

from storiesonhand_web.raster import Image
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import DownloadNotPresent,ServiceError,Services
from test_import_recovery import epub


class LocalClients:
    def __init__(self):
        self.phase='busy'
        self.filename=''
        self.sab_id='fictional-file'
        self.qb_tag='gather-11'
        self.reads=[];self.writes=[]
        self.chapter_archive=b''
        fixture=self
        class Handler(BaseHTTPRequestHandler):
            def log_message(self,*_):
                pass

            def send(self,data,status=200):
                self.send_response(status)
                self.end_headers()
                self.wfile.write(data if isinstance(data,bytes) else json.dumps(data).encode())

            def do_POST(self):
                body=self.rfile.read(int(self.headers['Content-Length']))
                if self.path=='/api/graphql':
                    chapter=json.loads(body)['variables']['id']
                    fixture.reads.append(('chapter',chapter))
                    self.send({'data':{'chapter':{'id':chapter+1 if fixture.phase=='wrong' else chapter,
                               'isDownloaded':fixture.phase!='busy','pageCount':1}}})
                    return
                values=parse_qs(body.decode())
                if self.path=='/api/v2/auth/login':
                    self.send(b'Ok.');return
                mode=values.get('mode',[''])[0]
                if self.path!='/api' or mode not in ('queue','history'):
                    fixture.writes.append(mode);self.send({},400);return
                fixture.reads.append(('sab',mode,values.get('nzo_ids')))
                if fixture.phase=='outage':
                    self.send({},503);return
                slot=[]
                if mode=='history':
                    status={'busy':'Repairing','done':'Completed','failed':'Failed',
                            'missing-path':'Completed'}.get(fixture.phase)
                    if status:slot=[{'nzo_id':fixture.sab_id,'status':status, **getattr(fixture, 'sab_fields', {}),
                        'storage':'/data/downloads/'+fixture.filename if fixture.phase=='done' else None}]
                self.send({mode:{'slots':slot}})

            def do_GET(self):
                url=urlsplit(self.path)
                if url.path=='/api/v1/chapter/7/download':
                    fixture.reads.append(('archive',7))
                    self.send(fixture.chapter_archive)
                    return
                if url.path!='/api/v2/torrents/info':
                    self.send({},404);return
                fixture.reads.append(('qb',parse_qs(url.query)))
                if fixture.phase=='outage':
                    self.send([],503);return
                if fixture.phase=='absent':
                    self.send([]);return
                state={'busy':'checkingUP','done':'stalledUP','broken':'missingFiles',
                       'missing-path':'stalledUP'}[fixture.phase]
                self.send([{'hash':'a'*40,'category':'gather','tags':fixture.qb_tag,'progress':1,
                            'state':state,'content_path':'/data/downloads/'+fixture.filename
                            if fixture.phase in ('busy','done') else ''}])
        self.server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
        self.thread=Thread(target=self.server.serve_forever,daemon=True)
        self.thread.start()
        url=f'http://127.0.0.1:{self.server.server_port}'
        self.url=url
        self.config={'sabnzbd':{'url':url,'api_key':'fictional-placeholder'},
                     'qbittorrent':{'url':url,'username':'fixture','password':'fictional-placeholder'}}

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(2)


class DownloadAdapterTests(unittest.TestCase):
    def setUp(self):
        self.clients=LocalClients()
        self.addCleanup(self.clients.close)
        self.service=Services({'download_clients':self.clients.config})

    def test_poll_refuses_reassigned_torrent_or_foreign_sab_completion(self):
        self.clients.phase = 'done'
        self.clients.filename = 'Example.S01E01.mp4'
        for protocol, fields in [('torrent', {}), ('usenet', {'category': 'other'}),
                                 ('usenet', {'category': 'gather', 'name': 'Stories on Hand-9-8'})]:
            with self.subTest(protocol=protocol, fields=fields), tempfile.TemporaryDirectory() as root:
                self.clients.sab_fields = fields
                with closing(sqlite3.connect(Path(root) / 'gather.sqlite3')) as seed:
                    Library(seed)
                engine = Engine({'data_dir': root, 'download_clients': self.clients.config}, None)
                with closing(engine.connection()) as db:
                    lib = Library(db)
                    jobs = Jobs(db)
                    item = {'kind': 'tv', 'title': 'Example', 'destination': 'TV Shows',
                            'provider': 'fixture', 'providerId': '1', 'ref': 'fixture:tv:1'}
                    key = lib.catalog(kind='tv', provider='fixture', provider_id='1', title='Example', metadata=item)
                    request = lib.request(Principal(1, True), key)
                    job = jobs.enqueue(request, key, {'key': 's01e01', 'season': 1, 'episode': 1})
                    jobs.releases(job, [{'provider': 'fixture', 'guid': 'one', 'title': 'Example.S01E01',
                                         'protocol': protocol, 'infoHash': 'b'*40}])
                    selected = db.execute('SELECT id FROM acquisition_release').fetchone()[0]
                    self.clients.qb_tag = f'gather-{job}-{selected}'
                    client = ('qbittorrent:' + self.clients.qb_tag if protocol == 'torrent'
                              else 'sabnzbd:' + self.clients.sab_id)
                    jobs.update(job, state='downloading', selected_release=selected, client_id=client)
                    def current():
                        return db.execute('SELECT * FROM acquisition_job WHERE id=?', (job,)).fetchone()
                    with patch.object(engine, 'import_files', return_value=[]) as publish:
                        engine.poll(db, current())
                        publish.assert_not_called()
                        self.assertEqual(current()['state'], 'blocked')
                        self.assertEqual(current()['client_id'], client)
        self.assertEqual(self.clients.writes, [])

    def test_sab_history_processing_is_not_failure_and_exact_id_is_used(self):
        identity='sabnzbd:'+self.clients.sab_id
        self.assertEqual(self.service.progress(identity)['state'],'downloading')
        self.assertEqual(self.clients.reads,[('sab','queue',[self.clients.sab_id]),
                                             ('sab','history',[self.clients.sab_id])])
        for phase,expected in (('done','importing'),('missing-path','blocked'),('failed','failed')):
            self.clients.phase=phase
            self.assertEqual(self.service.progress(identity)['state'],expected)
        self.assertEqual(self.clients.writes,[])

    def test_lost_or_malformed_response_never_proves_a_job_failed_or_disappeared(self):
        self.clients.phase='outage'
        for identity in ('sabnzbd:'+self.clients.sab_id,'qbittorrent:'+self.clients.qb_tag):
            with self.subTest(identity=identity),self.assertRaises(ServiceError):
                self.service.progress(identity)
        for malformed in ({},{'queue':{'slots':None}},{'queue':{'slots':[{'nzo_id':'other'}]}}):
            with patch.object(self.service,'sab',return_value=malformed),self.assertRaises(ServiceError):
                self.service.progress('sabnzbd:'+self.clients.sab_id)

    def test_sab_restart_checks_queue_identity_and_history_handover(self):
        identity='sabnzbd:'+self.clients.sab_id
        row=dict(nzo_id=self.clients.sab_id,filename='Stories on Hand-1-2',cat='gather',
                 percentage='32%',status='Paused')
        empty={'queue':{'slots':[]}}
        history=dict(nzo_id=self.clients.sab_id,name=row['filename'],category='gather',status='Extracting')
        def read(*responses):
            with patch.object(self.service,'sab',side_effect=responses):
                return self.service.progress(identity,submission='1-2')
        for change in (dict(filename='other'),dict(cat='other'),dict(cat=None)):
            self.assertEqual(read({'queue':{'slots':[dict(row,**change)]}})['state'],'blocked')
        self.assertEqual(read({'queue':{'slots':[row]}})['progress'],32)
        self.assertEqual(read(empty,{'history':{'slots':[history]}})['state'],'downloading')
        history.update(status='Completed',storage='/fixture/done')
        self.assertEqual(read(empty,{'history':{'slots':[history]}})['state'],'importing')
        self.assertEqual(self.clients.writes,[])

    def test_sab_inconsistent_counts_never_confirm_absence_or_completion(self):
        from storiesonhand_web.services import DownloadNotPresent
        job = self.clients.sab_id
        row = {'nzo_id':job, 'status':'Completed', 'storage':'/downloads/example'}
        for mode in ('queue', 'history'):
            for slots, count in (([],1), ([row],'0'), ([row],True), ([],None), ([], '9'*5000)):
                with self.subTest(mode=mode, size=len(slots)), patch.object(
                        self.service,'sab',return_value={mode:{'slots':slots,'noofslots':count}}):
                    with self.assertRaises(ServiceError) as error:
                        self.service.sab_job(mode,job)
                    self.assertNotIsInstance(error.exception, DownloadNotPresent)
            for count in (1,'1'):
                with patch.object(self.service,'sab',return_value={mode:{'slots':[row],'noofslots':count}}):
                    self.assertEqual(self.service.sab_job(mode, job), row)

    def test_sab_failed_reads_cannot_report_absence_or_publish_files(self):
        from storiesonhand_web.services import DownloadNotPresent
        for mode in ('queue','history'):
            for failure in ({'status':False},{'error':'restarting'}):
                for payload in ({mode:{'slots':[]},**failure},{mode:{'slots':[],**failure}}):
                    responses=[] if mode=='queue' else [{'queue':{'slots':[]}}]
                    with patch.object(self.service,'sab',side_effect=[*responses,payload]),self.assertRaises(ServiceError) as error:
                        self.service.progress('sabnzbd:'+self.clients.sab_id)
                    self.assertNotIsInstance(error.exception,DownloadNotPresent)

    def test_torrent_integrity_check_or_missing_path_cannot_publish(self):
        identity='qbittorrent:'+self.clients.qb_tag
        self.assertEqual(self.service.progress(identity)['state'],'downloading')
        self.assertIsNone(self.service.progress(identity)['path'])
        for phase in ('broken','missing-path'):
            self.clients.phase=phase
            result=self.service.progress(identity)
            self.assertEqual(result['state'],'blocked')
            self.assertNotIn('path',result)

    def test_empty_exact_lookup_is_distinct_from_an_outage(self):
        self.clients.phase='absent'
        for identity in ('sabnzbd:'+self.clients.sab_id,'qbittorrent:'+self.clients.qb_tag):
            with self.subTest(identity=identity),self.assertRaises(DownloadNotPresent):
                self.service.progress(identity)
        self.assertEqual(self.clients.writes,[])

    def test_completed_suwayomi_chapter_recovers_only_its_own_archive(self):
        with BytesIO() as image_bytes,BytesIO() as archive_bytes:
            Image.new('RGB',(60,80),'green').save(image_bytes,format='JPEG')
            page=image_bytes.getvalue()
            with ZipFile(archive_bytes,'w') as archive:archive.writestr('001.jpg',page)
            self.clients.chapter_archive=archive_bytes.getvalue()
        with tempfile.TemporaryDirectory() as path:
            root=Path(path);dest=root/'test-library';dest.mkdir()
            config={'data_dir':path,'services':{'suwayomi':{'url':self.clients.url}},
                    'engine':{'test_library':str(dest)}}
            with closing(sqlite3.connect(root/'gather.sqlite3')) as seed:Library(seed)
            engine=Engine(config,None)
            with closing(engine.connection()) as db:
                library=Library(db);jobs=Jobs(db)
                item={'title':'Fictional Manga','kind':'manga','destination':'Manga','language':'en',
                      'provider':'suwayomi','providerId':'1','ref':'suwayomi:manga:1'}
                catalog=library.catalog(kind='manga',provider='suwayomi',provider_id='1',title=item['title'],metadata=item)
                request=library.request(Principal(1,True),catalog)
                job=jobs.enqueue(request,catalog,{'key':'chapter:7','number':1,'chapterId':7})
                def load():return db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone()
                jobs.update(job,state='downloading',client_id='suwayomi:7')
                with patch.object(Services,'submit') as submit,patch.object(Services,'search') as search:
                    for phase in ('busy','wrong'):
                        self.clients.phase=phase;engine.poll(db,load())
                        self.assertEqual(load()['state'],'downloading')
                        self.assertEqual(list(dest.rglob('*.cbz')),[])
                        self.assertNotIn(('archive',7),self.clients.reads)
                    self.clients.phase='done'
                    jobs.update(job,state='downloading',client_id='suwayomi:8')
                    engine.poll(db,load())
                    self.assertEqual(load()['state'],'blocked')
                    self.assertNotIn(('archive',7),self.clients.reads)
                    jobs.update(job,state='downloading',client_id='suwayomi:7')
                    restarted=Engine(config,None)
                    restarted.poll(db,load())
                    self.assertEqual(load()['state'],'available',load()['message'])
                    [file]=list(dest.rglob('*.cbz'))
                    with ZipFile(file) as archive:self.assertEqual(archive.read('001.jpg'),page)
                    restarted.poll(db,load())
                    self.assertEqual(self.clients.reads.count(('archive',7)),1)
                    submit.assert_not_called();search.assert_not_called()

    def test_suwayomi_has_to_confirm_the_exact_downloaded_chapter(self):
        for payload in ({'id':2,'isDownloaded':True},{'id':1,'isDownloaded':'false'},{}):
            with patch.object(self.service,'illustrated_graphql',return_value={'chapter':payload}),self.assertRaises(ServiceError):
                self.service.progress('suwayomi:1')
        with patch.object(self.service,'illustrated_graphql',return_value={'chapter':{'id':1,'isDownloaded':True}}):
            self.assertEqual(self.service.progress('suwayomi:1')['path'],'suwayomi:1')


@unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg fixtures required')
class CompletedDownloadMatrix(unittest.TestCase):
    def test_client_wait_outage_and_new_worker_keep_sources_and_import_once(self):
        clients=LocalClients()
        self.addCleanup(clients.close)
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary)
            video=root/'generated.mp4';audio=root/'generated.mp3'
            for arguments in (
                ['-f','lavfi','-i','color=c=blue:s=64x64:r=1:d=31','-f','lavfi','-i','sine=frequency=440:duration=31',
                 '-c:v','mpeg4','-c:a','aac','-metadata:s:a:0','language=eng',str(video)],
                ['-f','lavfi','-i','sine=frequency=440:duration=31','-c:a','libmp3lame',str(audio)]):
                subprocess.run(['ffmpeg','-v','error',*arguments],check=True,capture_output=True,timeout=20)
            image=root/'page.jpg';Image.new('RGB',(80,120),'navy').save(image)
            kinds={'movie':('Fictional Film 2024.mp4','Movies',video,{}),
                   'tv':('Fictional TV S01E02.mp4','TV Shows',video,{'season':1,'episode':2,'key':'s01e02'}),
                   'anime':('Fictional Anime S01E02.mp4','Anime',video,{'season':1,'episode':2,'key':'s01e02'}),
                   'book':('Fictional Book.epub','Books',None,{}),
                   'audiobook':('Fictional Audiobook.mp3','Audiobooks',audio,{}),
                   'comic':('Fictional Comic.cbz','Comics',image,{}),
                   'manga':('Fictional Manga.cbz','Manga',image,{}),
                   'manhwa':('Fictional Manhwa.cbz','Manhwa',image,{}),
                   'webtoon':('Fictional Webtoon.cbz','Webtoons',image,{})}
            for protocol,client_id in (('sabnzbd','sabnzbd:'+clients.sab_id),('qbittorrent','qbittorrent:'+clients.qb_tag)):
                for kind,(name,folder,fixture,unit) in kinds.items():
                    with self.subTest(protocol=protocol,kind=kind):
                        self.check_job(root/(protocol+'-'+kind),clients,client_id,kind,name,folder,fixture,unit)
            self.assertEqual(clients.writes,[])

    def check_job(self,work,clients,client_id,kind,name,folder,fixture,unit):
        library=work/'library';downloads=work/'downloads'
        library.mkdir(parents=True);downloads.mkdir()
        source=downloads/name
        item={'provider':'fixture','providerId':'1','ref':'fixture:'+kind+':1','kind':kind,
              'title':'Fictional '+('TV' if kind=='tv' else kind.title()),'year':'2024','destination':folder,'language':'en'}
        if fixture is None:epub(source,item['title'])
        elif source.suffix=='.cbz':
            with ZipFile(source,'w') as archive:archive.write(fixture,'001.jpg')
        else:shutil.copyfile(fixture,source)
        original=source.read_bytes()
        config={'data_dir':str(work),'download_clients':clients.config,
                'engine':{'downloads_root':str(downloads),'test_library':str(library)}}
        with closing(sqlite3.connect(work/'gather.sqlite3')) as db:Library(db)
        engine=Engine(config,None)
        clients.filename=name
        with closing(engine.connection()) as db:
            lib=Library(db);jobs=Jobs(db)
            identity=lib.catalog(kind=kind,provider='fixture',provider_id='1',title=item['title'],metadata=item)
            request=lib.request(Principal(1,True,True),identity)
            job_id=jobs.enqueue(request,identity,unit or None)
            protocol = 'torrent' if client_id.startswith('qbittorrent:') else 'usenet'
            jobs.releases(job_id, [{'provider': 'fixture', 'guid': 'one', 'title': name,
                                    'protocol': protocol, 'infoHash': 'A'*40}])
            selected = db.execute('SELECT id FROM acquisition_release').fetchone()[0]
            clients.qb_tag = f'gather-{job_id}-{selected}'
            clients.sab_fields = {'category': 'gather', 'name': f'Stories on Hand-{job_id}-{selected}'}
            if protocol == 'torrent':
                client_id = 'qbittorrent:' + clients.qb_tag
            jobs.update(job_id,state='downloading',client_id=client_id,selected_release=selected)
            job=lambda connection:connection.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
            with patch.object(Services,'search') as search,patch.object(Services,'submit') as submit:
                for phase in ('busy','absent','outage'):
                    clients.phase=phase;engine.poll(db,job(db))
                    self.assertEqual(job(db)['state'],'downloading')
                    self.assertEqual(job(db)['client_id'],client_id)
                    self.assertFalse(list(library.iterdir()))
                clients.phase='done'
                restarted=Engine(config,None)
                with closing(restarted.connection()) as other,patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
                    disk.return_value.free=1024**4
                    restarted.poll(other,job(other))
                    row=job(other)
                    self.assertEqual(row['state'],'available',row['message'])
                    [target]=json.loads(row['imported'])['files']
                    self.assertEqual((library/target).read_bytes(),original)
                    restarted.poll(other,row)
                    self.assertEqual(len([entry for entry in library.rglob('*') if entry.is_file()]),1)
                search.assert_not_called();submit.assert_not_called()
            self.assertEqual(source.read_bytes(),original)
