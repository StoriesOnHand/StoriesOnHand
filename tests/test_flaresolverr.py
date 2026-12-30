import sqlite3
import unittest
from unittest.mock import patch

from flask import Flask
from storiesonhand_web.flaresolverr import register


class ServiceHealthTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.execute('CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT)')
        app=Flask(__name__)
        register(app,lambda:self.db,lambda f:f)
        self.client=app.test_client()
        self.path='/api/admin/flaresolverr'
        self.address='http://fixture.invalid:8191'

    @patch('storiesonhand_web.flaresolverr.requests.Session')
    def test_save_check_remove(self,session):
        conn=session.return_value.__enter__.return_value
        res=conn.get.return_value.__enter__.return_value
        res.status_code=200
        res.iter_content.return_value=[b'{"msg":"FlareSolverr is ready!","version":"3.4.1","unused":"sensitive"}']
        for action in ('test','save'):
            reply=self.client.post(self.path,json=dict(action=action,address=self.address))
            self.assertEqual(reply.json['version'],'3.4.1')
            self.assertNotIn(b'sensitive',reply.data)
            self.assertEqual(self.client.get(self.path).json['address'],self.address if action=='save' else '')
            self.assertFalse(conn.trust_env)
            conn.get.assert_called_with(self.address+'/',timeout=(3,5),allow_redirects=False,stream=True)
        for code,body in ((302,b''),(200,b'{}'),(200,b'x'*17000),(200,b'private')):
            res.status_code=code
            res.iter_content.return_value=[body]
            reply=self.client.post(self.path,json=dict(action='save',address='http://other.invalid'))
            self.assertEqual(reply.status_code,400)
            self.assertEqual(self.client.get(self.path).json['address'],self.address)
        self.assertTrue(self.client.post(self.path,json=dict(action='remove')).json['ok'])
        self.assertFalse(self.client.get(self.path).json['address'])

    @patch('storiesonhand_web.flaresolverr.requests.Session')
    def test_only_service_root(self,session):
        for url in ('file:///tmp','http://user:private@host','http://host/path','http://host/?private','http://host#private'):
            reply=self.client.post(self.path,json=dict(action='test',address=url))
            self.assertEqual(reply.status_code,400)
            self.assertNotIn(b'private',reply.data)
        session.assert_not_called()
