"""Packaged public help; never reads configuration, accounts or remote content."""
from functools import lru_cache
from hashlib import sha256
from html import escape
from pathlib import Path
import re

from flask import Blueprint, abort, jsonify, render_template_string, send_file

ROOT = Path(__file__).parent
GUIDE = ROOT.parent / 'docs' / 'HELP.md'


def inline(text):
    pattern = r'`([^`]+)`|\*\*([^*]+)\*\*|\[([^\]]+)\]\(([^\s)]+)\)'
    result = []; start = 0
    for match in re.finditer(pattern, text):
        result.append(escape(text[start:match.start()]))
        code, bold, label, url = match.groups()
        if code is not None: result.append('<code>' + escape(code) + '</code>')
        elif bold is not None: result.append('<strong>' + escape(bold) + '</strong>')
        elif re.fullmatch(r'#[a-z0-9-]+|/(?:help|disclaimer|license)(?:/guide\.md)?', url):
            target = '/help' + url if url.startswith('#') else url
            result.append('<a href="' + escape(target, quote=True) + '">' + escape(label) + '</a>')
        else: result.append(escape(label))
        start = match.end()
    result.append(escape(text[start:]))
    return ''.join(result)


def render_body(text):
    output = []; paragraph = []; listing = None; code = None
    def flush():
        nonlocal listing
        if paragraph: output.append('<p>' + inline(' '.join(paragraph)) + '</p>'); paragraph.clear()
        if listing: output.append('</' + listing + '>'); listing = None
    for line in text.splitlines():
        if line.startswith('```'):
            if code is None: flush(); code = []
            else: output.append('<pre><code>' + escape('\n'.join(code)) + '</code></pre>'); code = None
        elif code is not None: code.append(line)
        elif not line.strip(): flush()
        else:
            item = re.match(r'^(?:- |\d+\. )(.*)', line)
            if item:
                wanted = 'ul' if line.startswith('- ') else 'ol'
                if listing != wanted: flush(); listing = wanted; output.append('<' + wanted + '>')
                output.append('<li>' + inline(item[1]) + '</li>')
            else:
                if listing: flush()
                paragraph.append(line.strip())
    flush()
    if code is not None: output.append('<pre><code>' + escape('\n'.join(code)) + '</code></pre>')
    return ''.join(output)


@lru_cache(maxsize=1)
def guide():
    source = GUIDE.read_text(encoding='utf-8')
    if len(source.encode()) > 256_000: raise ValueError('Packaged help exceeds its size limit')
    sections = []; identities = set()
    for heading, body in re.findall(r'^## ([^\n]+)\n(.*?)(?=^## |\Z)', source, re.M | re.S):
        identity = re.sub(r'[^a-z0-9]+', '-', heading.casefold()).strip('-')
        if identity in identities: raise ValueError('Duplicate help heading')
        identities.add(identity)
        sections.append({'id': identity, 'title': heading, 'text': body.strip(), 'html': render_body(body)})
    if not 1 <= len(sections) <= 64: raise ValueError('Invalid packaged help sections')
    return {'title': 'Stories on Hand help', 'sections': sections, 'revision': sha256(source.encode()).hexdigest()}


def register(app):
    from .branding import register as register_branding
    register_branding(app)
    routes = Blueprint('help_pages', __name__)
    @routes.get('/api/help')
    def help_data(): return jsonify(guide())

    @routes.get('/help')
    @routes.get('/help/')
    def help_page():
        return render_template_string((ROOT / 'help.html').read_text(encoding='utf-8'), guide=guide())

    @routes.get('/help/guide.md')
    def help_markdown():
        return send_file(GUIDE, mimetype='text/markdown', as_attachment=True, download_name='storiesonhand-help.md')

    @routes.get('/help-assets/<name>')
    def help_asset(name):
        if name in ('discover.jpg', 'options.jpg', 'requests.jpg'):
            return send_file(ROOT / 'site' / name, max_age=300)
        fonts = {'heading.ttf': 'outfit.ttf', 'body.ttf': 'source-sans-3.ttf'}
        if name in fonts:
            return send_file(ROOT / 'static' / 'fonts' / fonts[name], max_age=86400)
        if name not in ('help.css', 'help-ui.js', 'center.css'): abort(404)
        return send_file(ROOT / 'static' / name, max_age=300)

    app.register_blueprint(routes)
