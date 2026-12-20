"""Builds the parity fixture with the original system: two synthetic .cmpack files (same layout
as the official client's, built by the original tests' helpers) and the catalog the original
ArchiveCatalog writes for them (XOR 0x5A stand-in protector). Run from the original repo:
    PYTHONIOENCODING=utf-8 python <this file> <out dir>
"""
import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, '.')
from tests.test_archive import mail, pack, record  # noqa: E402
from coremail_desktop.archive.catalog import ArchiveCatalog  # noqa: E402


class Xor:
    def protect(self, data):
        return bytes(b ^ 0x5A for b in data)

    def unprotect(self, data):
        return bytes(b ^ 0x5A for b in data)


html = (b'From: =?utf-8?B?5byg5LiJ?= <zhang@inspur.com>\r\nTo: me@inspur.com\r\nCc: li@inspur.com\r\n'
        b'Subject: =?utf-8?B?5ZGo5oql?=\r\nDate: Wed, 11 Feb 2026 08:00:00 +0000\r\nMessage-ID: <h1@example.invalid>\r\n'
        b'MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary="b1"\r\n\r\n--b1\r\n'
        b'Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hello <b>team</b></p><p>Second   line</p>\r\n--b1\r\n'
        b'Content-Type: application/pdf; name="plan.pdf"\r\nContent-Disposition: attachment; filename="plan.pdf"\r\n'
        b'Content-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--b1--\r\n')
out = Path(sys.argv[1])
shutil.rmtree(out, ignore_errors=True)
(out / 'me' / 'archmails').mkdir(parents=True)
(out / 'me' / 'archmails' / '00.cmpack').write_bytes(pack([record(mail(1)), record(mail(2, body='网络申请 DMZ', subject='CRM 网络')), record(html, key=0x33)]))
(out / 'me' / 'archmails' / '01.cmpack').write_bytes(pack([record(mail(3, date='Mon, 05 Jan 2026 09:00:00 +0300'))]))
catalog = ArchiveCatalog(out / 'cache' / 'acct.archive.db', Xor())
result = catalog.scan(out / 'me')
rows = {mid: {k: v for k, v in row.items() if k != 'stamp'} for mid, row in catalog.rows.items()}
expected = {'rows': rows, 'listing': [r['id'] for r in catalog.listing()[0]],
            'search': {'uat': catalog.search(['uat'])[0], 'team': catalog.search(['team'])[0]},
            'lastScan': {k: v for k, v in catalog.get('lastScan').items() if k != 'at'}}
catalog._db.execute('PRAGMA wal_checkpoint(TRUNCATE)')
catalog.close()
(out / 'expected.json').write_text(json.dumps(expected, ensure_ascii=False, indent=1, sort_keys=True), encoding='utf-8')
print(result['messages'], len(result['failed']))
