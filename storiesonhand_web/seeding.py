"""Retire only owned, completed torrents whose entire contents remain linked."""
import errno
import requests
import json
import os
from pathlib import Path
import time

from .download_paths import resolve
from .library_delivery import LibraryDelivery


def stage_link(source, stage):
    try:
        os.link(source, stage, follow_symlinks=False)
    except OSError as error:
        # Docker split mounts can expose the same filesystem as different mounts.
        # The optional common view must identify the exact same source and parent.
        if error.errno not in (errno.EXDEV, errno.EROFS) or not os.getenv("SOH_LINK_ROOT"):
            raise
        root = Path(os.environ["SOH_LINK_ROOT"])
        if not source.is_relative_to("/downloads/torrents/gather") or not stage.is_relative_to("/library/video"):
            raise
        src = root / source.relative_to("/")
        parent = root / "library" / stage.parent.relative_to("/library/video")
        if (not root.is_absolute() or src.resolve() != src or parent.resolve() != parent
                or not src.samefile(source) or not parent.samefile(stage.parent)):
            raise
        os.link(src, parent / stage.name, follow_symlinks=False)


def ready(slot, tag, policy):
    minutes = policy.get("minutes")
    # A longer per-transfer client setting can extend the original minimum.
    # Never lower that minimum when a client restarts or defaults change.
    client_limit = slot.get("seeding_time_limit", -2)
    if type(client_limit) is not int or client_limit < -2:
        return False
    elapsed = slot.get("seeding_time")
    completed = slot.get("completion_on")
    if type(minutes) is not int or not 1 <= minutes <= 525600:
        return False
    required = max(minutes, client_limit) * 60
    return (type(slot.get("progress")) in (int, float)
            and slot.get("hash") == policy.get("hash")
            and slot.get("category") == "gather" and slot.get("tags") == tag
            and slot.get("progress") == 1 and slot.get("state") in ("pausedUP", "stoppedUP")
            and type(completed) is int and 0 < completed <= time.time() - required
            and type(elapsed) is int and elapsed >= required)


def intact(folder, content, library, files, manifest):
    """Reject partial imports, extras, symlinks, path traversal and replaced files."""
    if not files or not manifest or content.parent != folder or not folder.is_dir():
        return False
    def identity(path):
        st = path.lstat()
        if path.resolve() != path or not path.is_file() or st.st_nlink < 2 or not st.st_size:
            return None
        return st.st_dev, st.st_ino, st.st_size
    retained = set()
    for name in files:
        path = library / name
        if not path.is_relative_to(library) or path.is_relative_to(folder) or ".." in path.parts:
            return False
        key = identity(path)
        if key:
            retained.add(key)
    if not retained or any(path != content for path in folder.iterdir()):
        return False
    listed = set()
    for entry in manifest:
        path = folder / entry["name"]
        if (not path.is_relative_to(content) or ".." in path.parts or entry.get("progress") != 1
                or entry.get("size",0) <= 0):
            return False
        key = identity(path)
        if not key or key not in retained or key[2] != entry["size"]:
            return False
        listed.add(path)
    actual = {content} if content.is_file() else {p for p in content.rglob("*") if p.is_symlink() or not p.is_dir()}
    return listed == actual


def retained_paths(db, job):
    if job["state"] == "available":
        records = [json.loads(job["imported"] or "{}")]
    else:
        records = [json.loads(row[0]) for row in db.execute("""
            SELECT imported FROM acquisition_job WHERE detached=0 AND state='available'
            AND json_valid(imported) AND json_extract(imported,'$.packOwner.parentJob')=?
            AND json_extract(imported,'$.packOwner.release')=?""", (job["id"],job["selected_release"]))]
    return [name for record in records if record.get("root")=="library" and not record.get("existing")
            for name in record.get("files", [])]


def unique_seed_slots(slots):
    """Index tags once per poll. Any second claim makes the tag ambiguous."""
    indexed = {}
    for slot in slots:
        tags = slot.get("tags")
        if not isinstance(tags, str):
            continue
        for value in tags.split(","):
            tag = value.strip()
            if tag.startswith("gather-"):
                indexed[tag] = None if tag in indexed else slot
    return indexed


def shared_receipt(db, job, digest):
    # A shared transfer can be registered while the client manifest loads.
    # Detached transfers are outside our control and still need protection.
    return db.execute("""SELECT 1 FROM acquisition_job WHERE id<>?
        AND client_id COLLATE NOCASE IN (?,?) LIMIT 1""",
        (job["id"], job["client_id"], "qbittorrent-shared:"+digest)).fetchone()


def still_safe(engine,db,job,digest,folder,content,root,manifest):
    live=db.execute("SELECT * FROM acquisition_job WHERE id=?",(job["id"],)).fetchone()
    if (not live or dict(live)!=dict(job) or not engine.config.get("_managed_seeds")
            or shared_receipt(db,job,digest)):
        return False
    try:
        return intact(folder,content,root,retained_paths(db,job),manifest)
    except (OSError,ValueError,KeyError,TypeError):
        return False


