"""Builds a mail cache with the original Python MailCache (run once; output is committed).

python make_cache.py <redocoreemail repo> <out dir>
Identity protector: the .key file holds the raw test key. Synthetic rows only (example.invalid).
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, sys.argv[1])
out = Path(sys.argv[2])
from coremail_desktop.app.cache import MailCache  # noqa: E402
from coremail_desktop.app.backend import _summary_dict  # noqa: E402
from coremail_desktop.models import MessageSummary  # noqa: E402


class Identity:
    def protect(self, data):
        return bytes(data)

    def unprotect(self, data):
        return bytes(data)


for name in ('cache.db', 'cache.key', 'expected.json'):
    (out / name).unlink(missing_ok=True)
items = [
    MessageSummary('101', '1', '周报 第3周', '"王 五" <wang@example.invalid>', '2026-12-01 09:30:00', {'read': True, 'attached': 1},
                   'preview one', 'me@example.invalid', 2048),
    MessageSummary('102', '1', 'Budget review', 'li@example.invalid', '2026-12-02 10:00:00', {'read': False}, 'numbers inside',
                   'me@example.invalid, boss@example.invalid', 4096, schedule_at='2026-12-20T08:00:00Z', tags=('t1',)),
    MessageSummary('103', '3', 'Sent note', 'me@example.invalid', '2026-11-30 18:00:00', {'read': '1'}, '', 'li@example.invalid', None),
]
cache = MailCache(out / 'cache.db', Identity())
rows = [_summary_dict(i) for i in items]
cache.put_summaries('1', rows[:2], window_complete=True)
cache.put_summaries('3', rows[2:])
shared = _summary_dict(MessageSummary('201', '1', 'Shared', 'x@example.invalid', '2026-12-03 08:00:00', {}, '', '', 10))
shared.update(id='201@ops', fid='1@ops', mailbox='ops')
cache.put_summaries('1@ops', [shared])
cache.update('101', flags={'flagged': True}, aiNote='kept')
cache.put_body('101', b'From: wang@example.invalid\r\nSubject: x\r\n\r\nbody')
cache.set('folders', [{'id': '1', 'name': '收件箱', 'role': 'inbox'}])
cache.close()
for suffix in ('-wal', '-shm'):
    p = out / ('cache.db' + suffix)
    if p.exists():
        p.unlink()
expected = {'rows': {r['id']: r for r in rows + [shared]}}
expected['rows']['101']['flags']['flagged'] = True
expected['rows']['101']['aiNote'] = 'kept'
(out / 'expected.json').write_text(json.dumps(expected, ensure_ascii=False, indent=1), encoding='utf-8')
print('ok')
