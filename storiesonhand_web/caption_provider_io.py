"""One bounded provider request per subprocess, with no secrets in its arguments."""
from base64 import b64decode,b64encode
import json
import os
import subprocess
import sys

import requests

from .services import ServiceError


def fetch(method,url,*,timeout,limit,headers=None,payload=None,form=None,audio=None,read_timeout=16):
    work={'method':method,'url':url,'limit':limit,'headers':headers or {},'payload':payload,'form':form,
          'audio':b64encode(audio).decode('ascii') if audio else None,'read_timeout':read_timeout}
    try:
        process=subprocess.run([sys.executable,'-m','storiesonhand_web.caption_provider_io'],
            input=json.dumps(work,ensure_ascii=True).encode('ascii'),stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,timeout=timeout,
            **({'creationflags':subprocess.CREATE_NO_WINDOW} if os.name=='nt' else {}))
    except subprocess.TimeoutExpired:raise ServiceError('The configured provider exceeded the overall response deadline.') from None
    except OSError:raise ServiceError('The provider request could not be started.') from None
    if process.returncode or len(process.stdout)>limit:
        raise ServiceError('The configured provider rejected the request or returned invalid data.')
    return process.stdout


def main():
    # The parent constructs this private stdin frame. Keep the child's
    # output to successful response bytes; errors never echo inputs.
    try:
        work=json.loads(sys.stdin.buffer.read(6*1024*1024+1))
        options={}
        if work['payload'] is not None:options['json']=work['payload']
        if work['form'] is not None:options['data']=work['form']
        if work['audio'] is not None:
            audio=b64decode(work['audio'],validate=True)
            options['files']={'file':('speech-clip.wav',audio,'audio/wav')}
        with requests.Session() as client:
            client.trust_env=False
            with client.request(work['method'],work['url'],headers=work['headers'],
                                allow_redirects=False,stream=True,timeout=(3,work['read_timeout']),**options) as response:
                if response.status_code!=200:return 1
                data=bytearray()
                for block in response.iter_content(8192):
                    data.extend(block)
                    if len(data)>work['limit']:return 1
        sys.stdout.buffer.write(data)
        return 0
    except (requests.RequestException,OSError,ValueError,KeyError,TypeError,RecursionError):
        return 1


if __name__=='__main__':
    raise SystemExit(main())
