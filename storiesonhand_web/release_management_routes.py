"""Administrator views of exact release blocks and bounded acquisition history."""
import json
import time
from math import ceil
import re

from flask import Blueprint,jsonify,request
from itsdangerous import BadData,URLSafeTimedSerializer

from storiesonhand_core import release_management as releases
from storiesonhand_core.content_policy import ContentPolicies
from .subtitles import administrator


def register(app,db,account,admin):
    blueprint=Blueprint('release_management',__name__)
    signer=URLSafeTimedSerializer(app.secret_key,salt='exact-release-block-v1')

    def visibility(connection,actor):
        policies=ContentPolicies(connection);policy=policies.get(actor.id)
        seen={}
        def permitted(catalog_id):
            if catalog_id not in seen:
                row=connection.execute("""SELECT metadata FROM catalog WHERE id=? AND NOT EXISTS(
                    SELECT 1 FROM blocked_title b WHERE b.ref=json_extract(catalog.metadata,'$.ref'))""",(catalog_id,)).fetchone()
                seen[catalog_id]=bool(row and policies.permits(policy,json.loads(row[0])))
            return seen[catalog_id]
        return permitted

    @blueprint.get('/api/admin/releases')
    @admin
    def listing():
        connection=db();actor=account();permitted=visibility(connection,actor)
        view=request.args.get('view','history');event=request.args.get('event','all')
        if view not in ('history','blocks') or event not in ('all',*releases.EVENTS):
            raise ValueError('Choose a release view.')
        if view=='history':
            rows=connection.execute("""SELECT h.id,h.catalog_id,h.fingerprint,h.title,h.provider,h.protocol,h.created_at,
                               h.event,(b.fingerprint IS NOT NULL) FROM release_history h
                               LEFT JOIN release_block b USING(fingerprint)
                               WHERE h.created_at>=? AND (?='all' OR h.event=?) ORDER BY h.id DESC""",
                               (int(time.time())-releases.HISTORY_DAYS*86400,event,event))
        else:
            rows=connection.execute("""SELECT NULL,catalog_id,fingerprint,title,provider,protocol,created_at,NULL,1
                                       FROM release_block ORDER BY created_at DESC,fingerprint""")
        visible=[row for row in rows if permitted(row[1])]
        count=len(visible);pages=max(1,ceil(count/25));page=max(1,min(pages,request.args.get('page',1,type=int)))
        return jsonify(items=[dict(id=r[0],fingerprint=r[2],title=r[3],provider=r[4],protocol=r[5],
                                   createdAt=r[6],event=r[7],blocked=bool(r[8])) for r in visible[(page-1)*25:page*25]],
                       total=count,pages=pages,page=page)

    @blueprint.post('/api/admin/releases/block')
    @admin
    def block():
        data=request.get_json(silent=True)
        if not isinstance(data,dict):raise ValueError('Choose a recent release to review.')
        fields=set(data)-{'preview'}
        if fields=={'historyId'} and type(data['historyId']) is int and 0<data['historyId']<2**63:
            source=['history',data['historyId']]
        elif fields=={'jobId','releaseId'} and all(type(data[key]) is int and 0<data[key]<2**63 for key in fields):
            source=['candidate',data['jobId'],data['releaseId']]
        else:raise ValueError('Choose a recent release to review.')
        actor=account();connection=db()
        if 'preview' not in data:
            result=releases.review_block(connection,source,None,visibility(connection,actor))
            return jsonify(release=result,preview=signer.dumps([actor.id,source,result['fingerprint']]))
        token=data['preview']
        if not isinstance(token,str) or len(token)>2048:raise ValueError('Review the release block before confirming.')
        try:review=signer.loads(token,max_age=600)
        except BadData:raise ValueError('This preview expired. Review the release again.') from None
        if not isinstance(review,list) or len(review)!=3 or review[:2]!=[actor.id,source]:
            raise ValueError('Review this release before confirming.')
        with connection:
            connection.execute('BEGIN IMMEDIATE');administrator(connection,actor)
            releases.review_block(connection,source,review[2],visibility(connection,actor))
        return jsonify(message='Release blocked for future grabs. Current downloads and library files were kept.')

    @blueprint.delete('/api/admin/releases/block/<key>')
    @admin
    def unblock(key):
        if not re.fullmatch('[0-9a-f]{64}',key):raise ValueError('Choose a blocked release.')
        actor=account();connection=db()
        with connection:
            connection.execute('BEGIN IMMEDIATE');administrator(connection,actor)
            row=connection.execute('SELECT catalog_id FROM release_block WHERE fingerprint=?',(key,)).fetchone()
            if not row or not visibility(connection,actor)(row[0]):raise ValueError('This release block is unavailable.')
            connection.execute('DELETE FROM release_block WHERE fingerprint=?',(key,))
        return jsonify(message='Release block removed. Profile rules and previous failures still apply.')

    app.register_blueprint(blueprint)
