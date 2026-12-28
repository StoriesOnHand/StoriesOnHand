"""Local administrator tool: explicit private account map, read-only source, no jobs."""
import argparse,json,sqlite3,sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from storiesonhand_core.library import Library
from storiesonhand_core.reading_history import SCHEMA,extract,import_record

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--source-db',required=True);p.add_argument('--source-instance',required=True)
    p.add_argument('--data-dir',required=True);p.add_argument('--mapping',required=True)
    p.add_argument('--include-direct-downloads',action='store_true');p.add_argument('--apply',action='store_true');a=p.parse_args()
    mapping=json.loads(Path(a.mapping).read_text());snapshot=extract(a.source_db,a.source_instance,a.include_direct_downloads)
    database=Path(a.data_dir)/'gather.sqlite3';assert database.is_file(),'An initialized Stories on Hand database is required'
    with sqlite3.connect(database.as_uri()+'?mode=ro',uri=True) as db:
        assert all(type(v) is int and db.execute('SELECT 1 FROM gather_user WHERE id=? AND merged_into IS NULL',(v,)).fetchone() for v in mapping.values()),'Review explicit account mappings'
    result={'sourceRecords':len(snapshot['rows']),'matchedRecords':sum(str(r['userId']) in mapping for r in snapshot['rows']),'unmatchedRecords':sum(str(r['userId']) not in mapping for r in snapshot['rows']),'importedRecords':0,'newRequests':0,'alreadyImported':0,'downloadsStarted':0,'applied':a.apply}
    if a.apply:
        with sqlite3.connect(database,timeout=20) as db:
            library=Library(db);db.executescript(SCHEMA)
            for row in snapshot['rows']:
                owner=mapping.get(str(row['userId']))
                if owner is None:continue
                with db:saved=import_record(library,snapshot['source'],row,owner)
                result['importedRecords']+=int(saved['imported']);result['alreadyImported']+=int(not saved['imported']);result['newRequests']+=int(saved['newRequest'])
    print(json.dumps(result))

if __name__=='__main__':
    try:main()
    except Exception as error:print(json.dumps({'failed':True,'errorType':type(error).__name__,'privateDetailsSuppressed':True}));sys.exit(1)
