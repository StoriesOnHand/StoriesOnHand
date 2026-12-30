"""Public entry point. Only the isolated metadata worker can read the key."""
import http.client
import re
import socket
import threading
import time
from collections import OrderedDict

from flask import request
from .public_site import create_site


class LocalWorker(http.client.HTTPConnection):
    def connect(self):
        self.sock=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM)
        self.sock.settimeout(7)
        self.sock.connect('/run/metadata/worker.sock')


def create_entry():
    app=create_site()
    slots=threading.BoundedSemaphore(6)
    guard=threading.Lock()
    buckets=OrderedDict()

    def private(response):
        if request.path=='/metadata/v1':response.headers['Cache-Control']='private, no-store'
        return response
    app.after_request_funcs[None].insert(0,private)

    @app.post('/metadata/v1')
    def metadata():
        if (request.query_string or not request.is_json or
                not request.content_length or request.content_length>2048):
            return {},400
        client=request.headers.get('X-SOH-Client','')
        if not re.fullmatch('[0-9a-f]{32}',client):return {},400
        with guard:
            now=time.monotonic()
            last,left=buckets.pop(client,(now,24.))
            left=min(24.,left+(now-last)*2)
            buckets[client]=(now,max(0.,left-1))
            if len(buckets)>2048:buckets.popitem(last=False)
            if left<1:return {},429
        if not slots.acquire(False):return {},429
        conn=LocalWorker('localhost')
        try:
            conn.request('POST','/lookup',request.get_data(),{'Content-Type':'application/json'})
            response=conn.getresponse()
            if response.status!=200:return {},response.status if response.status in (400,404,429) else 503
            data=response.read(3900001)
            if len(data)>3900000:return {},503
            return app.response_class(data,mimetype='application/json')
        except (OSError,http.client.HTTPException):
            return {},503
        finally:
            conn.close()
            slots.release()
    return app
