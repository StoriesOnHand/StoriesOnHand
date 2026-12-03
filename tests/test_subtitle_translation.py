"""Real loopback HTTP against a fictional LibreTranslate provider."""
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import json
from pathlib import Path
import shutil
import subprocess
import threading
import unittest

from storiesonhand_web.connections import ConnectionSettings
from storiesonhand_web.services import ServiceError
from storiesonhand_web.subtitle_translation import languages,translate


class TranslationTests(unittest.TestCase):
    def test_checked_provider_receives_only_caption_text_and_returns_one_result_per_cue(self):
        seen=[]
        class Provider(BaseHTTPRequestHandler):
            def log_message(self,*_):pass
            def reply(self,value):
                body=json.dumps(value).encode()
                self.send_response(200);self.send_header('Content-Type','application/json')
                self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
            def do_GET(self):
                self.reply([{'code':'en','name':'English','targets':['es']},
                            {'code':'es','name':'Spanish','targets':['en']}])
            def do_POST(self):
                doc=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                seen.append((self.path,doc))
                self.reply({'translatedText':['Ejemplo'] if doc['q']==['Fictional'] else []})
        with ThreadingHTTPServer(('127.0.0.1',0),Provider) as server:
            thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            try:
                config={'url':f'http://127.0.0.1:{server.server_port}'}
                connection=ConnectionSettings.__new__(ConnectionSettings)
                connection.config={'services':{'libretranslate':{'url':'https://translator.invalid','api_key':'fictional-old-key'}}}
                candidate=connection.candidate('libretranslate',config)
                self.assertFalse(candidate['api_key'])
                connection.probe('libretranslate',candidate)
                self.assertEqual([row['code'] for row in languages(candidate)],['en','es'])
                self.assertEqual(translate(candidate,{'source':'en','target':'es','cues':['Fictional']}),['Ejemplo'])
                self.assertEqual(seen,[('/translate',{'source':'en','target':'es','format':'text','q':['Fictional']})])
                with self.assertRaises(ServiceError):
                    translate(candidate,{'source':'en','target':'es','cues':['Wrong count']})
                with self.assertRaises(ValueError):
                    translate(candidate,{'source':'en','target':'es','cues':['a'*3000,'b'*2999]})
            finally:server.shutdown();thread.join(2)

    @unittest.skipUnless(shutil.which('node'),'Node required for browser subtitle tests')
    def test_browser_timing_and_batching(self):
        result=subprocess.run(['node','--test',str(Path(__file__).with_name('browser_subtitle_translation.cjs'))],
                              capture_output=True,text=True,timeout=15)
        self.assertEqual(result.returncode,0,result.stdout+result.stderr)
