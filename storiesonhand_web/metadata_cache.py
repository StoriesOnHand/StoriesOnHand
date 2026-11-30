"""Short bounded single-flight cache for identical read-only metadata queries."""
from collections import OrderedDict
from concurrent.futures import Future
import json
import threading
import time

_lock=threading.Lock();_cache=OrderedDict();_pending={};_bytes=0


def metadata_query(key,operation):
    global _bytes
    with _lock:
        cached=_cache.get(key)
        if cached:
            expires,size,data=cached
            if expires>time.monotonic():_cache.move_to_end(key);return data
            _cache.pop(key);_bytes-=size
        future=_pending.get(key)
        owner=future is None
        if owner:future=Future();_pending[key]=future
    if not owner:return future.result(timeout=17)
    try:
        data=operation();size=len(json.dumps(data,ensure_ascii=False).encode('utf-8'))
        with _lock:
            if size<=8_000_000:
                _cache[key]=(time.monotonic()+120,size,data);_bytes+=size
                while len(_cache)>128 or _bytes>32*1024**2:
                    _,(_,oldsize,_)=_cache.popitem(last=False);_bytes-=oldsize
        future.set_result(data);return data
    except Exception as error:future.set_exception(error);raise
    finally:
        with _lock:_pending.pop(key,None)
