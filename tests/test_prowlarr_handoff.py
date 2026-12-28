"""Prowlarr search → download metadata → client hand-off over isolated HTTP."""
from email.parser import BytesParser
from email.policy import default
from hashlib import sha1
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from urllib.parse import parse_qs, urlsplit
import json
import unittest

from storiesonhand_web.services import DownloadClientUnavailable, Services, ServiceError, SubmissionUncertain


NZB=b'<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file subject="Fictional"><groups><group>alt.test</group></groups><segments><segment bytes="3" number="1">fixture@invalid</segment></segments></file></nzb>'
INFO=b'd6:lengthi3e4:name11:fixture.mp412:piece lengthi16384e6:pieces20:'+sha1(b'txt').digest()+b'e'
TORRENT=b'd4:info'+INFO+b'e'
HASH=sha1(INFO).hexdigest()


class HandoffTests(unittest.TestCase):
    def setUp(self):
        self.origins={}
        self.requests=[]
        self.grabs=[]
        self.exists=False
        self.search_status=200
        self.lookup_status=200
        self.lookup_rows=None
        self.sab_reply={'status':True,'nzo_ids':['fixture-42']}
        for kind in ('prowlarr','sab','qb'):
            self.origins[kind]=self.listen(kind)
        self.service=Services({'indexer_connector':{'url':self.origins['prowlarr'],'api_key':'fictional-prowlarr-only'},
                               'download_clients':{'sabnzbd':{'url':self.origins['sab'],'api_key':'fictional-sab-only'},
                                   'qbittorrent':{'url':self.origins['qb'],'username':'fixture','password':'fictional-qb','save_path':'/data/downloads/gather'}}})
        self.item={'kind':'movie','title':'Fictional Film','year':'2024'}
        self.unit={}

    def listen(self,kind):
        fixture=self
        class Handler(BaseHTTPRequestHandler):
            def log_message(self,*_):
                pass

            def read_request(self):
                url=urlsplit(self.path)
                keys=(self.headers.get('X-Api-Key'),self.headers.get('Content-Type',''))
                fixture.requests.append((kind,self.command,url.path,keys[0]))
                return url,keys

            def send(self,result,status=200):
                self.send_response(status)
                self.end_headers()
                self.wfile.write(result if isinstance(result,bytes) else json.dumps(result).encode())

            def do_GET(self):
                url,keys=self.read_request()
                if kind=='prowlarr':
                    if keys[0]!='fictional-prowlarr-only':
                        self.send({},401);return
                    if url.path=='/api/v1/search':
                        fixture.query=parse_qs(url.query)
                        common={'indexer':'Fixture','indexerId':1,'title':'Fictional.Film.2024.2160p.WEB-DL',
                                'size':19*1024**3,'seeders':9}
                        entries=[dict(common,protocol=proto,guid=proto,downloadUrl=fixture.origins['prowlarr']+'/'+proto)
                                 for proto in ('usenet','torrent')]
                        entries[1]['infoHash']=HASH
                        if hasattr(fixture,'filter_rows'):
                            entries=fixture.filter_rows(entries,fixture.query['query'][0])
                        self.send(entries,fixture.search_status);return
                    if url.path=='/usenet':self.send(NZB);return
                    if url.path=='/torrent':self.send(TORRENT);return
                if kind=='qb' and url.path=='/api/v2/torrents/info':
                    rows=[{'hash':HASH,'tags':fixture.tag,'category':'gather','progress':0.1,'state':'downloading'}] if fixture.exists else []
                    self.send(rows if fixture.lookup_rows is None else fixture.lookup_rows,fixture.lookup_status);return
                self.send({},404)

            def do_POST(self):
                url,keys=self.read_request()
                body=self.rfile.read(int(self.headers.get('Content-Length','0')))
                if kind=='qb' and url.path=='/api/v2/auth/login':
                    self.send(b'Ok.');return
                if kind=='sab' and keys[1].startswith('application/x-www-form-urlencoded') and parse_qs(body).get(b'mode')==[b'queue']:
                    self.send({'queue':{'slots':[{'nzo_id':'fixture-42','status':'Queued'}]}});return
                if (kind,url.path) in (('sab','/api'),('qb','/api/v2/torrents/add')):
                    message=BytesParser(policy=default).parsebytes(('Content-Type: '+keys[1]+'\r\n\r\n').encode()+body)
                    fields={part.get_param('name',header='content-disposition'):part.get_payload(decode=True)
                            for part in message.iter_parts()}
                    fixture.grabs.append((kind,fields))
                    if kind=='sab':
                        self.send(fixture.sab_reply);return
                    fixture.tag=fields['tags'].decode()
                    fixture.exists=True
                    self.send({'success_count':1,'pending_count':0,'failure_count':0});return
                self.send({},404)
        server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
        thread=Thread(target=server.serve_forever,daemon=True)
        thread.start()
        def clean():
            server.shutdown();server.server_close();thread.join(2)
        self.addCleanup(clean)
        return 'http://127.0.0.1:'+str(server.server_port)

    def editions(self):
        choices,responded=self.service.search(self.item,self.unit)
        self.assertEqual(responded,1)
        self.assertEqual(self.query['categories'],['2000'])
        self.assertEqual(self.query['query'],['Fictional Film 2024'])
        self.assertEqual([row['protocol'] for row in choices],['usenet','torrent'])
        self.assertTrue(all(row['assessment']['eligible'] for row in choices))
        return {entry['protocol']:entry for entry in choices}

    def test_broaden_when_primary_has_only_unconfigured_protocol(self):
        del self.service.config['download_clients']['sabnzbd']
        self.filter_rows=lambda rows,q: rows[:1] if q.endswith('2024') else rows[1:]
        results,_=self.service.search(self.item,self.unit)
        self.assertEqual({r['protocol'] for r in results},{'usenet','torrent'})

    def test_ambiguous_guid_does_not_replace_a_different_year(self):
        self.filter_rows=lambda rows,q: [dict(rows[0],title='Fictional.Film.1990.2160p'),*rows]
        results,_=self.service.search(self.item,self.unit,broaden=True)
        self.assertEqual([r['protocol'] for r in results if r['assessment']['eligible']],['torrent'])
        conflict=next(r for r in results if r['protocol']=='usenet')
        self.assertFalse(conflict['assessment']['selectable'])
        self.assertIn('Conflicting',conflict['assessment']['reasons'][0])

    def test_malformed_indexer_does_not_hide_other_results(self):
        self.filter_rows=lambda rows,q: [dict(rows[0],indexer=[]),rows[1]]
        results,_=self.service.search(self.item,self.unit)
        self.assertEqual([r['protocol'] for r in results],['torrent'])

    def test_missing_client_stops_before_provider_payload(self):
        rows=self.editions()
        self.requests.clear()
        self.service.config['download_clients']={}
        for release in rows.values():
            with self.subTest(protocol=release['protocol']),self.assertRaises(DownloadClientUnavailable):
                self.service.submit(release,'7-3')
        self.assertEqual(self.requests,[])

    def test_routes_nzb_and_torrent_to_the_right_clients(self):
        rows=self.editions()
        self.assertEqual(self.service.submit(rows['usenet'],'7-3'),'sabnzbd:fixture-42')
        self.assertEqual(self.service.submit(rows['torrent'],'7-4'),'qbittorrent:gather-7-4')
        self.assertEqual(self.service.submit(rows['torrent'],'7-4'),'qbittorrent-shared:'+HASH)
        self.assertEqual([kind for kind,_ in self.grabs],['sab','qb'])
        self.assertEqual(self.grabs[0][1],{'apikey':b'fictional-sab-only','output':b'json','mode':b'addfile',
                         'cat':b'gather','nzbname':b'Stories on Hand-7-3','nzbfile':NZB})
        self.assertEqual(self.grabs[1][1],{'category':b'gather','tags':b'gather-7-4',
                         'savepath':b'/data/downloads/gather','autoTMM':b'false','torrents':TORRENT})
        self.assertTrue(all(key=='fictional-prowlarr-only' if kind=='prowlarr' else key is None
                            for kind,_,_,key in self.requests))

    def test_unavailable_or_malformed_qb_preflight_never_adds(self):
        release=self.editions()['torrent']
        for status,body in ((503,[]),(403,[]),(200,{}),(200,[None])):
            self.lookup_status=status;self.lookup_rows=body
            with self.subTest(status=status,body=body),self.assertRaises(DownloadClientUnavailable):
                self.service.submit(release,'7-4')
        self.assertEqual(self.grabs,[])
        self.assertNotIn(('prowlarr','GET','/torrent','fictional-prowlarr-only'),self.requests)

    def test_incomplete_sab_acknowledgement_is_uncertain(self):
        release=self.editions()['usenet']
        for reply in ({}, {'status':'false','nzo_ids':['fixture-42']},
                      {'status':True,'nzo_ids':['first','second']}, {'status':True,'nzo_ids':'fixture-42'}):
            self.sab_reply=reply
            with self.subTest(reply=reply),self.assertRaises(SubmissionUncertain):
                self.service.submit(release,'7-3')
        self.assertEqual(len(self.grabs),4)

    def test_sab_negative_ack_with_job_id_is_not_safe_to_repeat(self):
        release = self.editions()['usenet']
        self.sab_reply = {'status': False, 'nzo_ids': ['fixture-42']}
        with self.assertRaises(SubmissionUncertain):
            self.service.submit(release, '7-3')
        self.assertEqual(len(self.grabs), 1)

    def test_offline_search_never_calls_the_clients(self):
        self.search_status=503
        with self.assertRaises(ServiceError):
            self.service.search(self.item,self.unit)
        self.assertTrue(all(kind=='prowlarr' for kind,*_ in self.requests))
