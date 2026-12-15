"""Builds the legacy-format fixtures with the original Python classes (run once; output is committed).

python -I make_legacy.py <redocoreemail repo> <out dir>
The protector is the identity, so the .key file holds the raw test key (no DPAPI needed).
"""
import sys
from pathlib import Path

sys.path.insert(0, sys.argv[1])
out = Path(sys.argv[2])
from coremail_desktop.app.cache import MailCache  # noqa: E402
from coremail_desktop.tasks.store import TaskStore  # noqa: E402


class Identity:
    def protect(self, data):
        return bytes(data)

    def unprotect(self, data):
        return bytes(data)


for name in ('legacy-cache.db', 'legacy-cache.key', 'legacy-tasks.db', 'legacy-tasks.key'):
    (out / name).unlink(missing_ok=True)
cache = MailCache(out / 'legacy-cache.db', Identity())
cache.set('prefs', {'theme': '深色', 'n': 3})
cache.set('recipient_groups', [['项目组', ['a@x.com']]])
cache.put_body('m1', b'raw mime bytes')
cache.close()
tasks = TaskStore(out / 'legacy-tasks.db', Identity())
tasks.set('settings', {'export': True})
tasks._db.close()
for suffix in ('-wal', '-shm'):
    for base in ('legacy-cache.db', 'legacy-tasks.db'):
        p = out / (base + suffix)
        if p.exists():
            p.unlink()
print('ok')
