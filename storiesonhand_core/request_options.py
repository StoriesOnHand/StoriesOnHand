"""Immutable request variants and approved per-request video routing."""
import hashlib,json

SCHEMA='''CREATE TABLE IF NOT EXISTS request_options(
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 settings TEXT NOT NULL);'''


class RequestOptions:
    def __init__(self,db):self.db=db;db.execute(SCHEMA)

    def get(self,request_id):
        row=self.db.execute('SELECT settings FROM request_options WHERE request_id=?',(request_id,)).fetchone()
        if row:return json.loads(row[0])
        columns={r[1] for r in self.db.execute('PRAGMA table_info(request)')}
        selection=self.db.execute('SELECT variant,edition FROM request WHERE id=?',(request_id,)).fetchone() if 'edition' in columns else None
        value={'variant':selection[0] if selection else 'standard','profileId':None,'folderId':None}
        if selection and selection[1]!='any':value['edition']=selection[1]
        return value

    def snapshot(self,request_id):
        value=self.get(request_id)
        if value.get('useProfileQuality'):
            return dict(value,variant=None)
        return value if value['variant']=='4k' or 'edition' in value or self.db.execute('SELECT 1 FROM request_options WHERE request_id=?',(request_id,)).fetchone() else None

    def fingerprint(self,request_id):
        value=self.snapshot(request_id)
        return hashlib.sha256(json.dumps(value,sort_keys=True,separators=(',',':')).encode()).hexdigest() if value else ''

    def scope(self,request_id,scope=''):
        key=self.fingerprint(request_id)
        return (scope+'|video:'+key) if key else scope

    def choices(self,catalog_id):
        row=self.db.execute('SELECT kind FROM catalog WHERE id=?',(catalog_id,)).fetchone()
        if not row or row[0] not in ('movie','tv','anime'):raise ValueError('Choose a video title.')
        from .profiles import Profiles
        profiles=Profiles(self.db)
        from .video_editions import EDITIONS
        return {'variants':[{'id':'standard','name':'HD'},{'id':'4k','name':'4K'}],
                'editions':[{'id':key,'name':name} for key,name in EDITIONS.items()] if row[0]=='movie' else [],
                'profiles':[{'id':p['id'],'name':p['name']} for p in profiles.all() if row[0] in p['mediaTypes']],
                'folders':[{'id':f['id'],'name':f['name']} for f in profiles.folders() if f['kind']==row[0] and not f['scanOnly']]}

    def initial(self,principal,request_id,catalog_id,variant,edition,body,*,existing):
        """Persist initial routing in the same transaction as the request."""
        from .profiles import scan_only_folder

        kind=self.db.execute('SELECT kind FROM catalog WHERE id=?',(catalog_id,)).fetchone()[0]
        if kind not in ('movie','tv','anime'):raise ValueError('Request options apply to video titles.')
        if body and not principal.is_admin:raise PermissionError('Only administrators can choose advanced request options.')
        profile_id,folder_id=body.get('profileId'),body.get('folderId')
        value={'variant':variant,'profileId':profile_id,'folderId':folder_id}
        if edition!='any':value['edition']=edition
        if body.get('useProfileQuality') is True:
            if variant!='standard' or not (folder_id or profile_id):
                raise ValueError('Choose a folder or profile to inherit quality.')
            value['useProfileQuality']=True
        if existing:
            if self.get(request_id)!=value:
                raise ValueError('There is already a request for this quality and cut. Edit it under Requests.')
            return
        if profile_id is not None:
            profile=self.db.execute('SELECT media_types FROM quality_profile WHERE id=?',(profile_id,)).fetchone()
            if not profile or kind not in json.loads(profile[0]):raise ValueError('Choose an approved quality profile.')
        if folder_id is not None:
            folder=self.db.execute('SELECT kind FROM library_folder WHERE id=?',(folder_id,)).fetchone()
            if not folder or folder[0]!=kind or scan_only_folder(self.db,folder_id):
                raise ValueError('Choose an import-enabled library folder.')
        self.db.execute('INSERT INTO request_options VALUES(?,?)',(request_id,json.dumps(value,sort_keys=True)))

    def save(self,principal,request_id,body):
        row=self.db.execute('SELECT r.owner_id,r.variant,c.kind FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.id=?',(request_id,)).fetchone()
        if not row:raise ValueError('Choose an existing request.')
        def authorized(owner):
            if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
                user=self.db.execute('SELECT disabled,merged_into,can_request,is_admin FROM gather_user WHERE id=?',(principal.id,)).fetchone()
                if not user or user[0] or user[1]:return False
                if owner==principal.id:return bool(user[2] or user[3])
            elif owner==principal.id:return bool(principal.can_request or principal.is_admin)
            from .privileges import allowed
            return allowed(self.db,principal,'requests.manage')
        if not authorized(row[0]):raise PermissionError('This request belongs to another account or access was revoked.')
        if row[2] not in ('movie','tv','anime'):raise ValueError('Request options apply to video titles.')
        if not isinstance(body,dict) or set(body)-{'variant','profileId','folderId','edition'}:raise ValueError('Choose supported request options.')
        previous=self.get(request_id)
        value={'variant':body.get('variant',row[1]),'profileId':body.get('profileId',previous['profileId']),'folderId':body.get('folderId',previous['folderId'])}
        if previous.get('useProfileQuality'):value['useProfileQuality']=True
        edition=body.get('edition',previous.get('edition','any'))
        from .video_editions import EDITIONS
        if not isinstance(edition,str) or edition not in EDITIONS or (row[2]!='movie' and edition!='any'):raise ValueError('Choose a supported movie edition.')
        # Omitted/default intent preserves legacy option fingerprints exactly.
        if edition!='any':value['edition']=edition
        def advanced_allowed():
            if not any(k in body for k in ('profileId','folderId','edition')):return True
            if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
                user=self.db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
                return bool(user and user[0] and not user[1] and not user[2])
            return principal.is_admin
        if not advanced_allowed():raise PermissionError('Only administrators can change request profiles or library folders.')
        if value['variant']!=row[1]:raise ValueError('Create a separate request to select another video variant.')
        if any(v is not None and (type(v) is not int or v<1) for v in (value['profileId'],value['folderId'])):raise ValueError('Choose an approved profile and folder.')
        from .profiles import Profiles,scan_only_folder
        profiles=Profiles(self.db)
        if value['profileId'] is not None:profiles.validate(row[2],value['profileId'])
        if value['folderId'] is not None:
            folder=self.db.execute('SELECT kind FROM library_folder WHERE id=?',(value['folderId'],)).fetchone()
            if not folder or folder[0]!=row[2] or scan_only_folder(self.db,value['folderId']):raise ValueError('Choose an import-enabled folder for this video category.')
        self.db.execute('BEGIN IMMEDIATE')
        try:
            current=self.db.execute('SELECT owner_id,variant FROM request WHERE id=?',(request_id,)).fetchone()
            if not current or current[1]!=value['variant'] or not authorized(current[0]) or not advanced_allowed():raise PermissionError('Current account permissions prevent changing this request.')
            latest=self.get(request_id)
            if latest!=previous:raise ValueError('Request options changed. Refresh before saving again.')
            from .request_policy import check_actor_content
            check_actor_content(self.db,principal,[self.db.execute('SELECT catalog_id FROM request WHERE id=?',(request_id,)).fetchone()[0]])
            if value['profileId'] is not None:
                profile=self.db.execute('SELECT media_types FROM quality_profile WHERE id=?',(value['profileId'],)).fetchone()
                if not profile or row[2] not in json.loads(profile[0]):raise ValueError('The selected profile changed. Refresh before saving.')
            if value['folderId'] is not None:
                folder=self.db.execute('SELECT kind FROM library_folder WHERE id=?',(value['folderId'],)).fetchone()
                if not folder or folder[0]!=row[2] or scan_only_folder(self.db,value['folderId']):raise ValueError('The selected folder changed. Refresh before saving.')
            if self.db.execute("SELECT 1 FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 AND (j.client_id IS NOT NULL OR j.state IN ('available','submitting','uncertain','downloading','importing'))",(request_id,)).fetchone():
                raise ValueError('Options cannot change after a download starts or a copy is available. Use a separate variant request.')
            if edition!=latest.get('edition','any'):
                duplicate=self.db.execute('''SELECT 1 FROM request candidate JOIN request original
                    ON candidate.owner_id=original.owner_id AND candidate.catalog_id=original.catalog_id
                    AND candidate.variant=original.variant WHERE original.id=? AND candidate.edition=?''',(request_id,edition)).fetchone()
                if duplicate:raise ValueError('There is already a request for this quality and movie cut.')
                self.db.execute('UPDATE request SET edition=? WHERE id=?',(edition,request_id))
            self.db.execute('INSERT INTO request_options VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET settings=excluded.settings',(request_id,json.dumps(value,sort_keys=True)))
            # Old queued subscriptions cannot keep acquiring under obsolete options.
            self.db.execute('DELETE FROM job_subscription WHERE request_id=?',(request_id,))
            self.db.execute('UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)')
            self.db.commit()
        except Exception:self.db.rollback();raise
        return value
