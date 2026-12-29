import unittest
from unittest.mock import MagicMock, patch
from storiesonhand_web.services import Services
from storiesonhand_web import video_indexers as native


class VideoStorage(unittest.TestCase):
    def test_hold_uses_client_clock_after_restart(self):
        session = MagicMock()
        response = session.get.return_value
        response.status_code = 200
        slot = dict(hash='a'*40, tags='gather-demo', category='gather', state='uploading',
                    progress=1, completion_on=1000, content_path='/downloads/movie')
        response.json.return_value = [slot]

        def poll(at, minutes=60):
            services = Services({'_torrent_hold': minutes})
            with patch.object(services, 'qb', return_value=(session, 'http://fixture.invalid')), \
                 patch('storiesonhand_web.services.time.time', return_value=at):
                return services.progress('qbittorrent:gather-demo')

        self.assertEqual(poll(4599)['eta_seconds'], 1)
        self.assertIsNone(poll(4599)['path'])
        self.assertEqual(poll(4600)['path'], '/downloads/movie')
        self.assertEqual(poll(1001, 0)['state'], 'importing')
        slot.pop('completion_on')
        self.assertEqual(poll(8000)['state'], 'blocked')

    def test_tracker_results_do_not_expose_links(self):
        item = dict(type='privatehd', name='Test', key='fixture', enabled=True,
                    url='https://privatehd.to', id='test')
        config = dict(_direct=[item], session_secret='test')
        with patch.object(native, 'get_bytes', return_value=b'{"data":[{"file_name":"Movie","download":"https://privatehd.to/private","file_size":200}]}'):
            rows, ok = native.search(config, 'Movie', 2000, Services.safe_link)
        self.assertTrue(ok)
        self.assertEqual(len(rows), 1)
        self.assertNotIn('/private', str(rows))
        self.assertEqual(native.resolve(config, rows[0]['downloadUrl'])[1], 'https://privatehd.to/private')
