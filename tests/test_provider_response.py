import unittest
from unittest.mock import Mock

from storiesonhand_web.provider_response import read_json


class ProviderResponseTests(unittest.TestCase):
    def test_stops_reading_when_decoded_bytes_exceed_budget(self):
        def chunks():
            yield b'['
            yield b' ' * 16
            self.fail('Oversized response kept reading')
        response=Mock()
        response.iter_content.return_value=chunks()
        with self.assertRaisesRegex(ValueError,'size or time'):
            read_json(response,16)

    def test_reads_split_json_and_rejects_excessive_nesting(self):
        response=Mock()
        response.iter_content.return_value=[b'{"tit',b'le":"example"}']
        self.assertEqual(read_json(response,200),{'title':'example'})
        response.iter_content.return_value=[b'['*5000+b']'*5000]
        with self.assertRaises(ValueError):
            read_json(response,11000)

    def test_brackets_and_escaped_quotes_in_a_title_are_literal(self):
        import json
        title = 'The "Vault" ' + '['*80 + ' ' + chr(92)
        body = json.dumps({"title":title}).encode("utf-8")
        response=Mock()
        response.iter_content.return_value=[body]
        self.assertEqual(read_json(response,512),{"title":title})
