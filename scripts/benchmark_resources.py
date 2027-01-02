"""Offline metadata benchmark using disposable fictional files, never real media.

Run from a source checkout: python scripts/benchmark_resources.py --items 5000
This measures inventory metadata, cached feed matching and local HTTP response
time. It does not represent real provider latency, playback or video processing.
"""
from contextlib import closing
from pathlib import Path
import argparse,json,os,secrets,statistics,sys,tempfile,time

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from storiesonhand_web.app import create_app


def peak_rss():
    if os.name!='nt':
        import resource
        value=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        return round(value/(1024 if sys.platform!='darwin' else 1024**2),2)
    import ctypes
    from ctypes import wintypes
    class Counters(ctypes.Structure):
        _fields_=[('cb',wintypes.DWORD),('faults',wintypes.DWORD),
            *[(name,ctypes.c_size_t) for name in ('peak','working','peakPaged','paged','peakNonpaged','nonpaged','pagefile','peakPagefile')]]
    current=ctypes.windll.kernel32.GetCurrentProcess;current.restype=wintypes.HANDLE
    getter=ctypes.windll.psapi.GetProcessMemoryInfo;getter.argtypes=[wintypes.HANDLE,ctypes.POINTER(Counters),wintypes.DWORD]
    values=Counters();values.cb=ctypes.sizeof(values)
    if not getter(current(),ctypes.byref(values),values.cb):raise OSError('Memory measurement unavailable.')
    return round(values.peak/1024**2,2)


class NoNetworkCatalog:
    def details(self,item):return item
    def cached(self,key,operation,**kwargs):return operation()


def main():
    arguments=argparse.ArgumentParser(description=__doc__)
    arguments.add_argument('--items',type=int,default=5000)
    count=arguments.parse_args().items
    if not 100<=count<=20000:raise SystemExit('Choose between 100 and 20000 fictional items.')
    started=time.perf_counter();cpu=time.process_time()
    with tempfile.TemporaryDirectory(prefix='stories-offline-benchmark-') as temporary:
        root=Path(temporary);assert root.resolve().parent==Path(tempfile.gettempdir()).resolve() and root.name.startswith('stories-offline-benchmark-');library=root/'library';library.mkdir()
        config={'data_dir':temporary,'public_url':'https://fictional.example.invalid',
            'session_secret':secrets.token_urlsafe(48),'owner':{'username':'Fictional benchmark'},
            'disable_background':True,'engine':{'configured':False,'library_root':str(library),'test_library':str(root/'testing')},
            'library_inventory':{'enabled':False}}
        app=create_app(config,catalog=NoNetworkCatalog());engine=app.extensions['engine'];inventory=engine.inventory
        def rows():
            for index in range(count):
                path=library/('Fictional-'+str(index)+'.mkv');path.touch()
                item={'kind':'movie','refs':['tmdb:movie:'+str(index)],'paths':[str(path)]}
                yield 'fictional',str(index),json.dumps(item)
        with closing(inventory.connection()) as db,db:
            db.executemany('INSERT INTO inventory_item VALUES(?,?,?)',rows())
        stamp=time.perf_counter();inventory.reload();reload_seconds=time.perf_counter()-stamp
        stamp=time.perf_counter()
        for index in range(count):
            if len(inventory.matches({'ref':'tmdb:movie:'+str(index),'kind':'movie','title':'Fictional '+str(index)}))!=1:raise RuntimeError('Fictional inventory did not match.')
        match_seconds=time.perf_counter()-stamp
        feed=engine.release_feed;published=time.time()
        feed.cache={source:[{'title':f'Fictional Feature {source*200+index} 2024 1080p WEB-DL',
            'provider':f'fictional-{source}','guid':f'fictional-{source}-{index}','fetched':published} for index in range(200)] for source in range(16)}
        stamp=time.perf_counter();feed.candidates(['fictional feature 42'],published);feed_index_seconds=time.perf_counter()-stamp
        stamp=time.perf_counter()
        for _ in range(1000):
            if len(feed.candidates(['fictional feature 42'],published))!=1:raise RuntimeError('Fictional feed did not match.')
        feed_lookup_seconds=time.perf_counter()-stamp
        timings=[];client=app.test_client()
        for _ in range(100):
            stamp=time.perf_counter();response=client.get('/api/session',base_url=config['public_url']);timings.append((time.perf_counter()-stamp)*1000)
            if response.status_code!=200:raise RuntimeError('Local metadata route did not respond.')
        report={'fictionalInventoryItems':count,'cachedFeedReleases':3200,
            'inventoryReloadSeconds':round(reload_seconds,3),'allFileMatchesSeconds':round(match_seconds,3),
            'feedIndexSeconds':round(feed_index_seconds,3),'thousandIndexedFeedLookupsSeconds':round(feed_lookup_seconds,3),
            'localSessionMedianMs':round(statistics.median(timings),2),'localSessionP95Ms':round(sorted(timings)[94],2),
            'peakProcessRssMiB':peak_rss(),'cpuSeconds':round(time.process_time()-cpu,3),
            'wallSeconds':round(time.perf_counter()-started,3),'networkRequests':0,'backgroundWorkersStarted':False,
            'realMediaTouched':False,'scope':'Fictional inventory/cache and local HTTP only; excludes real providers, encoding and playback.'}
        app.extensions['video_library_work'].executor.shutdown(wait=True)
    report['temporaryDataRemoved']=not Path(temporary).exists()
    print(json.dumps(report,sort_keys=True))


if __name__=='__main__':main()
