"""Test helper: a real server-side owner session for fixtures that sign in directly."""
from contextlib import closing
from pathlib import Path
import secrets
import sqlite3
import time

from storiesonhand_web.app import owner_token_hash


def owner_proof(config):
    token = secrets.token_urlsafe(32)
    with closing(sqlite3.connect(Path(config['data_dir']) / 'gather.sqlite3')) as db:
        db.execute('INSERT INTO owner_session VALUES(?,?,?)', (owner_token_hash(token), time.time(), time.time()))
        db.commit()
    return token
