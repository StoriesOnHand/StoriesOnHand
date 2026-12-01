"""Preview and apply quality profile changes to existing video folders."""
import hashlib
import json
import secrets
import time

from storiesonhand_core.profiles import MEDIA, Profiles


class FolderProfiles:
    def __init__(self, db):
        self.db = db
        Profiles(db)
        db.execute('''CREATE TABLE IF NOT EXISTS folder_profile_preview(
            actor INTEGER PRIMARY KEY, token TEXT NOT NULL, selection TEXT NOT NULL,
            digest TEXT NOT NULL, expires REAL NOT NULL)''')

    def check_actor(self, actor):
        admin = self.db.execute('''SELECT 1 FROM gather_user WHERE id=? AND is_admin=1
                                   AND disabled=0 AND merged_into IS NULL''',(actor,)).fetchone()
        if not admin:
            raise PermissionError('Administrator access is required.')

    def snapshot(self, ids, target):
        if (not isinstance(ids,list) or not 1<=len(ids)<=100
                or any(type(i) is not int or not 0<i<2**63 for i in ids) or len(set(ids))!=len(ids)):
            raise ValueError('Choose between 1 and 100 distinct video folders.')
        if target is not None and (type(target) is not int or not 0<target<2**63):
            raise ValueError('Choose a compatible quality profile or the category default.')
        params = ','.join('?' for _ in ids)
        folders = self.db.execute(f'''SELECT f.id,f.name,f.kind,f.path,f.profile_id,d.profile_id AS default_id,
            s.folder_id IS NOT NULL AS scan_only FROM library_folder f
            LEFT JOIN profile_default d ON d.kind=f.kind
            LEFT JOIN library_scan_only s ON s.folder_id=f.id WHERE f.id IN ({params}) ORDER BY f.id''',ids).fetchall()
        if len(folders)!=len(ids) or any(f['kind'] not in MEDIA for f in folders):
            raise ValueError('One of the selected video folders no longer exists or has changed type.')
        profiles = {}
        digest = hashlib.sha256()
        changes = []
        for folder in folders:
            previous = folder['profile_id'] or folder['default_id']
            after = target or folder['default_id']
            for identity in (previous,after):
                if identity not in profiles:
                    profile=self.db.execute('SELECT id,name,media_types,definition FROM quality_profile WHERE id=?',(identity,)).fetchone()
                    if not profile:
                        raise ValueError('A profile used by these folders is unavailable.')
                    digest.update(json.dumps(tuple(profile)).encode())
                    profiles[identity]=(profile['name'],json.loads(profile['media_types']),json.loads(profile['definition']))
            name,kinds,definition=profiles[after]
            if folder['kind'] not in kinds:
                raise ValueError('Choose a profile that supports every selected media type.')
            if definition.get('source') and not (definition.get('acquisitionReady') is True and definition.get('implementationStatus')=='custom-formats-v1'):
                raise ValueError('Activate this guide profile before assigning it to folders.')
            digest.update(json.dumps(tuple(folder)).encode())
            changes.append({'id':folder['id'],'name':folder['name'],'path':folder['path'],'scanOnly':bool(folder['scan_only']),
                            'before':profiles[previous][0],'beforeInherited':folder['profile_id'] is None,
                            'after':name,'afterInherited':target is None,'changed':folder['profile_id']!=target})
        return changes,digest.hexdigest()

    def preview(self, actor, body):
        if not isinstance(body,dict) or set(body)!={'folderIds','profileId'}:
            raise ValueError('Choose folders and a profile to preview.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            self.check_actor(actor)
            changes,digest=self.snapshot(body['folderIds'],body['profileId'])
            token=secrets.token_hex(16)
            self.db.execute('INSERT OR REPLACE INTO folder_profile_preview VALUES(?,?,?,?,?)',
                            (actor,token,json.dumps(body),digest,time.time()+600))
        return {'previewId':token,'folders':changes,'changeCount':sum(f['changed'] for f in changes)}

    def apply(self, actor, body):
        if (not isinstance(body,dict) or set(body)!={'previewId','confirm'} or body.get('confirm') is not True
                or not isinstance(body.get('previewId'),str) or len(body['previewId'])!=32):
            raise ValueError('Review the changes and confirm the preview.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            self.check_actor(actor)
            plan=self.db.execute('SELECT * FROM folder_profile_preview WHERE actor=? AND token=?',(actor,body['previewId'])).fetchone()
            if not plan or plan['expires']<=time.time():
                raise ValueError('This preview has expired or was replaced. Preview the changes again.')
            selection=json.loads(plan['selection'])
            changes,digest=self.snapshot(selection['folderIds'],selection['profileId'])
            if digest!=plan['digest']:
                raise ValueError('Folders or profiles changed after this preview. Preview the changes again.')
            updated=[(selection['profileId'],f['id']) for f in changes if f['changed']]
            self.db.executemany('UPDATE library_folder SET profile_id=? WHERE id=?',updated)
            self.db.execute('DELETE FROM folder_profile_preview WHERE actor=?',(actor,))
        label='folder' if len(updated)==1 else 'folders'
        return {'updated':len(updated),'message':f'Updated quality profiles for {len(updated)} {label}.'}
