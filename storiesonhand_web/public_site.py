"""Public project website, separate from household accounts and acquisition."""
import os
import hashlib
from pathlib import Path
from urllib.parse import urlsplit

from flask import Flask, abort, jsonify, redirect, render_template_string, request, send_file

ROOT=Path(__file__).parent


def create_site():
    app=Flask(__name__,static_folder=str(ROOT/'site'),static_url_path='/site-assets')
    asset_revisions={name:hashlib.sha256((ROOT/'site'/name).read_bytes()).hexdigest()[:12] for name in ('site.js','site.css')}
    repository=os.environ.get('PROJECT_REPOSITORY_URL','')
    try:
        parsed=urlsplit(repository)
        if repository:
            parsed.port # Validate the port before using the address in a redirect.
            if (len(repository)>2000 or any(ord(c)<33 or ord(c)==127 for c in repository)
                    or parsed.scheme!='https' or not parsed.hostname or parsed.username or parsed.password or parsed.query or parsed.fragment):raise ValueError()
    except ValueError:raise ValueError('Configure a public HTTPS repository URL without credentials.') from None

    @app.after_request
    def headers(response):
        response.headers.update({'X-Content-Type-Options':'nosniff','X-Frame-Options':'DENY',
          'Referrer-Policy':'no-referrer','Permissions-Policy':'camera=(), microphone=(), geolocation=()',
          'Content-Security-Policy':"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
          'Cache-Control':'no-cache' if request.path=='/' else 'public, max-age=300'})
        return response

    @app.get('/')
    def home():
        return render_template_string((ROOT/'site/index.html').read_text(encoding='utf-8'),repository=repository,
          readme='/help',compose=(ROOT.parent/'compose.yaml').read_text(encoding='utf-8'),asset_revisions=asset_revisions)

    @app.get('/health')
    def health():return jsonify(ok=True,mode='public-project-site')

    @app.get('/updates.json')
    def updates():
        from .updates import bundled_manifest
        return jsonify(bundled_manifest())

    @app.get('/source')
    def source():
        if not repository:abort(404)
        return redirect(repository,code=302)

    @app.get('/compose.yaml')
    def compose():
        return send_file(ROOT.parent/'compose.yaml',mimetype='application/yaml',as_attachment=True,download_name='compose.yaml')

    @app.get('/site-assets/stories-brand.svg')
    def brand():return send_file(ROOT/'static/stories-brand.svg',mimetype='image/svg+xml',max_age=86400)

    @app.get('/site-assets/typeface.ttf')
    def font():return send_file(ROOT/'static/fonts/source-sans-3.ttf',mimetype='font/ttf')

    @app.get('/site-assets/heading-typeface.ttf')
    def heading_font():return send_file(ROOT/'static/fonts/outfit.ttf',mimetype='font/ttf')

    @app.get('/disclaimer')
    @app.get('/license')
    @app.get('/ai-disclosure')
    def legal():
        name='LICENSE' if request.path=='/license' else 'AI_DISCLOSURE.md' if request.path=='/ai-disclosure' else 'DISCLAIMER.md'
        path=ROOT.parent/'legal'/name
        if not path.exists():path=ROOT.parent/name
        text=path.read_text(encoding='utf-8')
        return render_template_string((ROOT/'site/legal.html').read_text(encoding='utf-8'),text=text,
          heading='Software license' if name=='LICENSE' else 'AI assistance disclosure' if name=='AI_DISCLOSURE.md' else 'Legal & responsible use')

    @app.get('/robots.txt')
    def robots():return 'User-agent: *\nAllow: /\n',200,{'Content-Type':'text/plain'}

    from .help_pages import register as register_help
    register_help(app)
    return app


app=create_site()
