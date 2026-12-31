import json,secrets,sqlite3,tempfile,time,unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import Mock
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.community import SCHEMA as COMMUNITY
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.request_policy import save as save_policy,DEFAULT
from storiesonhand_web.plex_watchlist import PlexWatchlist


class PlexWatchlistTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.config={'data_dir':self.temp.name,'disable_background':True,'session_secret':secrets.token_urlsafe(40),'owner':{'username':'Owner'},'media_providers':{'plex':{'server_id':'fixture'}}}
        self.db=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3');Library(self.db);Accounts(self.db,self.config['owner']);Jobs(self.db);self.db.executescript(COMMUNITY);ContentPolicies(self.db)
        with self.db:self.db.execute('INSERT INTO gather_user(id,username,display_name) VALUES(2,?,?)',('Member','Member'))
        self.media=Mock();self.media.validate.return_value=True;self.engine=Mock();self.catalog=Mock()
        self.worker=PlexWatchlist(self.config,self.catalog,self.media,self.engine);self.principal=Principal(2,True)
        self.identity={'provider':'plex','server_id':'fixture','remote_id':'member','token':secrets.token_urlsafe(30)}
        self.item={'kind':'movie','provider':'tmdb','providerId':'7','title':'Fictional Film','ref':'tmdb:movie:7','destination':'Movies','usRatingChecked':True,'certification':'PG'}
        self.worker.fetch=Mock(return_value=([('one',self.item)],0,0))

    def tearDown(self):self.db.close();self.temp.cleanup()

    def due(self):
        with self.db:self.db.execute('UPDATE plex_watchlist_sync SET next_check=0')

    def test_opt_in_and_own_verified_plex_session_required(self):
        self.assertEqual(self.worker.status(2)['mode'],'off')
        for identity in (None,{'provider':'emby'}):
            with self.assertRaises(ValueError):self.worker.configure(self.principal,'save',identity)
        with self.assertRaises(PermissionError):self.worker.configure(Principal(2),'request',self.identity)
        self.worker.configure(self.principal,'save',self.identity)
        encoded=self.db.execute('SELECT payload FROM plex_watchlist_sync').fetchone()[0]
        self.assertNotIn(self.identity['token'].encode(),encoded);self.assertNotIn(self.identity['token'],json.dumps(self.worker.status(2)))

    def test_save_only_and_changed_to_request_then_no_resurrection(self):
        self.worker.configure(self.principal,'save',self.identity);self.worker.sync(2)
        self.assertEqual(self.db.execute('SELECT count(*) FROM watchlist').fetchone()[0],1);self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
        self.worker.configure(self.principal,'request',self.identity);self.worker.sync(2)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)
        with self.db:self.db.execute('DELETE FROM request')
        self.due();self.worker.sync(2);self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)

    def test_off_erases_token_and_invalidated_connection_or_account_stops_sync(self):
        self.worker.configure(self.principal,'save',self.identity);self.media.validate.return_value=False;self.worker.sync(2)
        self.worker.fetch.assert_not_called()
        self.worker.configure(self.principal,'off',None);self.assertIsNone(self.db.execute('SELECT payload FROM plex_watchlist_sync').fetchone()[0])

    def test_approvals_and_budgets_apply_before_acquisition(self):
        policy=json.loads(json.dumps(DEFAULT));policy['approvalRequired']=True;policy['weeklyLimits']['movie']=1;save_policy(self.db,Principal(1,True,True),2,policy)
        self.worker.configure(self.principal,'request',self.identity);self.worker.sync(2)
        self.assertEqual(self.db.execute('SELECT state FROM request_approval').fetchone()[0],'pending');self.engine.enqueue.assert_not_called()
        self.worker.fetch.return_value=([('two',dict(self.item,providerId='8',ref='tmdb:movie:8'))],0,0);self.due();self.worker.sync(2)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)

    def test_blocked_and_disabled_and_changed_config_are_enforced(self):
        library=Library(self.db);identity=library.catalog(kind='movie',provider='tmdb',provider_id='7',title=self.item['title'],metadata=self.item)
        with self.db:self.db.execute('INSERT INTO blocked_title VALUES(?,?,?)',(self.item['ref'],identity,'fixture'))
        self.worker.configure(self.principal,'request',self.identity);self.worker.sync(2);self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
        with self.db:self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=2')
        self.worker.fetch.reset_mock();self.due();self.worker.sync(2);self.worker.fetch.assert_not_called()

    def test_catalog_outage_does_not_starve_other_titles_or_bypass_blocks(self):
        from storiesonhand_web.catalog import CatalogUnavailable
        del self.worker.fetch
        self.worker.configure(self.principal,'request',self.identity)
        self.media.call.return_value={'MediaContainer':{'Metadata':[
            {'type':'movie','ratingKey':str(i),'Guid':[{'id':'tmdb://'+str(i)}]} for i in (8,7,9,10)]}}
        def lookup(path):
            number=int(path.split('/')[1])
            if number==8 and not recovered:raise CatalogUnavailable('private detail')
            return {'id':number,'title':'Fixture','media_type':'tv' if number==10 else 'movie'}
        recovered=False
        self.catalog.tmdb.side_effect=lookup
        self.catalog.video.side_effect=lambda r,k:dict(self.item,providerId=str(r['id']),ref='tmdb:movie:'+str(r['id']))
        self.catalog.details.side_effect=lambda item:item
        catalog_id=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='9',title='Blocked',metadata=self.item)
        with self.db:self.db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('tmdb:movie:9',catalog_id,'fixture'))
        self.worker.sync(2)
        self.assertIn('2 unverified',self.worker.status(2)['message'])
        self.assertEqual([r[0] for r in self.db.execute('SELECT remote_key FROM plex_watchlist_seen')],['7'])
        recovered=True
        self.due()
        self.worker.sync(2)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],2)
        self.assertEqual([r[0] for r in self.db.execute('SELECT remote_key FROM plex_watchlist_seen ORDER BY 1')],['7','8'])

    def test_page_outage_keeps_cursor_and_disconnect_ignores_stale_error(self):
        self.worker.configure(self.principal,'save',self.identity)
        with self.db:self.db.execute('UPDATE plex_watchlist_sync SET offset=20')
        self.worker.fetch.side_effect=ValueError('private detail')
        self.worker.sync(2)
        self.assertEqual(self.db.execute('SELECT offset FROM plex_watchlist_sync').fetchone()[0],20)
        self.assertIn('retrying',self.worker.status(2)['message'])
        self.worker.sync(2)
        self.assertEqual(self.worker.fetch.call_count,1)
        def disconnect(*args):
            self.worker.configure(self.principal,'off',None)
            raise ValueError('private detail')
        self.worker.fetch.side_effect=disconnect
        self.due()
        self.worker.sync(2)
        self.assertEqual(self.worker.status(2)['message'],'Settings saved')

    def test_disconnect_during_network_response_cannot_add_titles(self):
        self.worker.configure(self.principal,'save',self.identity)
        def fetch(*args):self.worker.configure(self.principal,'off',None);return [('one',self.item)],0,0
        self.worker.fetch.side_effect=fetch;self.worker.sync(2);self.assertEqual(self.db.execute('SELECT count(*) FROM watchlist').fetchone()[0],0)