def verified_slots(services, digest, tag):
    from .services import ServiceError
    try:
        session,base=services.qb()
        with session:
            rows=services.qb_submission_lookup(session,base,{"hashes":digest})
            tagged=services.qb_submission_lookup(session,base,{"tag":tag})
    except (ServiceError,requests.RequestException,KeyError,ValueError):
        raise ValueError("Cannot confirm the transfer. Check the qBittorrent connection.") from None
    if len(rows)!=len(tagged) or any(
            len(matches)!=1 or not services.matches_torrent(matches[0],digest,shared=True)
            or matches[0].get("tags")!=tag or matches[0].get("category")!="gather"
            for matches in (rows,tagged) if matches):
        raise ValueError("The client identity conflicts with this job. Review qBittorrent manually.")
    return rows


def seed_status(db, services, identity, catalog_item, config):
    """One read-only observation. Never access files or submit cleanup."""
    import re
    stale = "Refresh history and select an imported managed torrent."
    if identity >= 2**63:
        raise ValueError(stale)

    def current():
        return db.execute("""SELECT * FROM acquisition_job WHERE id=? AND detached=0
            AND state IN ('available','expanded') AND json_valid(unit)""", (identity,)).fetchone()

    job = current()
    if not job or catalog_item(job["catalog_id"]).get("kind") not in ("movie", "tv", "anime"):
        raise ValueError(stale)
    unit = json.loads(job["unit"])
    policy = unit.get("_managedSeed") if isinstance(unit, dict) else None
    tag = f"gather-{identity}-{job['selected_release']}"
    if (not isinstance(policy, dict) or {"cleanupAttempt", "removed", "reviewedAt"}.intersection(policy)
            or type(policy.get("release")) is not int or not job["selected_release"]
            or policy["release"] != job["selected_release"] or job["client_id"] != "qbittorrent:" + tag
            or type(policy.get("minutes")) is not int or not 1 <= policy["minutes"] <= 525600
            or not isinstance(policy.get("hash"), str)
            or not re.fullmatch(r"(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})", policy["hash"])):
        raise ValueError(stale)
    digest = policy["hash"]

    def hold():
        if not config.get("_managed_seeds"):
            return "Managed seeding is turned off."
        if shared_receipt(db, job, digest):
            return "Another job shares this transfer. Automatic cleanup is blocked."

    reason = hold()
    if reason:
        return dict(message=reason)
    rows = verified_slots(services, digest, tag)
    if current() != job:
        raise ValueError(stale)
    reason = hold()
    if reason:
        return dict(message=reason)
    if not rows:
        return dict(message="The original transfer is missing. Check qBittorrent and the library copy.")
    slot = rows[0]
    limit = slot.get("seeding_time_limit", -2)
    elapsed = slot.get("seeding_time")
    completed = slot.get("completion_on")
    if slot.get("state") == "stalledUP":
        message = "Stalled in qBittorrent. Its timer can lag. Cleanup waits for a stopped transfer."
    elif slot.get("state") not in ("pausedUP", "stoppedUP"):
        message = "Waiting for qBittorrent to report a stopped, completed transfer."
    elif (type(limit) is not int or limit < -2 or type(elapsed) is not int or elapsed < 0
          or type(completed) is not int or not 0 < completed <= time.time()):
        message = "Cannot verify seeding time. Check the client timer and completion date."
    elif ready(slot, tag, policy):
        message = "Time checks passed. Cleanup still requires verified library links for every file."
    elif slot.get("progress") != 1 or type(slot.get("progress")) not in (int, float):
        message = "The client has not confirmed completion."
    elif elapsed < max(policy["minutes"], limit) * 60:
        message = f"Client reports {elapsed // 60:,} of {max(policy['minutes'], limit):,} required seeding minutes."
    else:
        message = "The minimum time since completion has not elapsed."
    return dict(message=message)


