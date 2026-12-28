"""Private-code first-run claim, then the normal authenticated application."""
from collections import deque
from pathlib import Path
import hashlib,hmac,json,os,re,secrets,stat,threading,time
from flask import Flask,jsonify,request,session,send_from_directory
from .bootstrap import settings

ROOT=Path(__file__).parent/'static'

def private_code(data):
    path=data/'setup-code.txt'
    try:
        fd=os.open(path,os.O_WRONLY|os.O_CREAT|os.O_EXCL|getattr(os,'O_NOFOLLOW',0),0o600)
    except FileExistsError:pass
    else:
        with os.fdopen(fd,'w') as file:
            # Inherited ACLs may add execute bits despite the creation mode.
            # Restrict only our new descriptor, before writing any setup secret.
            if os.name == 'posix':
                os.fchmod(fd, 0o600)
                if stat.S_IMODE(os.fstat(fd).st_mode) != 0o600:
                    raise RuntimeError('The private setup-code file needs owner-only permissions.')
            file.write(secrets.token_urlsafe(32)+'\n');file.flush();os.fsync(file.fileno())
    fd=os.open(path,os.O_RDONLY|getattr(os,'O_NOFOLLOW',0))
    with os.fdopen(fd) as file:
        info=os.fstat(file.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size>128 or os.name=='posix' and info.st_mode&0o077:raise RuntimeError('The private setup-code file needs owner-only permissions.')
        code=file.read().strip()
    if not re.fullmatch(r'[A-Za-z0-9_-]{32,100}',code):raise RuntimeError('The private setup-code file is invalid. Nothing was overwritten.')
    return code

class FirstRun:
    def __init__(self,data,factory):
        self.data=Path(data);self.path=self.data/'settings.json';self.factory=factory;self.application=None;self.lock=threading.RLock();self.attempts=deque()
        self.data.mkdir(parents=True,exist_ok=True)
        if any((self.data/name).exists() for name in ('gather.sqlite3','connections.enc','instance.enc')):raise RuntimeError('Existing application data has no configuration. Restore its configuration; first-run setup will not replace it.')
        if os.name=='posix':
            if self.data.stat().st_uid!=os.geteuid():raise RuntimeError('The private data folder must belong to the application user before setup.')
            os.chmod(self.data,0o700)
        self.code=private_code(self.data)
        self.setup=self.create_setup()

    def __call__(self,environ,start_response):
        with self.lock:
            if self.application is None and self.path.is_file():self.application=self.factory(json.loads(self.path.read_text(encoding='utf-8')))
            target=self.application or self.setup
        return target(environ,start_response)

    def create_setup(self):
        app=Flask(__name__,static_folder=None)
        from .branding import register as register_branding
        register_branding(app)
        app.config.update(SECRET_KEY=hashlib.sha256((self.code+'\0first-run').encode()).digest(),SESSION_COOKIE_NAME='stories_setup',SESSION_COOKIE_HTTPONLY=True,SESSION_COOKIE_SAMESITE='Strict',MAX_CONTENT_LENGTH=8192)
        @app.after_request
        def headers(response):
            response.headers.update({'Cache-Control':'no-store','X-Content-Type-Options':'nosniff','X-Frame-Options':'DENY','Referrer-Policy':'no-referrer','Content-Security-Policy':"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'"})
            return response
        @app.get('/health')
        def health():return jsonify(ok=True,setupRequired=True)
        @app.get('/')
        @app.get('/setup')
        @app.get('/login')
        def index():return send_from_directory(ROOT,'first-run.html')
        @app.get('/assets/<path:name>')
        def asset(name):
            if name not in ('first-run.js','first-run.css','stories-brand.svg','fonts/source-sans-3.ttf','fonts/outfit.ttf'):return jsonify(message='Not found.'),404
            return send_from_directory(ROOT,name)
        @app.get('/api/setup/session')
        def setup_session():
            if 'csrf' not in session:session['csrf']=secrets.token_urlsafe(24)
            return jsonify(csrf=session['csrf'],setupRequired=True)
        @app.post('/api/setup/claim')
        def claim():
            csrf=request.headers.get('X-CSRF-Token','')
            if not csrf.isascii() or not isinstance(session.get('csrf'),str) or not hmac.compare_digest(csrf,session['csrf']):return jsonify(message='Refresh setup before continuing.'),403
            body=request.get_json(silent=True)
            if not isinstance(body,dict) or set(body)-{'code','username','password','publicUrl'} or any(not isinstance(body.get(key),str) for key in ('code','username','password','publicUrl')):return jsonify(message='Complete the setup fields.'),400
            from urllib.parse import urlsplit
            url=body['publicUrl'].rstrip('/')
            try:netloc=urlsplit(url).netloc
            except ValueError:return jsonify(message='Use a valid application address.'),400
            if netloc!=request.host or request.headers.get('Origin',url)!=url:return jsonify(message='Use the address currently open in this browser.'),403
            with self.lock:
                if self.path.exists() or self.application is not None:return jsonify(message='This installation is already configured.'),409
                now=time.monotonic()
                while self.attempts and self.attempts[0]<now-60:self.attempts.popleft()
                if not hmac.compare_digest(body['code'] if body['code'].isascii() else '',self.code):
                    if len(self.attempts)>=20:return jsonify(message='Too many setup attempts. Wait one minute.'),429
                    self.attempts.append(now)
                    return jsonify(message='Read the one-time code from your private data/setup-code.txt file.'),403
                if any((self.data/name).exists() for name in ('gather.sqlite3','connections.enc','instance.enc')):return jsonify(message='Existing data needs its original configuration. Setup did not change it.'),409
                try:config=settings(body['username'],body['password'],url)
                except ValueError as error:return jsonify(message=str(error)),400
                config.update(data_dir=str(self.data),initial_setup_required=True)
                temporary=self.data/('.setup-settings-'+secrets.token_hex(8))
                try:
                    fd=os.open(temporary,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
                    with os.fdopen(fd,'w',encoding='utf-8') as file:json.dump(config,file);file.flush();os.fsync(file.fileno())
                    os.link(temporary,self.path)
                except FileExistsError:return jsonify(message='This installation is already configured.'),409
                finally:temporary.unlink(missing_ok=True)
                (self.data/'setup-code.txt').unlink(missing_ok=True)
                self.code=''
            response=jsonify(ok=True);session.clear();return response
        @app.errorhandler(413)
        def too_large(error):return jsonify(message='The setup request is too large.'),413
        return app
