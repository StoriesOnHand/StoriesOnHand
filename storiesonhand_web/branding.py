"""Shared, packaged branding and legal pages; no instance data or remote assets."""
from pathlib import Path

from flask import Blueprint, abort, make_response, render_template_string, request, send_file

ROOT = Path(__file__).parent
ASSETS = frozenset(('brand.css', 'stories-mark.png', 'stories-wordmark.png', 'stories-icon.png'))
DOCUMENTS = {
    'license': ('LICENSE', 'Software license'),
    'disclaimer': ('DISCLAIMER.md', 'Legal & responsible use'),
    'ai-disclosure': ('AI_DISCLOSURE.md', 'AI assistance disclosure'),
}


def register(app):
    if 'stories_branding' in app.blueprints:
        return
    routes = Blueprint('stories_branding', __name__)

    @routes.get('/brand-assets/<name>')
    def asset(name):
        if name not in ASSETS:
            abort(404)
        return send_file(ROOT / 'static' / name, max_age=300)

    app.register_blueprint(routes)


def legal_page(document):
    name, heading = DOCUMENTS[document]
    path = ROOT.parent / 'legal' / name
    if not path.is_file():
        path = ROOT.parent / name
    if not path.is_file():
        abort(404)
    # Keep an exact plain-text copy available to readers and automated tools.
    if request.args.get('format') == 'text' or request.accept_mimetypes.best_match(
        ('text/html', 'text/plain')
    ) == 'text/plain':
        response = send_file(path, mimetype='text/plain')
    else:
        response = make_response(render_template_string(
            (ROOT / 'legal.html').read_text(encoding='utf-8'),
            heading=heading, text=path.read_text(encoding='utf-8'),
            raw_url=request.path + '?format=text',
        ))
    response.vary.add('Accept')
    return response
