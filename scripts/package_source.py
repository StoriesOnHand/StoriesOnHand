"""Build an explicit source offer without Git, runtime data or private settings."""
from pathlib import Path
import tarfile

ROOT=Path(__file__).resolve().parents[1]
FILES=('assets/release_notes.json','Dockerfile','compose.yaml','compose.hardened.yaml','compose.build.yaml','compose.public.example.yaml','compose.libraries.example.yaml','.env.example','.dockerignore',
       'requirements.txt','requirements-server.txt','README.md','LICENSE','NOTICE.md','THIRD_PARTY_NOTICES.md','DISCLAIMER.md','AI_DISCLOSURE.md',
       'SECURITY.md','CONTRIBUTING.md','PUBLIC_RELEASE.md','REPLACEMENT_REVIEW.md','DEVELOPMENT_STATUS.md','source-provenance.json')
DIRS=('storiesonhand_core','storiesonhand_web','scripts','tests','docs','licenses','ui')

def package(destination):
 files=[ROOT/name for name in FILES if (ROOT/name).is_file() and not (ROOT/name).is_symlink()]
 for directory in DIRS:
  for p in (ROOT/directory).rglob('*'):
   if directory=='ui' and ('node_modules' in p.parts or 'dist' in p.parts):continue
   if not p.is_file() or p.is_symlink() or '__pycache__' in p.parts or p.suffix in ('.pyc','.db','.sqlite','.sqlite3','.log','.key','.pem'):continue
   files.append(p)
 with tarfile.open(destination,'w:gz') as archive:
  for p in sorted(set(files)):archive.add(p,arcname='storiesonhand/'+p.relative_to(ROOT).as_posix(),recursive=False)

if __name__=='__main__':package('/app/source-offer.tar.gz')