def review_cleanup(db,services,identity,actor,catalog_item,secret,audit):
    """Read the original client receipt. Acknowledgment never rearms cleanup."""
    from flask import request
    from itsdangerous import URLSafeTimedSerializer, BadSignature
    from hashlib import sha256
    import re

    signer=URLSafeTimedSerializer(secret,salt="seed-review-v1")
    stale="Refresh job history and check the original transfer again."
    if identity>=2**63:
        raise ValueError(stale)
    def current():
        job=db.execute("""SELECT * FROM acquisition_job WHERE id=? AND detached=0
            AND state IN ('available','expanded')""",(identity,)).fetchone()
        if not job or catalog_item(job["catalog_id"]).get("kind") not in ("movie","tv","anime"):
            raise ValueError(stale)
        unit=json.loads(job["unit"])
        policy=unit.get("_managedSeed") if isinstance(unit,dict) else None
        tag=f"gather-{identity}-{job['selected_release']}"
        if (not isinstance(policy,dict) or type(policy.get("cleanupAttempt")) is not int
                or "reviewedAt" in policy or "removed" in policy
                or policy.get("release")!=job["selected_release"] or not job["selected_release"]
                or job["client_id"]!="qbittorrent:"+tag or not isinstance(policy.get("hash"),str)
                or not re.fullmatch(r"(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})",policy["hash"])):
            raise ValueError(stale)
        revision=sha256(json.dumps(dict(job),sort_keys=True).encode()).hexdigest()
        return unit,tag,[actor,identity,revision]

    if request.method=="GET":
        unit,tag,key=current()
        digest=unit["_managedSeed"]["hash"]
        rows = verified_slots(services, digest, tag)
        if current()[2]!=key:
            raise ValueError(stale)
        status="present" if rows else "absent"
        return dict(status=status,receipt=signer.dumps([key,status]))

    body=request.get_json(silent=True)
    if not isinstance(body,dict) or set(body)!={"receipt"} or not isinstance(body["receipt"],str):
        raise ValueError(stale)
    try:
        key,status=signer.loads(body["receipt"],max_age=300)
    except (BadSignature,ValueError,TypeError):
        raise ValueError(stale) from None
    with db:
        db.execute("BEGIN IMMEDIATE")
        unit,_,expected=current()
        if key!=expected:
            raise ValueError(stale)
        unit["_managedSeed"]["reviewedAt"]=int(time.time())
        db.execute("UPDATE acquisition_job SET unit=? WHERE id=?",(json.dumps(unit),identity))
        audit(actor,"seed-cleanup-reviewed",dict(job=identity,observation=status))
    return dict(ok=True)


def finish_seeds(engine, db):
    jobs = db.execute("""
        SELECT * FROM acquisition_job WHERE detached=0 AND state IN ('available','expanded')
        AND client_id LIKE 'qbittorrent:gather-%' AND json_extract(unit,'$._managedSeed.hash') IS NOT NULL
        AND json_extract(unit,'$._managedSeed.cleanupAttempt') IS NULL
        AND json_extract(unit,'$._managedSeed.removed') IS NULL""").fetchall()
    if not jobs:
        return
    services = engine.services
    delivery = LibraryDelivery(engine.config)
    if not delivery.enabled:
        return
    session, base = services.qb()
    with session:
        slots = services.qb_submission_lookup(session,base,{"category":"gather"})
        indexed = unique_seed_slots(slots)
        for job in jobs:
            unit = json.loads(job["unit"])
            policy = unit["_managedSeed"]
            tag = f"gather-{job['id']}-{job['selected_release']}"
            if policy["release"] != job["selected_release"] or job["client_id"] != "qbittorrent:"+tag:
                continue
            info = indexed.get(tag)
            if not info or not services.matches_torrent(info,tag) or not ready(info,tag,policy):
                continue
            digest = info["hash"]
            if shared_receipt(db,job,digest):
                continue
            settings = engine.config["download_clients"]["qbittorrent"]
            if info.get("save_path","").rstrip("/") != settings["save_path"].rstrip("/")+"/"+tag:
                continue
            _,folder = resolve(engine.config,"qbittorrent",info["save_path"])
            _,content = resolve(engine.config,"qbittorrent",info["content_path"])
            response = session.get(base+"/api/v2/torrents/files",params={"hash":digest},timeout=10,allow_redirects=False)
            if response.status_code!=200:
                continue
            manifest = response.json()
            if not isinstance(manifest,list) or not manifest:
                continue
            fresh = services.qb_submission_lookup(session,base,{"hashes":digest})
            if len(fresh)!=1 or not ready(fresh[0],tag,policy) or any(
                    fresh[0].get(k)!=info.get(k) for k in ("content_path","save_path","completion_on")):
                continue
            with engine.video_library_lock, db:
                db.execute("BEGIN IMMEDIATE")
                if not still_safe(engine,db,job,digest,folder,content,delivery.root,manifest):
                    continue
                # Persist the attempt before the irreversible call. A process
                # exit, lost reply or rejected request requires human review.
                policy["cleanupAttempt"]=int(time.time())
                claimed=dict(job,unit=json.dumps(unit))
                db.execute("UPDATE acquisition_job SET unit=? WHERE id=?",(claimed["unit"],job["id"]))
                db.commit()
                db.execute("BEGIN IMMEDIATE")
                if not still_safe(engine,db,claimed,digest,folder,content,delivery.root,manifest):
                    continue
                try:
                    result = session.post(base+"/api/v2/torrents/delete",data={"hashes":digest,"deleteFiles":"true"},
                                          timeout=10,allow_redirects=False)
                except requests.RequestException:
                    continue
                if result.status_code==200 and result.content.strip() in (b"",b"Ok."):
                    del policy["cleanupAttempt"]
                    policy["removed"]=int(time.time())
                    db.execute("UPDATE acquisition_job SET unit=? WHERE id=?",(json.dumps(unit),job["id"]))
