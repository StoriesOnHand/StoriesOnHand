"""Refresh one due reading collection per worker tick, with durable backoff."""
import json
import time
from datetime import datetime,timezone

from storiesonhand_core.library import Library,Principal
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.languages import LanguagePreferences
from .collections import Collections


class ReadingMonitor:
    def __init__(self,config,catalog):self.resolver=Collections(config,catalog)

    def refresh_one(self,db):
        row=db.execute('''SELECT m.*,g.owner_id,g.root_catalog_id,g.source_ref,c.metadata
            FROM reading_collection_monitor m JOIN collection_request g ON g.id=m.group_id
            JOIN catalog c ON c.id=g.root_catalog_id WHERE m.enabled=1 AND m.next_check<=?
            ORDER BY m.next_check,m.group_id LIMIT 1''',(time.time(),)).fetchone()
        if not row:return
        stamp=datetime.now(timezone.utc).isoformat()
        # Reserve before network access so a failure/restart cannot hot-loop.
        with db:db.execute('UPDATE reading_collection_monitor SET checked_at=?,next_check=?,message=? WHERE group_id=?',
            (stamp,time.time()+21600,'Checking the source catalog',row['group_id']))
        message='The catalog could not be refreshed. Existing requests are kept; retrying in six hours.'
        try:
            owner=db.execute('SELECT * FROM gather_user WHERE id=?',(row['owner_id'],)).fetchone()
            if not owner or owner['disabled'] or owner['merged_into'] or not (owner['can_request'] or owner['is_admin']):
                message='Monitoring waits until this account can request again.';return
            root=json.loads(row['metadata']);policies=ContentPolicies(db);policy=policies.get(owner['id'])
            if not policies.permits(policy,root):message='Monitoring waits for this account’s content permissions.';return
            if db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() and db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(root['ref'],)).fetchone():
                message='This title is blocked; no new requests were added.';return
            plan=self.resolver.resolve(root,row['source_ref'],preferred_language=LanguagePreferences(db).policy(owner['id'])['language'])
            if not plan['members']:return
            if plan.get('conflictingPositions'):
                message='The source has conflicting volume numbers. Existing requests are kept until metadata is resolved.';return
            if any(not policies.permits(policy,item) for item in plan['members']):
                message='The collection includes restricted titles; no new requests were added.';return
            if db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone():
                if any(db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(item['ref'],)).fetchone() for item in plan['members']):
                    message='The collection includes a blocked title; no new requests were added.';return
            library=Library(db);members=[]
            # Public catalog writes are batched; never carry an arbitrary user
            # identity, download URL or credentials out of the resolver.
            with db:
                for item in plan['members']:
                    members.append(library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],
                        title=item['title'],metadata=item,commit=False))
            library.request_group(Principal(owner['id'],bool(owner['can_request']),bool(owner['is_admin'])),
                root_catalog_id=row['root_catalog_id'],source_ref=row['source_ref'],title=plan['title'],members=members,
                expected_count=plan['expectedCount'],source_complete=plan['complete'],allow_partial=True)
            missing=plan.get('missingPositions',[])
            message=f"{len(members)} catalog titles checked. "+('Current catalog verified.' if plan['complete'] else f'{len(missing)} main volumes still missing from metadata.' if missing else 'Complete catalog is not yet verified.')
        except Exception:pass # No private provider exceptions in status/logs.
        finally:
            with db:db.execute('UPDATE reading_collection_monitor SET message=? WHERE group_id=?',(message,row['group_id']))
