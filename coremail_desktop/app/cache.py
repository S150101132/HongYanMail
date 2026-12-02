"""Encrypted local mail cache: instant start, offline reading and local search.

SQLite holds only AES-GCM ciphertext; the per-account key is wrapped with the
Windows current-user DPAPI. Plaintext summaries live in memory for searching.
"""
import json
import os
import sqlite3
import threading
import time
from pathlib import Path
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

from coremail_desktop.protocol import mailtime

BODY_BUDGET = 300 * 1024 * 1024


def date_ts(text):
    """A stored mail time (Riyadh text, mailtime) -> epoch seconds, whatever the computer's zone; 0.0 if none."""
    moment = mailtime.moment(text)
    return moment.timestamp() if moment else 0.0


class MailCache:
    def __init__(self, path, protector):
        self.path = Path(path)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        key_path = self.path.with_suffix('.key')
        if key_path.exists():
            key = protector.unprotect(key_path.read_bytes())
        else:
            key = AESGCM.generate_key(256)
            key_path.write_bytes(protector.protect(key))
        self._aead = AESGCM(key)
        self._lock = threading.RLock()
        self._db = sqlite3.connect(str(self.path), check_same_thread=False, isolation_level=None)
        for pragma in ('PRAGMA journal_mode=WAL', 'PRAGMA synchronous=NORMAL',
                       'PRAGMA temp_store=MEMORY', 'PRAGMA cache_size=-16000'):
            self._db.execute(pragma)
        for ddl in ('CREATE TABLE IF NOT EXISTS messages(mid TEXT PRIMARY KEY, fid TEXT, ts REAL, blob BLOB)',
                    'CREATE TABLE IF NOT EXISTS bodies(mid TEXT PRIMARY KEY, size INTEGER, at REAL, blob BLOB)',
                    'CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY, blob BLOB)',
                    'CREATE INDEX IF NOT EXISTS messages_fid ON messages(fid, ts)'):
            self._db.execute(ddl)
        self._rows = {}
        for mid, blob in self._db.execute('SELECT mid, blob FROM messages'):
            try:
                self._rows[mid] = self._open(blob, mid)
            except Exception:
                continue  # A corrupt row is refetched on the next sync.
        self._by_fid = {}
        self._hay = {}
        self._body_ids = {row[0] for row in self._db.execute('SELECT mid FROM bodies')}
        self._body_total = None
        self._body_atime = {}
        self._kv_bytes = {}

    def _seal(self, value, aad):
        nonce = os.urandom(12)
        data = value if isinstance(value, bytes) else json.dumps(value, ensure_ascii=False).encode('utf-8')
        return nonce + self._aead.encrypt(nonce, data, aad.encode('utf-8'))

    def _open(self, blob, aad, raw=False):
        data = self._aead.decrypt(blob[:12], blob[12:], aad.encode('utf-8'))
        return data if raw else json.loads(data.decode('utf-8'))

    def _folder_rows(self, fid):
        rows = self._by_fid.get(fid)
        if rows is None:
            rows = [r for r in self._rows.values() if r['fid'] == fid]
            rows.sort(key=lambda r: r['ts'], reverse=True)
            self._by_fid[fid] = rows
        return rows

    # Summaries -----------------------------------------------------------
    def put_summaries(self, fid, rows, window_complete=False):
        """Store a server page. A complete first page also drops rows the server
        no longer has in the newest part of the folder (moved or deleted)."""
        with self._lock:
            stale = []
            if window_complete:
                ids = {row['id'] for row in rows}
                oldest = min((row['ts'] for row in rows), default=None)
                stale = [row['id'] for row in self._folder_rows(fid) if row['id'] not in ids
                         and (oldest is None or row['ts'] >= oldest)]
            changed = [row for row in rows if self._rows.get(row['id']) != row]
            if not stale and not changed:
                return
            dirty_fids = {fid}
            self._db.execute('BEGIN')
            try:
                for mid in stale:
                    self._rows.pop(mid, None)
                    self._hay.pop(mid, None)
                    self._db.execute('DELETE FROM messages WHERE mid=?', (mid,))
                for row in changed:
                    mid = row['id']
                    prev = self._rows.get(mid)
                    if prev is not None and prev.get('fid') != fid:
                        dirty_fids.add(prev['fid'])
                    self._rows[mid] = row
                    self._hay.pop(mid, None)
                    self._db.execute('INSERT OR REPLACE INTO messages VALUES (?,?,?,?)',
                                     (mid, fid, row['ts'], self._seal(row, mid)))
                self._db.execute('COMMIT')
            except Exception:
                self._db.execute('ROLLBACK')
                for dirty in dirty_fids:
                    self._by_fid.pop(dirty, None)
                raise
            for dirty in dirty_fids:
                self._by_fid.pop(dirty, None)

    def summaries(self, fid, offset=0, limit=50, unread_only=False):
        with self._lock:
            rows = self._folder_rows(fid)
            if unread_only:
                rows = [r for r in rows if not r['flags'].get('read')]
            else:
                rows = list(rows)
        return rows[offset:offset + limit], len(rows)

    def summary(self, mid):
        with self._lock:
            return self._rows.get(mid)

    def known_ids(self, fid):
        with self._lock:
            return {r['id'] for r in self._folder_rows(fid)}

    def update(self, mid, **changes):
        with self._lock:
            row = self._rows.get(mid)
            if row is None:
                return
            old_fid = row['fid']
            row = {**row, **changes}
            if 'flags' in changes:
                row['flags'] = {**self._rows[mid]['flags'], **changes['flags']}
            self._rows[mid] = row
            self._by_fid.pop(old_fid, None)
            self._by_fid.pop(row['fid'], None)
            self._hay.pop(mid, None)
            self._db.execute('INSERT OR REPLACE INTO messages VALUES (?,?,?,?)', (mid, row['fid'], row['ts'], self._seal(row, mid)))

    def remove(self, mid):
        with self._lock:
            prev = self._rows.pop(mid, None)
            if prev is not None:
                self._by_fid.pop(prev['fid'], None)
            self._hay.pop(mid, None)
            self._db.execute('DELETE FROM messages WHERE mid=?', (mid,))

    # Shared mailboxes: their rows carry 'mailbox' and ids qualified 'mid@box', so
    # they are stored apart from the user's own mail and are left out of own-mail
    # search and recipient suggestions.
    def drop_mailboxes(self, keep):
        """Forget rows and bodies of shared mailboxes not in keep (no longer shared)."""
        with self._lock:
            gone = [mid for mid, row in self._rows.items() if row.get('mailbox') and row['mailbox'] not in keep]
            if not gone:
                return
            self._db.execute('BEGIN')
            try:
                for mid in gone:
                    prev = self._rows.pop(mid, None)
                    if prev is not None:
                        self._by_fid.pop(prev['fid'], None)
                    self._hay.pop(mid, None)
                    self._db.execute('DELETE FROM messages WHERE mid=?', (mid,))
                    if mid in self._body_ids:
                        if self._body_total is not None:
                            found = self._db.execute('SELECT size FROM bodies WHERE mid=?', (mid,)).fetchone()
                            if found:
                                self._body_total = max(0, self._body_total - found[0])
                        self._body_ids.discard(mid)
                        self._body_atime.pop(mid, None)
                        self._db.execute('DELETE FROM bodies WHERE mid=?', (mid,))
                self._db.execute('COMMIT')
            except Exception:
                self._db.execute('ROLLBACK')
                self._body_total = None
                raise

    def search(self, query, limit=200, match=None):
        """Rows holding every term; match, when given, is an extra row predicate
        (advanced-search filters) and then an empty query lists every match."""
        terms = [t for t in query.casefold().split() if t]
        if not terms and match is None:
            return []
        with self._lock:
            hits = []
            for mid, row in self._rows.items():
                if row.get('mailbox'):
                    continue
                if terms:
                    hay = self._hay.get(mid)
                    if hay is None:
                        hay = ' '.join((row['subject'], row['from'], row.get('to', ''), row.get('preview', ''))).casefold()
                        self._hay[mid] = hay
                    if not all(t in hay for t in terms):
                        continue
                if match is None or match(row):
                    hits.append(row)
        hits.sort(key=lambda r: r['ts'], reverse=True)
        return hits[:limit]

    def matching(self, predicate):
        with self._lock:
            return [row for row in self._rows.values() if predicate(row)]

    def addresses(self):
        """Every From/To string seen, for local recipient suggestions."""
        with self._lock:
            return [(row['from'], row.get('to', ''), row['fid'], row['ts']) for row in self._rows.values() if not row.get('mailbox')]

    # Bodies --------------------------------------------------------------
    def get_body(self, mid):
        with self._lock:
            if mid not in self._body_ids:
                return None
            found = self._db.execute('SELECT blob, size FROM bodies WHERE mid=?', (mid,)).fetchone()
            if not found:
                self._body_ids.discard(mid)
                return None
            try:
                data = self._open(found[0], 'body:' + mid, raw=True)
            except Exception:
                self._body_ids.discard(mid)
                self._body_atime.pop(mid, None)
                if self._body_total is not None:
                    self._body_total = max(0, self._body_total - (found[1] or 0))
                self._db.execute('DELETE FROM bodies WHERE mid=?', (mid,))
                return None
            now = time.time()
            if now - self._body_atime.get(mid, 0) > 300:
                self._body_atime[mid] = now
                self._db.execute('UPDATE bodies SET at=? WHERE mid=?', (now, mid))
            return data

    def has_body(self, mid):
        """Whether the source is cached, without decrypting it."""
        with self._lock:
            return mid in self._body_ids

    def put_body(self, mid, raw):
        with self._lock:
            size = len(raw)
            now = time.time()
            if self._body_total is None:
                self._body_total = self._db.execute('SELECT COALESCE(SUM(size),0) FROM bodies').fetchone()[0]
            old_size = 0
            if mid in self._body_ids:
                found = self._db.execute('SELECT size FROM bodies WHERE mid=?', (mid,)).fetchone()
                old_size = found[0] if found else 0
            self._db.execute('INSERT OR REPLACE INTO bodies VALUES (?,?,?,?)',
                             (mid, size, now, self._seal(bytes(raw), 'body:' + mid)))
            self._body_ids.add(mid)
            self._body_atime[mid] = now
            self._body_total = max(0, self._body_total - old_size + size)
            if self._body_total > BODY_BUDGET:
                for old_mid, old_sz in self._db.execute('SELECT mid, size FROM bodies ORDER BY at').fetchall():
                    if self._body_total <= BODY_BUDGET * 0.8:
                        break
                    self._db.execute('DELETE FROM bodies WHERE mid=?', (old_mid,))
                    self._body_ids.discard(old_mid)
                    self._body_atime.pop(old_mid, None)
                    self._body_total = max(0, self._body_total - old_sz)

    # Small encrypted settings -------------------------------------------
    def get(self, key, default=None):
        with self._lock:
            raw = self._kv_bytes.get(key)
            if raw is not None:
                return json.loads(raw.decode('utf-8'))
            found = self._db.execute('SELECT blob FROM kv WHERE k=?', (key,)).fetchone()
            if not found:
                return default
            try:
                raw = self._open(found[0], 'kv:' + key, raw=True)
                value = json.loads(raw.decode('utf-8'))
            except Exception:
                return default
            self._kv_bytes[key] = raw
            return value

    def set(self, key, value):
        raw = json.dumps(value, ensure_ascii=False).encode('utf-8')
        with self._lock:
            if self._kv_bytes.get(key) == raw:
                return
            self._db.execute('INSERT OR REPLACE INTO kv VALUES (?,?)', (key, self._seal(raw, 'kv:' + key)))
            self._kv_bytes[key] = raw

    def close(self):
        with self._lock:
            self._db.close()
