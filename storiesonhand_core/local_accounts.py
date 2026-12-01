"""Administrator invitations for member sign-in independent of media servers."""
import hashlib
import re
import secrets
import time

from werkzeug.security import check_password_hash, generate_password_hash


SCHEMA = """
CREATE TABLE IF NOT EXISTS local_identity(
    username TEXT PRIMARY KEY COLLATE NOCASE,
    user_id INTEGER NOT NULL REFERENCES gather_user(id),
    password_hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS local_invitation(
    username TEXT PRIMARY KEY COLLATE NOCASE,
    digest TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    actor_id INTEGER NOT NULL REFERENCES gather_user(id),
    expires REAL NOT NULL,
    reset_user INTEGER REFERENCES gather_user(id)
);
CREATE TABLE IF NOT EXISTS local_session(
    digest TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES gather_user(id),
    expires REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS local_session_user ON local_session(user_id);
CREATE TRIGGER IF NOT EXISTS local_invitation_issuer_revoked
AFTER UPDATE OF is_admin,disabled,merged_into ON gather_user
WHEN NEW.is_admin<>1 OR NEW.disabled<>0 OR NEW.merged_into IS NOT NULL
  OR OLD.is_admin<>1 OR OLD.disabled<>0 OR OLD.merged_into IS NOT NULL
BEGIN
    DELETE FROM local_invitation WHERE actor_id=NEW.id;
END;
DELETE FROM local_invitation WHERE NOT EXISTS (
    SELECT 1 FROM gather_user u WHERE u.id=local_invitation.actor_id AND u.is_admin=1
    AND u.disabled=0 AND u.merged_into IS NULL
);
"""


def digest(value):
    return hashlib.sha256(value.encode('ascii')).hexdigest()


def live_admin(db, actor_id):
    return db.execute("""SELECT 1 FROM gather_user
        WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL""",(actor_id,)).fetchone()


