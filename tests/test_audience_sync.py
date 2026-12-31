import copy
import json
import sqlite3
import tempfile
import unittest
from pathlib import Path
from contextlib import closing

from storiesonhand_web import audience_sync as sync


MOVIE={'G':0,'PG':7,'PG-13':13,'R':17,'NC-17':18}
TV={'TV-Y':0,'TV-G':0,'TV-Y7':7,'TV-PG':10,'TV-14':14,'TV-MA':17}
RATINGS=[{'Name':k,'Value':v} for k,v in (MOVIE|TV).items()]


class Player:
    base='https://fictional-player.invalid'
    identity='fictional-id'
    def __init__(self,name):
        self.provider=name
        self.writes=[]
        self.policy={'IsAdministrator':False,'IsDisabled':False,'EnabledFolders':['fictional-folder'],
                     'AccessSchedules':[{'DayOfWeek':'Friday','StartHour':12,'EndHour':20}],
                     'MaxParentalRating':8,'BlockUnratedItems':['Book']}
        self.rating=None
        self.tmdb='45'
        self.country='US'
        self.locked=False

    def request(self,path,*,method='GET',body=None,params=None):
        if method!='GET':
            self.writes.append((path,method,copy.deepcopy(body),params))
            if self.provider=='plex':
                self.rating=params['contentRating']
            else:
                self.policy=copy.deepcopy(body)
            return None
        if path=='/System/Configuration':return {'MetadataCountryCode':self.country}
        if path=='/Localization/ParentalRatings':return RATINGS
        if path=='/Users/member':return {'Id':'member','ServerId':self.identity,'Policy':copy.deepcopy(self.policy)}
        if path=='/library/metadata/10':return {'MediaContainer':{'Metadata':[
            {'ratingKey':'10','Guid':[{'id':'tmdb://'+self.tmdb}], 'type':'movie',
             'contentRating':self.rating,'Field':[{'name':'contentRating','locked':self.locked}]}]}}
        raise AssertionError('Unexpected fixture endpoint')


class HandoffTests(unittest.TestCase):
    def test_user_handoff_tightens_only_and_reads_back_for_both_servers(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE media_identity(provider,server_id,remote_id,user_id)')
            for name in ('emby','jellyfin'):
                with self.subTest(name=name):
                    server=Player(name)
                    db.execute('INSERT INTO media_identity VALUES(?,?,?,?)',(name,server.identity,'member',2))
                    plan=sync.linked_policy(server,db,2,{'movieRating':'PG-13','tvRating':'TV-PG'})
                    self.assertEqual(plan[0]['ceiling'],8)
                    self.assertEqual(server.writes,[])
                    self.assertIn('confirmed',sync.apply_linked_policy(server,plan))
                    self.assertEqual(server.policy['BlockUnratedItems'],['Book','Movie','Series'])
                    self.assertEqual(server.policy['EnabledFolders'],['fictional-folder'])
                    self.assertTrue(server.policy['AccessSchedules'])
                    self.assertEqual(server.writes[0][0],'/Users/member/Policy')
                    server.country='CA'
                    with self.assertRaisesRegex(ValueError,'US rating scheme'):
                        sync.linked_policy(server,db,2,{'movieRating':'PG-13','tvRating':'TV-PG'})

    def test_restricted_member_readback_requires_unchanged_playback_permissions(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE media_identity(provider,server_id,remote_id,user_id)')
            for provider in ('jellyfin','emby'):
                server=Player(provider)
                db.execute('INSERT INTO media_identity VALUES(?,?,?,?)',(provider,server.identity,'member',2))
                server.policy.update(EnableMediaPlayback=False,MaxParentalRating=0,OptionalField=None)
                original=copy.deepcopy(server.policy)
                for change in (dict(EnableAllFolders=True),dict(EnableMediaPlayback=0),
                               dict(MaxParentalRating=False),dict(BlockUnratedItems=[{}]),{}):
                    with self.subTest(provider=provider,change=change):
                        server.policy=copy.deepcopy(original)
                        plan=sync.linked_policy(server,db,2,{'movieRating':'PG'})
                        def read():
                            observed=plan[-1]()
                            if observed==plan[3]:
                                if change:observed.update(change)
                                else:observed.pop('OptionalField')
                            return observed
                        with self.assertRaises(sync.ServiceError):
                            sync.apply_linked_policy(server,(*plan[:-1],read))
                        self.assertFalse(plan[0]['playbackVerified'])
                server.policy['BlockUnratedItems']=False
                with self.assertRaises(ValueError):
                    sync.linked_policy(server,db,2,{'movieRating':'PG'})

    def test_shared_scales_never_admit_disallowed_ties(self):
        ratings=[dict(row,Value=10) if row['Name']=='PG-13' else row for row in RATINGS]
        self.assertEqual(sync.conservative_score({'movieRating':'PG','tvRating':'TV-PG'},ratings),7)
        with self.assertRaisesRegex(ValueError,'complete'):
            sync.conservative_score({'movieRating':'PG'},[{'Name':'PG','Value':7}])

    def test_linked_policy_refuses_to_clobber_changes_since_review(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE media_identity(provider,server_id,remote_id,user_id)')
            for provider in ('emby','jellyfin'):
                server=Player(provider)
                db.execute('INSERT INTO media_identity VALUES(?,?,?,?)',(provider,server.identity,'member',2))
                plan=sync.linked_policy(server,db,2,{'movieRating':'PG','tvRating':'TV-PG'})
                server.policy['EnabledFolders']=[]
                with self.assertRaisesRegex(sync.ServiceError,'changed after review'):
                    sync.apply_linked_policy(server,plan)
                self.assertEqual(server.writes,[])
                self.assertEqual(server.policy['EnabledFolders'],[])

    def test_plex_exact_tmbd_match_updates_only_missing_official_rating(self):
        with tempfile.TemporaryDirectory() as d:
            file=Path(d)/'inventory.sqlite3'
            class Inventory:
                def connection(self):return sqlite3.connect(file)
            item={'ref':'tmdb:movie:45','provider':'tmdb','providerId':'45','kind':'movie',
                  'usRatingChecked':True,'usRatings':['PG']}
            with closing(sqlite3.connect(file)) as db,db:
                db.execute('CREATE TABLE inventory_item(source,identity,payload)')
                db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('plex','10',json.dumps({'refs':[item['ref']]})))
            server=Player('plex')
            plan=sync.plex_title(server,Inventory(),item)
            self.assertEqual(server.writes,[])
            server.locked=True
            with self.assertRaisesRegex(sync.ServiceError,'lock state'):
                sync.apply_plex_title(server,plan)
            self.assertEqual(server.writes,[])
            server.locked=False
            server.rating='R'
            with self.assertRaisesRegex(sync.ServiceError,'after review'):
                sync.apply_plex_title(server,plan)
            self.assertEqual(server.writes,[])
            server.rating=None
            self.assertIn('confirmed',sync.apply_plex_title(server,plan))
            self.assertEqual(server.writes,[('/library/metadata/10','PUT',None,{'contentRating':'PG'})])
            server.rating='R'
            with self.assertRaisesRegex(ValueError,'different'):
                sync.plex_title(server,Inventory(),item)
            server.tmdb='100'
            with self.assertRaisesRegex(sync.ServiceError,'exact'):
                sync.plex_title(server,Inventory(),item)
            server.tmdb='45';server.rating=None;server.locked=True
            with self.assertRaisesRegex(ValueError,'locked'):
                sync.plex_title(server,Inventory(),item)