class LocalAccounts:
    def __init__(self, db, owner_name, duration):
        self.db=db
        self.owner_name=owner_name.casefold()
        self.duration=duration

    def pending(self, actor):
        if not live_admin(self.db,actor.id):raise PermissionError('Only active administrators can manage invitations.')
        return [{'username':row[0],'displayName':row[1],'expiresAt':row[2],'reset':row[3] is not None}
                for row in self.db.execute('''SELECT i.username,i.display_name,i.expires,i.reset_user
                    FROM local_invitation i JOIN gather_user u ON u.id=i.actor_id
                    WHERE i.expires>? AND u.is_admin=1 AND u.disabled=0 AND u.merged_into IS NULL
                    ORDER BY i.expires,i.username LIMIT 50''',(time.time(),))]

    def reset_accounts(self, actor):
        if not live_admin(self.db,actor.id):raise PermissionError('Only active administrators can manage invitations.')
        return [{'username':row[0],'displayName':row[1]} for row in self.db.execute('''
                SELECT i.username,u.display_name FROM local_identity i JOIN gather_user u ON u.id=i.user_id
                WHERE u.is_admin=0 AND u.disabled=0 AND u.merged_into IS NULL
                ORDER BY i.username LIMIT 500''')]

    def revoke(self, actor, body):
        if (not isinstance(body,dict) or set(body)!={'username','expiresAt'} or
                not isinstance(body['username'],str) or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]{2,63}',body['username']) or
                type(body['expiresAt']) not in (float,int) or not 0<body['expiresAt']<2**53):
            raise ValueError('Choose a pending invitation.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            if not live_admin(self.db,actor.id):raise PermissionError('Only active administrators can manage invitations.')
            count=self.db.execute('DELETE FROM local_invitation WHERE username=? AND expires=? AND expires>?',
                                  (body['username'].casefold(),body['expiresAt'],time.time())).rowcount
            if count!=1:raise ValueError('This code expired, was used or was replaced. Refresh the list.')
        return {'message':'Code revoked. Existing accounts and passwords were not changed.'}

    def invite(self, actor, body):
        if not isinstance(body,dict) or set(body)-{'username','displayName','reset'} or type(body.get('reset',False)) is not bool:
            raise ValueError('Check the invitation details.')
        reset=body.get('reset',False)
        username,display=body.get('username'),body.get('displayName','')
        if not isinstance(username,str) or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]{2,63}',username):
            raise ValueError('Use 3–64 letters, digits, dots, underscores or dashes for the username.')
        username=username.casefold()
        if not reset and (not isinstance(display,str) or not 1<=len(display.strip())<=80 or not display.isprintable()):
            raise ValueError('Enter a display name up to 80 characters.')
        if username==self.owner_name:raise ValueError('Choose a different username.')
        token=secrets.token_urlsafe(24)
        stamp=time.time()
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            if not live_admin(self.db,actor.id):raise PermissionError('Only active administrators can invite members.')
            existing=self.db.execute('''SELECT u.id,u.display_name,u.is_admin,u.disabled,u.merged_into
                FROM local_identity i JOIN gather_user u ON u.id=i.user_id WHERE i.username=?''',(username,)).fetchone()
            if reset:
                if not existing or existing[2] or existing[3] or existing[4] is not None:
                    raise ValueError('Choose an active local member account.')
                display=existing[1]
            elif existing:
                raise ValueError('This local username is already in use.')
            self.db.execute('DELETE FROM local_invitation WHERE expires<=?',(stamp,))
            if self.db.execute('SELECT count(*) FROM local_invitation').fetchone()[0]>=50 and not self.db.execute(
                'SELECT 1 FROM local_invitation WHERE username=?',(username,)).fetchone():
                raise ValueError('Wait for an existing invitation to expire before creating another.')
            self.db.execute("""INSERT INTO local_invitation VALUES(?,?,?,?,?,?) ON CONFLICT(username) DO UPDATE SET
                digest=excluded.digest,display_name=excluded.display_name,actor_id=excluded.actor_id,
                expires=excluded.expires,reset_user=excluded.reset_user""",
                (username,digest(token),display.strip(),actor.id,stamp+86400,existing[0] if reset else None))
        return {'code':token,'username':username,'expiresAt':stamp+86400}

    def _session(self, user_id):
        stamp=time.time()
        self.db.execute('DELETE FROM local_session WHERE expires<=?',(stamp,))
        token=secrets.token_urlsafe(32)
        self.db.execute('INSERT INTO local_session VALUES(?,?,?)',(digest(token),user_id,stamp+self.duration))
        return token

    def accept(self, body):
        if not isinstance(body,dict) or set(body)!={'code','password'}:
            raise ValueError('Enter an invitation code and password.')
        code,password=body['code'],body['password']
        if not isinstance(code,str) or not re.fullmatch(r'[A-Za-z0-9_-]{32}',code):
            raise ValueError('This invitation is invalid or expired.')
        if not isinstance(password,str) or not 12<=len(password)<=256:
            raise ValueError('Choose a password between 12 and 256 characters.')
        key=digest(code)
        query='SELECT username,display_name,actor_id,reset_user FROM local_invitation WHERE digest=? AND expires>?'
        accepted=self.db.execute(query,(key,time.time())).fetchone()
        if not accepted or not live_admin(self.db,accepted[2]):
            raise ValueError('This invitation is invalid or expired.')
        encoded=generate_password_hash(password)
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            row=self.db.execute(query,(key,time.time())).fetchone()
            if not row or not live_admin(self.db,row[2]) or row[0]==self.owner_name:
                raise ValueError('This invitation is invalid or expired.')
            if row[3] is None:
                if self.db.execute('SELECT 1 FROM local_identity WHERE username=?',(row[0],)).fetchone():
                    raise ValueError('This invitation is invalid or expired.')
                user=self.db.execute('INSERT INTO gather_user(username,display_name) VALUES(?,?)',(row[0],row[1])).lastrowid
                self.db.execute('INSERT INTO local_identity VALUES(?,?,?)',(row[0],user,encoded))
            else:
                user=row[3]
                existing=self.db.execute("""SELECT 1 FROM local_identity i JOIN gather_user u ON u.id=i.user_id
                    WHERE i.username=? AND u.id=? AND u.is_admin=0 AND u.disabled=0 AND u.merged_into IS NULL""",
                    (row[0],user)).fetchone()
                if not existing:raise ValueError('This invitation is invalid or expired.')
                self.db.execute('UPDATE local_identity SET password_hash=? WHERE username=? AND user_id=?',(encoded,row[0],user))
                self.db.execute('DELETE FROM local_session WHERE user_id=?',(user,))
            self.db.execute('DELETE FROM local_invitation WHERE digest=?',(key,))
            return user,self._session(user)

    def login(self, username, password, dummy):
        query="""SELECT l.user_id,l.password_hash FROM local_identity l JOIN gather_user u ON u.id=l.user_id
                 WHERE l.username=? AND u.disabled=0 AND u.merged_into IS NULL"""
        row=self.db.execute(query,(username,)).fetchone()
        if not check_password_hash(row[1] if row else dummy,password) or not row:return None
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            live=self.db.execute(query,(username,)).fetchone()
            if not live or tuple(live)!=tuple(row):return None
            return row[0],self._session(row[0])

    def session_valid(self, token, user_id):
        return (isinstance(token,str) and bool(re.fullmatch(r'[A-Za-z0-9_-]{43}',token)) and
                self.db.execute('SELECT 1 FROM local_session WHERE digest=? AND user_id=? AND expires>?',
                                (digest(token),user_id,time.time())).fetchone() is not None)

    def logout(self, token):
        if isinstance(token,str) and re.fullmatch(r'[A-Za-z0-9_-]{43}',token):
            with self.db:self.db.execute('DELETE FROM local_session WHERE digest=?',(digest(token),))
