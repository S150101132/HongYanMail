"""Qt-free application backend for the daily-use client.

Every public method takes and returns JSON-compatible values so the web UI can
call it through the bridge. Calls are made from one worker thread, in order.
"""
import base64
import copy
from concurrent.futures import ThreadPoolExecutor
import functools
import hashlib
import html
import inspect
import json
import re
import threading
import time
import uuid
from collections import Counter
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from email.utils import getaddresses, parseaddr
from pathlib import Path

from coremail_desktop.ai import harness
from coremail_desktop.app.cache import MailCache, date_ts
from coremail_desktop.app.usage import UsageTracker
from coremail_desktop.app.conversation import THREAD_SKIP, conversation_key, skip_folders, thread_key, thread_subject  # noqa: F401
from coremail_desktop.app.searchfilter import SEARCH_FLAGS, SEARCH_TEXT, filter_match, search_filters  # noqa: F401 (also imported from here)
from coremail_desktop.protocol import mailtime
from coremail_desktop.compose.attachments import validate_attachments
from coremail_desktop.compose.inline import extract_inline
from coremail_desktop.compose.service import build_reply
from coremail_desktop.errors import AppError
from coremail_desktop.models import AccountConfig, DraftAttachment, DraftDocument
from coremail_desktop.mime.parser import parse_headers, parse_mime

DEFAULT_PREFS = {'theme': 'system', 'signature': '', 'pollSeconds': 60, 'notify': True,
                 'density': 'comfortable', 'markReadOnOpen': True, 'readingPane': 'right', 'threads': False,
                 'autostart': False, 'precheck': True, 'sidebarWidth': 232, 'listWidth': 400, 'undoSeconds': 10,
                 'ctTreeWidth': 250, 'ctListWidth': 340, 'tkListWidth': 460, 'tagsOpen': False, 'sidebarHidden': False,
                 'closeAction': '',  # ✕ of the main window: '' asks, 'tray' keeps running, 'quit' exits.
                 'understand': '',  # 理解层: '' not asked yet, 'on', 'off'.
                 'listGist': True,  # The list's second line shows the card's 要点 instead of the body's start.
                 'colorAccent': '',  # U2: the 多彩 theme's main colour '#rrggbb'; '' is the built-in violet.
                 'toolbar': 'lean',  # A4: 'lean' folds low-use buttons into ⋯ / 格式 / the send menu; 'full' shows them all.
                 'memoryFacts': False,  # R3c: the 理解层 also keeps project facts (工作记忆); off: it only sorts mail.
                 'notesFromMail': True,  # Me4: the 理解层 keeps 资料 (who does what) from mail, each change undoable.
                 'hiddenFolders': [],  # Sidebar entries the user chose not to show: folder ids, or 'local:<entry>'.
                 'autoSave': {},  # W10: folder id -> a local folder; mail opened there is saved into it as .eml once.
                 'tables': {}}  # T2 表格: theme / headAlign / dateAlign / keepColors chosen by the user (TABLE_PREFS).
CLOSE_ACTIONS = ('', 'tray', 'quit')
TABLE_PREFS = {'theme': ('auto', 'business', 'compact', 'report'), 'headAlign': ('column', 'left', 'center'),
               'dateAlign': ('center', 'left', 'right'), 'keepColors': (True, False)}
UNDO_CHOICES = (0, 5, 10, 20, 30)  # 撤销发送 delay in seconds; 0 sends at once.
NETWORK_CODES = ('NETWORK_ERROR', 'TLS_ERROR')
MAX_EML_BYTES = 40 * 1024 * 1024
# Column widths the page may store (px); the page enforces the same bounds while dragging.
WIDTH_LIMITS = {'sidebarWidth': (180, 400), 'listWidth': (280, 900), 'ctTreeWidth': (160, 480), 'ctListWidth': (240, 720), 'tkListWidth': (320, 900)}
# 邮件签名: pictures (a company logo) live in the HTML as data: URIs and go out as
# inline cid: parts like any body image (compose/inline.py).
SIGNATURE_IMAGES, SIGNATURE_IMAGE_BYTES, SIGNATURE_TEXT = 5, 1024 * 1024, 20000
# 收件人组: local only (encrypted cache kv), never on the server.
GROUP_LIMIT, GROUP_MEMBERS, GROUP_FIELDS = 100, 200, ('to', 'cc')
ADDRESS_RE = re.compile(r'^[^\s<>@,;"]+@[^\s<>@,;"]+\.[^\s<>@,;"]+$')
# Coremail system folder ids. Used only for icons and ordering; the name shown is
# always the server's own folder name.
SYSTEM_ROLES = {'1': 'inbox', '2': 'drafts', '3': 'sent', '4': 'trash', '5': 'spam', '6': 'virus'}
REAUTH_CODES = ('SESSION_EXPIRED', 'NOT_AUTHENTICATED')
FOLDER_ORDER = {'inbox': 0, 'drafts': 2, 'sent': 3, 'trash': 8, 'spam': 7, 'virus': 9}
MAX_FOLDER_DEPTH = 5  # Nesting levels the server allows (index.jsp maxFolderNestLevel).
SENDER_LIST_LIMIT = 500
# Attachment preview. Images and PDFs are recognised by their bytes, never by name alone;
# SVG is shown only sanitised and as an <img>; HTML and Office documents become sanitised
# HTML shown in the same script-less, network-less frame as mail bodies.
PREVIEW_IMAGE_LIMIT = 20 * 1024 * 1024
PREVIEW_PDF_LIMIT = 50 * 1024 * 1024
PREVIEW_TEXT_LIMIT = 2 * 1024 * 1024
PREVIEW_HTML_LIMIT = 5 * 1024 * 1024
PREVIEW_OFFICE_LIMIT = 30 * 1024 * 1024
PREVIEW_TEXT = ('.txt', '.log', '.csv', '.tsv', '.md', '.markdown', '.json', '.xml', '.ini', '.cfg', '.conf', '.yaml', '.yml',
                '.eml', '.toml', '.properties', '.rst', '.tex', '.srt', '.vtt', '.ics', '.vcf', '.diff', '.patch', '.sql',
                '.py', '.pyw', '.js', '.mjs', '.ts', '.tsx', '.jsx', '.vue', '.java', '.kt', '.kts', '.gradle', '.groovy', '.scala',
                '.c', '.h', '.cc', '.cpp', '.cxx', '.hpp', '.cs', '.go', '.rs', '.rb', '.php', '.pl', '.lua', '.r', '.swift',
                '.m', '.dart', '.sh', '.bash', '.bat', '.cmd', '.ps1', '.psm1', '.css', '.scss', '.sass', '.less', '.proto',
                '.graphql', '.dockerfile', '.env', '.gitignore', '.editorconfig', '.reg', '.nfo', '.asc', '.pem', '.crt')
PREVIEW_HTML = ('.html', '.htm', '.xhtml')
PREVIEW_OFFICE = {'.docx': 'docx', '.docm': 'docx', '.dotx': 'docx', '.dotm': 'docx',
                  '.xlsx': 'xlsx', '.xlsm': 'xlsx', '.xltx': 'xlsx', '.xltm': 'xlsx',
                  '.pptx': 'pptx', '.pptm': 'pptx', '.ppsx': 'pptx', '.ppsm': 'pptx', '.potx': 'pptx'}
# 打开 never starts programs or scripts straight from a mail; they can still be saved.
BLOCKED_OPEN = ('.exe', '.com', '.scr', '.pif', '.bat', '.cmd', '.msi', '.msp', '.mst', '.cpl', '.msc', '.jar', '.lnk',
                '.url', '.website', '.appref-ms', '.application', '.gadget', '.hta', '.js', '.jse', '.vb', '.vbs', '.vbe',
                '.wsf', '.wsh', '.wsc', '.ws', '.ps1', '.ps1xml', '.ps2', '.psc1', '.psm1', '.reg', '.inf', '.scf', '.sct',
                '.shb', '.shs', '.chm', '.hlp', '.vsto', '.xll', '.dll', '.sys', '.drv', '.ocx', '.library-ms', '.settingcontent-ms')


def is_attached_mail(name, media_type=''):
    return str(media_type or '').lower() == 'message/rfc822' or str(name or '').lower().endswith('.eml')


def preview_kind(name, data):
    """'image/png' ... for an image, 'pdf', 'html', 'docx' / 'xlsx' / 'pptx', 'text' or None."""
    head, lower = bytes(data[:16]), str(name or '').lower()
    if head.startswith(b'\x89PNG\r\n\x1a\n'):
        return 'image/png'
    if head.startswith(b'\xff\xd8\xff'):
        return 'image/jpeg'
    if head.startswith((b'GIF87a', b'GIF89a')):
        return 'image/gif'
    if head[:4] == b'RIFF' and head[8:12] == b'WEBP':
        return 'image/webp'
    if head[:2] == b'BM' and len(data) > 26:
        return 'image/bmp'
    if head[:4] == b'\x00\x00\x01\x00' and lower.endswith(('.ico', '.cur')):
        return 'image/x-icon'
    if head[4:12] in (b'ftypavif', b'ftypavis'):
        return 'image/avif'
    if head[:4] in (b'II*\x00', b'MM\x00*'):
        return 'image/tiff'
    if head.startswith(b'%PDF-'):
        return 'pdf'
    if head.startswith(b'PK\x03\x04') and lower.endswith(tuple(PREVIEW_OFFICE)):
        return PREVIEW_OFFICE[lower[lower.rindex('.'):]]
    if b'\x00' in bytes(data[:8192]):
        return None
    if lower.endswith('.svg'):
        return 'image/svg+xml'  # Only ever shown after office.sanitize_svg.
    if lower.endswith(PREVIEW_HTML):
        return 'html'
    if lower.endswith(PREVIEW_TEXT):
        return 'text'
    return None


def _decode_text(raw, declared=None):
    """Text of unknown encoding: BOM, the declared charset, UTF-8, then GB18030."""
    if raw.startswith(b'\xff\xfe') or raw.startswith(b'\xfe\xff'):
        return raw.decode('utf-16', errors='replace')
    for encoding in ([declared] if declared else []) + ['utf-8-sig', 'gb18030']:
        try:
            return raw.decode(encoding)
        except (UnicodeDecodeError, LookupError):
            continue
    return raw.decode('utf-8', errors='replace')


def _with_images(source, images):
    """cid: pictures of a converted document as data: URIs."""
    def cid(match):
        found = images.get(match.group(2))
        return f'src={match.group(1)}data:{found[0]};base64,{base64.b64encode(found[1]).decode("ascii")}{match.group(1)}' if found else ''
    return re.sub(r'src=(["\'])cid:([^"\']+)\1', cid, source)


def safe_file_name(name):
    """A Windows-safe file name that keeps the extension (for the opened/ copy)."""
    name = re.sub(r'[<>:"/\\|?*\x00-\x1f]', '_', str(name or '')).replace(',', '，').strip().rstrip('. ')
    stem, dot, ext = name.rpartition('.')
    if not dot:
        stem, ext = name, ''
    if re.fullmatch(r'(?i)(con|prn|aux|nul|com\d|lpt\d)', stem.strip()):
        stem = '_' + stem
    ext = ext[:16]
    stem = (stem or '附件')[:max(1, 120 - len(ext))]
    return stem + ('.' + ext if ext else '')


def shell_open(path):
    """Open a file with its default program, started by the desktop shell rather than as a
    child of this process: explorer.exe hands the file to the running Explorer and exits.
    A program started straight from here inherits Hongyan's environment and restrictions
    (the same ones that break Hongyan's own Chromium sandbox) and its start-up handshake
    (Excel's DDE) used to hold up the window."""
    import os
    import subprocess
    if os.name != 'nt':
        subprocess.Popen(['xdg-open', str(path)], close_fds=True)
        return
    explorer = Path(os.environ.get('SystemRoot') or r'C:\Windows') / 'explorer.exe'
    try:
        subprocess.Popen([str(explorer), str(path)], close_fds=True)
    except OSError:
        os.startfile(str(path))  # noqa: S606 -- the user's own 打开; executables are refused before this.


def shell_reveal(path):
    """Show a folder, or a file selected in its folder, in Explorer; nothing is run.
    False when the path is not there."""
    import os
    import subprocess
    path = str(path or '').strip()[:500]
    try:
        path = Path(path).resolve() if path else None
        if not path or not path.exists():
            return False
    except (OSError, ValueError):
        return False
    if os.name != 'nt':
        subprocess.Popen(['xdg-open', str(path if path.is_dir() else path.parent)], close_fds=True)
        return True
    explorer = Path(os.environ.get('SystemRoot') or r'C:\Windows') / 'explorer.exe'
    subprocess.Popen([str(explorer), str(path)] if path.is_dir() else [str(explorer), '/select,' + str(path)], close_fds=True)
    return True
SENDER_RE = re.compile(r'(?:[^\s<>@,;*]+|\*)@[^\s<>@,;*]+\.[^\s<>@,;*]+')


def _short(value, limit=300):
    return value[:limit] if isinstance(value, str) else ''


def _schedule_iso(value):
    """Epoch milliseconds from the page -> UTC 'YYYY-MM-DDTHH:MM:SSZ'; None means send now."""
    if value in (None, '', 0):
        return None
    if type(value) not in (int, float):
        raise AppError('INVALID_SCHEDULE')
    try:
        moment = datetime.fromtimestamp(value / 1000, timezone.utc).replace(microsecond=0)
    except (OverflowError, OSError, ValueError):
        raise AppError('INVALID_SCHEDULE') from None
    return moment.strftime('%Y-%m-%dT%H:%M:%SZ')


def _schedule_ms(iso):
    return int(datetime.strptime(iso, '%Y-%m-%dT%H:%M:%SZ').replace(tzinfo=timezone.utc).timestamp() * 1000) if iso else None


SENT_GAP = timedelta(minutes=30)


RAW_LIMIT = 64 * 1024 * 1024  # The transport refuses a larger answer; such mail is read part by part.
INLINE_LIMIT = 5 * 1024 * 1024  # A larger picture the body shows stays a listed attachment.
DOC_KEEP, DOC_BUDGET = 60, 200 * 1024 * 1024  # Parsed mail kept in memory: reopening skips parsing and decrypting.
SIGNER_DAYS = 7  # A signer's company-directory check is reused this long.
PARTED = 'server-parts'  # raw_digest of a document read part by part: attachments are fetched when asked.


def _decode_body(data):
    """A body part from mbox:getMessageData, which drops the part's charset: UTF-8, else
    the charset the HTML names, else GB18030 (the usual one for Chinese mail)."""
    try:
        return data.decode('utf-8')
    except UnicodeDecodeError:
        pass
    named = re.search(rb'''charset=["']?([A-Za-z0-9_-]{2,20})''', data[:4096])
    try:
        return data.decode(named.group(1).decode('ascii') if named else 'gb18030', errors='replace')
    except LookupError:
        return data.decode('gb18030', errors='replace')


def _sent_date(header_date, received):
    """The sender's Date header as stored mail-time text, when it is SENT_GAP or more away
    from the server's received time (a mail held on the way); otherwise ''."""
    from email.utils import parsedate_to_datetime
    try:
        sent = parsedate_to_datetime(header_date).astimezone(mailtime.STORE_ZONE)
    except (TypeError, ValueError, IndexError):
        return ''
    got = mailtime.moment(received)
    return sent.strftime('%Y-%m-%d %H:%M:%S') if got and abs(got - sent) >= SENT_GAP else ''


def _image_uri(raw, limit=256 * 1024):
    """A head image as a data: URI, only for real PNG/JPEG/GIF bytes of sane size."""
    if not isinstance(raw, (bytes, bytearray)) or not raw or len(raw) > limit:
        return ''
    kind = 'png' if raw.startswith(b'\x89PNG\r\n') else 'jpeg' if raw.startswith(b'\xff\xd8\xff') else 'gif' if raw.startswith((b'GIF87a', b'GIF89a')) else ''
    return f'data:image/{kind};base64,' + base64.b64encode(bytes(raw)).decode('ascii') if kind else ''


def _check_signature(signature):
    """The signature's pictures and text within SIGNATURE_* (the text counted without them)."""
    try:
        template, images = extract_inline(signature)
    except AppError:
        raise AppError('INVALID_SIGNATURE') from None
    if (len(images) > SIGNATURE_IMAGES or sum(len(i.payload) for i in images) > SIGNATURE_IMAGE_BYTES
            or len(template) > SIGNATURE_TEXT):
        raise AppError('SIGNATURE_TOO_LARGE')


def _people(value):
    result = []
    for name, addr in getaddresses([value.replace(';', ',')] if isinstance(value, str) else [str(v) for v in value]):
        if addr or name:
            result.append({'name': name.strip('"\' ') or '', 'email': addr})
    return result


def _summary_dict(item):
    name, addr = parseaddr(item.sender)
    return {'id': item.remote_id, 'fid': item.folder_id, 'subject': item.subject, 'from': item.sender,
            'fromName': name or addr or item.sender, 'fromEmail': addr, 'to': item.recipients,
            'date': item.date_text, 'ts': date_ts(item.date_text), 'preview': item.preview,
            'size': item.size, 'flags': {k: bool(v) for k, v in dict(item.flags).items()},
            'scheduleAt': _schedule_ms(getattr(item, 'schedule_at', None)), 'tags': list(getattr(item, 'tags', ()) or ())}


SENT_PAGES = 5  # 关于我初版: pages of the sent folder looked at, 100 each, until three months back.
# 理解层: which mail is read, how far back and how much per round (design 4.2 / 4.4).
UNDERSTAND_SKIP = ('sent', 'drafts', 'trash', 'spam', 'virus')
UNDERSTAND_DAYS, UNDERSTAND_ROUND = 30, 10
# 在等别人 (M3): sent mail that asked something of its To recipients and got no reply.
FOLLOWUP_DAYS, FOLLOWUP_KEEP = 3, 500
ASKING = re.compile(r'[?？]|请|麻烦|能否|是否|可否|确认|please|could you|can you|kindly|let me know|advise', re.I)


def _fact_view(fact):
    """A memory fact for the page: its sources without message ids."""
    return {'id': fact['id'], 'project': fact['project'], 'type': fact['type'], 'text': fact['text'], 'date': fact.get('date') or '',
            'state': fact['state'], 'actor': fact.get('actor') or 'ai', 'was': fact.get('was', ''),
            'sources': [{'mid': s.get('mid', ''), 'subject': s.get('subject', ''), 'date': s.get('date', ''), 'from': s.get('from', ''),
                         'internal': bool(s.get('internal'))} for s in fact.get('sources') or ()]}


def _card_view(card):
    """What the page sees of a card (its facts go to 工作记忆 and are shown from there)."""
    return {'kind': card.get('kind'), 'sure': bool(card.get('sure')), 'gist': card.get('gist') or '', 'tag': card.get('tag') or '', 'ask': card.get('ask') or '',
            'due': card.get('due') or '', 'project': card.get('project') or '', 'done': bool(card.get('done')), 'answered': card.get('answered') or '',
            'actor': card.get('actor') or 'ai', 'rule': bool(card.get('rule')), 'model': card.get('model') or '', 'at': card.get('at') or '',
            'task': (card.get('task') or {}).get('id') or 0, 'why': (card.get('task') or {}).get('why') or ''}


CONTACT_SKIP = THREAD_SKIP  # Folders the 个人通讯录 scan does not read.
AUTOMATED_ADDRESS = re.compile(r'(no-?reply|do-?not-?reply|mailer-daemon|postmaster|bounces?|notifications?|newsletter|alerts?|system)\b[^@]*@', re.I)


def _cid_to_data(document, body_html):
    """cid: images the message carries, as data: URIs (reader, quotes, draft editing)."""
    def cid(match):
        found = document.cid_resources.get(match.group(2))
        if not found:
            return match.group(0)
        return f'src={match.group(1)}data:{found[0]};base64,{base64.b64encode(found[1]).decode("ascii")}{match.group(1)}'
    return re.sub(r'src=(["\'])cid:([^"\']+)\1', cid, body_html)


def _quote_html(document):
    header = lambda key: ', '.join(document.headers.get(key, ()))
    rows = ''.join(f'<div><b>{label}：</b>{html.escape(header(key))}</div>'
                   for label, key in (('发件人', 'from'), ('发送时间', 'date'), ('收件人', 'to'), ('抄送', 'cc'), ('主题', 'subject'))
                   if header(key))
    # Pictures in the original stay in the quote; sending carries them as inline parts.
    original = (_cid_to_data(document, document.html) if document.html else None) or '<div style="white-space:pre-wrap">' + html.escape(document.text) + '</div>'
    return ('<br><div class="hy-quote" style="border-top:1px solid #d0d5dd;padding-top:8px;margin-top:12px;color:#475467">'
            '<div style="font-size:12px;margin-bottom:8px">------------------ 原始邮件 ------------------' + rows + '</div>'
            '<blockquote style="margin:0 0 0 4px;padding-left:12px;border-left:3px solid #d0d5dd">' + original + '</blockquote></div>')


class MailBackend:
    def __init__(self, data_dir, adapter_factory=None, protector=None, crypto=None, services_factory=None):
        from coremail_desktop.storage.dpapi import DataProtector
        if adapter_factory is None:
            from coremail_desktop.protocol.coremail import CoremailAdapter as adapter_factory
        if services_factory is None:
            from coremail_desktop.storage.services import local_services as services_factory
        self.data_dir = Path(data_dir)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        self.protector = protector or DataProtector()
        self.crypto = crypto
        self.adapter = adapter_factory()
        self._services_factory = services_factory
        self.services = None
        self.cache = None
        self.account = None
        self.identities = []
        self.display_name = ''
        self._password = None  # Kept in memory only when the user chose to stay signed in.
        self._signed_in = False
        self._connect_lock = threading.Lock()  # One sign-in at a time, whichever thread needs the server first.
        self._session_gen = 0  # Counts sign-ins: a thread retrying after an expired session signs in only if no one else did.
        self._identity_fresh = False  # Identities and name re-read from the server this session.
        self._folders = []
        self._shared = {}  # Shared mailbox id -> {id, email, name, send, rw, folders, unread}
        self._contact_index = None
        self._contact_index_size = -1
        self._docs = {}  # Parsed mail, newest first, within DOC_KEEP / DOC_BUDGET.
        self._docs_lock = threading.RLock()
        self._docs_gen = 0  # Counts clears (sign-out, certificate lock/unlock): older parses are not kept.
        self._invites = {}  # Mail id -> its meeting invitation (or None), newest first.
        self._body_locks = [threading.Lock() for _ in range(16)]  # One download per mail, whichever thread asks first.
        self._io = ThreadPoolExecutor(max_workers=6, thread_name_prefix='hongyan-io')
        self.defer = None  # Set by the app: server work run later on the mail thread, so opening never waits for it.
        self._signer_directory = None  # 'sender|fingerprint' -> [matches the company directory, checked at]; kept in the cache.
        self._cert_cache = {}  # ((adapter_id, fn), email) -> (der_or_none, expires_at)
        self._cert_lock = threading.Lock()
        self._rules = {}  # Rule id -> the rule as the server last listed it.
        self._rule_undo = None  # Mail id -> (folder, read, flagged) before the last 对已有邮件执行.
        self.autostart = None  # Set by the app (not in demo mode): reads and writes the Windows Run key.
        self.open_file = shell_open  # 打开 for attachments; tests replace it.
        self.convert_image = None  # Set by the app: image bytes -> PNG bytes (Qt), for TIFF previews.
        self.pdf_text = None  # Set by the app: PDF bytes -> its text (QtPdf), for 附件速读.
        self._mcp_tools, self._mcp_use = None, {'calls': 0, 'last': ''}  # 本机只读 MCP 服务 (X1).
        # 撤销发送: drafts waiting out their undo delay, local id -> {revision, subject, until}.
        # Memory only on purpose: if the app ends during the delay nothing is sent and
        # the draft stays in 本机草稿 (abandon_held records which ones).
        self._held = {}
        self._held_lock = threading.Lock()
        self._imported = {}  # 'eml:<digest>' -> raw bytes of .eml files opened read-only.
        self.archive = None  # 本地存档: the catalog of the official client's archmails (archive/catalog.py).
        self._archive_scan = None  # {'done', 'total'} while a scan runs.
        self._archive_key = ''
        self.tasks = None  # 任务中心 (tasks/center.py), opened on first use.
        self._tasks_init_lock = threading.Lock()
        self._weekly_lock = threading.Lock()  # 周报: save edits and merge AI output on separate bridge threads.
        self.memory = None  # 理解层 (memory/store.py): cards and correction rules of this account.
        self._understand_failed = {}  # mid -> code: mail the 理解层 could not read this session (not retried).
        self.ai_client = None  # Demo and tests: a stand-in chat client used instead of the configured one.
        self.sentence_get = None  # 每日一句: the same for its feed.
        self._sentence_tried = 0
        self.net_probe = None  # 网络检测: demo and tests pass a stand-in for the network primitives.
        self._ai_lock = threading.RLock()  # ai.bin read-modify-write, and the cached client.
        self._ai_rec_cache = None  # (mtime_ns, size, record)
        self._ai_cached = None     # ((base_url, model, key), ChatClient)
        self._chat_temp_cache = {} # client_type -> bool
        self._style_cache = {}     # external -> (latest_sent_id, len_sent_cached, samples)
        self._understand_write = threading.Lock()  # 理解层: one mail's memory writes at a time.
        self._ask_cancel = threading.Event()  # 问邮箱: set by the page's 取消, checked between steps.
        self._chats = {}  # 问邮箱 conversations, in memory only: id -> {'tools', 'turns', 'shown'}.
        self._plans = {}  # 助理 plans waiting for 执行, in memory only: id -> {'kind', 'actions', 'chat', ...}.
        self._ai_cancel = threading.Event()  # Streamed AI text: set by the page's 停止.
        self.usage = UsageTracker(self.data_dir / 'usage.json')

    # Feature usage & soft-hide (H3) ---------------------------------------
    def feature_hidden(self, feature_id):
        return self.usage.is_hidden(feature_id)

    def usage_report(self):
        return self.usage.report(ai_stats=self.ai_feedback_stats())

    def usage_track(self, feature_id):
        return self.usage.record(feature_id)

    def set_feature_hidden(self, feature_id, hidden):
        self.usage.set_hidden(feature_id, bool(hidden))
        return self.usage_report()

    def usage_export(self):
        return self.usage.export_markdown(ai_stats=self.ai_feedback_stats())

    # Accounts --------------------------------------------------------------
    def _accounts_path(self):
        return self.data_dir / 'account.bin'

    def saved_login(self):
        try:
            value = json.loads(self.protector.unprotect(self._accounts_path().read_bytes()).decode('utf-8'))
        except Exception:
            return {'server': 'https://newmail.inspur.com/coremail/', 'username': '', 'remember': False}
        return {'server': value.get('server', ''), 'username': value.get('username', ''),
                'remember': bool(value.get('password'))}

    def _save_login(self, server, username, password, remember):
        value = {'server': server, 'username': username, 'password': password if remember else ''}
        path = self._accounts_path()
        path.write_bytes(self.protector.protect(json.dumps(value).encode('utf-8')))

    def login(self, server, username, password, remember=False):
        server = (server or '').strip() or 'https://newmail.inspur.com/coremail/'
        username = (username or '').strip()
        if not username or not password:
            raise AppError('AUTH_REJECTED')
        with self._connect_lock:
            self.adapter.login(AccountConfig('primary', server, username), password)
            self._session_gen += 1
        self._signed_in = True
        self._password = (server, username, password) if remember else None
        self._save_login(server, username, password, remember)
        self._open_account(server, username)
        return self.profile()

    def auto_login(self):
        try:
            value = json.loads(self.protector.unprotect(self._accounts_path().read_bytes()).decode('utf-8'))
        except Exception:
            raise AppError('NOT_AUTHENTICATED') from None
        if not value.get('password'):
            raise AppError('NOT_AUTHENTICATED')
        # Fast start: the encrypted cache opens now and signing in waits for the first call
        # that needs the server (_online), so the window shows the last known mailbox at once
        # instead of after several round trips. Offline the cache simply stays on screen.
        self._password = (value['server'], value['username'], value['password'])
        self._signed_in = False
        self._open_account(value['server'], value['username'], online=False)
        return self.profile()

    def logout(self, forget=False):
        self._mcp_tools = None  # Its mail refs belong to this account.
        self.adapter.close()
        self._password = None
        self._signed_in = False
        if forget:
            saved = self.saved_login()
            self._save_login(saved['server'], saved['username'], '', False)
        if self.cache:
            self.abandon_held()
            self.cache.close()
        if self.archive:
            self.archive.close()
        if self.memory:
            self.memory.close()
        self.cache = self.account = self.archive = self.memory = None
        self._shared = {}
        self._chats.clear()
        self._plans.clear()
        if hasattr(self.adapter, '_cached_raw'):
            self.adapter._cached_raw = None
        with self._cert_lock:
            self._cert_cache.clear()
        self._clear_docs()
        self._style_cache.clear()
        with self._ai_lock:
            if self._ai_cached is not None:
                try:
                    self._ai_cached[1].close()
                except Exception:
                    pass
                self._ai_cached = None
        return True

    def _open_account(self, server, username, online=True):
        account_key = hashlib.sha256((server + '\n' + username.casefold()).encode('utf-8')).hexdigest()[:24]
        if self.cache is None or self.account != username:
            if self.cache:
                self.cache.close()
            self.cache = MailCache(self.data_dir / 'cache' / (account_key + '.db'), self.protector)
            if self.archive:
                self.archive.close()
            self.archive = None
            self._archive_key = account_key
            if self.memory:
                self.memory.close()
            from coremail_desktop.memory.store import MemoryStore
            self._memory_error = ''
            try:
                self.memory = MemoryStore(self.data_dir / 'cache' / (account_key + '.memory.db'), self.protector)
            except AppError as error:
                self.memory = None  # The 理解层 is optional; mail works without it.
                self._memory_error = error.code
            self._understand_failed = {}
        self.account = username
        if hasattr(self.adapter, '_cached_raw'):
            self.adapter._cached_raw = self.cache.get_body
        self.services = self._services_factory(self.adapter, self.data_dir, prepare_encrypted=self._prepare_encrypted)
        self._auto_unlock_certificate()
        identity = self.cache.get('identity', {})
        self.identities, self.display_name = identity.get('identities') or [username], identity.get('name', '')
        self._shared = {b['id']: b for b in self.cache.get('shared') or []}
        if online:
            self._refresh_identity()
        elif username not in self.identities and '@' in username:
            self.identities.insert(0, username)

    def _refresh_identity(self):
        """Sending identities and display name from the server (kept in the cache for the next start)."""
        username = self.account
        f_id = self._io.submit(self.adapter.get_account_identities)
        f_name = self._io.submit(self.adapter.display_name) if hasattr(self.adapter, 'display_name') else None
        try:
            self.identities = sorted(f_id.result()) or [username]
        except AppError:
            pass
        if f_name is not None:
            try:
                self.display_name = f_name.result()
            except AppError:
                pass
        self._identity_fresh = True
        self.cache.set('identity', {'identities': self.identities, 'name': self.display_name})
        if username not in self.identities and '@' in username:
            self.identities.insert(0, username)

    def internal_domains(self):
        """Colleagues are addresses in the account's own mail domains."""
        return sorted({i.rpartition('@')[2].casefold() for i in [self.account or '', *self.identities] if '@' in i})

    def network_check(self):
        """网络检测 when the server cannot be reached: which link fails (protocol/netcheck.py)."""
        from coremail_desktop.protocol import netcheck
        return netcheck.check(self.saved_login()['server'] or 'https://newmail.inspur.com/coremail/', self.net_probe)

    def profile(self):
        return {'account': self.account, 'name': self.display_name, 'identities': self.identities,
                'prefs': self.prefs(), 'internalDomains': self.internal_domains(),
                'certificate': self.certificate_status()}

    def _online(self, operation, *args, **kwargs):
        """Run an adapter call; on an expired session sign in again once if allowed."""
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        if not self._signed_in and self._password:
            self._connect()
        session = self._session_gen
        try:
            return operation(*args, **kwargs)
        except AppError as error:
            if error.code not in REAUTH_CODES or not self._password:
                raise
        # Several threads may find the session expired at once: one signs in again, the
        # others wait and retry on its session (a second login would close the first).
        with self._connect_lock:
            if self._session_gen == session and self._password:
                server, username, password = self._password
                try:
                    self.adapter.login(AccountConfig('primary', server, username), password)
                except AppError as error:
                    if error.code in ('AUTH_REJECTED', 'AUTH_CHALLENGE'):
                        self._password = None  # As in _connect: a rejected password is not tried again and again.
                    raise
                self._session_gen += 1
        return operation(*args, **kwargs)

    def _connect(self):
        """Sign in with the kept password (fast start, offline start). Several threads may
        need the server at once: the first signs in, the others wait for it."""
        with self._connect_lock:
            if self._signed_in or not self._password:
                return
            server, username, password = self._password
            try:
                self.adapter.login(AccountConfig('primary', server, username), password)
            except AppError as error:
                if error.code in ('AUTH_REJECTED', 'AUTH_CHALLENGE'):
                    self._password = None  # A rejected saved password is not tried again and again.
                raise
            self._signed_in = True
            self._session_gen += 1

    # Preferences -----------------------------------------------------------
    def prefs(self):
        stored = self.cache.get('prefs', {}) if self.cache else {}
        prefs = {**DEFAULT_PREFS, **{k: v for k, v in stored.items() if k in DEFAULT_PREFS}}
        if self.autostart is not None:
            prefs['autostart'] = self.autostart.is_enabled()  # The registry is the source of truth.
        return prefs

    def set_prefs(self, values):
        prefs = self.prefs()
        for key, value in dict(values).items():
            if key in DEFAULT_PREFS and type(value) is type(DEFAULT_PREFS[key]):
                prefs[key] = value
        prefs['pollSeconds'] = max(30, min(int(prefs['pollSeconds']), 3600))
        _check_signature(prefs['signature'])
        if prefs['closeAction'] not in CLOSE_ACTIONS:
            prefs['closeAction'] = ''
        if prefs['understand'] not in ('', 'on', 'off'):
            prefs['understand'] = ''
        if prefs['toolbar'] not in ('lean', 'full'):
            prefs['toolbar'] = 'lean'
        if not re.fullmatch(r'#[0-9a-fA-F]{6}', prefs['colorAccent']):
            prefs['colorAccent'] = ''
        prefs['colorAccent'] = prefs['colorAccent'].lower()
        if prefs['undoSeconds'] not in UNDO_CHOICES:
            prefs['undoSeconds'] = DEFAULT_PREFS['undoSeconds']
        for key, (low, high) in WIDTH_LIMITS.items():
            prefs[key] = max(low, min(int(prefs[key]), high))
        prefs['tables'] = {k: v for k, v in prefs['tables'].items() if k in TABLE_PREFS and v in TABLE_PREFS[k] and type(v) is type(TABLE_PREFS[k][0])}
        hidden = [v for v in prefs['hiddenFolders'] if isinstance(v, str) and 0 < len(v) <= 200]
        prefs['hiddenFolders'] = list(dict.fromkeys(hidden))[:300]
        prefs['autoSave'] = dict(list({k: v for k, v in prefs['autoSave'].items() if isinstance(k, str) and 0 < len(k) <= 200
                                       and isinstance(v, str) and 0 < len(v) <= 240 and Path(v).is_absolute()}.items())[:20])
        if self.autostart is not None and type(values.get('autostart')) is bool:
            prefs['autostart'] = self.autostart.set_enabled(values['autostart'])
        self.cache.set('prefs', prefs)
        return prefs

    # Folders and lists -----------------------------------------------------
    def _folder_dict(self, folder, box=None):
        counts = dict(folder.counts)
        role = folder.role or SYSTEM_ROLES.get(folder.remote_id)
        parent = getattr(folder, 'parent', None)
        result = {'id': folder.remote_id, 'name': folder.name, 'role': role, 'parent': parent,
                  'system': bool(getattr(folder, 'system', False) or role), 'depth': 0,
                  'total': counts.get('messageCount'), 'unread': counts.get('unreadMessageCount', 0)}
        if box:
            result.update(id=folder.remote_id + '@' + box, mailbox=box, parent=parent and parent + '@' + box)
        return result

    @staticmethod
    def _ordered(folders):
        """Server folders in their usual order, user folders as a tree: each sub-folder
        right after its parent, with its depth."""
        key = lambda f: (FOLDER_ORDER.get(f['role'], 5), f['role'] is None, f['name'])
        ids = {f['id'] for f in folders}
        children = {}
        for f in folders:
            children.setdefault(f['parent'] if f['parent'] in ids and f['parent'] != f['id'] else None, []).append(f)
        result, seen = [], set()

        def walk(parent, depth):
            for f in sorted(children.get(parent, []), key=key):
                if f['id'] not in seen:
                    seen.add(f['id'])
                    result.append({**f, 'depth': depth})
                    walk(f['id'], depth + 1)
        walk(None, 0)
        return result + [{**f, 'depth': 0} for f in folders if f['id'] not in seen]  # A parent loop never hides a folder.

    # Shared mailboxes --------------------------------------------------------
    # A shared mailbox's folders and messages carry ids qualified as 'fid@box' and
    # 'mid@box' (webmail's own folder notation), so its mail is cached under its own
    # keys and never mixes with the user's; the server gets the bare id plus mboxa.
    def _locate(self, value):
        value = str(value)
        for box in self._shared:
            if value.endswith('@' + box) and len(value) > len(box) + 1:
                return value[:-len(box) - 1], box
        return value, None

    def _box_args(self, box):
        return {'mboxa': '@' + box} if box else {}

    def _qualify(self, row, box):
        if box:
            row.update(id=row['id'] + '@' + box, fid=row['fid'] + '@' + box, mailbox=box)
        return row

    def _box_view(self, box):
        info = self._shared.get(box) if box else None
        return {k: info[k] for k in ('id', 'email', 'name', 'send', 'rw')} if info else None

    def shared_mailboxes(self, refresh=True):
        """The shared / department mailboxes this account may open, each with its folders."""
        if self.feature_hidden('mail.shared') or not hasattr(self.adapter, 'list_shared_mailboxes'):
            return []
        if refresh or not self._shared:
            try:
                boxes = self._online(self.adapter.list_shared_mailboxes)
            except AppError as error:
                if self._shared and error.code in ('NETWORK_ERROR', 'TLS_ERROR'):
                    return list(self._shared.values())
                raise
            result = {}
            for box in boxes:
                try:
                    folders = self._online(self.adapter.list_folders, mboxa='@' + box['id'])
                except AppError as error:
                    if error.code in REAUTH_CODES:
                        raise
                    old = self._shared.get(box['id'], {})  # Keep the last known folders for this one.
                    folders = None
                entry = {**box, 'folders': self._ordered([self._folder_dict(f, box['id']) for f in folders])
                         if folders is not None else old.get('folders', [])}
                result[box['id']] = entry
            self._shared = result
            self._shared_counts()
            # Mail of a mailbox no longer shared with the user leaves the cache.
            self.cache.drop_mailboxes(set(result))
        return list(self._shared.values())

    def _shared_counts(self):
        for box in self._shared.values():
            box['unread'] = sum(f['unread'] or 0 for f in box['folders'] if f['role'] not in ('sent', 'trash', 'drafts', 'spam', 'virus'))
        self.cache.set('shared', list(self._shared.values()))

    def _all_folders(self):
        return self._folders + [f for b in self._shared.values() for f in b['folders']]

    def folders(self, refresh=True):
        if refresh or not self._folders:
            try:
                folders = self._online(self.adapter.list_folders)
            except AppError as error:
                cached = self.cache.get('folders') if self.cache else None
                if cached and error.code in ('NETWORK_ERROR', 'TLS_ERROR'):
                    return cached
                raise
            self._folders = self._ordered([self._folder_dict(f) for f in folders])
            self.cache.set('folders', self._folders)
        return self._folders

    def cached_view(self, folder_id, unread_only=False, limit=50):
        """Instant first paint from the encrypted cache, before any network call."""
        rows, total = self.cache.summaries(str(folder_id), 0, limit, unread_only)
        return {'folders': self.cache.get('folders') or [], 'rows': rows, 'cachedTotal': total}

    def messages(self, folder_id, offset=0, limit=50, unread_only=False):
        folder_id = str(folder_id)
        fid, box = self._locate(folder_id)
        summaries = self._online(self.adapter.list_messages, fid, offset, limit, **self._box_args(box))
        rows = [self._qualify(_summary_dict(item), box) for item in summaries]
        self.cache.put_summaries(folder_id, rows, window_complete=(offset == 0))
        total = getattr(summaries, 'total', None)  # From the same response (K1); a plain list says nothing.
        if unread_only:
            rows = [r for r in rows if not r['flags'].get('read')]
        return {'rows': rows, 'total': total, 'offset': offset, 'more': len(summaries) == limit}

    # Reading ---------------------------------------------------------------
    def _parse(self, raw, mid):
        from coremail_desktop.crypto.formats import detect_envelope_format
        from coremail_desktop.crypto.models import CryptoError
        from coremail_desktop.crypto.signature import unwrap_signed
        outer = parse_headers(raw)
        sender = parseaddr(str(outer.get('from', '')))[1]

        def inner(content, **changes):
            document = parse_mime(raw=content, message_id=mid, rich=True)
            headers = dict(document.headers)
            for name in ('from', 'to', 'cc', 'subject', 'reply-to', 'message-id', 'references', 'date'):
                if outer.get_all(name):
                    headers[name] = tuple(str(v) for v in outer.get_all(name))
            return replace(document, headers=headers, **changes)
        try:
            signed = unwrap_signed(raw, sender)
        except CryptoError:
            signed = None
        if signed is not None and signed[0]:
            return inner(signed[0], signature=signed[1])
        if detect_envelope_format(raw):
            if self.crypto is None or self.crypto.certificate_info is None:
                document = parse_mime(raw=raw, message_id=mid, rich=True)
                return replace(document, encryption_state='locked')
            result = self.crypto.decrypt(raw, sender)
            return inner(result.mime_bytes, encryption_state='decrypted', signature=result.signature)
        return parse_mime(raw=raw, message_id=mid, rich=True)

    def _signature_view(self, document):
        """The reader's signature badge. A signer certificate identical to the
        sender's company directory certificate is reported as extra assurance."""
        report = document.signature
        if report is None:
            return None
        view = report.to_dict()
        sender = parseaddr(', '.join(document.headers.get('from', ())))[1].casefold()
        key = f'{sender}|{report.fingerprint}'
        if report.status == 'valid' and report.email_match and hasattr(self.adapter, 'public_certificates'):
            if self._signer_directory is None:
                self._signer_directory = dict(self.cache.get('signerDirectory') or {})
            known = self._signer_directory.get(key)
            if not known or time.time() - known[1] > SIGNER_DAYS * 86400:
                try:
                    found = self._public_certificates([sender])
                    known = [found.get(sender) == report.certificate_der, time.time()]
                    kept = sorted(self._signer_directory.items(), key=lambda item: item[1][1])[-499:]
                    self._signer_directory = {**dict(kept), key: known}
                    self.cache.set('signerDirectory', self._signer_directory)
                except AppError:
                    pass  # Offline: the badge uses the last check, or leaves the directory out.
            view['directory'] = known[0] if known else None
        return view

    def _raw(self, mid):
        """The message exactly as the server stores it (still encrypted if it was)."""
        if mid in self._imported:
            return self._imported[mid]
        if mid.startswith('arc:'):
            return self._archive_raw(mid)
        return self._download(mid, self._online)

    def _download(self, mid, online):
        """The cached source, or one download into the cache. Opening and 预取 may want the
        same new mail at once: the second waits for the first instead of downloading again."""
        with self._body_locks[hash(mid) % len(self._body_locks)]:
            raw = self.cache.get_body(mid)
            if raw is None:
                remote, box = self._locate(mid)
                raw = online(self.adapter.fetch_mime, remote, **self._box_args(box))
                self.cache.put_body(mid, raw)
            return raw

    def _clear_docs(self):
        with self._docs_lock:
            self._docs.clear(); self._invites.clear()
            self._docs_gen += 1

    def _keep_doc(self, mid, document, gen=None):
        """Newest first; the oldest go once over DOC_KEEP mail or DOC_BUDGET bytes. gen: the
        _docs_gen the parse started under; after a clear the document is not kept."""
        size = lambda d: len(d.html or '') + len(d.text or '') + sum(len(v) for v in d.attachment_payloads.values())
        with self._docs_lock:
            if gen is not None and gen != self._docs_gen:
                return
            kept, total = {mid: document}, size(document)
            for other, doc in list(self._docs.items()):
                if other == mid:
                    continue
                total += size(doc)
                if len(kept) >= DOC_KEEP or total > DOC_BUDGET:
                    break
                kept[other] = doc
            self._docs = kept

    def _warm_doc(self, mid, document, gen):
        """A mail parsed ahead of time goes in as the oldest, and only while there is room:
        it never pushes out mail the user opened. -> False when full or cleared since gen."""
        size = lambda d: len(d.html or '') + len(d.text or '') + sum(len(v) for v in d.attachment_payloads.values())
        with self._docs_lock:
            if gen != self._docs_gen:
                return False
            if mid in self._docs:
                return True
            if len(self._docs) >= DOC_KEEP or sum(map(size, self._docs.values())) + size(document) > DOC_BUDGET:
                return False
            self._docs[mid] = document
            return True

    def _document(self, mid):
        with self._docs_lock:
            document = self._docs.get(mid)
            if document is not None:
                self._keep_doc(mid, document)
                return document
            gen = self._docs_gen
        large = not self._local_only(mid) and ((self.cache.summary(mid) or {}).get('size') or 0) > RAW_LIMIT
        if large and not self.cache.has_body(mid):
            document = self._parted_document(mid)
        else:
            try:
                document = self._parse(self._raw(mid), mid)
            except AppError as error:
                if error.code != 'RESPONSE_TOO_LARGE' or self._local_only(mid):
                    raise
                document = self._parted_document(mid)
        if document.encryption_state != 'locked':
            self._keep_doc(mid, document, gen)
        return document

    def _parted_document(self, mid):
        """A mail whose source is over the download limit (large attachments), read part by
        part as webmail does: the body and the pictures it shows now, each attachment only
        when opened or saved. Encrypted mail can only be read whole, so it stays refused."""
        from coremail_desktop.mime.parser import IMAGE_TYPES
        from coremail_desktop.mime.sanitizer import html_to_text, normalize_cid, sanitize_rich_html
        from coremail_desktop.models import AttachmentInfo, MessageDocument
        remote, box = self._locate(mid)
        args = self._box_args(box)
        var = self._online(self.adapter.read_structure, remote, **args)
        fetch = lambda part: self._online(self.adapter.fetch_part, remote, str(part), **args)
        html_info, text_info = var.get('html'), var.get('text')
        f_html = self._io.submit(fetch, html_info['id']) if isinstance(html_info, dict) and html_info.get('id') is not None else None
        f_text = self._io.submit(fetch, text_info['id']) if isinstance(text_info, dict) and text_info.get('id') is not None else None
        source = _decode_body(f_html.result()) if f_html is not None else ''
        text = _decode_body(f_text.result()) if f_text is not None else ''
        if not source and not text:
            raise AppError('RESPONSE_TOO_LARGE')
        shown = {normalize_cid(ref) for ref in re.findall(r'''cid:([^"'\s>)]+)''', source)}
        resources, attachments = {}, []
        inline_items = []
        for item in var.get('attachments') or []:
            if not isinstance(item, dict) or item.get('id') is None:
                continue
            kind = str(item.get('contentType') or 'application/octet-stream').lower()
            size = item.get('estimateSize') if type(item.get('estimateSize')) is int else None
            cid = normalize_cid(str(item.get('contentId') or ''))
            if cid and cid in shown and kind in IMAGE_TYPES and (size or 0) <= INLINE_LIMIT:
                inline_items.append((cid, kind, size, item))
            else:
                attachments.append(AttachmentInfo(str(item['id']), str(item.get('filename') or '未命名附件'), kind, size))
        if len(inline_items) == 1:
            cid, kind, size, item = inline_items[0]
            try:
                resources[cid] = (kind, fetch(item['id']))
            except AppError:
                attachments.append(AttachmentInfo(str(item['id']), str(item.get('filename') or '未命名附件'), kind, size))
        elif inline_items:
            futures = [(cid, kind, size, item, self._io.submit(fetch, item['id'])) for cid, kind, size, item in inline_items]
            for cid, kind, size, item, fut in futures:
                try:
                    resources[cid] = (kind, fut.result())
                except AppError:
                    attachments.append(AttachmentInfo(str(item['id']), str(item.get('filename') or '未命名附件'), kind, size))
        names = lambda key: tuple(str(v) for v in (var.get(key) or []) if v)
        headers = {key: names(key) for key in ('from', 'to', 'cc') if names(key)}
        if var.get('subject'):
            headers['subject'] = (str(var['subject']),)
        html_body = sanitize_rich_html(source, resources) if source else None
        return MessageDocument(mid, PARTED, text or html_to_text(html_body or ''), html_body, attachments, headers, resources)

    def open_message(self, mid, mark_read=None):
        document = self._document(mid)
        header = lambda key: ', '.join(document.headers.get(key, ()))
        body_html = document.html
        remote = False
        if body_html:
            body_html = _cid_to_data(document, body_html)
            remote = bool(re.search(r'<img[^>]+src=["\']https?://', body_html, re.I))
        summary = self.cache.summary(mid) or self._archive_summary(mid) or {}
        result = {'id': mid, 'fid': summary.get('fid'), 'subject': header('subject') or summary.get('subject', ''),
                  'from': _people(header('from')), 'to': _people(header('to')), 'cc': _people(header('cc')),
                  'replyTo': _people(header('reply-to')), 'date': summary.get('date') or header('date'),
                  'sentDate': _sent_date(header('date'), summary['date']) if summary.get('date') else '',
                  'html': body_html, 'text': document.text, 'hasRemoteImages': remote,
                  'encryption': document.encryption_state, 'signature': self._signature_view(document),
                  'aiAllowed': document.encryption_state != 'none' and self._ai_access(mid, document.encryption_state) == 'ok',  # Encrypted, allowed without asking.
                  'flags': summary.get('flags', {}),
                  'scheduled': self._schedule_pending(summary), 'scheduleAt': summary.get('scheduleAt'),
                  'attachments': [{'part': a.part_id, 'name': a.name, 'type': a.media_type, 'size': a.size}
                                  for a in document.attachments],
                  'mailbox': self._box_view(self._locate(mid)[1]), 'tags': list(summary.get('tags') or [])}
        if self._local_only(mid):
            result['imported'] = True  # A local .eml file or archived mail: read-only, not on the server.
            result['archived'] = mid.startswith('arc:')
        elif self._is_server_draft(summary):
            result['serverDraft'] = True
        invitation = self._invitation(mid, document)
        if invitation:
            result['invitation'] = {**invitation, 'answer': (self.cache.get('inviteAnswers') or {}).get(mid),
                                    'canAnswer': not result['mailbox'] and hasattr(self.adapter, 'respond_invitation')}
        folder = self.prefs()['autoSave'].get(result['fid'] or '')
        if folder and not result['mailbox'] and not self._local_only(mid):
            result['autoSaved'] = self._auto_save(mid, Path(folder))
        if mark_read is None:
            mark_read = self.prefs()['markReadOnOpen']
        if result['mailbox'] and not result['mailbox']['rw']:
            mark_read = False  # Read-only access: opening must not change colleagues' state.
        if mark_read and summary and not summary.get('flags', {}).get('read') and self.defer is not None:
            # The mail shows at once; the server hears of it next on the mail thread. If that
            # fails, the next sync brings the row back unread.
            self.defer(functools.partial(self._mark_read_later, mid))
            result['flags'] = {**result['flags'], 'read': True}
            result['markedRead'] = True
        elif mark_read and summary and not summary.get('flags', {}).get('read'):
            try:
                self.set_flags(mid, read=True)
                result['flags'] = {**result['flags'], 'read': True}
                result['markedRead'] = True
            except AppError:
                pass
        return result

    def _mark_read_later(self, mid):
        if self.cache is None or (self.cache.summary(mid) or {}).get('flags', {}).get('read'):
            return  # Signed out meanwhile, or already read (marked again, or by another window).
        try:
            self.set_flags(mid, read=True)
        except Exception:
            pass

    def prefetch(self, ids, limit=12):
        """Download bodies ahead of time so opening is instant. Runs on a background
        thread beside user actions, so it never signs in and swallows every failure.
        limit counts downloads; mail already cached costs one lookup and is skipped."""
        if self.cache is None or not self._signed_in or limit <= 0:
            return 0
        unique = list(dict.fromkeys(ids))
        missing = []
        for mid in unique:
            if len(missing) >= limit:
                break
            if not self.cache.has_body(mid):
                missing.append(mid)
        if not missing:
            return 0
        op = lambda operation, *args, **kwargs: operation(*args, **kwargs)
        fetched = 0
        if len(missing) == 1:
            try:
                self._download(missing[0], op)
                fetched = 1
            except Exception:
                pass
        else:
            def _one(mid):
                if self.cache is None or not self._signed_in:
                    return False
                self._download(mid, op)
                return True
            with ThreadPoolExecutor(max_workers=min(4, len(missing)), thread_name_prefix='hongyan-pre') as pool:
                futures = [pool.submit(_one, mid) for mid in missing]
                for fut in futures:
                    try:
                        if fut.result():
                            fetched += 1
                    except Exception:
                        continue
        # Warm parsed documents for the newest few mails so clicking them opens instantly.
        with self._docs_lock:
            gen = self._docs_gen  # Sign-out or a certificate change after this: nothing is kept.
        for mid in unique[:6]:
            cache = self.cache
            if cache is None or not self._signed_in:
                break
            try:
                with self._docs_lock:
                    already = mid in self._docs
                if already or self._local_only(mid):
                    continue
                if ((cache.summary(mid) or {}).get('size') or 0) > 5 * 1024 * 1024:
                    continue
                raw = cache.get_body(mid)
                if not raw or len(raw) > 5 * 1024 * 1024:
                    continue
                doc = self._parse(raw, mid)
            except Exception:
                continue  # Background work: a closed cache or a bad mail is skipped.
            if doc.encryption_state != 'locked' and not self._warm_doc(mid, doc, gen):
                break
        return fetched

    def attachment(self, mid, part):
        document = self._document(mid)
        if part == 'invite.ics':  # The invitation's calendar part, saved as an .ics file.
            from coremail_desktop.mime.icalendar import calendar_part
            found = calendar_part(self.cache.get_body(mid) or b'') if document.encryption_state == 'none' else None
            if not found:
                raise AppError('MESSAGE_UNAVAILABLE')
            return (found[1] or 'invite.ics'), 'text/calendar', found[0]
        data = document.attachment_payloads.get(part)
        info = next((a for a in document.attachments if a.part_id == part), None)
        if data is None and info is not None and document.raw_digest == PARTED:
            remote, box = self._locate(mid)
            data = self._online(self.adapter.fetch_part, remote, part, **self._box_args(box))
        if data is None or info is None:
            raise AppError('MESSAGE_UNAVAILABLE')
        return info.name, info.media_type, data

    def open_attached_mail(self, mid, part):
        """A mail attached to a message (message/rfc822 or a .eml file) opened read-only
        like a local .eml: returns its 'eml:' id for the reader."""
        name, kind, data = self.attachment(mid, part)
        if not is_attached_mail(name, kind):
            raise AppError('PREVIEW_UNAVAILABLE')
        return self.import_eml(data)

    def open_attachment(self, mid, part):
        """打开: a copy in opened/ handed to the default program. Runs on a worker thread,
        so the window never waits for the program to start."""
        name, _kind, data = self.attachment(mid, part)
        if str(name).lower().rstrip('. ').endswith(BLOCKED_OPEN):
            raise AppError('ATTACHMENT_BLOCKED')
        # The data folder is known to be writable; some machines forbid TEMP for scripts.
        folder = self.data_dir / 'opened' / uuid.uuid4().hex[:12]
        folder.mkdir(parents=True, exist_ok=True)
        target = folder / safe_file_name(name)
        target.write_bytes(data)
        self.open_file(target)
        return True

    def attachment_preview(self, mid, part):
        """An attachment for the in-app viewer: an image as a data: URI, plain text,
        sanitised HTML (HTML files, Word, PowerPoint), the sheets of a workbook as tables,
        or for a PDF only its name (the shell renders its pages to images)."""
        from coremail_desktop.mime import office
        from coremail_desktop.mime.sanitizer import sanitize_rich_html
        name, _kind, data = self.attachment(mid, part)
        kind = preview_kind(name, data)
        result = {'name': name, 'size': len(data)}
        try:
            if kind == 'pdf' and len(data) <= PREVIEW_PDF_LIMIT:
                return {**result, 'kind': 'pdf'}
            if kind and kind.startswith('image/') and len(data) <= PREVIEW_IMAGE_LIMIT:
                if kind == 'image/svg+xml':
                    data = office.sanitize_svg(data)
                elif kind == 'image/tiff':
                    if self.convert_image is None:
                        raise AppError('PREVIEW_UNAVAILABLE')
                    data, kind = self.convert_image(data), 'image/png'
                    if not data:
                        raise AppError('PREVIEW_UNAVAILABLE')
                return {**result, 'kind': 'image', 'data': f'data:{kind};base64,' + base64.b64encode(data).decode('ascii')}
            if kind == 'text':
                return {**result, 'kind': 'text', 'text': _decode_text(bytes(data[:PREVIEW_TEXT_LIMIT])),
                        'truncated': len(data) > PREVIEW_TEXT_LIMIT}
            if kind == 'html' and len(data) <= PREVIEW_HTML_LIMIT:
                raw = bytes(data)
                declared = re.search(rb'<meta[^>]+charset=["\']?([\w-]+)', raw[:4096], re.I)
                body = sanitize_rich_html(_decode_text(raw, declared and declared.group(1).decode('ascii')), {}, data_images=True)
                return {**result, 'kind': 'html', 'doc': 'html', 'html': body,
                        'hasRemoteImages': bool(re.search(r'<img[^>]+src=["\']https?://', body, re.I))}
            if kind in ('docx', 'pptx') and len(data) <= PREVIEW_OFFICE_LIMIT:
                source, images, truncated = (office.docx_html if kind == 'docx' else office.pptx_html)(data)
                body = _with_images(sanitize_rich_html(source, images), images)
                return {**result, 'kind': 'html', 'doc': kind, 'html': body, 'truncated': truncated}
            if kind == 'xlsx' and len(data) <= PREVIEW_OFFICE_LIMIT:
                return {**result, 'kind': 'sheet', 'sheets': office.xlsx_sheets(data)}
        except office.OfficeError:
            pass  # Damaged, password-protected or over a limit: 用系统中的程序打开.
        raise AppError('PREVIEW_UNAVAILABLE')

    def _certificate_path(self):
        return self.data_dir / 'certificate.bin'

    def unlock_certificate(self, path, password, remember=False):
        if self.crypto is None:
            raise AppError('OPERATION_NOT_ALLOWED')
        self.crypto.unlock(path, password)
        self._clear_docs()
        if remember:
            record = json.dumps({'path': str(path), 'password': password}).encode('utf-8')
            self._certificate_path().write_bytes(self.protector.protect(record))
        else:
            self._certificate_path().unlink(missing_ok=True)
        return self.certificate_status()

    def _auto_unlock_certificate(self):
        if self.crypto is None or self.crypto.certificate_info is not None:
            return
        try:
            record = json.loads(self.protector.unprotect(self._certificate_path().read_bytes()).decode('utf-8'))
            self.crypto.unlock(record['path'], record['password'])
        except Exception:
            pass  # A moved file or changed password simply asks again when needed.

    def forget_certificate(self):
        self._certificate_path().unlink(missing_ok=True)
        if self.crypto is not None:
            self.crypto.lock()
        self._clear_docs()
        return self.certificate_status()

    def certificate_status(self):
        info = self.crypto.certificate_info if self.crypto is not None else None
        return {'available': self.crypto is not None, 'unlocked': info is not None, 'emails': list(info.emails) if info else [],
                'subject': info.subject if info else '', 'expires': info.not_after.strftime('%Y-%m-%d') if info else '',
                'remembered': self._certificate_path().exists()}

    # Mail actions ----------------------------------------------------------
    # Each action takes one id or a list of ids. A list goes to the server in one
    # call where the adapter supports it; any id the server did not confirm is
    # retried on its own, so a partial batch never goes unnoticed.
    def _apply(self, ids, single, many, *args):
        done = []
        if len(ids) > 1 and getattr(self.adapter, 'batch_updates', False):
            try:
                done = list(self._online(many, ids, *args))
            except AppError as error:
                if error.code != 'MAIL_UPDATE_UNCONFIRMED':
                    raise
        failed, last = [], None
        for mid in ids:
            if mid in done:
                continue
            try:
                self._online(single, mid, *args)
                done.append(mid)
            except AppError as error:
                if len(ids) == 1:
                    raise
                failed.append(mid)
                last = error
        if not done and last:
            raise last
        return [m for m in ids if m in done], failed

    def _apply_in(self, ids, single, many, *args, folder=None):
        """_apply for ids of one mailbox. Shared mail goes to the server as bare ids with
        that mailbox's mboxa, and only where the user has write access."""
        located = [self._locate(m) for m in ids]
        boxes = {box for _, box in located}
        if len(boxes) > 1:
            raise AppError('OPERATION_NOT_ALLOWED')
        box = boxes.pop()
        if folder is not None and self._locate(folder)[1] != box:
            raise AppError('SHARED_MOVE_OUTSIDE')
        if box is None:
            return self._apply(ids, single, many, *args)
        if not self._shared[box].get('rw'):
            raise AppError('SHARED_READ_ONLY')
        args = (self._locate(folder)[0],) if folder is not None else args
        extra = self._box_args(box)
        done, failed = self._apply([r for r, _ in located], functools.partial(single, **extra),
                                   many and functools.partial(many, **extra), *args)
        return [d + '@' + box for d in done], [f + '@' + box for f in failed]

    def _saved_counts(self):
        if self._folders:
            self.cache.set('folders', self._folders)
        if self._shared:
            self._shared_counts()

    def _count(self, fid, delta_unread=0, delta_total=0):
        folder = next((f for f in self._all_folders() if f['id'] == fid), None)
        if folder:
            folder['unread'] = max(0, (folder['unread'] or 0) + delta_unread)
            if folder['total'] is not None:
                folder['total'] = max(0, folder['total'] + delta_total)

    def set_flags(self, mid, read=None, flagged=None):
        flags = {k: v for k, v in (('read', read), ('flagged', flagged)) if v is not None}
        ids = [mid] if isinstance(mid, str) else [str(m) for m in mid]
        before = {m: self.cache.summary(m) or {} for m in ids}
        done, failed = self._apply_in(ids, self.adapter.set_message_flags, getattr(self.adapter, 'set_flags_many', None), flags)
        for m in done:
            was = before[m].get('flags', {}).get('read')
            if 'read' in flags and was is not None and bool(was) != read:
                self._count(before[m].get('fid'), -1 if read else 1)
            self.cache.update(m, flags=flags)
        self._saved_counts()
        return flags if isinstance(mid, str) else {'flags': flags, 'done': done, 'failed': failed, 'folders': self._folders,
                                                   'shared': list(self._shared.values())}

    def move(self, mid, folder_id):
        folder_id = str(folder_id)
        ids = [mid] if isinstance(mid, str) else [str(m) for m in mid]
        before = {m: self.cache.summary(m) or {} for m in ids}
        done, failed = self._apply_in(ids, self.adapter.move_message, getattr(self.adapter, 'move_many', None), folder_id, folder=folder_id)
        for m in done:
            unread = 0 if before[m].get('flags', {}).get('read', True) else 1
            if before[m].get('fid') and before[m]['fid'] != folder_id:
                self._count(before[m]['fid'], -unread, -1)
                self._count(folder_id, unread, 1)
            self.cache.update(m, fid=folder_id)
        self._saved_counts()
        return True if isinstance(mid, str) else {'done': done, 'failed': failed, 'folders': self._folders,
                                                  'shared': list(self._shared.values())}

    def delete(self, mid):
        ids = [mid] if isinstance(mid, str) else [str(m) for m in mid]
        box = self._locate(ids[0])[1] if ids else None
        if box:
            trash = next((f['id'] for f in self._shared[box]['folders'] if f['role'] == 'trash'), '4@' + box)
        else:
            trash = next((f['id'] for f in self._folders if f['role'] == 'trash'), '4')
        # Delete moves to the trash; mail already there stays (彻底删除 is purge()).
        movable = [m for m in ids if (self.cache.summary(m) or {}).get('fid') != trash]
        if not movable:
            raise AppError('OPERATION_NOT_ALLOWED')
        if isinstance(mid, str):
            return self.move(mid, trash)
        return {**self.move(movable, trash), 'skipped': [m for m in ids if m not in movable]}

    # Folder management -------------------------------------------------------
    # Only the user's own folders: a shared mailbox's folders belong to its owner.
    def _own_folder(self, folder_id, refresh=False):
        folder_id = str(folder_id)
        if self._locate(folder_id)[1]:
            raise AppError('OPERATION_NOT_ALLOWED')
        folder = next((f for f in self.folders(refresh=refresh) if f['id'] == folder_id), None)
        if folder is None:
            raise AppError('INVALID_FOLDER')
        return folder

    def _user_folder(self, folder_id, refresh=False):
        folder = self._own_folder(folder_id, refresh)
        if folder['system'] or folder['role']:
            raise AppError('SYSTEM_FOLDER')
        return folder

    def _folder_name(self, name, parent, skip=None):
        from coremail_desktop.protocol.coremail import CoremailAdapter
        name = CoremailAdapter.folder_name(name)
        if any(f['name'].casefold() == name.casefold() and f['parent'] == parent and f['id'] != skip for f in self._folders):
            raise AppError('FOLDER_EXISTS')
        return name

    def _folders_result(self, **extra):
        return {**extra, 'folders': self.folders(refresh=True), 'shared': list(self._shared.values())}

    def create_folder(self, name, parent=None):
        """A new folder at the top level, or a sub-folder of one of the user's folders."""
        parent = str(parent) if parent not in (None, '') else None
        self.folders(refresh=True)
        if parent is not None:
            # depth counts from 0, so the new folder sits at nesting level depth + 2.
            if self._user_folder(parent)['depth'] + 2 > MAX_FOLDER_DEPTH:
                raise AppError('FOLDER_DEPTH_LIMIT')
        name = self._folder_name(name, parent)
        folder_id = self._online(self.adapter.create_folder, name, parent)
        return self._folders_result(id=folder_id)

    def rename_folder(self, folder_id, name):
        folder = self._user_folder(folder_id, refresh=True)
        name = self._folder_name(name, folder['parent'], skip=folder['id'])
        if name != folder['name']:
            self._online(self.adapter.rename_folder, folder['id'], name)
        return self._folders_result()

    def _folder_ids(self, folder_id, total):
        ids, offset = [], 0
        while offset < total + 100:
            page = self._online(self.adapter.list_messages, folder_id, offset, 100)
            ids += [s.remote_id for s in page if s.remote_id not in ids]
            if len(page) < 100:
                break
            offset += 100
        return ids

    def delete_folder(self, folder_id, mail='trash'):
        """Delete one of the user's folders. Mail still in it is first moved to 已删除
        (mail='trash', still recoverable there) or to 收件箱 (mail='inbox'); any other
        choice keeps the folder. Mail is never deleted with the folder. Sub-folders
        have to go first."""
        folder = self._user_folder(folder_id, refresh=True)
        if any(f['parent'] == folder['id'] for f in self._folders):
            raise AppError('FOLDER_HAS_CHILDREN')
        moved = 0
        if folder['total']:
            if mail not in ('trash', 'inbox'):
                raise AppError('FOLDER_NOT_EMPTY')
            target = self._role_id(mail, '4' if mail == 'trash' else '1')
            ids = self._folder_ids(folder['id'], folder['total'])
            for start in range(0, len(ids), 100):
                result = self.move(ids[start:start + 100], target)
                moved += len(result['done'])
            folder = self._user_folder(folder['id'], refresh=True)
            if folder['total']:
                raise AppError('FOLDER_NOT_EMPTY')  # Something stayed behind: keep the folder.
        self._online(self.adapter.delete_folder, folder['id'])
        for mid in self.cache.known_ids(folder['id']):
            self.cache.remove(mid)
        return self._folders_result(moved=moved)

    def mark_all_read(self, folder_id):
        """Every unread message of a folder marked read: the server lists the unread ids
        (mbox:listMessages filter), then multi-id updates of up to 100."""
        folder_id = str(folder_id)
        fid, box = self._locate(folder_id)
        if box and not self._shared[box].get('rw'):
            raise AppError('SHARED_READ_ONLY')
        if not any(f['id'] == folder_id for f in self._all_folders()):
            raise AppError('INVALID_FOLDER')
        ids = [m + '@' + box if box else m for m in self._online(self.adapter.unread_ids, fid, **self._box_args(box))]
        done, failed = [], []
        for start in range(0, len(ids), 100):
            result = self.set_flags(ids[start:start + 100], read=True)
            done += result['done']
            failed += result['failed']
        if box:
            self.shared_mailboxes(refresh=True)
        # ids: what was marked, so the page can offer 撤销 (back to unread, these only).
        return self._folders_result(done=len(done), failed=len(failed), ids=list(done))

    # Spam --------------------------------------------------------------------
    def _role_id(self, role, default):
        return next((f['id'] for f in self._folders if f['role'] == role), default)

    def report_spam(self, ids, spam=True, block=False):
        """举报垃圾邮件 (to 垃圾邮件) or 这不是垃圾邮件 (back to the inbox); the server
        learns from the report. block / allow also puts the senders on the blocklist
        (spam) or the allowlist (not spam)."""
        ids = [ids] if isinstance(ids, str) else [str(m) for m in ids]
        if not ids or any(self._locate(m)[1] for m in ids):
            raise AppError('SPAM_NOT_ALLOWED')  # Webmail offers it only in the user's own mailbox.
        target = self._role_id('spam' if spam else 'inbox', '5' if spam else '1')
        before = {m: self.cache.summary(m) or {} for m in ids}
        done = []
        for start in range(0, len(ids), 100):
            done += self._online(self.adapter.report_spam, ids[start:start + 100], bool(spam))
        for m in done:
            unread = 0 if before[m].get('flags', {}).get('read', True) else 1
            if before[m].get('fid') and before[m]['fid'] != target:
                self._count(before[m]['fid'], -unread, -1)
                self._count(target, unread, 1)
            self.cache.update(m, fid=target)
        self._saved_counts()
        result = {'done': done, 'failed': [m for m in ids if m not in done], 'folders': self._folders,
                  'shared': list(self._shared.values())}
        senders = sorted({(before[m].get('fromEmail') or '').casefold() for m in done} - {''})
        if block and senders:
            try:
                result['lists'] = self.add_senders('refuselist' if spam else 'safelist', senders)
            except AppError as error:  # The mail has moved either way; only the list step failed.
                if error.code in REAUTH_CODES:
                    raise
                result['listError'] = error.code
        return result

    # Permanent deletion ------------------------------------------------------
    # Offered only in 已删除 and 垃圾邮件, each time behind the page's double
    # confirmation. Mail anywhere else has to go to the trash first.
    def _purgeable(self):
        return {f['id'] for f in self._folders if f['role'] in ('trash', 'spam')}

    def purge(self, ids):
        ids = [ids] if isinstance(ids, str) else [str(m) for m in ids]
        before = {m: self.cache.summary(m) or {} for m in ids}
        if not ids or any(self._locate(m)[1] or before[m].get('fid') not in self._purgeable() for m in ids):
            raise AppError('PURGE_NOT_ALLOWED')
        done = []
        for start in range(0, len(ids), 100):
            done += self._online(self.adapter.delete_messages, ids[start:start + 100])
        for m in done:
            self._count(before[m]['fid'], 0 if before[m].get('flags', {}).get('read', True) else -1, -1)
            self.cache.remove(m)
            self._docs.pop(m, None); self._invites.pop(m, None)
        self._saved_counts()
        return {'done': done, 'failed': [m for m in ids if m not in done], 'folders': self._folders,
                'shared': list(self._shared.values())}

    def empty_folder(self, folder_id):
        """清空 已删除 or 垃圾邮件: everything in it is deleted for good."""
        folder = self._own_folder(folder_id, refresh=True)
        if folder['id'] not in self._purgeable():
            raise AppError('PURGE_NOT_ALLOWED')
        self._online(self.adapter.empty_folder, folder['id'])
        for mid in self.cache.known_ids(folder['id']):
            self.cache.remove(mid)
            self._docs.pop(mid, None); self._invites.pop(mid, None)
        return self._folders_result(removed=folder['total'] or 0)

    # Sender blocklist / allowlist ----------------------------------------------
    def sender_lists(self):
        return self._online(self.adapter.sender_lists)

    def _sender(self, kind, value):
        value = str(value or '').strip().casefold()
        if value.startswith('@'):
            value = '*' + value
        if kind not in ('safelist', 'refuselist') or len(value) > 254 or not SENDER_RE.fullmatch(value):
            raise AppError('INVALID_SENDER')
        own = {i.casefold() for i in [self.account or '', *self.identities]}
        if kind == 'refuselist' and (value in own or value.startswith('*@') and value[2:] in self.internal_domains()):
            raise AppError('SENDER_IS_SELF')
        return value

    def add_senders(self, kind, values):
        """Put addresses (or *@domain) on one list; an entry on the other list moves over."""
        values = [values] if isinstance(values, str) else list(values)
        entries = list(dict.fromkeys(self._sender(kind, v) for v in values))
        lists = self.sender_lists()
        other = 'refuselist' if kind == 'safelist' else 'safelist'
        changed = {kind: lists[kind] + [e for e in entries if e not in lists[kind]]}
        if any(e in lists[other] for e in entries):
            changed[other] = [e for e in lists[other] if e not in entries]
        if len(changed[kind]) > SENDER_LIST_LIMIT:
            raise AppError('SENDER_LIST_LIMIT')
        if changed[kind] != lists[kind] or other in changed:
            self._online(self.adapter.set_sender_lists, changed)
        return {**lists, **changed}

    def remove_sender(self, kind, value):
        if kind not in ('safelist', 'refuselist'):
            raise AppError('INVALID_SENDER')
        lists = self.sender_lists()
        value = str(value or '').strip().casefold()
        kept = [e for e in lists[kind] if e.casefold() != value]
        if len(kept) != len(lists[kind]):
            self._online(self.adapter.set_sender_lists, {kind: kept})
        return {**lists, kind: kept}

    # Search ----------------------------------------------------------------
    def search_local(self, query, filters=None):
        # The user's own mail only: the cache skips shared-mailbox rows.
        filters = search_filters(filters)
        return self.cache.search(query or '', match=filter_match(filters, query) if filters else None)

    def search_server(self, query, offset=0, filters=None):
        """Server search. Filters the server applies go with the request; the rest
        narrow the returned rows here, and the reply says which were which."""
        query = (query or '').strip()
        filters = search_filters(filters)
        supported = getattr(self.adapter, 'SEARCH_FILTERS', frozenset())
        remote = {k: v for k, v in filters.items() if k in supported}
        local = {k: v for k, v in filters.items() if k not in supported}
        if not query and not remote:
            raise AppError('INVALID_SEARCH')  # Nothing the server could search for.
        if remote:
            result = self._online(self.adapter.search_messages, query, offset, 50, filters=remote)
        else:
            result = self._online(self.adapter.search_messages, query, offset, 50)
        rows = [_summary_dict(item) for item in result['messages']]
        if local:
            rows = [r for r in rows if filter_match(local, query)(r)]
        return {'rows': rows, 'total': result['total'], 'server': sorted(remote), 'local': sorted(local),
                'more': offset + len(result['messages']) < result['total']}

    # Conversations (Outlook-style: expanded in place under the list row) -------------
    def _thread_rows(self, mid):
        """(key, mailbox, rows) of the conversation mid belongs to, from the cache:
        received and sent mail alike, never trash, spam or drafts."""
        row = self.cache.summary(mid)
        if row is None:
            return '', None, []
        key, box = conversation_key(row.get('subject')), row.get('mailbox')
        if not key:
            return '', box, [row]
        skip = skip_folders(self._all_folders())
        return key, box, self.cache.matching(lambda r: r.get('mailbox') == box and str(r.get('fid')) not in skip
                                             and conversation_key(r.get('subject')) == key)

    def thread_counts(self, ids):
        """How many cached messages each listed message's conversation holds (instant)."""
        skip = skip_folders(self._all_folders())
        counts = {}
        for r in self.cache.matching(lambda r: str(r.get('fid')) not in skip):
            key = (r.get('mailbox'), conversation_key(r.get('subject')))
            counts[key] = counts.get(key, 0) + 1
        result = {}
        for mid in list(ids or [])[:500]:
            row = isinstance(mid, str) and self.cache.summary(mid)
            if row:
                key = conversation_key(row.get('subject'))
                result[mid] = counts.get((row.get('mailbox'), key), 1) if key else 1
        return result

    def thread(self, mid):
        """Every message of the conversation, newest first. The cache answers first;
        a subject search on the server adds mail not yet cached (sent mail in a folder
        never opened). Offline the cached part is returned."""
        key, box, rows = self._thread_rows(mid)
        if key and box is None and hasattr(self.adapter, 'search_messages'):
            subject = thread_subject((self.cache.summary(mid) or {}).get('subject'))
            try:
                found = self._online(self.adapter.search_messages, subject[:200], 0, 100, filters={'scope': 'subject'})
                fresh = [_summary_dict(item) for item in found['messages']]
                fresh = [r for r in fresh if conversation_key(r['subject']) == key and not self.cache.summary(r['id'])]
                for fid in {str(r['fid']) for r in fresh}:
                    self.cache.put_summaries(fid, [r for r in fresh if str(r['fid']) == fid])
                if fresh:
                    rows = self._thread_rows(mid)[2]
            except AppError:
                pass  # Offline or refused: the cached part of the conversation still shows.
        rows.sort(key=lambda r: r.get('ts') or 0, reverse=True)
        return {'key': key, 'rows': rows}

    def search_capabilities(self):
        return {'server': sorted(getattr(self.adapter, 'SEARCH_FILTERS', frozenset()))}

    # Directory (通讯录) ---------------------------------------------------------
    # Read-only. The tree and each department's members are kept in the encrypted
    # cache so the view opens instantly; kv keys for departments are hashed so no
    # org data sits in plaintext.
    def _stale(self, key, fetch, refresh):
        cached = self.cache.get(key)
        if cached is not None and not refresh:
            return {**cached, 'cached': True}
        try:
            value = {'data': self._online(fetch), 'at': int(datetime.now(timezone.utc).timestamp())}
        except AppError as error:
            if cached is not None and error.code in ('NETWORK_ERROR', 'TLS_ERROR'):
                return {**cached, 'cached': True}
            raise
        self.cache.set(key, value)
        return {**value, 'cached': False}

    def directory(self, refresh=False):
        if not hasattr(self.adapter, 'directory_tree'):
            return {'tree': [], 'at': None, 'cached': False}
        value = self._stale('directory', self.adapter.directory_tree, refresh)
        return {'tree': value['data'], 'at': value['at'], 'cached': value['cached']}

    # The server lists only a department's own people (oab:listEx) and offers no
    # subtree listing (contact.jsp oabSearch needs a keyword; oab:searchEx at the root
    # answers one entry), while many departments hold nobody directly (2026-10-19,
    # analysis/contacts-subtree-shape{,2}-2026-10-18.json). A department with
    # sub-departments is therefore shown with everyone beneath it, gathered here one
    # department at a time from the same cached listings; each row names its unit.
    # The root (the whole group, 168 departments) is not gathered: search covers it.
    SUBTREE_DEPARTMENTS = 25
    SUBTREE_PEOPLE = 3000

    def _department(self, dn, refresh):
        key = 'members:' + hashlib.sha256(dn.encode('utf-8')).hexdigest()[:24]
        return self._stale(key, lambda: self.adapter.directory_members(dn), refresh)

    def _subtree(self, dn):
        """[(node, unit path below dn)] for every department under dn, from the cached tree."""
        tree = (self.cache.get('directory') or {}).get('data') or []

        def find(nodes):
            for n in nodes:
                if n.get('id') == dn:
                    return n
                hit = find(n.get('children') or [])
                if hit:
                    return hit
            return None

        def below(node, path):
            for child in node.get('children') or []:
                unit = path + [child.get('name') or '']
                yield child, ' / '.join(unit)
                yield from below(child, unit)
        node = None if any(n.get('id') == dn for n in tree) else find(tree)
        return list(below(node, [])) if node else []

    def members(self, dn, refresh=False):
        if not isinstance(dn, str) or not dn or len(dn) > 500 or not hasattr(self.adapter, 'directory_members'):
            raise AppError('INVALID_CONTACT')
        own = self._department(dn, refresh)
        subs = self._subtree(dn)
        result = {**own['data'], 'direct': own['data']['total'], 'departments': len(subs), 'partial': False,
                  'at': own['at'], 'cached': own['cached']}
        if not subs:
            return result
        rows = list(own['data']['rows'])
        seen = {r['email'].casefold() for r in rows}
        total = own['data']['total']
        for node, unit in subs[:self.SUBTREE_DEPARTMENTS]:
            try:
                part = self._department(node['id'], refresh)
            except AppError as error:
                if error.code in ('SESSION_EXPIRED', 'NOT_AUTHENTICATED'):
                    raise
                result['partial'] = True  # The rest still shows; the page says some are missing.
                continue
            total += part['data']['total']
            result['partial'] |= part['data']['total'] > len(part['data']['rows'])
            result['cached'] &= part['cached']
            for r in part['data']['rows']:
                if len(rows) < self.SUBTREE_PEOPLE and r['email'].casefold() not in seen:
                    seen.add(r['email'].casefold())
                    rows.append({**r, 'unit': unit})
        result['partial'] |= len(subs) > self.SUBTREE_DEPARTMENTS
        return {**result, 'rows': rows, 'total': total}

    # 个人通讯录 = the server's list plus everyone the user has mailed with, grouped by the
    # company of their domain. Mail partners stay on this PC (encrypted cache): pab:createContacts
    # is unverified, and bulk writes to the real address book are hard to take back.
    def personal_contacts(self, refresh=False):
        from coremail_desktop.ai.companies import PUBLIC_DOMAINS, PUBLIC_GROUP, domain_of
        value = {'data': [], 'at': None, 'cached': False}
        if hasattr(self.adapter, 'personal_contacts'):
            try:
                value = self._stale('pab', self.adapter.personal_contacts, refresh)
            except AppError:
                pass  # Mail partners still show without the server's list.
        hidden = set(self.cache.get('contactsHidden') or [])
        people = {r['email'].casefold(): {**r, 'fromMail': False} for r in value['data']}
        for key, contact in self._local_contacts().items():
            if key not in people and key not in hidden and domain_of(key) and not AUTOMATED_ADDRESS.match(key):
                people[key] = {'name': contact['name'], 'email': contact['email'], 'fromMail': True}
        # Colleagues belong to the organisation directory, whichever list they came from.
        own = self.internal_domains()
        people = {k: p for k, p in people.items() if not any(domain_of(k) == d or domain_of(k).endswith('.' + d) for d in own)}
        companies = self.cache.get('contactCompanies') or {}
        unknown = set()
        for person in people.values():
            domain = person['domain'] = domain_of(person['email'])
            person['company'] = companies.get(domain) or (PUBLIC_GROUP if domain in PUBLIC_DOMAINS else domain or '其他')
            if domain and domain not in companies and domain not in PUBLIC_DOMAINS:
                unknown.add(domain)
        sizes = Counter(p['company'] for p in people.values())
        rows = sorted(people.values(), key=lambda p: (p['company'] == PUBLIC_GROUP, -sizes[p['company']], p['company'].casefold(),
                                                      (p['name'] or p['email']).casefold()))
        return {'rows': rows, 'at': value['at'], 'cached': value['cached'], 'unknown': sorted(unknown),
                'scanDone': bool((self.cache.get('contactsScan') or {}).get('done'))}

    def contacts_scan(self):
        """One read-only page of the next folder not read through yet, so 往来 covers more than
        the pages opened so far. The page calls this repeatedly: mail work runs in between, and
        an interrupted scan goes on where it stopped."""
        state = self.cache.get('contactsScan') or {'done': False, 'offsets': {}}
        for folder in self._folders:
            offset = state['offsets'].get(folder['id'], 0)
            if folder['role'] in CONTACT_SKIP or offset < 0:
                continue
            page = self.messages(folder['id'], offset, self.CONTACT_SCAN_PAGE)
            offset += self.CONTACT_SCAN_PAGE
            state['offsets'][folder['id']] = offset if page['more'] and offset < self.CONTACT_SCAN_MAX else -1
            self.cache.set('contactsScan', state)
            return {'done': False}
        if self._folders:
            self.cache.set('contactsScan', {**state, 'done': True})
        return {'done': True}

    def contact_companies(self):
        """Ask the AI about one batch of unknown domains (only the domains leave this PC)."""
        from coremail_desktop.ai.companies import BATCH, COMPANY_TOKENS, build_messages, parse
        domains = self.personal_contacts()['unknown'][:BATCH]
        if not domains:
            return {'found': 0}
        content, _ = self._ai_call(build_messages(domains), max_tokens=COMPANY_TOKENS, json_mode=True)
        found = parse(content, domains)
        self.cache.set('contactCompanies', {**found, **(self.cache.get('contactCompanies') or {})})  # A rename made meanwhile wins.
        return {'found': len(found)}

    def rename_contact_company(self, domains, company):
        company = ' '.join(company.split()) if isinstance(company, str) else ''
        if not company or len(company) > 60 or not isinstance(domains, list) or not domains or not all(isinstance(d, str) and d for d in domains):
            raise AppError('INVALID_CONTACT')
        self.cache.set('contactCompanies', {**(self.cache.get('contactCompanies') or {}), **{d: company for d in domains}})
        return self.personal_contacts()

    def set_contact_hidden(self, email, hidden=True):
        """Take a mail partner off the list, or put them back; later mail does not re-add them."""
        key = email.strip().casefold() if isinstance(email, str) else ''
        if '@' not in key or len(key) > 254:
            raise AppError('INVALID_CONTACT')
        stored = [k for k in self.cache.get('contactsHidden') or [] if k != key]
        self.cache.set('contactsHidden', stored + [key] if hidden else stored)
        return self.personal_contacts()

    CONTACT_SCAN_PAGE, CONTACT_SCAN_MAX = 100, 3000
    PERSON_MAX_AGE = 24 * 3600
    PERSON_FIELDS = ('name', 'email', 'dept', 'title', 'mobile', 'phone', 'fax', 'address', 'employeeNo', 'office', 'manager')

    def person(self, email, refresh=False):
        """A colleague's directory details (and head image) for the card and popover.

        Kept in the encrypted cache under a hashed key and refreshed once a day; never
        logged. People the directory does not know come back as {found: False}."""
        email = (email or '').strip()
        if not email or len(email) > 254 or '@' not in email:
            raise AppError('INVALID_CONTACT')
        if not hasattr(self.adapter, 'person_details'):
            return {'found': False, 'email': email, 'at': None, 'cached': False}
        key = 'person:' + hashlib.sha256(email.casefold().encode('utf-8')).hexdigest()[:24]
        cached = self.cache.get(key)
        fresh = cached is not None and int(datetime.now(timezone.utc).timestamp()) - cached.get('at', 0) < self.PERSON_MAX_AGE
        value = self._stale(key, lambda: self._fetch_person(email), refresh or not fresh)
        return {**value['data'], 'at': value['at'], 'cached': value['cached']}

    def _fetch_person(self, email):
        found = self.adapter.person_details(email)
        if not found:
            return {'found': False, 'email': email}
        result = {k: str(found.get(k) or '')[:500] for k in self.PERSON_FIELDS}
        result.update(found=True, email=result['email'] or email, avatar='')
        uid = found.get('uid')
        if uid and hasattr(self.adapter, 'head_image'):
            try:
                result['avatar'] = _image_uri(self.adapter.head_image(uid))
            except AppError:
                pass  # The coloured initials stand in.
        return result

    def find_people(self, query):
        """Company-wide directory matches for the contacts view search box."""
        query = (query or '').strip()
        if not query or not hasattr(self.adapter, 'match_contacts'):
            return []
        return self._online(self.adapter.match_contacts, query, 20)

    # Contacts --------------------------------------------------------------
    def _local_contacts(self):
        entries = self.cache.addresses()
        if self._contact_index is not None and self._contact_index_size == len(entries):
            return self._contact_index
        sent = {f['id'] for f in self._folders if f['role'] == 'sent'} or {'3'}
        junk = {f['id'] for f in self._folders if f['role'] in ('spam', 'virus')}
        index = {}
        for sender, recipients, fid, ts in entries:
            if fid in junk:
                continue
            people = _people(recipients) if fid in sent else _people(sender)
            for person in people:
                key = person['email'].casefold()
                if not key or key in {i.casefold() for i in self.identities}:
                    continue
                entry = index.setdefault(key, {'name': '', 'email': person['email'], 'score': 0.0})
                entry['name'] = entry['name'] or person['name']
                entry['score'] += (3.0 if fid in sent else 1.0) + ts / 1e10
        self._contact_index, self._contact_index_size = index, len(entries)
        return index

    def suggest(self, query, limit=8):
        query = (query or '').strip()
        if not query:
            return []
        q = query.casefold()
        local = sorted((c for c in self._local_contacts().values()
                        if q in c['email'].casefold() or q in c['name'].casefold()),
                       key=lambda c: -c['score'])[:limit]
        results = [{'name': c['name'], 'email': c['email'], 'source': 'recent'} for c in local]
        seen = {c['email'].casefold() for c in results}
        if hasattr(self.adapter, 'match_contacts') and len(results) < limit:
            try:
                for person in self._online(self.adapter.match_contacts, query, limit):
                    if person['email'].casefold() not in seen:
                        seen.add(person['email'].casefold())
                        results.append({**person, 'source': 'directory'})
            except AppError:
                pass  # The directory is optional; local suggestions still work.
        return results[:limit]

    # Daily English ---------------------------------------------------------
    # The title bar's sentence: today's from the feed once it has answered (kept in the
    # encrypted cache, so a restart needs no call), the built-in one until then.
    SENTENCE_RETRY = 1800

    def _saved_sentence(self, day=None):
        saved = self.cache.get('dailySentence') if self.cache else None
        today = (day or datetime.now().date()).isoformat()
        return saved if isinstance(saved, dict) and saved.get('date') == today else None

    def daily_line(self, day=None):
        from coremail_desktop.app.daily_english import line, today_line
        saved = self._saved_sentence(day)
        return line(saved['en'], saved['zh']) if saved else today_line(day)

    def sentence_due(self, now=None):
        """Time to ask the feed? Not while today's is saved, and not again within half an hour."""
        now = time.time() if now is None else now
        if not self.cache or self._saved_sentence() or now - self._sentence_tried < self.SENTENCE_RETRY:
            return False
        self._sentence_tried = now
        return True

    def fetch_sentence(self, day=None):
        """Runs off the UI thread. True when today's sentence was saved."""
        from coremail_desktop.app.daily_english import fetch
        day = day or datetime.now().date()
        value = fetch(day, self.sentence_get)
        if not value or not self.cache:
            return False
        self.cache.set('dailySentence', {**value, 'date': day.isoformat()})
        return True

    # Compose ---------------------------------------------------------------
    def _signature_html(self):
        signature = self.prefs()['signature']
        return f'<br><br><div class="hy-signature">{signature}</div>' if signature else ''

    def _shared_sender(self, address):
        """The shared mailbox whose address this is, or None for the user's own."""
        key = parseaddr(str(address))[1].casefold()
        return next((b for b in self._shared.values() if b['email'].casefold() == key), None)

    def _from_choices(self):
        """Addresses the user may send as: their own, plus shared mailboxes with send rights."""
        own = [i for i in self.identities if not self._shared_sender(i)] or [self.account or '']
        shared = [b['email'] for b in self._shared.values() if b.get('send')]
        return own + [a for a in shared if a.casefold() not in {o.casefold() for o in own}]

    def compose(self, mode='new', mid=None, mailbox=None, mids=None):
        if mode == 'forward_attach' and mids:
            mid = mids[0]  # Several selected mails: all go as .eml attachments of one message.
        box = self._locate(mid)[1] if mid else (mailbox if mailbox in self._shared else None)
        info = self._shared.get(box) if box else None
        own = self._from_choices()[0]
        # Mail in a shared mailbox is answered as that mailbox only with send rights.
        identity = info['email'] if info and info.get('send') else own
        base = {'localId': uuid.uuid4().hex, 'revision': 0, 'mode': mode, 'from': identity,
                'to': [], 'cc': [], 'bcc': [], 'subject': '', 'html': '<p><br></p>' + self._signature_html(),
                'replySourceId': None, 'referenceHeaders': {}, 'attachments': [], 'encrypt': None, 'sign': None,
                'scheduleAt': None, 'receipt': False, 'fromChoices': self._from_choices()}
        if mode == 'new' or not mid:
            return base
        document = self._document(mid)
        if mode in ('reply', 'reply_all'):
            draft = build_reply(document, set(self.identities) | ({info['email']} if info else set()), mode == 'reply_all', identity)
            named = self._named_addresses(document)
            value = {**base, 'mode': draft.mode, 'to': named(draft.to), 'cc': named(draft.cc), 'subject': draft.subject,
                     'html': '<p><br></p>' + self._signature_html() + _quote_html(document),
                     'replySourceId': draft.reply_source_id, 'referenceHeaders': dict(draft.reference_headers),
                     'encrypt': True if document.encryption_state != 'none' else None}
            if self._local_only(mid):
                # An imported .eml or archived mail is not on the server, so the reply cannot be threaded
                # to it there: it goes out as a new message with the quote.
                value.update(mode='new', replySourceId=None, referenceHeaders={}, title=value['mode'])
            return value
        if mode == 'forward_attach':
            # 作为附件转发: the original exactly as stored (an encrypted one stays encrypted).
            subject = next(iter(document.headers.get('subject', ())), '')
            ids = list(dict.fromkeys(mids or [mid]))
            attachments, names, encrypted = [], set(), False
            for one in ids:
                raw, stem = self._raw(one), self.file_stem(one)
                name, k = stem + '.eml', 2
                while name.casefold() in names:  # Same subject twice: keep both files.
                    name, k = f'{stem} ({k}).eml', k + 1
                names.add(name.casefold())
                attachments.append({'name': name, 'type': 'message/rfc822', 'size': len(raw),
                                    'data': base64.b64encode(raw).decode('ascii')})
                encrypted = encrypted or (self._document(one) if one != mid else document).encryption_state != 'none'
            more = f' 等 {len(ids)} 封' if len(ids) > 1 else ''
            return {**base, 'mode': 'forward', 'title': 'forward_attach',
                    'subject': ('' if subject.lower().startswith('fwd:') else 'Fwd: ') + subject + more,
                    'attachments': attachments, 'encryptedOriginal': encrypted}
        if mode == 'forward':
            subject = next(iter(document.headers.get('subject', ())), '')
            attachments = [{'name': a.name, 'type': a.media_type, 'size': len(document.attachment_payloads[a.part_id]),
                            'data': base64.b64encode(document.attachment_payloads[a.part_id]).decode('ascii')}
                           for a in document.attachments if a.part_id in document.attachment_payloads]
            return {**base, 'mode': 'forward', 'subject': ('' if subject.lower().startswith('fwd:') else 'Fwd: ') + subject,
                    'html': '<p><br></p>' + self._signature_html() + _quote_html(document), 'attachments': attachments,
                    'encrypt': True if document.encryption_state != 'none' else None}
        raise AppError('INVALID_MAIL_ACTION')

    def _named_addresses(self, document):
        """Recipients as '"Name" <addr>' so the composer shows who they are. Names come
        from the original message's headers, then from mail history; bare otherwise."""
        names = {}
        for key in ('reply-to', 'from', 'to', 'cc'):
            for name, addr in getaddresses([str(v) for v in document.headers.get(key, ())]):
                name = name.strip().strip('"\'')
                if name and addr and name.casefold() != addr.casefold():
                    names.setdefault(addr.casefold(), name)
        try:
            known = self._local_contacts()
        except Exception:
            known = {}

        def named(addresses):
            result = []
            for addr in addresses:
                name = names.get(addr.casefold()) or (known.get(addr.casefold()) or {}).get('name', '')
                name = name.replace('"', '').replace('<', '').replace('>', '').strip()
                result.append(f'"{name}" <{addr}>' if name else addr)
            return result
        return named

    def _draft(self, value):
        attachments = tuple(DraftAttachment(str(a['name']), str(a.get('type') or 'application/octet-stream'),
                                            base64.b64decode(a['data'], validate=True)) for a in value.get('attachments', ()))
        # Body images count toward the same size limits as attachments.
        validate_attachments(attachments + tuple(extract_inline(str(value.get('html', '')))[1]))
        server_draft = value.get('serverDraftId')
        if server_draft is not None and (not isinstance(server_draft, str) or len(server_draft) > 300):
            raise AppError('DRAFT_UNAVAILABLE')
        listify = lambda key: tuple(str(v).strip() for v in value.get(key, ()) if str(v).strip())
        mode = value.get('mode', 'new')
        source, box = self._locate(value['replySourceId']) if mode in ('reply', 'reply_all') and value.get('replySourceId') else (None, None)
        return DraftDocument(str(value['localId']), int(value.get('revision', 0)), mode,
                             str(value.get('from') or self.identities[0]), listify('to'), listify('cc'), listify('bcc'),
                             str(value.get('subject', '')), str(value.get('html', '')),
                             {str(k): str(v) for k, v in dict(value.get('referenceHeaders') or {}).items()},
                             value.get('encrypt') is True, source,
                             attachments, True, signature_required=value.get('sign') is True,
                             schedule_at=_schedule_iso(value.get('scheduleAt')), request_receipt=value.get('receipt') is True,
                             reply_mailbox='@' + box if box else '', server_draft_id=server_draft or '',
                             source_mid=_short(value.get('sourceMid') or value.get('replySourceId')),
                             assist_plan=_short(value.get('assistPlan'), 64))

    def save_draft(self, value, server=False):
        """Save locally (encrypted). server=True, for a draft opened from the server's
        草稿箱, also writes it back there; once the server confirms, the server copy is
        the record and the local copy is removed (it returns with the next autosave)."""
        draft = self._draft(value)
        draft = replace(draft, revision=draft.revision + 1)
        self.services['save_draft'](draft=draft)
        saved = {'localId': draft.local_id, 'revision': draft.revision}
        if not server or not draft.server_draft_id:
            return saved
        # The local copy is saved either way; a server failure is reported, not raised,
        # so the composer keeps the revision it now has.
        try:
            if draft.encryption_required or draft.signature_required:
                raise AppError('DRAFT_ENCRYPTED_LOCAL')  # Never written to the server in plaintext.
            new_id = self._online(self.adapter.save_server_draft, draft)
        except AppError as error:
            if error.code in REAUTH_CODES:
                raise
            return {**saved, 'serverErrorCode': error.code}
        self.delete_draft(draft.local_id)
        return {**saved, 'serverDraftId': new_id, 'local': False}

    # Server drafts (服务器草稿箱) -------------------------------------------------
    # Drafts saved by webmail, the official client or a phone live in the server's
    # drafts folder. Editing one makes a local working copy linked to it
    # (serverDraftId); 保存草稿 writes it back, sending consumes it. 本机草稿 stays
    # local-only: new mail and encrypted drafts never go to the server by themselves.
    def _folder_role(self, fid):
        return next((f['role'] for f in self._folders if f['id'] == fid), SYSTEM_ROLES.get(str(fid)))

    def _is_server_draft(self, summary):
        return self._folder_role(summary.get('fid')) == 'drafts' and not summary.get('flags', {}).get('scheduleDelivery')

    def _schedule_pending(self, summary):
        # The server keeps scheduleDelivery on mail it has sent; only mail still in 草稿箱 waits to go out.
        # The server's folder decides, not the local clock: a late send can still be cancelled.
        return bool(summary.get('flags', {}).get('scheduleDelivery')) and self._folder_role(summary.get('fid')) == 'drafts'

    def _draft_from_document(self, document, server_draft_id, **extra):
        if document.encryption_state == 'locked':
            raise AppError('CERT_LOCKED')
        header = lambda key: [v for v in document.headers.get(key, ()) if v]
        addresses = lambda key: [f'"{n}" <{a}>' if n else a for n, a in getaddresses(header(key)) if a]
        body = _cid_to_data(document, document.html) if document.html else \
            '<div style="white-space:pre-wrap">' + html.escape(document.text) + '</div>'
        attachments = [{'name': a.name, 'type': a.media_type, 'size': len(document.attachment_payloads[a.part_id]),
                        'data': base64.b64encode(document.attachment_payloads[a.part_id]).decode('ascii')}
                       for a in document.attachments if a.part_id in document.attachment_payloads]
        base = self.compose('new')
        from_addrs = [a for _, a in getaddresses(header('from')) if a]
        identity = next((i for i in self.identities
                         if from_addrs and parseaddr(str(i))[1].casefold() == from_addrs[0].casefold()), base['from'])
        return {**base, 'from': identity, 'to': addresses('to'), 'cc': addresses('cc'), 'bcc': addresses('bcc'),
                'subject': ', '.join(header('subject')), 'html': body, 'attachments': attachments,
                'serverDraftId': server_draft_id, 'receipt': bool(header('disposition-notification-to')), **extra}

    def edit_server_draft(self, mid):
        if not isinstance(mid, str) or self._locate(mid)[1] or self._local_only(mid):
            raise AppError('DRAFT_UNAVAILABLE')  # Shared mailboxes keep their drafts in webmail.
        summary = self.cache.summary(mid) or {}
        if summary.get('flags', {}).get('scheduleDelivery'):
            raise AppError('DRAFT_SCHEDULED')
        if not self._is_server_draft(summary) or not hasattr(self.adapter, 'save_server_draft'):
            raise AppError('DRAFT_UNAVAILABLE')
        return self._draft_from_document(self._document(mid), mid)

    def list_drafts(self):
        return self.services['list_drafts']()

    def restore_draft(self, local_id):
        draft = self.services['restore_draft'](local_id=local_id)
        body = draft.body if draft.is_html else '<div style="white-space:pre-wrap">' + html.escape(draft.body) + '</div>'
        return {'localId': draft.local_id, 'revision': draft.revision, 'mode': draft.mode, 'from': draft.from_identity,
                'to': list(draft.to), 'cc': list(draft.cc), 'bcc': list(draft.bcc), 'subject': draft.subject,
                'html': body, 'replySourceId': self._reply_id(draft), 'referenceHeaders': dict(draft.reference_headers),
                'fromChoices': self._from_choices(),
                'encrypt': True if draft.encryption_required else None,
                # Signing follows encryption unless the user chose otherwise.
                'sign': True if draft.signature_required else False if draft.encryption_required else None,
                'scheduleAt': _schedule_ms(draft.schedule_at), 'receipt': draft.request_receipt,
                'serverDraftId': draft.server_draft_id or None,
                'sourceMid': draft.source_mid or None, 'assistPlan': draft.assist_plan or None,
                'attachments': [{'name': a.name, 'type': a.media_type, 'size': len(a.payload),
                                 'data': base64.b64encode(a.payload).decode('ascii')} for a in draft.attachments]}

    def _reply_id(self, draft):
        """The reply source as the interface knows it: qualified for a shared mailbox."""
        source, box = draft.reply_source_id, getattr(draft, 'reply_mailbox', '')[1:]
        return source + '@' + box if source and box else source

    def delete_draft(self, local_id):
        self.services['delete_draft'](local_id=local_id)
        return True

    # Recipient groups (收件人组): named lists of people, each as 主送 or 抄送 -------
    # Local only, in the encrypted cache kv. Applying one only fills the composer;
    # encryption is still decided from the resulting recipients.
    def recipient_groups(self):
        return sorted(self.cache.get('recipient_groups', []), key=lambda g: g['name'].casefold())

    @staticmethod
    def _group_members(members):
        """[{name, email, field}] checked and de-duplicated; one address appears once,
        主送 winning over 抄送."""
        result, index = [], {}
        for member in list(members or ())[:GROUP_MEMBERS + 1]:
            member = dict(member or {}) if isinstance(member, dict) else {'email': member}
            name, email = parseaddr(str(member.get('email') or ''))
            name = str(member.get('name') or name or '').replace('"', '').replace('<', '').replace('>', '').strip()[:80]
            field = member.get('field', 'to')
            if not ADDRESS_RE.match(email) or len(email) > 254 or field not in GROUP_FIELDS:
                raise AppError('INVALID_GROUP')
            key = email.casefold()
            if key in index:
                kept = result[index[key]]
                kept.update(field='to' if 'to' in (kept['field'], field) else 'cc', name=kept['name'] or name)
                continue
            index[key] = len(result)
            result.append({'name': name, 'email': email, 'field': field})
        if not result or len(result) > GROUP_MEMBERS:
            raise AppError('INVALID_GROUP')
        return result

    def save_recipient_group(self, value):
        """Create (no id) or replace a group. Names are unique, ignoring case."""
        value = dict(value or {})
        name = str(value.get('name') or '').strip()
        if not name or len(name) > 40 or '\n' in name:
            raise AppError('INVALID_GROUP')
        members = self._group_members(value.get('members'))
        stored = self.cache.get('recipient_groups', [])
        group_id = value.get('id')
        same = next((g for g in stored if g['id'] == group_id), None) if group_id else None
        if group_id and same is None:
            raise AppError('GROUP_NOT_FOUND')
        if any(g['name'].casefold() == name.casefold() and g is not same for g in stored):
            raise AppError('GROUP_EXISTS')
        if same is None and len(stored) >= GROUP_LIMIT:
            raise AppError('GROUP_LIMIT')
        group = {'id': same['id'] if same else uuid.uuid4().hex, 'name': name, 'members': members,
                 'modified': datetime.now().strftime('%Y-%m-%d %H:%M')}
        self.cache.set('recipient_groups', [group if g is same else g for g in stored] + ([] if same else [group]))
        return group

    def delete_recipient_group(self, group_id):
        self.cache.set('recipient_groups', [g for g in self.cache.get('recipient_groups', []) if g['id'] != group_id])
        return self.recipient_groups()

    def apply_recipient_groups(self, group_ids, to=(), cc=(), bcc=()):
        """The composer's recipients with the groups' members appended: 主送 members to
        主送, 抄送 to 抄送. An address already anywhere in the message (or added by an
        earlier group) is not added again. Returns the lists and how many were added."""
        groups = {g['id']: g for g in self.cache.get('recipient_groups', [])}
        if not group_ids or any(i not in groups for i in group_ids):
            raise AppError('GROUP_NOT_FOUND')
        lists = {'to': [str(a) for a in to or ()], 'cc': [str(a) for a in cc or ()]}
        seen = {parseaddr(a)[1].casefold() for a in [*lists['to'], *lists['cc'], *map(str, bcc or ())]}
        added = 0
        for group_id in group_ids:
            for member in groups[group_id]['members']:
                key = member['email'].casefold()
                if key in seen:
                    continue
                seen.add(key)
                lists[member['field']].append(f'"{member["name"]}" <{member["email"]}>' if member['name'] else member['email'])
                added += 1
        return {**lists, 'added': added}

    def message_recipients(self, mid):
        """A message's 主送 and 抄送 people (without the user's own addresses), for
        saving them as a group."""
        document = self._document(mid)
        own = {i.casefold() for i in self.identities}
        members = [{'name': p['name'], 'email': p['email'], 'field': field}
                   for field in GROUP_FIELDS for p in _people([str(v) for v in document.headers.get(field, ())])
                   if ADDRESS_RE.match(p['email']) and p['email'].casefold() not in own]
        return self._group_members(members[:GROUP_MEMBERS]) if members else []

    # Print and export --------------------------------------------------------
    def file_stem(self, mid):
        """A file name for saving the message: its subject without path characters."""
        subject = (self.cache.summary(mid) or {}).get('subject') or ', '.join(self._document(mid).headers.get('subject', ()))
        stem = re.sub(r'[\\/:*?"<>|\x00-\x1f]+', ' ', subject).strip(' .')[:80]
        return stem or '邮件'

    def _auto_save(self, mid, folder):
        """W10: the opened mail as its original .eml in the folder chosen for its mail folder.
        'saved', 'exists' (a file of that name with the same bytes, e.g. saved by hand
        earlier) or 'failed'; a different file of the same name gets a numbered name."""
        try:
            name, data = self.export_eml(mid)
            stem, target, n = name[:-4], folder / name, 1
            while target.exists():
                if target.stat().st_size == len(data) and target.read_bytes() == data:
                    return 'exists'
                n += 1
                target = folder / f'{stem} ({n}).eml'
            folder.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
            return 'saved'
        except (OSError, AppError) as error:
            try:
                with open(self.data_dir / 'autosave-errors.log', 'a', encoding='utf-8') as stream:
                    stream.write(f'{datetime.now():%Y-%m-%d %H:%M:%S} {type(error).__name__} {getattr(error, "code", "")}\n')
            except OSError:
                pass
            return 'failed'

    def export_eml(self, mid, decrypted=False):
        """(file name, bytes) of the message. By default the original as stored on the
        server, so encrypted mail stays encrypted; decrypted=True gives the readable
        copy (outer headers + decrypted inner MIME) and needs the certificate."""
        raw = self._raw(mid)
        name = self.file_stem(mid) + '.eml'
        if not decrypted:
            return name, raw
        from email import policy
        from email.parser import BytesHeaderParser
        from coremail_desktop.crypto.formats import detect_envelope_format
        if not detect_envelope_format(raw):
            return name, raw  # Nothing to decrypt.
        if self.crypto is None or self.crypto.certificate_info is None:
            raise AppError('CERT_LOCKED')
        outer = BytesHeaderParser(policy=policy.default).parsebytes(raw)
        inner = self.crypto.decrypt(raw, parseaddr(str(outer.get('from', '')))[1]).mime_bytes
        head = re.split(rb'\r?\n\r?\n', inner, maxsplit=1)[0]
        own = {line.split(b':', 1)[0].strip().lower() for line in head.splitlines() if b':' in line and line[:1] not in b' \t'}
        keep = []
        for key in ('From', 'To', 'Cc', 'Subject', 'Date', 'Message-ID', 'In-Reply-To', 'References', 'Reply-To'):
            if key.lower().encode() not in own:
                keep += [f'{key}: {value}'.encode('utf-8') for value in outer.get_all(key) or ()]
        if b'mime-version' not in own:
            keep.append(b'MIME-Version: 1.0')
        return name, b'\r\n'.join(keep) + b'\r\n' + inner

    def import_eml(self, raw):
        """Open a local .eml file read-only: it is kept in memory under an 'eml:' id the
        reader can show (reply and forward work; nothing is stored or uploaded)."""
        from email import policy
        from email.parser import BytesHeaderParser
        if not isinstance(raw, (bytes, bytearray)) or not raw:
            raise AppError('EML_INVALID')
        if len(raw) > MAX_EML_BYTES:
            raise AppError('EML_TOO_LARGE')
        raw = bytes(raw)
        try:
            head = BytesHeaderParser(policy=policy.default).parsebytes(raw)
            valid = bool(head.get('From') or head.get('Subject')) and any(head.get(k) for k in ('From', 'To', 'Subject', 'Date', 'Message-ID'))
        except Exception:
            valid = False
        if not valid:
            raise AppError('EML_INVALID')
        mid = 'eml:' + hashlib.sha256(raw).hexdigest()[:24]
        self._imported = {mid: raw, **dict(list(self._imported.items())[:15])}
        return mid

    def print_html(self, mid, remote_images=False):
        """A standalone document for printing or PDF export: header, attachment names
        and the sanitized body. Its policy refuses scripts; remote images load only
        when the user allowed them for this message."""
        view = self.open_message(mid, mark_read=False)
        esc = html.escape
        names = lambda people: '、'.join(f'{p["name"]} <{p["email"]}>' if p['name'] else p['email'] for p in people)
        rows = [(label, value) for label, value in (('发件人', names(view['from'])), ('收件人', names(view['to'])),
                                                    ('抄送', names(view['cc'])), ('时间', view['date'] or '')) if value]
        if view['attachments']:
            rows.append(('附件', '、'.join(a['name'] for a in view['attachments'])))
        body = view['html'] or '<div style="white-space:pre-wrap">' + esc(view['text'] or '') + '</div>'
        if view['encryption'] == 'locked':
            body = '<p>（加密邮件：解锁个人证书后才能打印正文）</p>'
        csp = "default-src 'none'; style-src 'unsafe-inline'; img-src data:" + (' https: http:' if remote_images else '') + '; font-src data:'
        return ('<!doctype html><html><head><meta charset="utf-8">'
                f'<meta http-equiv="Content-Security-Policy" content="{csp}"><title>{esc(view["subject"])}</title>'
                '<style>body{margin:0;color:#101828;font:13.5px/1.6 "Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif}'
                'h1{font-size:19px;margin:0 0 10px}table.hy-head{border-collapse:collapse;margin-bottom:14px;width:100%}'
                'table.hy-head td{padding:2px 0;vertical-align:top;font-size:12.5px}'
                'table.hy-head td:first-child{color:#667085;width:4.5em;white-space:nowrap}'
                'hr{border:0;border-top:1px solid #d0d5dd;margin:0 0 14px}img{max-width:100%;height:auto}'
                '.hy-body{overflow-wrap:anywhere}blockquote{margin:0 0 0 4px;padding-left:12px;border-left:3px solid #d0d5dd;color:#475467}'
                '</style></head>'
                f'<body><h1>{esc(view["subject"] or "（无主题）")}</h1><table class="hy-head">'
                + ''.join(f'<tr><td>{label}</td><td>{esc(value)}</td></tr>' for label, value in rows)
                + f'</table><hr><div class="hy-body">{body}</div></body></html>')

    def send(self, value, hold=False):
        """Check, store and send a draft. hold=True (the composer's 发送) with 撤销发送 on
        and no schedule: the draft is only held here for the delay and comes back as
        state 'Held'; the app calls release_send when the delay is over, cancel_send undoes it."""
        draft = self._draft(value)
        draft = replace(draft, revision=draft.revision + 1)
        if not (draft.to or draft.cc or draft.bcc):
            raise AppError('RECIPIENT_REQUIRED')
        sender = self._shared_sender(draft.from_identity)
        if sender is not None and not sender.get('send'):
            raise AppError('SHARED_SEND_DENIED')  # Checked before anything is stored or sent.
        if draft.schedule_at:
            # The server sends it later; a time already past would go out at once.
            self._validate_schedule_iso(draft.schedule_at)
            if draft.encryption_required and not getattr(self.adapter, 'supports_scheduled_encrypted', False):
                # Never fall back to plaintext: the user chooses to send now instead.
                raise AppError('SCHEDULE_ENCRYPTED_UNSUPPORTED')
        # A durable copy first: if sending fails the user loses nothing.
        self.services['save_draft'](draft=draft)
        if draft.signature_required and (self.crypto is None or self.crypto.certificate_info is None):
            # Never send unsigned when a signature was asked for: unlock, or turn signing off.
            return {'state': 'NeedsSigningKey', 'localId': draft.local_id, 'revision': draft.revision}
        if draft.encryption_required:
            from coremail_desktop.compose.recipients import normalize_recipients
            try:
                recipients = list(normalize_recipients(draft.to + draft.cc + draft.bcc))
                sender_addr = list(normalize_recipients((draft.from_identity or '',)))  # Empty: checked when the mail is built.
                found = self._public_certificates(recipients + sender_addr)
                missing = [a for a in recipients if a.casefold() not in found]
            except AppError as error:
                if error.code not in NETWORK_CODES:
                    raise
                # Offline: the certificates are looked up again when the message is built,
                # and a missing one fails it there. It is never sent unencrypted.
                missing = []
            if missing:
                # The user decides: remove them, or send this one unencrypted.
                return {'state': 'NeedsCertificates', 'missing': missing, 'localId': draft.local_id, 'revision': draft.revision}
        delay = self.prefs()['undoSeconds'] if hold and not draft.schedule_at else 0
        if delay:
            with self._held_lock:
                self._held[draft.local_id] = {'revision': draft.revision, 'subject': draft.subject, 'until': time.time() + delay}
            return {'state': 'Held', 'localId': draft.local_id, 'revision': draft.revision, 'delayMs': delay * 1000}
        return self._dispatch(draft)

    def _dispatch(self, draft):
        """Hand a stored draft to the durable outbox. A network failure before anything
        was submitted puts it in the offline outbox (离线发件箱); an uncertain outcome
        (Unknown) is never retried by itself."""
        try:
            job = self._online(self.services['request_send'], draft=draft)
            state, failure = job.state, job.failure_code
        except AppError as error:
            if error.code not in NETWORK_CODES:
                raise
            state, failure = 'Failed', error.code  # Signing in failed: nothing reached the server.
        if state == 'Failed' and failure in NETWORK_CODES:
            self._queue(draft)
            state = 'Queued'
        else:
            self._unqueue(draft.local_id)
        if state == 'Accepted':
            self.delete_draft(draft.local_id)
            if draft.server_draft_id:
                self.cache.remove(draft.server_draft_id)
            if draft.mode in ('reply', 'reply_all') and draft.reply_source_id:
                self.cache.update(self._reply_id(draft), flags={'replied': True})
        after = {'after': self._after_send(draft)} if state == 'Accepted' else {}
        return {**after, 'state': state, 'failure': failure, 'localId': draft.local_id, 'revision': draft.revision,
                'subject': draft.subject, 'serverDraft': bool(draft.server_draft_id),
                'failureCode': failure if failure and state != 'Queued' else None,  # Its text: ui/messages.with_text.
                'scheduledAt': _schedule_ms(draft.schedule_at) if state == 'Accepted' else None}

    def _after_send(self, draft):
        """发后跟进 (F1): 已回复 / 已转发 on its card, the tasks to offer closing, the assistant's progress line."""
        from coremail_desktop.app.aftersend import after_send
        has_tasks = self.tasks is not None or (self.data_dir / 'tasks').exists()  # Never sets up 任务 by itself.
        return after_send(draft, lambda mid, how: self.understand_answered(mid, how)['changed'],
                          self.tasks_for_reply if has_tasks else lambda mid: [], self.assistant_sent)

    # 撤销发送 --------------------------------------------------------------------
    def release_send(self, local_id, revision):
        """The undo delay is over: send it, unless it was undone in the meantime."""
        with self._held_lock:
            held = self._held.get(local_id)
            if not held or held['revision'] != revision:
                return {'state': 'Cancelled', 'localId': local_id}
            del self._held[local_id]
        draft = self.services['restore_draft'](local_id=local_id)
        if draft.revision != revision:
            return {'state': 'Cancelled', 'localId': local_id}
        return self._dispatch(draft)

    def cancel_send(self, local_id):
        """Undo: nothing was sent; the draft comes back for the composer, intact."""
        with self._held_lock:
            if self._held.pop(local_id, None) is None:
                raise AppError('SEND_NOT_HELD')
        return self.restore_draft(local_id)

    def held_sends(self):
        with self._held_lock:
            return [{'localId': k, 'subject': v['subject'], 'until': v['until']} for k, v in self._held.items()]

    def abandon_held(self):
        """The app is ending during an undo delay: those drafts are not sent. They stay in
        本机草稿 and the next start says so."""
        with self._held_lock:
            held, self._held = self._held, {}
        if held and self.cache is not None:
            stored = self.cache.get('unsentHeld') or []
            self.cache.set('unsentHeld', stored + [{'localId': k, 'subject': v['subject']} for k, v in held.items()])
        return len(held)

    # 离线发件箱 -------------------------------------------------------------------
    # Drafts whose send failed for lack of network before anything was submitted. The
    # list (ids and subjects) is in the encrypted cache; the drafts in 本机草稿.
    def _queue(self, draft):
        queue = [e for e in self.cache.get('outbox') or [] if e['localId'] != draft.local_id]
        self.cache.set('outbox', queue + [{'localId': draft.local_id, 'subject': draft.subject,
                                           'queuedAt': datetime.now().strftime('%Y-%m-%d %H:%M')}])

    def _unqueue(self, local_id):
        queue = self.cache.get('outbox') or []
        if any(e['localId'] == local_id for e in queue):
            self.cache.set('outbox', [e for e in queue if e['localId'] != local_id])

    def outbox(self):
        """发件箱: queued drafts, sends whose outcome is unknown (check 已发送 before
        sending again), and drafts left unsent because the app ended during an undo delay."""
        review = []
        if 'review_jobs' in self.services:
            review = [{'id': job.local_id, 'localId': job.draft.local_id, 'subject': job.draft.subject,
                       'at': (job.submitted_at or '')[:16].replace('T', ' '), 'state': job.state}
                      for job in self.services['review_jobs']()]
        abandoned = self.cache.get('unsentHeld') or []
        if abandoned:
            self.cache.set('unsentHeld', [])
        return {'queued': list(self.cache.get('outbox') or []), 'review': review, 'abandoned': abandoned,
                'held': self.held_sends()}

    def outbox_remove(self, local_id):
        """Take a draft out of the queue (to edit it, or keep it as a draft only)."""
        self._unqueue(local_id)
        return self.outbox()

    def dismiss_review(self, job_id):
        """The user checked 已发送: the uncertain send leaves the list. Nothing is resent."""
        self.services['dismiss_job'](local_id=job_id)
        return self.outbox()

    def flush_outbox(self):
        """Connection is back: send the queued drafts, oldest first, stopping at the
        first one that is still offline."""
        results = []
        for entry in list(self.cache.get('outbox') or []):
            with self._held_lock:
                if entry['localId'] in self._held:
                    continue
            try:
                draft = self.services['restore_draft'](local_id=entry['localId'])
            except Exception:
                self._unqueue(entry['localId'])  # The draft was deleted meanwhile.
                continue
            result = self._dispatch(draft)
            results.append(result)
            if result['state'] == 'Queued':
                break
        return {'results': results, 'queued': len(self.cache.get('outbox') or [])}

    def _public_certificates(self, emails):
        from coremail_desktop.compose.recipients import normalize_recipients
        addresses = list(normalize_recipients(tuple(emails)))
        if not addresses:
            return {}
        fn = getattr(self.adapter.public_certificates, '__func__', self.adapter.public_certificates)
        scope = (id(self.adapter), fn)
        now = time.monotonic()
        found, missing = {}, []
        with self._cert_lock:
            for addr in addresses:
                key = addr.casefold()
                entry = self._cert_cache.get((scope, key))
                if entry is not None and entry[1] > now:
                    if entry[0] is not None:
                        found[key] = entry[0]
                else:
                    missing.append(addr)
        if missing:
            fetched = self._online(self.adapter.public_certificates, missing)
            exp_hit, exp_miss = now + 600.0, now + 60.0
            with self._cert_lock:
                for addr in missing:
                    key = addr.casefold()
                    der = fetched.get(key)
                    if der is not None:
                        found[key] = der
                        self._cert_cache[(scope, key)] = (der, exp_hit)
                    else:
                        self._cert_cache[(scope, key)] = (None, exp_miss)
                if len(self._cert_cache) > 500:
                    for old_key in list(self._cert_cache.keys())[:len(self._cert_cache) - 500]:
                        self._cert_cache.pop(old_key, None)
        return found

    def encryption_check(self, recipients):
        """Which recipients have a company certificate. Bare addresses only."""
        from coremail_desktop.compose.recipients import normalize_recipients
        addresses = list(normalize_recipients(tuple(recipients)))
        found = self._public_certificates(addresses) if addresses else {}
        return {'missing': [a for a in addresses if a.casefold() not in found],
                'covered': [a for a in addresses if a.casefold() in found]}

    def _signer(self, draft):
        """The unlocked certificate and key for signing, or a fixed error: never unsigned."""
        from coremail_desktop.compose.recipients import normalize_recipients
        from coremail_desktop.crypto.models import CryptoError
        if self.crypto is None:
            raise AppError('CERT_LOCKED')
        try:
            signer = self.crypto.signing_identity()
        except CryptoError as error:
            raise AppError(error.code) from None
        emails = self.crypto.certificate_info.emails
        if emails and (normalize_recipients((draft.from_identity or '',)) or ('',))[0].casefold() not in emails:
            raise AppError('SIGN_CERT_ADDRESS_MISMATCH')
        return signer

    def _prepare_encrypted(self, draft):
        """Outbox hook: build the S/MIME message (signed and/or encrypted for every
        recipient and the sender)."""
        from coremail_desktop.compose.recipients import normalize_recipients
        from coremail_desktop.compose.smime import build_encrypted_message, build_signed_message
        from coremail_desktop.crypto.backend import describe
        from cryptography import x509
        signer = self._signer(draft) if draft.signature_required else None
        if not draft.encryption_required:
            return build_signed_message(draft, signer, self.display_name)
        recipients = list(normalize_recipients(draft.to + draft.cc + draft.bcc))
        sender = next(iter(normalize_recipients((draft.from_identity or '',))), None)
        if sender is None:
            raise AppError('INVALID_RECIPIENT')  # No sending identity: a fixed code, never an IndexError.
        found = self._public_certificates(recipients + [sender])
        if any(a.casefold() not in found for a in recipients):
            raise AppError('RECIPIENT_CERT_MISSING')
        if sender.casefold() not in found:
            # Without the sender's own key the sent copy could never be read again.
            raise AppError('OWN_CERT_MISSING')
        certificates = [describe(x509.load_der_x509_certificate(der), 'directory') for der in found.values()]
        return build_encrypted_message(draft, certificates, self.display_name, signer)

    # Sent mail: delivery status and recall ---------------------------------
    def delivery_status(self, mid):
        """Each recipient's delivery/read state, worded from the server's own codes only."""
        from coremail_desktop.compose.tracking import delivery_state
        if not hasattr(self.adapter, 'delivery_history'):
            raise AppError('OPERATION_NOT_ALLOWED')
        rows = []
        remote, box = self._locate(mid)
        for entry in self._online(self.adapter.delivery_history, remote, **self._box_args(box)):
            state = delivery_state(entry['result'], entry['recall'])
            rows.append({'email': entry['to'], 'name': entry['name'], 'text': state['text'], 'kind': state['kind'],
                         'time': entry['time'], 'recallable': entry['recallable']})
        counts = {}
        for row in rows:
            counts[row['text']] = counts.get(row['text'], 0) + 1
        return {'rows': rows, 'counts': counts, 'read': sum(r['kind'] == 'read' for r in rows),
                'recallable': any(r['recallable'] for r in rows)}

    def recall(self, mid):
        """Recall a sent message. Every row is the server's own per-recipient answer."""
        from coremail_desktop.compose.tracking import recall_state
        if not hasattr(self.adapter, 'recall_message') or self._locate(mid)[1]:
            raise AppError('OPERATION_NOT_ALLOWED')  # Shared mailboxes: recall stays in webmail.
        result = self._online(self.adapter.recall_message, str(mid))
        if result['cancelled']:
            return {'cancelled': True, 'rows': [], 'recalled': 0}
        rows = [{'email': email, **recall_state(code)} for email, code in sorted(result['states'].items())]
        return {'cancelled': False, 'rows': rows, 'recalled': sum(r['recalled'] for r in rows)}

    # Scheduled mail ----------------------------------------------------------
    @staticmethod
    def _validate_schedule_iso(iso):
        at = datetime.strptime(iso, '%Y-%m-%dT%H:%M:%SZ').replace(tzinfo=timezone.utc)
        now = datetime.now(timezone.utc)
        if not now + timedelta(minutes=1) <= at <= now + timedelta(days=366):
            raise AppError('INVALID_SCHEDULE')

    def scheduled(self):
        if not hasattr(self.adapter, 'scheduled_messages'):
            return {'rows': []}
        rows = [_summary_dict(item) for item in self._online(self.adapter.scheduled_messages)]
        if rows:
            self.cache.put_summaries(rows[0]['fid'], rows)  # Lets the reader open them; never a complete window.
        return {'rows': sorted((r for r in rows if self._schedule_pending(r)), key=lambda r: r['scheduleAt'] or 0)}

    def _load_scheduled(self, mid):
        if not isinstance(mid, str) or not mid or self._locate(mid)[1] or self._local_only(mid):
            raise AppError('DRAFT_UNAVAILABLE')
        if not hasattr(self.adapter, 'unschedule') or not hasattr(self.adapter, 'save_server_draft'):
            raise AppError('DRAFT_UNAVAILABLE')
        summary = self.cache.summary(mid)
        if summary is None:
            summary = next((r for r in self.scheduled()['rows'] if r['id'] == mid), None)
        if not summary or not self._schedule_pending(summary):
            raise AppError('NOT_SCHEDULED')
        document = self._document(mid)
        if document.encryption_state == 'locked':
            raise AppError('CERT_LOCKED')
        return summary, document

    def _unschedule(self, mid):
        mid = str(mid)
        res = self._online(self.adapter.unschedule, mid)
        draft_id = res.get('draft_id') if isinstance(res, dict) and isinstance(res.get('draft_id'), str) and res.get('draft_id') else mid
        if draft_id == mid:
            self.cache.update(mid, flags={'scheduleDelivery': False}, scheduleAt=None)
        else:
            row = self.cache.summary(mid)
            if row:
                self.cache.put_summaries(row['fid'], [{**row, 'id': draft_id,
                                                       'flags': {**row.get('flags', {}), 'scheduleDelivery': False, 'draft': True},
                                                       'scheduleAt': None}])
            self.cache.remove(mid)
        return draft_id

    def unschedule(self, mid):
        return {'draftId': self._unschedule(mid)}

    def edit_scheduled(self, mid):
        summary, document = self._load_scheduled(mid)
        draft_id = self._unschedule(mid)
        return self._draft_from_document(document, draft_id, scheduleAt=summary.get('scheduleAt'),
                                         encrypt=False, sign=False, fromScheduled=True)

    def reschedule(self, mid, schedule_at):
        iso = _schedule_iso(schedule_at)
        if not iso:
            raise AppError('INVALID_SCHEDULE')
        self._validate_schedule_iso(iso)
        _, document = self._load_scheduled(mid)
        value = self._draft_from_document(document, '', scheduleAt=schedule_at, encrypt=False, sign=False)
        draft = replace(self._draft(value), revision=1)
        if not (draft.to or draft.cc or draft.bcc):
            raise AppError('RECIPIENT_REQUIRED')
        draft_id = self._unschedule(mid)
        draft = replace(draft, server_draft_id=draft_id)
        self.services['save_draft'](draft=draft)
        result = self._dispatch(draft)
        result['draftId'] = draft_id
        if result['state'] == 'Accepted':
            self.cache.remove(draft_id)
            try:
                rows = self.scheduled()['rows']
                match = next((r for r in rows if r['id'] != mid
                              and r['scheduleAt'] == result['scheduledAt']
                              and r['subject'] == draft.subject), None)
                if match:
                    result['newMid'] = match['id']
            except AppError:
                pass
        return result

    # Mail rules and holiday auto-reply (收信规则 / 休假自动回复) ----------------------
    # Both change how the server treats the user's mail, so every write is read back
    # and success is reported only from what the server then holds.
    def _need(self, name):
        if not hasattr(self.adapter, name):
            raise AppError('OPERATION_NOT_ALLOWED')

    def rules(self):
        from coremail_desktop.protocol.rules import rule_view
        self._need('mail_rules')
        raw = self._online(self.adapter.mail_rules)
        self._rules = {r['id']: r for r in raw}
        return {'rules': [rule_view(r) for r in raw]}

    def _rule_targets(self):
        folders = {f['id'] for f in (self._folders or self.folders())}
        tags = {t['id'] for t in self.tags()['tags']}
        return folders, tags

    def save_rule(self, rule):
        from coremail_desktop.protocol.rules import rule_server, rule_view, same_rule
        self._need('mail_rules')
        rule = dict(rule or {})
        current = self.rules()['rules']
        rule_id = rule.get('id')
        if rule_id is not None:
            old = next((r for r in current if r['id'] == rule_id), None)
            if old is None or not old['editable']:
                raise AppError('RULE_NOT_EDITABLE')
        name = str(rule.get('name') or '').strip()
        if any(r['name'] == name and r['id'] != rule_id for r in current):
            raise AppError('RULE_NAME_EXISTS')  # Webmail: 分类规则名称已存在.
        server = rule_server(rule, *self._rule_targets(), rule_id=rule_id)
        self._online(self.adapter.update_mail_rule if rule_id is not None else self.adapter.add_mail_rule, server)
        result = self.rules()
        saved = next((r for r in result['rules'] if r['name'] == name), None)
        expected = rule_view(server)
        if saved is None or not same_rule(saved, expected):
            raise AppError('RULE_UNCONFIRMED')
        return {**result, 'saved': saved['id']}

    def set_rule_enabled(self, rule_id, enabled):
        self._need('mail_rules')
        self.rules()
        raw = self._rules.get(rule_id)
        if raw is None or type(enabled) is not bool:
            raise AppError('INVALID_RULE')
        self._online(self.adapter.set_mail_rule_disabled, rule_id, not enabled)
        result = self.rules()
        if next((r['enabled'] for r in result['rules'] if r['id'] == rule_id), None) is not enabled:
            raise AppError('RULE_UNCONFIRMED')
        return result

    def delete_rule(self, rule_id):
        self._need('mail_rules')
        self.rules()
        if rule_id not in self._rules:
            raise AppError('INVALID_RULE')
        self._online(self.adapter.remove_mail_rule, rule_id)
        result = self.rules()
        if any(r['id'] == rule_id for r in result['rules']):
            raise AppError('RULE_UNCONFIRMED')
        return result

    def move_rule(self, rule_id, step):
        """Move a rule one place up (-1) or down (+1); rules run top to bottom."""
        self._need('mail_rules')
        order = [r['id'] for r in self.rules()['rules']]
        if rule_id not in order or step not in (-1, 1):
            raise AppError('INVALID_RULE')
        i = order.index(rule_id)
        j = i + step
        if not 0 <= j < len(order):
            return {'rules': self.rules()['rules']}
        self._online(self.adapter.move_mail_rule, rule_id, order[j])
        order[i], order[j] = order[j], order[i]
        result = self.rules()
        if [r['id'] for r in result['rules']] != order:
            raise AppError('RULE_UNCONFIRMED')
        return result

    # 对已有邮件执行: the server says which inbox mail a saved rule matches (read-only listing);
    # the client then moves / marks them with the verified bulk calls, so the step can be undone.
    RULE_APPLY_LIMIT = 500

    def _rule_for_apply(self, rule_id):
        from coremail_desktop.protocol.rules import APPLY_ACTIONS
        self._need('rule_matches')
        rule = next((r for r in self.rules()['rules'] if r['id'] == rule_id), None)
        if rule is None:
            raise AppError('INVALID_RULE')
        inbox = next((f['id'] for f in (self._folders or self.folders()) if f['role'] == 'inbox'), '1')
        return rule, inbox, bool(rule['editable'] and rule['actions'] and all(a['type'] in APPLY_ACTIONS for a in rule['actions']))

    def _matches_page(self, rule_id, inbox, offset, limit):
        # The deployment answers an unknown rule id with the whole folder (analysis/rule-matches-shape-2026-10-26.json),
        # so a match count equal to the folder total is not trusted as a filtered list.
        page = self._online(self.adapter.rule_matches, rule_id, inbox, offset, limit)
        folder_total = getattr(self._online(self.adapter.list_messages, inbox, 0, 1), 'total', None)
        if page['total'] and folder_total is not None and page['total'] >= folder_total:
            raise AppError('RULE_MATCH_UNVERIFIED')
        return page

    def rule_matches(self, rule_id, limit=5):
        """How many inbox mails the rule matches now, and the newest few to show."""
        rule, inbox, applicable = self._rule_for_apply(rule_id)
        page = self._matches_page(rule_id, inbox, 0, max(1, min(int(limit), 100)))
        return {'total': page['total'], 'rows': [_summary_dict(m) for m in page['messages']], 'applicable': applicable,
                'folder': inbox, 'actions': rule['actions']}

    def apply_rule(self, rule_id):
        """Run a rule's move / mark-read / star actions on the inbox mail it matches (at most 500)."""
        rule, inbox, applicable = self._rule_for_apply(rule_id)
        if not applicable:
            raise AppError('RULE_NOT_APPLICABLE')
        rows = []
        while len(rows) < self.RULE_APPLY_LIMIT:
            page = self._matches_page(rule_id, inbox, len(rows), 100)
            rows += [_summary_dict(m) for m in page['messages']]
            if len(page['messages']) < 100 or len(rows) >= page['total']:
                break
        rows = rows[:self.RULE_APPLY_LIMIT]
        if not rows:
            return {'done': 0, 'failed': 0, 'folders': self._folders}
        self.cache.put_summaries(inbox, rows)
        ids = [r['id'] for r in rows]
        before = {r['id']: (r['fid'], bool(r['flags'].get('read')), bool(r['flags'].get('flagged'))) for r in rows}
        done, failed = set(ids), set()
        for action in rule['actions']:
            todo = [m for m in ids if m in done]
            for i in range(0, len(todo), 100):
                chunk = todo[i:i + 100]
                if action['type'] == 'move':
                    result = self.move(chunk, action['folder'])
                else:
                    result = self.set_flags(chunk, **({'read': True} if action['type'] == 'read' else {'flagged': True}))
                failed |= set(result['failed'])
                done -= set(result['failed'])
        self._rule_undo = {m: before[m] for m in done}
        return {'done': len(done), 'failed': len(failed), 'folders': self._folders}

    def undo_rule_apply(self):
        """Put the mail of the last 对已有邮件执行 back: folder, read and star as they were."""
        undo, self._rule_undo = self._rule_undo or {}, None
        if not undo:
            raise AppError('OPERATION_NOT_ALLOWED')
        for fid in {v[0] for v in undo.values()}:
            back = [m for m, v in undo.items() if v[0] == fid and (self.cache.summary(m) or {}).get('fid') != fid]
            for i in range(0, len(back), 100):
                self.move(back[i:i + 100], fid)
        for key, index in (('read', 1), ('flagged', 2)):
            ids = [m for m, v in undo.items() if not v[index] and (self.cache.summary(m) or {}).get('flags', {}).get(key)]
            for i in range(0, len(ids), 100):
                self.set_flags(ids[i:i + 100], **{key: False})
        return {'restored': len(undo), 'folders': self._folders}

    def auto_reply(self):
        from coremail_desktop.protocol.rules import autoreply_view
        self._need('auto_reply')
        attrs = self._online(self.adapter.auto_reply)
        return {**autoreply_view(attrs), 'zone': str(attrs.get('time_zone') or '')}

    def set_auto_reply(self, values):
        from coremail_desktop.protocol.rules import autoreply_server, autoreply_view
        self._need('auto_reply')
        attrs = autoreply_server(values, self._online(self.adapter.account_now))
        self._online(self.adapter.set_auto_reply, attrs)
        now = self.auto_reply()
        expected = autoreply_view(attrs)
        if any(now[k] != expected[k] for k in expected):
            raise AppError('AUTOREPLY_UNCONFIRMED')
        return now

    # Tags (标签) ------------------------------------------------------------------
    # The user's own mailbox only; shared mailboxes keep their tags in webmail.
    def tags(self, refresh=True):
        from coremail_desktop.protocol.rules import TAG_LIMIT, tags_view
        if not hasattr(self.adapter, 'list_tags'):
            return {'tags': [], 'limit': 0}
        cached = self.cache.get('tags')
        if refresh or cached is None:
            try:
                cached = tags_view(self._online(self.adapter.list_tags))
                self.cache.set('tags', cached)
            except AppError as error:
                if cached is None or error.code not in ('NETWORK_ERROR', 'TLS_ERROR'):
                    raise
        return {'tags': cached, 'limit': TAG_LIMIT}

    def save_tag(self, name, color, tag_id=None):
        from coremail_desktop.protocol.rules import TAG_LIMIT, clean_tag_name, new_tag_id, stored_color
        self._need('manage_tags')
        name = clean_tag_name(name)
        current = self.tags()['tags']
        if any(t['name'] == name and t['id'] != tag_id for t in current):
            raise AppError('TAG_EXISTS')
        attrs = {'name': name, 'color': stored_color(color)}
        if tag_id is None:
            if len(current) >= TAG_LIMIT:
                raise AppError('TAG_LIMIT')
            tag_id = new_tag_id({t['id'] for t in current})
            self._online(self.adapter.manage_tags, 'add', [[tag_id, attrs]])
        else:
            if not any(t['id'] == tag_id for t in current):
                raise AppError('INVALID_TAG')
            self._online(self.adapter.manage_tags, 'update', [[tag_id, attrs]])
        result = self.tags()
        saved = next((t for t in result['tags'] if t['id'] == tag_id), None)
        if saved is None or saved['name'] != name:
            raise AppError('TAG_UNCONFIRMED')
        return {**result, 'saved': tag_id}

    def delete_tag(self, tag_id):
        self._need('manage_tags')
        if not any(t['id'] == tag_id for t in self.tags()['tags']):
            raise AppError('INVALID_TAG')
        self._online(self.adapter.manage_tags, 'delete', [tag_id])
        result = self.tags()
        if any(t['id'] == tag_id for t in result['tags']):
            raise AppError('TAG_UNCONFIRMED')
        return result  # Cached rows lose the tag on their next list refresh; the page hides unknown ids.

    def tag_messages(self, ids, add=None, remove=None):
        """Apply and/or remove tags on messages of the user's own mailbox."""
        self._need('update_message_tags')
        ids = [ids] if isinstance(ids, str) else [str(m) for m in ids or []]
        add, remove = [str(t) for t in add or []], [str(t) for t in remove or []]
        known = {t['id'] for t in self.tags(refresh=False)['tags']}
        if not ids or any(self._locate(m)[1] for m in ids):
            raise AppError('OPERATION_NOT_ALLOWED')
        if not (add or remove) or set(add + remove) - known or set(add) & set(remove):
            raise AppError('INVALID_TAG')
        self._online(self.adapter.update_message_tags, ids, add, remove)
        for mid in ids:
            row = self.cache.summary(mid)
            if row is not None:
                tags = [t for t in row.get('tags') or [] if t not in remove]
                self.cache.update(mid, tags=tags + [t for t in add if t not in tags])
        return {'ids': ids, 'add': add, 'remove': remove}

    def tag_view(self, tag_id, offset=0):
        """A tag's mail across the user's folders (trash excluded), newest first."""
        self._need('tagged_messages')
        result = self._online(self.adapter.tagged_messages, str(tag_id), offset, 50)
        rows = [_summary_dict(item) for item in result['messages']]
        for fid in {r['fid'] for r in rows}:
            self.cache.put_summaries(fid, [r for r in rows if r['fid'] == fid])  # Never a complete window.
        total = result['total']
        return {'rows': rows, 'total': total, 'more': offset + len(rows) < total if total is not None else len(rows) == 50}

    # Meeting invitations (会议邀请) ------------------------------------------------
    def _invitation(self, mid, document):
        from coremail_desktop.mime.icalendar import find_invitation
        if document.encryption_state != 'none':
            return None
        if mid in self._invites:  # Read once per mail: reopening skips decrypting the source again.
            return self._invites[mid]
        raw = self.cache.get_body(mid)
        card = find_invitation(raw) if raw else None
        if raw:
            self._invites = {mid: card, **dict(list(self._invites.items())[:DOC_KEEP - 1])}
        return card

    def respond_invitation(self, mid, answer):
        """Accept / tentatively accept / decline: the server informs the organizer."""
        self._need('respond_invitation')
        remote, box = self._locate(mid)
        if box:
            raise AppError('OPERATION_NOT_ALLOWED')  # Shared mailboxes: answer in webmail.
        card = self._invitation(mid, self._document(mid))
        if not card or card['method'] != 'REQUEST' or card['cancelled']:
            raise AppError('INVITE_UNAVAILABLE')
        result = self._online(self.adapter.respond_invitation, remote, answer)
        answers = self.cache.get('inviteAnswers') or {}
        answers[mid] = answer
        self.cache.set('inviteAnswers', dict(list(answers.items())[-500:]))
        return result

    # AI 助手 ---------------------------------------------------------------------
    # Settings live in their own DPAPI file beside account.bin; the key never goes back
    # to the page. Called on the bridge's AI thread, so mail is read only from the cache.
    def _ai_path(self):
        return self.data_dir / 'ai.bin'

    def _ai_record(self):
        # Under the lock: never read ai.bin while _save_ai replaces it. A read that fails is
        # not cached, so a passing problem cannot turn into an empty record that a later
        # save writes back (losing the keys).
        with self._ai_lock:
            path = self._ai_path()
            try:
                st = path.stat()
                sig = (st.st_mtime_ns, st.st_size)
            except OSError:
                self._ai_rec_cache = None
                return {}
            cached = self._ai_rec_cache
            if cached is not None and cached[0] == sig:
                return copy.deepcopy(cached[1])  # Callers edit nested dicts (keys, usage): never the cached one.
            try:
                value = json.loads(self.protector.unprotect(path.read_bytes()).decode('utf-8'))
            except Exception:
                self._ai_rec_cache = None
                return {}
            value = value if isinstance(value, dict) else {}
            self._ai_rec_cache = (sig, value)
            return copy.deepcopy(value)

    def _save_ai(self, record):
        with self._ai_lock:
            path = self._ai_path()
            temporary = path.with_suffix('.' + uuid.uuid4().hex + '.tmp')
            try:
                temporary.write_bytes(self.protector.protect(json.dumps(record).encode('utf-8')))
                temporary.replace(path)  # Whole file or the old one: a reader never sees half.
            finally:
                temporary.unlink(missing_ok=True)
            try:
                st = path.stat()
                self._ai_rec_cache = ((st.st_mtime_ns, st.st_size), copy.deepcopy(record))
            except OSError:
                self._ai_rec_cache = None

    def ai_settings(self):
        from coremail_desktop.ai.client import DEFAULT_BASE_URL, DEFAULT_MODEL
        record = self._ai_record()
        usage = record.get('usage') or {}
        if usage.get('month') != datetime.now().strftime('%Y-%m'):
            usage = {}
        return {'baseUrl': record.get('baseUrl') or DEFAULT_BASE_URL, 'model': record.get('model') or DEFAULT_MODEL,
                'hasKey': bool(record.get('key')), 'ready': bool(record.get('key')) or self.ai_client is not None,
                'demo': self.ai_client is not None, 'usage': {'tokens': usage.get('tokens', 0), 'calls': usage.get('calls', 0)},
                'actions': record.get('actions') is not False}

    def set_ai_settings(self, base_url=None, model=None, key=None, clear_key=False, actions=None):
        from coremail_desktop.ai.client import DEFAULT_BASE_URL, check_base_url, check_key, check_model
        with self._ai_lock:
            record = self._ai_record()
            if base_url is not None:
                old, new = record.get('baseUrl') or DEFAULT_BASE_URL, check_base_url(base_url)
                if new != old:  # Each service keeps its own key: switching back brings it back.
                    keys = record.setdefault('keys', {})
                    if record.get('key'):
                        keys[old] = record['key']
                    record['key'] = keys.pop(new, '')
                record['baseUrl'] = new
            if model is not None:
                record['model'] = check_model(model)
            if clear_key:
                record['key'] = ''
            elif key:
                record['key'] = check_key(key)
            if isinstance(actions, bool):
                record['actions'] = actions
            self._save_ai(record)
        return self.ai_settings()

    def _ai(self):
        from coremail_desktop.ai.client import DEFAULT_BASE_URL, DEFAULT_MODEL, ChatClient
        if self.ai_client is not None:
            return self.ai_client
        record = self._ai_record()
        if not record.get('key'):
            raise AppError('AI_NOT_CONFIGURED')
        key = (record.get('baseUrl') or DEFAULT_BASE_URL, record.get('model') or DEFAULT_MODEL, record['key'])
        with self._ai_lock:
            if self._ai_cached is not None and self._ai_cached[0] == key:
                return self._ai_cached[1]
            if self._ai_cached is not None:
                try:
                    self._ai_cached[1].close()
                except Exception:
                    pass
                self._ai_cached = None
        client = ChatClient(*key)
        with self._ai_lock:
            self._ai_cached = (key, client)
        return client

    def _ai_call(self, messages, **kwargs):
        """One chat call, counted per month (tokens and calls only, never content)."""
        client, tokens = self._ai(), 0
        if 'temperature' in kwargs:
            kind = type(client)
            accepts = self._chat_temp_cache.get(kind)
            if accepts is None:
                accepts = 'temperature' in inspect.signature(client.chat).parameters
                self._chat_temp_cache[kind] = accepts
            if not accepts:
                kwargs.pop('temperature')  # A stand-in client without it.
        try:
            content, tokens = client.chat(messages, **kwargs)
            return content, tokens
        finally:
            self._count_ai(tokens, getattr(client, 'last_usage', None))

    def _count_ai(self, tokens, usage=None):
        with self._ai_lock:
            record = self._ai_record()
            month = datetime.now().strftime('%Y-%m')
            usage_rec = record.get('usage') if (record.get('usage') or {}).get('month') == month else {'month': month}
            usage_rec.update(tokens=usage_rec.get('tokens', 0) + tokens, calls=usage_rec.get('calls', 0) + 1)
            record['usage'] = usage_rec
            try:
                self._save_ai(record)
            except OSError:
                pass  # A blocked data folder must not hide the result.
            if isinstance(usage, dict) and self.memory is not None:
                harness.bump_feedback(
                    self.memory,
                    promptTokens=int(usage.get('prompt_tokens') or 0),
                    cachedTokens=int(usage.get('cached_tokens') or 0),
                )

    def _me(self):
        """The user's own display name and addresses, for 问鸿雁's 「我」."""
        return '、'.join(dict.fromkeys(v for v in (self.display_name, self.account, *self.identities) if v))

    def ai_models(self):
        """Model ids the configured service offers, for the settings drop-down."""
        client = self._ai()
        if not hasattr(client, 'models'):
            return [client.model] if getattr(client, 'model', '') else []  # Demo stand-in.
        return client.models()

    def ai_test(self):
        self._ai_call([{'role': 'user', 'content': '只回复一个字：好'}], max_tokens=5)
        return self.ai_settings()

    def summarize(self, mid, allow_encrypted=False, refresh=False):
        """「总结这封」. Decrypted mail goes to the AI service only when the user agreed
        for this message (allow_encrypted), and its summary is never kept."""
        from coremail_desktop.ai.attachments import attachment_texts
        from coremail_desktop.ai.summary import SUMMARY_TOKENS, SUMMARY_VERSION, build_messages, parse_summary
        mid = str(mid)
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        client = self._ai()  # Not configured: say so before touching the mail.
        model = getattr(client, 'model', '')
        document, encrypted = self._ai_document(mid, allow_encrypted)
        saved = self.cache.get('aiSummaries') or {}
        keep = self._ai_access(mid, document.encryption_state) == 'ok'  # Allowed once for all: kept like the decrypted body cache.
        if keep and not refresh and saved.get(mid, {}).get('v') == SUMMARY_VERSION:
            return {**saved[mid], 'cached': True}
        summary = self.cache.summary(mid) or {}
        messages = self._with_about(build_messages(document, summary.get('date') or '', self.display_name, [self.account or '', *self.identities],
                                                   attachment_texts(document, self.pdf_text)), seen=self._seen([document]))
        content, _ = self._ai_call(messages, max_tokens=SUMMARY_TOKENS, json_mode=True)
        result = {**parse_summary(content), 'model': model, 'at': datetime.now().strftime('%Y-%m-%d %H:%M'), 'encrypted': encrypted,
                  'v': SUMMARY_VERSION}
        if keep:
            saved.pop(mid, None)
            saved[mid] = result
            self.cache.set('aiSummaries', dict(list(saved.items())[-300:]))
        return result

    def _ai_document(self, mid, allow_encrypted):
        """The mail for an AI call -> (document, encrypted). Decrypted mail only when the
        user agreed for this message or once for all (ai_encrypted); never downloads (the
        AI thread only reads)."""
        if not self._local_only(mid) and mid not in self._docs and not self.cache.has_body(mid):
            raise AppError('AI_MAIL_UNAVAILABLE')  # Opening the mail downloads it; this thread never does.
        document = self._document(mid)
        self._ai_gate(mid, document, allow_encrypted)
        return document, document.encryption_state == 'decrypted'

    def _ai_access(self, mid, state, allowed=False):
        """'ok' / 'locked' / 'ask' for mid's body going to the AI service (ai/consent.py)."""
        from coremail_desktop.ai.consent import access
        return access(state, allowed, lambda: self._encrypted_ok(mid))

    def _ai_gate(self, mid, document, allowed=False):
        access = self._ai_access(mid, document.encryption_state, allowed)
        if access != 'ok':
            raise AppError('CERT_LOCKED' if access == 'locked' else 'AI_ENCRYPTED_CONFIRM')

    # 加密邮件与 AI: the company sets no limit (user, 2026-10-21), so one setting replaces
    # asking for every mail. Excluded folders and senders are still asked for each time.
    def ai_encrypted(self):
        value = (self.cache.get('aiEncrypted') if self.cache else None) or {}
        return {'allow': bool(value.get('allow')), 'folders': list(value.get('folders') or []), 'senders': list(value.get('senders') or [])}

    def set_ai_encrypted(self, allow=None, folders=None, senders=None):
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        setting = self.ai_encrypted()
        if allow is not None:
            setting['allow'] = bool(allow)
        if folders is not None:
            if not isinstance(folders, list) or len(folders) > 100 or not all(isinstance(f, str) and 0 < len(f) <= 200 for f in folders):
                raise AppError('UNDERSTAND_INVALID')
            setting['folders'] = list(dict.fromkeys(folders))
        if senders is not None:
            if not isinstance(senders, list) or len(senders) > 200 or not all(isinstance(s, str) for s in senders):
                raise AppError('UNDERSTAND_INVALID')
            clean = [s.strip().casefold() for s in senders if s.strip()]
            if not all(len(s) <= 200 and re.match(r'^(?:[^\s@]+@|@)[^\s@]+$', s) for s in clean):
                raise AppError('UNDERSTAND_INVALID')
            setting['senders'] = list(dict.fromkeys(clean))
        self.cache.set('aiEncrypted', setting)
        return setting

    def _encrypted_ok(self, mid):
        """Encrypted mail may go to the AI service without asking: allowed, and neither its
        folder (or a parent) nor its sender (address or @domain) is excluded."""
        setting = self.ai_encrypted()
        if not setting['allow']:
            return False
        row = (self.cache.summary(mid) if self.cache else None) or self._archive_summary(mid) or {}
        parents = {f['id']: f.get('parent') for f in self._folders or (self.cache.get('folders') if self.cache else None) or []}
        excluded, fid = set(setting['folders']), row.get('fid')
        for _ in range(MAX_FOLDER_DEPTH + 1):
            if not fid:
                break
            if fid in excluded:
                return False
            fid = parents.get(fid)
        sender = (row.get('fromEmail') or parseaddr(row.get('from') or '')[1]).casefold()
        return not any(sender == s or (s.startswith('@') and sender.endswith(s)) for s in setting['senders'])

    def _ai_stream(self, messages, progress, req, max_tokens):
        """A streamed call: text goes to progress({'req', 'delta'}) at most every 80 ms;
        cancel_ai() stops it. -> the whole text. Counted like _ai_call."""
        client, tokens, buffer, last = self._ai(), 0, [], [0.0]
        self._ai_cancel.clear()

        def flush():
            if buffer and progress:
                progress({'req': req, 'delta': ''.join(buffer)})
            buffer.clear()
            last[0] = time.monotonic()

        def delta(text):
            buffer.append(text)
            if time.monotonic() - last[0] >= 0.03:
                flush()
        try:
            if not hasattr(client, 'stream'):  # A stand-in without streaming: one piece.
                text, tokens = client.chat(messages, max_tokens=max_tokens)
                delta(text)
            else:
                text, tokens = client.stream(messages, delta, self._ai_cancel.is_set, max_tokens=max_tokens)
            return text
        finally:
            flush()
            self._count_ai(tokens)

    def cancel_ai(self):
        self._ai_cancel.set()
        return True

    # AI 写信 / 帮我起草回复 / 发送前检查 (ai/writing.py, ai/precheck.py) ----------
    def reply_ideas(self, mid, allow_encrypted=False):
        """2–3 directions to answer this mail ({label, hint})."""
        from email.utils import getaddresses
        from coremail_desktop.ai.writing import IDEA_TOKENS, idea_messages, mail_addresses, parse_ideas
        mid = str(mid)
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        self._ai()
        document, encrypted = self._ai_document(mid, allow_encrypted)
        content, _ = self._ai_call(self._with_about(idea_messages(document, (self.cache.summary(mid) or {}).get('date') or ''), seen=self._seen([document])),
                                   max_tokens=IDEA_TOKENS, json_mode=True)
        # An idea may write to an address the mail itself gives (not the sender's, not mine).
        sender = [a for _, a in getaddresses(list(document.headers.get('from', ())))]
        addresses = mail_addresses(document, [*sender, self.account or '', *self.identities])
        return {'ideas': parse_ideas(content, addresses), 'encrypted': encrypted}

    def _my_names(self):
        """The user's display name (and its parts: 'Wang Biao (王标)' -> 'Wang Biao', '王标') and
        addresses: a draft's trailing lines holding one are a signature (writing.tidy_draft)."""
        name = self.display_name or ''
        return [name, *(p.strip() for p in re.split(r'[()（）]', name)), self.account or '', *self.identities]

    def draft_reply(self, mid, idea='', note='', allow_encrypted=False, req='', progress=None):
        """The body of a reply in the chosen direction, streamed. Recipients, subject and
        encryption come from the ordinary reply; the AI only writes text."""
        from coremail_desktop.ai.writing import WRITE_TOKENS, draft_messages, tidy_draft
        mid = str(mid)
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        self._ai()
        document, _ = self._ai_document(mid, allow_encrypted)
        messages = self._with_about(draft_messages(document, idea, note, (self.cache.summary(mid) or {}).get('date') or ''), seen=self._seen([document]))
        return {'text': tidy_draft(self._ai_stream(messages, progress, str(req)[:40], WRITE_TOKENS), self._my_names())}

    def write_from_note(self, note, subject='', to=(), cc=(), mid='', how='new', allow_encrypted=False, rounds=(),
                        req='', progress=None):
        """口述成信: the user's words into a whole mail body, streamed. to/cc: addresses; only
        names and （同事）/（外部） go to the AI. mid: the mail being answered or forwarded —
        left out when it is not on this computer. rounds: [{'text', 'want'}] earlier versions
        and the user's 修改意见 on each, to go on from."""
        from coremail_desktop.ai.writing import WRITE_TOKENS, note_messages, tidy_draft
        if not all(isinstance(v, (list, tuple)) for v in (to, cc, rounds)) or not all(isinstance(r, dict) for r in rounds):
            raise AppError('AI_INVALID_INPUT')
        rounds = [(r.get('text'), r.get('want')) for r in rounds]
        self._ai()  # Not configured: say so before anything else.
        inside = set(self.internal_domains())
        who = lambda items: [f'{(p.get("name") or str(p.get("email") or "").partition("@")[0])[:80]}'
                             f'（{"同事" if str(p.get("email") or "").rpartition("@")[2].casefold() in inside else "外部"}）'
                             for p in items[:20] if isinstance(p, dict)]
        document, date = None, ''
        if mid and self.cache is not None:
            try:
                document, _ = self._ai_document(str(mid), allow_encrypted)
                date = (self.cache.summary(str(mid)) or {}).get('date') or ''
            except AppError as error:
                if error.code not in ('AI_MAIL_UNAVAILABLE', 'CERT_LOCKED'):
                    raise
        external = any(str(p.get('email') or '').rpartition('@')[2].casefold() not in inside
                       for p in [*to, *cc] if isinstance(p, dict) and p.get('email'))
        messages = self._with_about(note_messages(note, subject, who(to), who(cc), document, date, how, rounds, self._style_samples(external)),
                                    seen=self._seen([document] if document else [], [str(p.get('email') or '') for p in [*to, *cc] if isinstance(p, dict)],
                                                    subject if isinstance(subject, str) else ''))
        return {'text': tidy_draft(self._ai_stream(messages, progress, str(req)[:40], WRITE_TOKENS), self._my_names())}

    def _style_samples(self, external):
        """学习写作风格 (W6): what the user wrote in their latest sent mail to the same kind of
        people (外部 / 同事) — only mail already on this computer and not encrypted."""
        from coremail_desktop.ai.summary import visible_text
        from coremail_desktop.ai.writing import SAMPLES, style_sample
        sent = next((f['id'] for f in self._folders if f['role'] == 'sent'), '3')
        if self.cache is None:
            return []
        sent_rows = self.cache.summaries(str(sent), 0, 40)[0]
        sig_text = self.prefs().get('signature') or ''
        cache_key = (sent_rows[0]['id'] if sent_rows else None, len(sent_rows), sig_text)
        cached = self._style_cache.get(external)
        if cached is not None and cached[0] == cache_key:
            return list(cached[1])
        inside, signature = set(self.internal_domains()), visible_text(sig_text)
        samples = []
        for row in sent_rows:
            domains = {p['email'].rpartition('@')[2].casefold() for p in _people(row.get('to') or '') if p['email']}
            if not domains or bool(domains - inside) != external or not self.cache.has_body(row['id']):
                continue
            try:
                document = self._document(row['id'])
            except AppError:
                continue
            text = style_sample(document, signature) if document.encryption_state == 'none' else ''
            if text and text not in samples:
                samples.append(text)
            if len(samples) >= SAMPLES:
                break
        self._style_cache[external] = (cache_key, list(samples))
        return samples

    def style_tables(self, tables, again=False):
        """AI 优化表格: tables (the page's structure summaries, table/controller.js tbAiPayload) ->
        {plans: [{purpose, purposeLabel, theme, rows, cols, emphasis}]}. Each table's answer is kept
        by its summary, model and analysis version, so asking again about the same table gives the
        same layout; again=True asks anew."""
        from coremail_desktop.ai.tables import TABLE_TOKENS, cache_key, check_tables, parse_plans, table_messages
        tables = check_tables(tables)  # Bad input: say so before anything is sent.
        client = self._ai()
        keys = [cache_key(t, getattr(client, 'model', '')) for t in tables]
        stored = dict((self.cache.get('aiTablePlans', {}) if self.cache else {}) or {})
        missing = [n for n, k in enumerate(keys) if again or k not in stored]
        if missing:
            ask = [tables[n] for n in missing]
            content, _ = self._ai_call(table_messages(ask), max_tokens=TABLE_TOKENS * len(ask), json_mode=True, temperature=0)
            for n, plan in zip(missing, parse_plans(content, ask)):
                stored[keys[n]] = plan
            if self.cache:
                self.cache.set('aiTablePlans', dict(list(stored.items())[-300:]))
        return {'plans': [stored[k] for k in keys], 'cached': not missing}

    def precheck(self, text, to=(), recipients=()):
        """本机发送前检查 (no network): past dates, a greeting naming nobody in 主送, outside
        addresses in the body. to: [{'name','email'}]; recipients: every address."""
        from coremail_desktop.ai.precheck import check
        if not isinstance(text, str) or not isinstance(to, (list, tuple)) or not isinstance(recipients, (list, tuple)):
            raise AppError('AI_INVALID_INPUT')
        to = [{'name': str(p.get('name') or '')[:100], 'email': str(p.get('email') or '')[:320]}
              for p in to[:200] if isinstance(p, dict)]
        return {'issues': check(text[:50000], to, [str(r)[:320] for r in recipients[:500]], self.internal_domains(),
                                datetime.now().date())}

    # 总结整个会话 (ai/thread.py) ---------------------------------------------------
    def thread_ai_status(self, mid):
        """What 总结整个会话 needs first: the mail ids (oldest first, as sent to the AI), the
        ones not downloaded yet (the page opens them without marking read) and how many
        are encrypted. Runs on the mail thread (it may search the server and decrypt)."""
        from coremail_desktop.ai.thread import pick
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        rows = sorted(self.thread(str(mid))['rows'], key=lambda r: r.get('ts') or 0)
        rows, left_out = pick(rows)
        ids = [r['id'] for r in rows]
        missing = [m for m in ids if not self._local_only(m) and m not in self._docs and not self.cache.has_body(m)]
        encrypted = sum(1 for m in ids if m not in missing and self._ai_access(m, self._document(m).encryption_state) != 'ok')
        return {'ids': ids, 'missing': missing, 'encrypted': encrypted, 'leftOut': left_out}

    def summarize_thread(self, mid, allow_encrypted=False, refresh=False):
        """总结整个会话. Encrypted mail goes only with the user's consent (else it is named but
        left out); a result with encrypted mail in it is never kept."""
        from coremail_desktop.ai.thread import THREAD_TOKENS, build_messages, parse, pick, sender
        mid = str(mid)
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        client = self._ai()
        rows, left_out = pick(sorted(self.thread(mid)['rows'], key=lambda r: r.get('ts') or 0))
        if len(rows) < 2:
            raise AppError('AI_NOT_A_THREAD')
        key = ':'.join(r['id'] for r in rows)
        saved = self.cache.get('aiThreads') or {}
        if not refresh and key in saved:
            return {**saved[key], 'cached': True}
        mails, skipped = [], 0
        for row in rows:
            try:
                document, encrypted = self._ai_document(row['id'], allow_encrypted)
            except AppError as error:
                if error.code not in ('AI_ENCRYPTED_CONFIRM', 'CERT_LOCKED'):
                    raise
                mails.append({'id': row['id'], 'date': row.get('date') or '', 'document': None})
                skipped += 1
                continue
            mails.append({'id': row['id'], 'date': row.get('date') or '', 'document': document, 'encrypted': encrypted})
        content, _ = self._ai_call(self._with_about(build_messages(mails, left_out), seen=self._seen([m['document'] for m in mails])), max_tokens=THREAD_TOKENS, json_mode=True)
        result = parse(content, len(mails))
        for step in result['timeline']:
            mail = mails[step['n'] - 1]
            step.update(mid=mail['id'], date=str(mail['date'])[5:10], who=sender(mail['document']) if mail['document'] else '')
            del step['n']
        encrypted = any(m.get('encrypted') for m in mails)
        result.update(count=len(mails), leftOut=left_out, skipped=skipped, encrypted=encrypted,
                      model=getattr(client, 'model', ''), at=datetime.now().strftime('%Y-%m-%d %H:%M'))
        if not encrypted:
            saved.pop(key, None)
            saved[key] = result
            self.cache.set('aiThreads', dict(list(saved.items())[-100:]))
        return result

    # 问邮箱: the model searches the server and reads mail through read-only tools
    # (ai/tools.py). Runs on the AI thread; like the fast thread it only reads.
    # A conversation keeps its refs and earlier answers here, in memory, so a follow-up
    # can say "第二封"; the page only holds its id. Closing the app forgets it.
    CHATS = 3  # Conversations kept; the oldest goes first.

    def ask_mailbox(self, question, allow=(), progress=None, chat='', current='', redo=False, current_task=0):
        """allow: ids of encrypted mail the user agreed, for this question, to send.
        chat: the conversation to continue ('' starts one); current: the mail open in
        the reader; current_task: the task selected in 任务 (0: none); redo: answer the
        last question again (it replaces that turn)."""
        from coremail_desktop.ai.agent import ANSWER_TOKENS, ask
        from coremail_desktop.ai.tools import AssistantTools
        question = question.strip() if isinstance(question, str) else ''
        if not question or len(question) > 500 or not isinstance(allow, (list, tuple)) or len(allow) > 20 \
                or not isinstance(chat, str) or len(chat) > 40 or not isinstance(current, str) or len(current) > 200 \
                or type(current_task) is not int or not 0 <= current_task < 100000:
            raise AppError('INVALID_QUESTION')
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        client = self._ai()
        self._ask_cancel.clear()
        state = self._chats.get(chat) if chat else None
        restarted = bool(chat) and state is None
        if state is None:
            tools = AssistantTools(self._ask_search, self._document, self._ask_match, {},  # Folders: below, each question.
                                   pdf_text=self.pdf_text,
                                   archive=self._ask_archive if self._archive_on() else None, auto_allow=self._encrypted_ok,
                                   tasks=self._assist_tasks, task=self._assist_task, mine=self._assist_mine,
                                   pending=self._assist_pending if self._understand_on() else None, plan=self._assist_preview,
                                   thread=self._assist_thread, groups=self._assist_groups,
                                   memory=self._memory_search if self._understand_on() else None,
                                   followups=self.followups if self._understand_on() else None,
                                   about=self._about_known if self.memory is not None else None,
                                   notes=self._note_read if self.memory is not None else None,
                                   save_note=self._note_write if self.memory is not None else None)
            chat, state = uuid.uuid4().hex[:16], {'tools': tools, 'turns': [], 'shown': []}
            while len(self._chats) >= self.CHATS:
                self._chats.pop(next(iter(self._chats)))
            self._chats[chat] = state
        tools = state['tools']
        tools.begin({str(m) for m in allow}, question=question)
        tools.allow_actions(self._ai_record().get('actions') is not False)  # 设置 → 允许 AI 提议邮件操作 (A3), on by default.
        known = self._folders or self.cache.get('folders') or []  # Folders made since the conversation began count too.
        tools.folders.update(names={f['id']: f['name'] for f in known}, targets=[{'id': f['id'], 'name': f['name'], 'role': f.get('role')} for f in known],
                             **{f['role']: f['id'] for f in known if f.get('role') in ('inbox', 'sent', 'trash')})
        turns = state['turns'][:-1] if redo else state['turns']
        row = self.cache.summary(current) if current else None
        here = tools.add(row) if row else None
        task_here = None
        if current_task:
            try:
                task_here = tools.add_task(self._assist_task(current_task)['task'])
            except AppError as error:
                if error.code != 'TASK_NOT_FOUND':
                    raise

        def call(messages, specs):
            tokens = 0
            try:
                message, tokens = client.complete(messages, tools=specs, max_tokens=ANSWER_TOKENS)
                return message
            finally:
                self._count_ai(tokens, getattr(client, 'last_usage', None))
        tools.note_refs = {}
        to = row.get('to') if row else ''
        seen = self._seen(addresses=[a for _, a in getaddresses([str(row.get('from') or ''), ', '.join(map(str, to)) if isinstance(to, (list, tuple)) else str(to or '')])]
                          + [row.get('fromEmail') or ''], text=row.get('subject') or '') if row else None
        result = ask(question, call, tools, progress or (lambda step: None), self._ask_cancel.is_set,
                     today=datetime.now().strftime('%Y-%m-%d'), history=turns, known=state['shown'], current=here,
                     current_task=task_here, me=self._me(), about=self._about(numbered=True, seen=seen, refs_out=tools.note_refs),
                     repair=True)
        if self.memory is not None:
            harness.bump_feedback(
                self.memory,
                proposals=len(result.get('plans') or ()),
                askRepaired=1 if result.get('repaired') else 0,
            )
        state['turns'] = turns + [(question, result['answer'])]
        refs = [s['ref'] for s in result['sources']] + [t['ref'] for t in result['tasks']]
        state['shown'] = ([r for r in state['shown'] if r not in refs] + refs)[-60:]
        result['plans'] = [self._keep_plan(p, chat, question, len(state['turns'])) for p in result.get('plans', [])]
        return {**result, 'model': getattr(client, 'model', ''), 'chat': chat, 'turn': len(state['turns']), 'restarted': restarted}

    # 助理 plans (W2): a proposal is kept here and runs only when the page sends its id back
    # (执行). A newer plan of the same conversation for the same task replaces an older one.
    PLAN_TTL = 30 * 60
    PLANS = 20

    def _keep_plan(self, plan, chat, question, turn):
        """-> what the page sees of a plan: its id and preview (task operations) or the
        draft's view (names and domains, never addresses)."""
        now = time.monotonic()
        kind = plan.get('kind', 'tasks')
        ids = {a.get('id') for a in plan['actions'] if a.get('id')} if kind == 'tasks' else set()
        for key, old in list(self._plans.items()):
            if now - old['at'] > self.PLAN_TTL or old['chat'] == chat and old['ids'] & ids:
                self._plans.pop(key)
        while len(self._plans) >= self.PLANS:
            self._plans.pop(next(iter(self._plans)))
        key = uuid.uuid4().hex[:16]
        self._plans[key] = {**plan, 'kind': kind, 'ids': ids, 'chat': chat, 'turn': turn, 'basis': question, 'at': now}
        if kind == 'draft':
            return {'id': key, 'ref': plan['ref'], 'kind': kind, 'summary': plan['summary'], 'draft': self._draft_view(plan)}
        if kind == 'link':
            return {'id': key, 'ref': plan['ref'], 'kind': kind, 'summary': plan['summary'],
                    'link': {'task': plan['task'], 'mails': [{k: m[k] for k in ('mid', 'subject', 'fromName', 'date')} for m in plan['mails']]}}
        if kind == 'remember':
            from coremail_desktop.memory.profile import GROUPS
            return {'id': key, 'ref': plan['ref'], 'kind': kind, 'summary': plan['summary'],
                    'remember': {'items': [{'group': GROUPS[i['group']][0], 'text': i['text'], 'was': i['was']} for i in plan['items']]}}
        if kind == 'mail':
            return {'id': key, 'ref': plan['ref'], 'kind': kind, 'summary': plan['summary'], 'basis': question[:200],
                    'mail': {'op': plan['op'], 'what': plan['what'], 'count': len(plan['mids']), 'folder': plan['folderName'],
                             'samples': plan['samples'], 'skipped': plan['skipped'], 'local': plan['local']}}
        return {'id': key, 'ref': plan['ref'], 'kind': kind, 'summary': plan['summary'], 'preview': plan['preview']}

    def _chat_note(self, entry, note):
        """The conversation learns what the user did with a plan of its turn."""
        state = self._chats.get(entry['chat'])
        if state and 0 < entry['turn'] <= len(state['turns']):
            asked, answered = state['turns'][entry['turn'] - 1]
            state['turns'][entry['turn'] - 1] = (asked, answered + note)

    def _plan_entry(self, plan, kind):
        entry = self._plans.get(plan) if isinstance(plan, str) else None
        if entry is None or entry['kind'] != kind or time.monotonic() - entry['at'] > self.PLAN_TTL:
            raise AppError('AI_PLAN_EXPIRED')
        return entry

    def assistant_plan_run(self, plan, picks=None):
        """执行 on a plan card: its operations through run_plan, as the task center's command
        box does; the conversation learns it ran, so a follow-up does not propose it again.
        picks: the indexes the user left ticked (all when None); a new task's #N1 left out
        makes the operations naming it fail rather than run half-done."""
        entry = self._plan_entry(plan, 'tasks')
        actions = entry['actions']
        if picks is not None:
            if not isinstance(picks, list) or not picks or any(type(i) is not int or not 0 <= i < len(actions) for i in picks):
                raise AppError('TASK_INVALID')
            actions = [a for i, a in enumerate(actions) if i in set(picks)]
        self._plans.pop(plan)
        result = self._tasks().run_plan(actions, entry['basis'])
        if self.memory is not None and result['done']:
            harness.bump_feedback(self.memory, plansAccepted=1)
        done = '、'.join(f'#{d["id"]}' for d in result['done']) or '无'
        left = len(entry['actions']) - len(actions)
        self._chat_note(entry, f'\n（用户已确认执行计划 {entry["ref"]}：成功 {len(result["done"])} 项（{done}），失败 {len(result["failed"])} 项'
                               + (f'，没有勾选 {left} 项' if left else '') + '。）')
        # 提醒回信 (W4): which done operations may deserve a reply; the page asks assistant_nudge.
        actions = {a.get('id'): a for a in entry['actions']}
        told = [(d['id'], what) for d in result['done'] if (what := self._nudge_what(actions.get(d['id'], d)))]
        result['nudge'] = ''
        if told:
            result['nudge'] = uuid.uuid4().hex[:16]
            self._plans[result['nudge']] = {'kind': 'nudge', 'ids': set(), 'chat': entry['chat'], 'turn': entry['turn'],
                                            'ref': entry['ref'], 'basis': entry['basis'], 'told': dict(told), 'at': time.monotonic()}
        return self._unblocked(result, [d['id'] for d in result['done']])

    # 操作类工具 (A3): a mail plan runs through the list's batch methods (set_flags, move,
    # delete); what each mail was before is kept for 撤销, once, for as long as a plan lives.
    def assistant_mail_run(self, plan):
        from coremail_desktop.ai.tools import MAIL_PLAN_LIMIT
        entry = self._plan_entry(plan, 'mail')
        if len(entry['mids']) > MAIL_PLAN_LIMIT:
            raise AppError('AI_PLAN_TOO_LARGE')
        self._plans.pop(plan)
        mids, op = list(entry['mids']), entry['op']
        before = {m: self.cache.summary(m) or {} for m in mids}
        if op in ('read', 'unread'):
            result = self.set_flags(mids, read=op == 'read')
        elif op in ('flag', 'unflag'):
            result = self.set_flags(mids, flagged=op == 'flag')
        elif op == 'move':
            result = self.move(mids, entry['folder'])
        else:
            result = self.delete(mids)
        done = result['done']
        if self.memory is not None and done:
            harness.bump_feedback(self.memory, plansAccepted=1)
        self._chat_note(entry, f'\n（用户已执行计划 {entry["ref"]}：{entry["what"]} {len(done)} 封' +
                        (f'，{len(result["failed"])} 封未完成' if result['failed'] else '') + '。）')
        undo = ''
        if done:
            undo = uuid.uuid4().hex[:16]
            key = 'flagged' if op in ('flag', 'unflag') else 'read'
            was = {m: (str(before[m].get('fid') or '') if op in ('move', 'trash') else (before[m].get('flags') or {}).get(key)) for m in done}
            self._plans[undo] = {'kind': 'undo', 'ids': set(), 'chat': entry['chat'], 'turn': entry['turn'], 'ref': entry['ref'],
                                 'op': op, 'was': was, 'at': time.monotonic()}
        return {'done': done, 'failed': result['failed'], 'folders': result['folders'], 'shared': result['shared'], 'undo': undo}

    def assistant_mail_undo(self, undo):
        """撤销: each mail back where it was (folder) or as it was (read, star); once."""
        entry = self._plan_entry(undo, 'undo')
        self._plans.pop(undo)
        groups = {}
        for mid, was in entry['was'].items():
            if was is not None and was != '':
                groups.setdefault(was, []).append(mid)
        done, failed, result = [], [], {'folders': self._folders, 'shared': list(self._shared.values())}
        for was, mids in groups.items():
            if entry['op'] in ('move', 'trash'):
                result = self.move(mids, was)
            else:
                result = self.set_flags(mids, **{'flagged' if entry['op'] in ('flag', 'unflag') else 'read': bool(was)})
            done += result['done']
            failed += result['failed']
        self._chat_note(entry, f'\n（用户已撤销计划 {entry["ref"]}：{len(done)} 封已恢复。）')
        if self.memory is not None and done:
            harness.bump_feedback(self.memory, plansUndone=1)
        return {'done': done, 'failed': failed, 'folders': result['folders'], 'shared': result['shared']}

    def ai_feedback_stats(self):
        """Aggregated privacy-safe Harness feedback counters (counts and hit rates only)."""
        return harness.feedback_stats(self.memory)

    # 提醒回信 (W4, 4.4): after a confirmed plan completes a task, changes its status or adds
    # progress, one line asks whether to tell the other side — decided here, without the AI:
    # the task's conversation ends with someone else's mail the user has not answered. 「不用」
    # (or a reply sent from a draft card) holds until that conversation's last mail changes.
    @staticmethod
    def _nudge_what(action):
        """-> (what to tell, the points) for a done operation, or None."""
        op, fields = action.get('op'), action.get('fields') or {}
        status = f'状态已改为「{fields["status"]}」' if fields.get('status') else ''
        if op == 'complete':
            return '已完成', [action['note']] if action.get('note') else []
        if op == 'cancel':
            return '已取消', [action['reason']] if action.get('reason') else []
        if op == 'reopen':
            return '已重新打开', [action['reason']] if action.get('reason') else []
        if op == 'progress':
            return status or '最新进展', [p for p in (action.get('text'), fields.get('blockers')) if p]
        if op == 'update' and status:
            return status, [fields['blockers']] if fields.get('blockers') else []
        return None

    def assistant_nudge(self, nudge):
        """-> {'text', 'plan'} (a draft plan replying to the conversation's last mail) for the
        first task of a run whose conversation waits on the user, or None. Asked once."""
        entry = self._plan_entry(nudge, 'nudge')
        self._plans.pop(nudge)
        for task_id, (what, points) in entry['told'].items():
            try:
                rows = self._assist_thread(task_id)['rows']
            except AppError:
                continue
            last = rows[-1] if rows else None
            if not last or last['mine'] or self._tasks().store.get(f'assist_nudge:{int(task_id)}', '') == last['id']:
                continue
            state = self._chats.get(entry['chat'])
            mref = state['tools'].add(last) if state else ''
            sender = last.get('fromEmail') or parseaddr(last.get('from') or '')[1]
            name = last.get('fromName') or parseaddr(last.get('from') or '')[0] or sender.partition('@')[0] or '对方'
            people = sorted({p['email'].casefold() for r in rows for p in r['people']})
            plan = {'ref': entry['ref'] + '·回信', 'kind': 'draft', 'summary': f'回复《{last.get("subject") or "（无主题）"}》', 'actions': [],
                    'reply': True, 'mid': last['id'], 'mode': 'reply', 'group': '', 'task': task_id, 'people': people, 'nudge': True,
                    'subject': last.get('subject') or '', 'purpose': f'告知{what}', 'points': [str(p)[:120] for p in points][:8],
                    'mail': {'ref': mref, 'subject': last.get('subject') or '（无主题）', 'fromName': name,
                             'domain': sender.rpartition('@')[2], 'date': str(last.get('date') or '')[:16]}}
            self._chat_note(entry, f'\n（助理提醒：#{task_id} 的会话最后一封是{name}发的，用户还没回；已提议回一封告知{what}。）')
            return {'text': f'最后一封是{name} {str(last.get("date") or "")[5:10]} 发的，你还没回。要回一封告诉对方{what}吗？',
                    'task': task_id, 'plan': self._keep_plan(plan, entry['chat'], entry['basis'], entry['turn'])}
        return None

    def assistant_nudge_dismiss(self, plan):
        """「不用」 on a reminder: not again for this task until its conversation's last mail changes."""
        entry = self._plan_entry(plan, 'draft')
        if not entry.get('nudge'):
            raise AppError('AI_PLAN_EXPIRED')
        self._plans.pop(plan)
        self._tasks().store.set(f'assist_nudge:{int(entry["task"])}', entry['mid'])  # Only the mail's id.
        return True

    def assistant_remember_run(self, plan, picks=None):
        """记住 on a 关于我 card (Me2): the lines left ticked (all when None), the user's own
        words, kept at once (by 'user'); what each updates is kept as past."""
        from coremail_desktop.memory.profile import entry, keep_one, same, state
        card = self._plan_entry(plan, 'remember')
        lines = card['items']
        if picks is not None:
            if not isinstance(picks, list) or not picks or any(type(i) is not int or not 0 <= i < len(lines) for i in picks):
                raise AppError('AI_INVALID_INPUT')
            lines = [lines[i] for i in dict.fromkeys(picks)]
        items = self._profile_items()
        for line in lines:
            if any(state(e) == 'current' and e['group'] == line['group'] and same(e['text'], line['text']) for e in items):
                continue
            made = entry(line['group'], line['text'], 'user', 'chat', state='pending')
            if line['replaces']:
                made['replaces'] = line['replaces']
            items = keep_one(items + [made], made['id'], by='user')
        self._memory().set('profile', items)
        self._plans.pop(plan)
        self._chat_note(card, '\n（用户已记住：' + '；'.join(line['text'] for line in lines) + '）')
        return {'kept': len(lines)}

    def _about_known(self):
        """问鸿雁's remember_me: {'A1': {'id', 'text'}}, as the numbered profile it was sent."""
        from coremail_desktop.memory.profile import entries, refs
        try:
            items = {e['id']: e for e in entries(self.memory.get('profile'))}
            return {ref: {'id': i, 'text': items[i]['text']} for ref, i in refs(list(items.values())).items()}
        except AppError:
            return {}

    def assistant_link_run(self, plan, picks):
        """关联 on a candidates card (W4): the picked mails linked to the task by hand's path."""
        entry = self._plan_entry(plan, 'link')
        if not isinstance(picks, list) or not picks or any(type(i) is not int or not 0 <= i < len(entry['mails']) for i in picks):
            raise AppError('AI_INVALID_INPUT')
        self._plans.pop(plan)
        for i in dict.fromkeys(picks):
            self.task_link(entry['task'], entry['mails'][i]['mid'])
        refs = '、'.join(entry['mails'][i]['ref'] for i in dict.fromkeys(picks))
        self._chat_note(entry, f'\n（用户已关联 {refs} 到任务 #{entry["task"]}。）')
        return {'task': entry['task'], 'linked': len(set(picks))}

    # 助理·起草 (W3): the task's conversation, recipient groups ranked by overlap with it,
    # and a draft plan the page turns into a composer. The AI writes only the body; the
    # recipients come from the ordinary reply, a group or contacts the tools returned.
    def _assist_thread(self, task_id):
        """The conversations of the task's linked mail, oldest first; each row with
        'mine' (the user sent it) and 'people' (everyone on it but the user)."""
        own = {a.casefold() for a in [self.account or '', *self.identities] if a}
        rows = {}
        for link in self._tasks().get(task_id)['links']:
            mid = str(link.get('mid') or '')
            if not mid or not self.cache.summary(mid):
                continue
            try:
                found = self.thread(mid)['rows']
            except AppError:
                found = [self.cache.summary(mid)]
            rows.update((r['id'], r) for r in found)
        out = []
        for r in sorted(rows.values(), key=lambda r: r.get('ts') or 0):
            to = r.get('to')
            to = ', '.join(map(str, to)) if isinstance(to, (list, tuple)) else str(to or '')
            sender = (r.get('fromEmail') or parseaddr(r.get('from') or '')[1]).casefold()
            people = [{'name': n.strip().strip('"\'') or a.partition('@')[0], 'email': a}
                      for n, a in getaddresses([str(r.get('from') or ''), to]) if '@' in a and a.casefold() not in own]
            out.append({**r, 'mine': sender in own, 'people': people})
        return {'rows': out, 'internal': set(self.internal_domains())}

    def _assist_groups(self, addresses=()):
        """Recipient groups without addresses: name, size, 主送/抄送, domains, how many are
        outside the company and how many are on the conversation; most overlap first."""
        internal, near = set(self.internal_domains()), {a.casefold() for a in addresses}
        out = []
        for g in self.cache.get('recipient_groups', []):
            emails = [m['email'].casefold() for m in g['members']]
            out.append({'id': g['id'], 'name': g['name'], 'count': len(emails), 'to': sum(m['field'] == 'to' for m in g['members']),
                        'cc': sum(m['field'] == 'cc' for m in g['members']),
                        'domains': sorted({e.rpartition('@')[2] for e in emails})[:5],
                        'external': sum(e.rpartition('@')[2] not in internal for e in emails), 'overlap': len(near & set(emails))})
        return sorted(out, key=lambda g: (-g['overlap'], g['name'].casefold()))

    def _remembered_group(self, task_id):
        try:
            return self._tasks().store.get(f'assist_group:{int(task_id)}', '') if task_id else ''
        except AppError:
            return ''

    def _draft_view(self, plan):
        internal = set(self.internal_domains())
        groups = self._assist_groups(plan.get('people', ()))
        known = {g['id'] for g in groups}
        default = next((g for g in (plan.get('group'), self._remembered_group(plan.get('task'))) if g in known), '')
        view = {'reply': plan['reply'], 'subject': plan['subject'], 'purpose': plan['purpose'], 'points': plan['points'],
                'task': plan.get('task') or 0, 'group': default, 'groups': groups[:50], 'scheduleAt': plan.get('scheduleAt')}
        if plan['reply']:
            view.update(mail=plan['mail'], mode=plan['mode'])
        else:
            view['contacts'] = [{'name': c['name'], 'domain': c['email'].rpartition('@')[2],
                                 'external': c['email'].rpartition('@')[2].casefold() not in internal} for c in plan['contacts']]
        return view

    def assistant_draft_compose(self, plan, target='reply', keep_sender=False, contacts=None):
        """起草 on a draft card -> a composer value. target: 'reply' / 'reply_all' (a reply)
        or '' (a new mail), or a group id; contacts: indexes of the plan's contacts kept
        (new mail). With a group, 主送/抄送 are the group's (keep_sender: the original
        sender stays in 主送); subject, quote and threading stay the reply's."""
        entry = self._plan_entry(plan, 'draft')
        groups = {g['id'] for g in self.cache.get('recipient_groups', [])}
        group = target if isinstance(target, str) and target in groups else ''
        if not group and target not in (('reply', 'reply_all') if entry['reply'] else ('',)):
            raise AppError('GROUP_NOT_FOUND')
        if entry['reply']:
            value = self.compose('reply_all' if target == 'reply_all' else 'reply', entry['mid'])
            if group:
                lists = self.apply_recipient_groups([group], to=value['to'][:1] if keep_sender is True else [], cc=[])
                value.update(to=lists['to'], cc=lists['cc'])
        else:
            if contacts is None:
                contacts = list(range(len(entry['contacts'])))
            if not isinstance(contacts, list) or any(type(i) is not int or not 0 <= i < len(entry['contacts']) for i in contacts):
                raise AppError('AI_INVALID_INPUT')
            named = lambda c: f'"{c["name"]}" <{c["email"]}>' if c['name'] else c['email']
            value = {**self.compose('new'), 'to': [named(entry['contacts'][i]) for i in dict.fromkeys(contacts)], 'subject': entry['subject']}
            if group:
                lists = self.apply_recipient_groups([group], to=value['to'], cc=[])
                value.update(to=lists['to'], cc=lists['cc'])
        if entry.get('task') and (group or entry['reply']):
            try:
                self._tasks().store.set(f'assist_group:{int(entry["task"])}', group)  # Only the group's id.
            except AppError:
                pass
        entry['sentTo'] = [parseaddr(a)[0] or parseaddr(a)[1].partition('@')[0] for a in value['to']][:3]
        if entry.get('scheduleAt'):  # 定时 on the draft only (A3): the user still presses 发送.
            value['scheduleAt'] = entry['scheduleAt']
        return {**value, 'assist': True, 'assistPlan': plan}  # The draft remembers it (发后跟进).

    def assistant_draft_write(self, plan, points=None, allow_encrypted=False, req='', progress=None):
        """The body of a draft plan, streamed: a reply to its mail, or a new mail from the
        task. points: the card's edited points (else the plan's)."""
        from coremail_desktop.ai.writing import WRITE_TOKENS, clean_points, draft_messages, new_messages, tidy_draft
        entry = self._plan_entry(plan, 'draft')
        points = clean_points(points) if points is not None else entry['points']
        self._ai()
        if entry['reply']:
            document, _ = self._ai_document(entry['mid'], allow_encrypted)
            messages = draft_messages(document, entry['purpose'], '', (self.cache.summary(entry['mid']) or {}).get('date') or '', points)
        else:
            task = self._tasks().store.tasks.get(entry.get('task')) if entry.get('task') else None
            from coremail_desktop.tasks.center import _shown
            fields = {k: str(_shown(task[k]))[:600] for k in ('system', 'content', 'latest', 'next') if task and task.get(k)}
            messages = new_messages(entry['purpose'], points, [c['name'] for c in entry['contacts']], fields)
        seen = self._seen([document], text=entry['purpose']) if entry['reply'] else             self._seen(addresses=[c['email'] for c in entry['contacts']], text=' '.join((entry['subject'], fields.get('system', ''))))
        messages = self._with_about(messages, seen=seen)
        return {'text': tidy_draft(self._ai_stream(messages, progress, str(req)[:40], WRITE_TOKENS), self._my_names())}

    def assistant_sent(self, plan):
        """A drafted mail went out (sent or queued): a progress line proposed for its task,
        as a plan to confirm (Q5: never written by itself). None without a task."""
        from coremail_desktop.tasks.assistant import check_actions
        entry = self._plan_entry(plan, 'draft')
        if entry.get('sent') or not entry.get('task'):
            return None
        entry['sent'] = True
        self._chat_note(entry, f'\n（用户已发出按计划 {entry["ref"]} 起草的邮件。）')
        if entry['reply']:  # Answered: no reminder about that mail (the sent copy may not be listed yet).
            self._tasks().store.set(f'assist_nudge:{int(entry["task"])}', entry['mid'])
        names = '、'.join(n for n in entry.get('sentTo') or [] if n) or '对方'
        text = f'已发邮件给{names}：{entry["purpose"]}。' if entry['purpose'] else f'已发邮件给{names}。'
        actions = check_actions([{'op': 'progress', 'id': int(entry['task']), 'text': text}])
        return self._keep_plan({'ref': entry['ref'] + '′', 'summary': '记一条进展', 'actions': actions,
                                'preview': self._assist_preview(actions)}, entry['chat'], entry['basis'], 0)

    def _assist_preview(self, actions):
        """plan_tasks: each operation checked like the task center's preview, nothing written."""
        preview = self._tasks().preview(actions)
        return preview

    def cancel_ask(self):
        self._ask_cancel.set()
        return True

    # 个人工作助理 (W1): what the conversation may read of the task center and 要我做.
    def _assist_tasks(self, view, query):
        from coremail_desktop.tasks.center import _shown
        from coremail_desktop.tasks.rules import FIELDS
        center = self._tasks()
        return [{**{f: _shown(center.store.tasks[r['id']][f]) for f in FIELDS}, 'overdue': r['overdue']}
                for r in center.overview(view, query)['rows']]

    def _assist_task(self, task_id):
        d = self._tasks().get(task_id)
        for link in d['links']:
            link['row'] = self.cache.summary(str(link['mid'])) if link.get('mid') else None
        return d

    def _assist_mine(self, task):
        """需要我做 (Q1): no owner, the default owner (the user), or the user's name in it."""
        from coremail_desktop.tasks.rules import OWNER_DEFAULT
        owner = str(task.get('owner') or '').strip()
        names = [n for n in (self.display_name, (self.account or '').partition('@')[0]) if n]
        return not owner or OWNER_DEFAULT in owner or any(n.casefold() in owner.casefold() for n in names)

    def _assist_pending(self):
        """要我做, without the mail already linked to a task."""
        linked = {str(link.get('mid')) for link in self._tasks().store.links() if link.get('mid')}
        return [r for r in self.understand_view('act')['rows'] if str(r['id']) not in linked]

    def _ask_search(self, pattern, offset, limit, filters):
        found = self._online(self.adapter.search_messages, pattern, offset, limit, filters=filters, snippet=True)
        rows = [_summary_dict(item) for item in found['messages']]
        fresh = [r for r in rows if not self.cache.summary(r['id'])]
        for fid in {str(r['fid']) for r in fresh}:  # So a source card opens like any listed mail.
            self.cache.put_summaries(fid, [r for r in fresh if str(r['fid']) == fid])
        return {'rows': rows, 'total': found['total']}

    def _ask_archive(self, pattern, offset, limit, filters):
        rows, total = self._catalog().search(pattern.split(), sender=filters.get('from', ''),
                                             since=date_ts(filters['since']) if filters.get('since') else None,
                                             until=date_ts(filters['until']) + 86400 if filters.get('until') else None,
                                             limit=offset + limit)
        return {'rows': rows[offset:offset + limit], 'total': total}

    def _ask_match(self, name):
        return self._online(self.adapter.match_contacts, name, 5) if hasattr(self.adapter, 'match_contacts') else []

    # 本机只读 MCP 服务 (X1, mcp/) ----------------------------------------------------
    # 设置 → 允许本机 AI 工具读取邮箱: off by default. On, the key in mcp.key (DPAPI) lets a
    # relay started by an AI tool on this computer use the 问邮箱 tools, read-only.
    def _mcp_path(self):
        from coremail_desktop.mcp.server import KEY_FILE
        return self.data_dir / KEY_FILE

    def mcp_record(self):
        """{'pipe', 'key'} while MCP is on, else None (the shell listens only then)."""
        if self.feature_hidden('ask.mcp'):
            return None
        try:
            return json.loads(self.protector.unprotect(self._mcp_path().read_bytes()).decode('utf-8'))
        except (OSError, ValueError, AppError):
            return None

    def mcp_status(self):
        """On or off, the command that adds the relay to Claude Code, and this run's use."""
        import sys
        # The installed (base) Python, never a venv's: endpoint protection may refuse the pipe
        # to .venv\Scripts\python.exe. The relay needs the standard library only.
        root = Path(__file__).resolve().parents[2]
        python = Path(sys.base_prefix) / 'python.exe'
        python = python if python.is_file() else Path(sys.executable).with_name('python.exe')
        command = '' if getattr(sys, 'frozen', False) else (
            f'claude mcp add hongyan --scope user -e PYTHONPATH="{root}" -e HONGYAN_DATA_DIR="{self.data_dir.resolve()}"'
            f' -- "{python}" -m coremail_desktop.mcp')
        return {'enabled': self.mcp_record() is not None, 'command': command, **self._mcp_use}

    def set_mcp(self, enabled):
        if type(enabled) is not bool:
            raise AppError('AI_INVALID_INPUT')
        from coremail_desktop.mcp.server import new_key
        if enabled and self.mcp_record() is None:
            self._mcp_path().write_bytes(self.protector.protect(json.dumps(new_key()).encode('utf-8')))
        elif not enabled:
            self._mcp_path().unlink(missing_ok=True)
            self._mcp_tools = None
        return self.mcp_status()

    def mcp_answer(self, message):
        """One MCP message from the relay (runs on the AI thread) -> the response or None."""
        from coremail_desktop import __version__
        from coremail_desktop.ai.tools import MCP_SPECS
        from coremail_desktop.mcp.server import handle, mcp_specs
        return handle(message, lambda: mcp_specs(MCP_SPECS), self._mcp_call, __version__)

    def _mcp_call(self, name, arguments):
        from coremail_desktop.ai.tools import MCP_SPECS, AssistantTools
        if self.mcp_record() is None or self.cache is None:
            code = 'MCP_OFF' if self.cache is not None else 'NOT_AUTHENTICATED'
            return {'code': code}, True
        if name not in {s['function']['name'] for s in MCP_SPECS}:
            return {'error': '没有这个工具'}, True  # Drafting, plans and mail operations stay inside the app.
        if self._mcp_tools is None:
            self._mcp_tools = AssistantTools(self._ask_search, self._document, self._ask_match, {}, pdf_text=self.pdf_text,
                                             archive=self._ask_archive if self._archive_on() else None, auto_allow=self._encrypted_ok,
                                             tasks=self._assist_tasks, task=self._assist_task, mine=self._assist_mine)
        tools = self._mcp_tools
        tools.begin()
        known = self._folders or self.cache.get('folders') or []
        tools.folders.update(names={f['id']: f['name'] for f in known}, **{f['role']: f['id'] for f in known if f.get('role') in ('inbox', 'sent')})
        try:
            result, _ = tools.run(name, json.dumps(arguments, ensure_ascii=False))
        except AppError as error:
            return {'code': error.code}, True
        self._mcp_use = {'calls': self._mcp_use['calls'] + 1, 'last': datetime.now().strftime('%Y-%m-%d %H:%M')}
        return result, 'error' in result

    # 本地存档 -----------------------------------------------------------------
    # The official client's local archive (archmails/*.cmpack) and an Outlook .pst,
    # read-only. Their catalog is an encrypted SQLite beside the mail cache; originals
    # stay in the packs and the .pst.
    def _local_only(self, mid):
        return mid in self._imported or str(mid).startswith('arc:')

    def _archive_folder(self):
        return (self.cache.get('archive') or {}).get('folder', '') if self.cache else ''

    def _archive_pst(self):
        return (self.cache.get('archive') or {}).get('pst', '') if self.cache else ''

    def _archive_on(self):
        return bool(self._archive_folder() or self._archive_pst())

    def _catalog(self):
        from coremail_desktop.archive.catalog import ArchiveCatalog
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        if self.archive is None:
            self.archive = ArchiveCatalog(self.data_dir / 'cache' / (self._archive_key + '.archive.db'), self.protector)
        return self.archive

    def _archive_raw(self, mid):
        if not self._archive_on():
            raise AppError('ARCHIVE_NOT_FOUND')
        return self._catalog().raw(self._archive_folder(), mid, pst=self._archive_pst())

    def _archive_summary(self, mid):
        return self._catalog().summary(mid) if str(mid).startswith('arc:') and self.cache is not None else None

    def archive_status(self):
        folder, pst = self._archive_folder(), self._archive_pst()
        catalog = self._catalog() if folder or pst else None
        return {'folder': folder, 'pst': pst, 'messages': len(catalog.rows) if catalog else 0,
                'lastScan': catalog.get('lastScan') if catalog else None, 'scanning': self._archive_scan}

    def set_archive_folder(self, folder='', pst=None):
        """The account folder of the official client (or its archmails) and an Outlook .pst
        file; '' turns one off, pst None keeps it."""
        from coremail_desktop.archive.catalog import archive_dir
        folder = folder.strip().strip('"') if isinstance(folder, str) else ''
        if folder:
            if len(folder) > 500 or not archive_dir(folder).is_dir():
                raise AppError('ARCHIVE_NOT_FOUND')
        pst = self._archive_pst() if pst is None else pst.strip().strip('"') if isinstance(pst, str) else ''
        if pst:
            if len(pst) > 500 or Path(pst).suffix.lower() != '.pst' or not Path(pst).is_file():
                raise AppError('ARCHIVE_PST_NOT_FOUND')
        self.cache.set('archive', {'folder': folder, 'pst': pst})
        return self.archive_status()

    def archive_scan(self, progress=None):
        """Bring the catalog up to date (minutes the first time; unchanged packs are skipped)."""
        if self.feature_hidden('tools.archive'):
            return self.archive_status()
        if not self._archive_on():
            raise AppError('ARCHIVE_NOT_FOUND')
        if self._archive_scan is not None:
            raise AppError('ARCHIVE_SCANNING')
        self._archive_scan = {'done': 0, 'total': 0}

        def step(done, total):
            self._archive_scan = {'done': done, 'total': total}
            if progress:
                progress({'done': done, 'total': total})
        try:
            result = self._catalog().scan(self._archive_folder(), step, pst=self._archive_pst())
        finally:
            self._archive_scan = None
        return {**self.archive_status(), 'failed': result['failed'][:50]}

    def archive_view(self, offset=0, limit=5000):
        if not self._archive_on():
            return {'rows': [], 'total': 0}
        rows, total = self._catalog().listing(int(offset), max(1, min(int(limit), 5000)))
        return {'rows': rows, 'total': total}

    def search_archive(self, query, filters=None):
        """Archived mail matching the search box (every word) and the filters it supports."""
        if not self._archive_on():
            return {'rows': [], 'total': 0}
        filters = search_filters(filters)
        if filters.get('to') or filters.get('unread') or filters.get('flagged') or filters.get('folder'):
            return {'rows': [], 'total': 0}  # Conditions archived mail cannot meet (or another folder).
        rows, total = self._catalog().search(
            str(query or '').split(), sender=filters.get('from') or filters.get('with') or '',
            since=date_ts(filters['since']) if filters.get('since') else None,
            until=date_ts(filters['until']) + 86400 if filters.get('until') else None,
            subject_only=filters.get('scope') == 'subject')
        if filters.get('attachment'):
            rows = [r for r in rows if r['flags'].get('attached')]
        return {'rows': rows, 'total': total}

    # 任务中心 (tasks/center.py): not tied to the mail account, usable signed out.
    def _tasks(self):
        with self._tasks_init_lock:
            if self.tasks is None:
                from coremail_desktop.tasks.center import TaskCenter
                self.tasks = TaskCenter(self.data_dir / 'tasks', self.protector)
            return self.tasks

    def tasks_status(self):
        return self._tasks().status()

    def tasks_set_folder(self, folder=''):
        return self._tasks().set_folder(folder)

    def tasks_overview(self, view='open', query=''):
        result = self._tasks().overview(view, query)
        fresh = self._task_new_mail()
        for row in result['rows']:
            row['newMail'] = len(fresh.get(row['id'], ()))
        return result

    def task_get(self, id):
        from coremail_desktop.tasks import plan
        center = self._tasks()
        result = center.get(id)
        result['newMails'] = self._task_new_mail().get(result['task']['id'], [])
        result['relations'] = plan.view(center.store.tasks, result['task']['id'])
        return result

    def _unblocked(self, result, ids):
        """前置任务完成 (P1): the 受阻 tasks now free to go on, for the page to offer."""
        from coremail_desktop.tasks import plan
        from coremail_desktop.tasks.rules import DONE
        tasks = self._tasks().store.tasks
        finished = [i for i in ids if i in tasks and tasks[i]['status'] == DONE]
        result['unblocked'] = plan.unblocked(tasks, finished) if finished else []
        for item in result['unblocked']:
            item['rev'] = self._tasks().store.revs.get(item['id'])
        return result

    def task_undo(self, seq):
        return self._tasks().undo(seq)

    def task_story(self, id):
        return self._tasks().story(id)

    def task_story_titles(self, id):
        """Name the steps of a task's story that have no AI title yet (AI thread); the story back."""
        from coremail_desktop.tasks import story
        center = self._tasks()
        result = center.story(id)
        steps = [s for s in result['steps'] if s['key'] in set(result['missing'])]
        if not steps:
            return result
        task = center.store.tasks[result['id']]
        for start in range(0, min(len(steps), story.BATCH * 3), story.BATCH):
            batch = steps[start:start + story.BATCH]
            content, _ = self._ai_call(story.title_messages(task, batch), max_tokens=story.TITLE_TOKENS, json_mode=True)
            center.keep_titles(story.parse_titles(content, {s['key'] for s in batch}))
        return center.story(id)

    def tasks_mail_index(self):
        """{mail id: [task numbers]}: the #编号 chips beside linked mail."""
        index = {}
        for link in self._tasks().store.links():
            index.setdefault(link['mid'], []).append(link['task'])
        return index

    def tasks_for_reply(self, mid):
        """Open tasks to offer closing once a reply or forward to mid went out: linked to that
        mail, or to mail of the same conversation (subject once Re:/Fwd: are gone)."""
        from coremail_desktop.tasks.rules import OPEN_STATUSES
        if self.feature_hidden('tasks.auto_mail') or self.feature_hidden('tasks.core'):
            return []
        center = self._tasks()
        summary = (self.cache.summary(mid) if self.cache else None) or self._archive_summary(mid) or {}
        key = conversation_key(summary.get('subject') or '')
        ids = []
        for link in center.store.links():
            same = link['mid'] == mid or (key and conversation_key(link.get('subject') or '') == key)
            if same and link['task'] not in ids:
                ids.append(link['task'])
        tasks = center.store.tasks
        return [{'id': i, 'content': tasks[i]['content']} for i in ids if i in tasks and tasks[i]['status'] in OPEN_STATUSES]

    def _task_new_mail(self):
        """{task: [mail]}: newer mail in the conversation of a task's linked mail (same subject
        once Re:/Fwd: are gone) that is not linked yet. Only a hint; nothing is changed."""
        if self.cache is None:
            return {}
        threads = {}
        for link in self._tasks().store.links():
            key = conversation_key(link.get('subject') or '')
            if not key:
                continue  # A very short subject would match unrelated mail.
            entry = threads.setdefault(link['task'], {'keys': set(), 'mids': set(), 'after': 0.0})
            entry['keys'].add(key)
            entry['mids'].add(link['mid'])
            entry['after'] = max(entry['after'], date_ts(link.get('date') or ''))
        if not threads:
            return {}
        keys = set().union(*(t['keys'] for t in threads.values()))
        skip = skip_folders(self._folders)
        rows = self.cache.matching(lambda r: not r.get('mailbox') and r.get('fid') not in skip and conversation_key(r.get('subject') or '') in keys)
        found = {}
        for task_id, entry in threads.items():
            new = [r for r in rows if conversation_key(r['subject']) in entry['keys'] and r['id'] not in entry['mids'] and r['ts'] > entry['after']]
            if new:
                new.sort(key=lambda r: r['ts'])
                found[task_id] = [{'id': r['id'], 'subject': r['subject'], 'from': r.get('fromName') or r['from'], 'date': r['date']} for r in new[-10:]]
        return found

    def _task_mail(self, mid, allow):
        """One selected mail for 转为任务: the envelope, the mail time where the computer is, attachment names and
        the body text. Encrypted mail only when the user agreed for it (allow)."""
        from email.utils import getaddresses, parsedate_to_datetime
        from coremail_desktop.ai.summary import _who, mail_text
        if not self._local_only(mid) and mid not in self._docs and (self.cache is None or not self.cache.has_body(mid)):
            raise AppError('AI_MAIL_UNAVAILABLE')
        document = self._document(mid)
        self._ai_gate(mid, document, mid in allow)
        header = lambda key: ', '.join(document.headers.get(key, ()))
        summary = (self.cache.summary(mid) if self.cache else None) or self._archive_summary(mid) or {}
        try:
            when = parsedate_to_datetime(header('date')).astimezone()  # Shown where the computer is.
        except (TypeError, ValueError, IndexError, OverflowError):
            ts = summary.get('ts') or date_ts(summary.get('date') or '')
            when = (datetime.fromtimestamp(ts) if ts else datetime.now()).astimezone()  # No usable date: now.
        sender = getaddresses([header('from')])
        text, _ = mail_text(document)
        return {'mid': mid, 'messageId': header('message-id').strip('<> '), 'subject': header('subject') or summary.get('subject', ''),
                'from': (sender[0][0] or sender[0][1]) if sender else '', 'fromText': _who(header('from'), 1), 'toText': _who(header('to')),
                'date': when.strftime('%Y-%m-%d %H:%M'), 'day': when.strftime('%Y-%m-%d'), 'time': when.strftime('%H:%M'),
                'source': 'archive' if mid.startswith('arc:') else 'eml' if mid.startswith('eml:') else 'server',
                'attachments': [a.name for a in document.attachments][:20], 'text': text}

    def _weekly_today(self):
        from coremail_desktop.tasks.rules import local_today
        return self.tasks.today() if self.tasks else local_today()

    def _weekly_view(self, cache, today):
        from coremail_desktop.tasks import report
        if cache is None:
            raise AppError('NOT_AUTHENTICATED')
        start, end, year, week = report.week_of(today)
        key = report.week_key(year, week)
        monday = datetime.fromisoformat(start)
        previous = (monday - timedelta(days=7)).isocalendar()
        following = (monday + timedelta(days=7)).isocalendar()
        prior = cache.get('weekly:' + report.week_key(previous.year, previous.week)) or report.empty()
        plan = report.expand_plan(prior['plan'])
        record = {'key': key, 'year': year, 'week': week, 'from': start, 'to': end, 'nextWeek': following.week,
                  'hasCurrentPlan': plan is not None, **cache.get('weekly:' + key, report.empty())}
        return record, plan

    def weekly_open(self):
        """Current week's editable record and dates, from the encrypted mail cache."""
        with self._weekly_lock:
            return self._weekly_view(self.cache, self._weekly_today())[0]

    def weekly_save(self, record):
        from coremail_desktop.tasks import report
        if not isinstance(record, dict) or not isinstance(record.get('key'), str):
            raise AppError('WEEKLY_INVALID')
        with self._weekly_lock:
            cache = self.cache
            current, _ = self._weekly_view(cache, self._weekly_today())
            if record['key'] != current['key']:
                raise AppError('WEEKLY_WEEK_CHANGED')
            cache.set('weekly:' + current['key'], report.edits(record))
        return True

    def _weekly_mail(self, cache, start, end):
        """Cached subjects and local dates only; the same encrypted-mail exclusions as 理解层."""
        from coremail_desktop.tasks.rules import local_today
        folders = self._folders or cache.get('folders') or []
        roles = {f['id']: f.get('role') for f in folders}
        sent = {fid for fid, role in roles.items() if role == 'sent'} or {'3'}
        first = datetime.fromisoformat(start).timestamp()
        after = (datetime.fromisoformat(end) + timedelta(days=1)).timestamp()
        rows = cache.matching(lambda r: first <= (r.get('ts') or 0) < after and not r.get('mailbox'))
        memory, material = self.memory, {'sent': [], 'act': []}
        for row in sorted(rows, key=lambda r: (r['ts'], r['id'])):
            flags, fid = row['flags'], row['fid']
            if flags.get('draft') or flags.get('scheduleDelivery'):
                continue
            if fid in sent:
                kind = 'sent'
            elif memory and roles.get(fid) not in UNDERSTAND_SKIP:
                card = memory.card(row['id']) or {}
                if card.get('kind') != 'act' or not card.get('sure'):
                    continue
                kind = 'act'
            else:
                continue
            if self._ai_access(row['id'], 'decrypted' if flags.get('encrypted') else 'none') == 'ok':
                material[kind].append({'date': local_today(datetime.fromtimestamp(row['ts'], timezone.utc)), 'subject': row['subject']})
        return material

    def weekly_generate(self, part):
        """Generate and save one part, keeping edits to the other part and to the pasted plan."""
        from coremail_desktop.memory.profile import prompt, with_profile
        from coremail_desktop.tasks import report
        if part not in ('summary', 'plan'):
            raise AppError('WEEKLY_INVALID')
        with self._weekly_lock:
            cache, today = self.cache, self._weekly_today()
            record, plan = self._weekly_view(cache, today)
        start, end = record['from'], record['to']
        center = self.tasks or (self._tasks() if (self.data_dir / 'tasks' / 'tasks.db').is_file() else None)
        tasks, events = (), ()
        if center and center.status()['mode'] != 'off':
            tasks = list(center.store.tasks.copy().values())
            if part == 'summary':
                events = center.store.events()
        if part == 'summary':
            material = {'currentPlan': plan if plan is not None else record['pastedPlan'], 'today': today,
                        **report.gather(tasks, events, start, end),
                        **self._weekly_mail(cache, start, end)}
        else:
            sunday = datetime.fromisoformat(end).date()
            material = {'from': (sunday + timedelta(days=1)).isoformat(), 'to': (sunday + timedelta(days=7)).isoformat(),
                        'unfinished': report.unfinished(tasks), 'days': record['days']}
        about = prompt(self._profile_items(), self._projects()) if self.memory else ''
        for attempt in range(2):  # An unusable reply is often a one-off: ask once more.
            content = None
            try:
                content, _ = self._ai_call(with_profile(report.messages(part, material), about), max_tokens=report.TOKENS[part], json_mode=True)
                generated = report.parse(part, content)
                break
            except AppError as error:
                if error.code != 'AI_BAD_RESPONSE':
                    raise
                self._weekly_log(part, attempt, 'call' if content is None else report.shape(content))
                if attempt:
                    raise
        with self._weekly_lock:
            if cache is not self.cache:
                raise AppError('NOT_AUTHENTICATED')
            record, _ = self._weekly_view(cache, today)
            record.update(generated)
            cache.set('weekly:' + record['key'], report.edits(record))
        return record

    def _weekly_log(self, part, attempt, reason):
        """周报 failures in the data folder: part, attempt and the reply's shape, never its text."""
        try:
            with open(self.data_dir / 'weekly-errors.log', 'a', encoding='utf-8') as stream:
                stream.write(f'{datetime.now():%Y-%m-%d %H:%M:%S} {part} #{attempt + 1}: {reason}\n')
        except OSError:
            pass

    def tasks_new_mail(self):
        """New mail in the conversations of unfinished tasks not yet looked at by 自动更新, one
        item per task: [{task, mids, subject}], oldest first (the page downloads each mail, then
        calls tasks_auto_mail once for the task, so a busy thread becomes one progress line)."""
        from coremail_desktop.tasks.rules import OPEN_STATUSES
        if self.feature_hidden('tasks.auto_mail') or self.feature_hidden('tasks.core'):
            return []
        center = self._tasks()
        if center.status()['mode'] == 'off':
            return []
        seen = center.store.get('autoMail') or {}
        found = [{'task': task_id, 'mid': m['id'], 'subject': m['subject']}
                 for task_id, mails in self._task_new_mail().items()
                 if task_id in center.store.tasks and center.store.tasks[task_id]['status'] in OPEN_STATUSES
                 for m in mails if m['id'] not in seen]
        if self._understand_on():  # 任务候选 of the 理解层 (M2): one queue, each mail once.
            linked, queued = {link['mid'] for link in center.store.links()}, {f['mid'] for f in found}
            for mid, card in list(self.memory.cards.items()):
                task_id = (card.get('task') or {}).get('id')
                row = self.cache.summary(mid) if task_id else None
                if row and mid not in seen and mid not in linked and mid not in queued and task_id in center.store.tasks \
                        and center.store.tasks[task_id]['status'] in OPEN_STATUSES and not card.get('done'):
                    found.append({'task': task_id, 'mid': mid, 'subject': row['subject']})
        grouped = {}
        for item in found:
            entry = grouped.setdefault(item['task'], {'task': item['task'], 'mids': [], 'subject': item['subject']})
            entry['mids'].append(item['mid'])
        return list(grouped.values())[:10]

    def tasks_auto_mail(self, task, mids):
        """自动更新 from the new mails of a task's conversation, read together so that a thread
        with many replies gives one progress line. The AI first says whether the mail belongs to
        the task: only when it is sure ("yes") and every mail is in the task's own conversation
        (not a 理解层 guess) is progress that changes no status written at once (marked AI, can be
        undone); doubt, questions, a status change, completion or cancel are kept as suggestions to
        accept; mail about another matter ("no"), encrypted mail and nothing new leave only the hint.
        More than five new mails: the newest five are read (each reply quotes the earlier ones)."""
        from coremail_desktop.tasks.assistant import MAX_MAILS
        center = self._tasks()
        seen = center.store.get('autoMail') or {}
        mids = [mids] if isinstance(mids, str) else list(mids) if isinstance(mids, list) else []
        new = [m for m in dict.fromkeys(mids) if isinstance(m, str) and m and m not in seen]
        if not new:
            return {'applied': [], 'suggested': [], 'skipped': 'seen'}
        outcome = {'applied': [], 'suggested': [], 'skipped': ''}
        try:
            thread = {m['id'] for m in self._task_new_mail().get(int(task), [])}
            plan = self.tasks_from_mail(new[-MAX_MAILS:], target=int(task), check=True)
        except AppError as error:
            if error.code not in ('AI_ENCRYPTED_CONFIRM', 'CERT_LOCKED', 'AI_MAIL_UNAVAILABLE', 'TASK_NOT_FOUND'):
                raise  # AI unavailable: try again with the next new mail.
            outcome['skipped'] = error.code
            plan = None
        if plan is not None and plan['fit'] == 'unsure' and not plan['actions'] and all(m in thread for m in new[-MAX_MAILS:]):
            try:
                repaired = self.tasks_from_mail(
                    new[-MAX_MAILS:], target=int(task), check=True,
                    text='该邮件明确属于当前任务会话；请再核对 fit，若有明确进展或下一步则给出 progress，否则保持 actions=[]。',
                )
                if repaired['actions'] or repaired['fit'] == 'yes':
                    plan = repaired
                    if self.memory is not None:
                        harness.bump_feedback(self.memory, autoMailRepaired=1)
            except AppError:
                pass
        if plan is not None and plan['fit'] == 'no':
            outcome['skipped'] = 'unrelated'
        elif plan is not None:
            subject = plan['mails'][0]['subject'] if plan['mails'] else ''
            basis = f'自动更新：新邮件「{subject}」'
            ready = [(a, p) for a, p in zip(plan['actions'], plan['preview']) if not p.get('error') and p.get('changes') and a.get('id') == int(task)]
            sure = plan['fit'] == 'yes' and not plan['questions'] and all(m in thread for m in new[-MAX_MAILS:])
            if not ready:
                outcome['skipped'] = 'unsure' if plan['questions'] or plan['actions'] else 'nothing'
            elif not sure:
                outcome['skipped'] = 'unsure'
            auto = [a for a, _ in ready if sure and a['op'] == 'progress' and 'status' not in a.get('fields', {})]
            if auto:
                result = center.run_plan(auto, basis)
                outcome['applied'] = [d['id'] for d in result['done']]
            for action, item in ready:
                if action not in auto:
                    center.suggest(action, item, basis, plan['reply'] if sure else '拿不准这封邮件是否属于这条任务，请确认。' + plan['reply'])
                    outcome['suggested'].append(action['id'])
        for mid in new:
            seen[mid] = int(task)
        center.store.set('autoMail', dict(list(seen.items())[-3000:]))
        return outcome

    def tasks_from_mail(self, mids, target='auto', text='', history=None, allow=(), check=False):
        """转为任务（AI）: a plan from one to five selected mails, previewed like a sentence's.
        target: 'auto' (the AI decides), 'new', or a task number to update; check (自动更新 only,
        not from the page): the AI first says whether the mail belongs to that task ('fit')."""
        from coremail_desktop.tasks import assistant
        if not isinstance(mids, list) or not 1 <= len(mids) <= assistant.MAX_MAILS or not all(isinstance(m, str) and m for m in mids):
            raise AppError('TASK_MAIL_LIMIT')
        if target not in ('auto', 'new'):
            try:
                target = int(target)
            except (TypeError, ValueError):
                raise AppError('TASK_INVALID') from None
        text = text.strip() if isinstance(text, str) else ''
        if len(text) > assistant.MAX_TEXT or not isinstance(allow, (list, tuple)):
            raise AppError('INVALID_TASK_COMMAND')
        history = assistant.check_history(history or [])
        center = self._tasks()
        if center.status()['mode'] == 'off':
            raise AppError('TASK_NOT_IMPORTED')
        if isinstance(target, int):
            center.get(target)  # TASK_NOT_FOUND before any mail goes out.
        self._ai()  # Not configured: say so before reading the mail.
        mails = [self._task_mail(mid, {str(a) for a in allow}) for mid in dict.fromkeys(mids)]
        messages = self._with_about(assistant.build_mail_messages(mails, target, text, history, list(center.store.tasks.values()), center.today(),
                                                                  check=check and isinstance(target, int)),
                                    seen=self._seen([self._docs.get(m['mid']) for m in mails], text=text))
        for attempt in range(2):  # An empty plan (nothing to do, say or ask) is often a one-off: ask once more.
            content, _ = self._ai_call(messages, max_tokens=assistant.PLAN_TOKENS, json_mode=True)
            plan = assistant.parse_plan(content)
            if plan['actions'] or plan['reply'] or plan['questions'] or (check and plan['fit'] == 'no'):
                break
            self._plan_log(target, attempt, assistant.plan_shape(content))
        plan['actions'], adjusted = assistant.sanitize_mail_actions(plan['actions'], mails)
        refs = [{k: m[k] for k in assistant.MAIL_KEYS} for m in mails]
        for action in plan['actions']:
            action['mails'] = refs
            if action['op'] == 'progress' and not action['date']:
                action['date'] = max(m['day'] for m in mails)  # The (newest) mail's date is the event's date.
        preview = center.preview(plan['actions'])
        for i, adj in enumerate(adjusted):
            if adj:
                preview[i]['defaults'] = adj
        known = center.store.tasks
        candidates = [{'id': c, 'system': known[c]['system'], 'content': known[c]['content'], 'status': known[c]['status']}
                      for c in plan['candidates'] if c in known]
        return {**plan, 'candidates': candidates, 'preview': preview, 'raw': content, 'target': target,
                'mails': refs}

    def _plan_log(self, target, attempt, reason):
        """Empty 转为任务 plans in the data folder: target, attempt and the reply's shape, never its text."""
        try:
            with open(self.data_dir / 'task-plan-errors.log', 'a', encoding='utf-8') as stream:
                stream.write(f'{datetime.now():%Y-%m-%d %H:%M:%S} {target} #{attempt + 1}: {reason}\n')
        except OSError:
            pass

    def task_create(self, fields, date=''):
        return self._tasks().create(fields, date)

    def task_update(self, id, rev, fields, note='', date=''):
        return self._tasks().update(id, rev, fields, note, date)

    def task_progress(self, id, rev, text, date='', latest=True, fields=None):
        return self._tasks().progress(id, rev, text, date, bool(latest), fields)

    def task_complete(self, id, rev, date='', note=''):
        return self._unblocked(self._tasks().complete(id, rev, date, note), [int(id)])

    def task_cancel(self, id, rev, reason='', date=''):
        return self._tasks().cancel(id, rev, reason, date)

    def task_reopen(self, id, rev, status='进行中', reason=''):
        return self._tasks().reopen(id, rev, status, reason)

    def task_review(self, seq, accept):
        return self._tasks().review(seq, bool(accept))

    def tasks_pending(self):
        return self._tasks().pending()

    def tasks_verify(self):
        return self._tasks().verify()

    def tasks_import_preview(self):
        return self._tasks().import_preview()

    def tasks_import(self, mode='trial'):
        return self._tasks().import_books(mode)

    def tasks_export(self):
        return self._tasks().export(message='重新导出任务清单（鸿雁）')

    def tasks_resolve(self, action):
        return self._tasks().resolve_external(action)

    def tasks_stop_live(self):
        return self._tasks().stop_live()

    def tasks_restore(self, mode='live'):
        return self._tasks().restore(mode)

    def tasks_compare(self):
        return self._tasks().compare()

    def task_link(self, id, mid):
        """关联到任务: the open mail's ids, subject and date as they are now."""
        mid = str(mid or '')
        summary = (self.cache.summary(mid) if self.cache else None) or self._archive_summary(mid) or {}
        document = self._docs.get(mid)
        header = lambda key: ', '.join(document.headers.get(key, ())) if document else ''
        source = 'archive' if mid.startswith('arc:') else 'eml' if mid.startswith('eml:') else 'server'
        return self._tasks().link(id, {'mid': mid, 'messageId': header('message-id').strip('<> '), 'source': source,
                                       'subject': summary.get('subject') or header('subject'), 'date': summary.get('date') or header('date')})

    def task_unlink(self, id, link):
        return self._tasks().unlink(id, link)

    def tasks_command(self, text, history=None):
        """自然语言操作: the sentence (and the turns before it, when the assistant asked back)
        -> a plan with each operation previewed. Nothing is written here."""
        from coremail_desktop.tasks import assistant
        text = text.strip() if isinstance(text, str) else ''
        if not text or len(text) > assistant.MAX_TEXT:
            raise AppError('INVALID_TASK_COMMAND')
        history = assistant.check_history(history or [])
        center = self._tasks()
        if center.status()['mode'] == 'off':
            raise AppError('TASK_NOT_IMPORTED')
        messages = self._with_about(assistant.build_messages(text, history, list(center.store.tasks.values()), center.today()),
                                    seen={'addresses': [], 'text': text})
        content, _ = self._ai_call(messages, max_tokens=assistant.PLAN_TOKENS, json_mode=True)
        plan = assistant.parse_plan(content)
        preview = center.preview(plan['actions'])
        return {**plan, 'preview': preview, 'raw': content}

    def tasks_command_run(self, actions, text=''):
        from coremail_desktop.tasks import assistant
        result = self._tasks().run_plan(assistant.check_actions(actions), text)
        return self._unblocked(result, [d['id'] for d in result['done']])

    # Background sync -------------------------------------------------------
    # 理解层: every received mail read once in the background (ai/understand.py). The page
    # drives it like 任务中心's 自动更新: understand_pending (fast) -> understand_fetch (mail
    # thread, downloads without marking read) -> understand_mail (AI thread, one call each).
    def _memory(self):
        if self.memory is None:
            raise AppError(getattr(self, '_memory_error', '') or 'MEMORY_UNAVAILABLE' if self.cache is not None else 'NOT_AUTHENTICATED')
        return self.memory

    def _mail_now(self):
        """'Now' for the 'last N days of mail' windows: the demo mailbox carries its own date."""
        clock = getattr(self.adapter, 'mail_clock', None)
        return clock() if clock else time.time()

    def _understand_on(self):
        return self.memory is not None and self.cache is not None and self.prefs()['understand'] == 'on'

    def _understand_rows(self):
        """Mail the 理解层 covers: received in the last UNDERSTAND_DAYS days, in the inbox and
        the user's own folders (not sent, drafts, trash, spam; not shared mailboxes)."""
        folders = self._folders or self.cache.get('folders') or []
        roles = {f['id']: f.get('role') for f in folders}
        cutoff = self._mail_now() - UNDERSTAND_DAYS * 86400
        return self.cache.matching(lambda r: not r.get('mailbox') and r['fid'] in roles and roles[r['fid']] not in UNDERSTAND_SKIP
                                   and (r.get('ts') or 0) >= cutoff and not r['flags'].get('draft') and not r['flags'].get('scheduleDelivery'))

    def understand_pending(self):
        """The next round: {ids (newest first, at most UNDERSTAND_ROUND), missing (bodies to
        download first), left (all not yet read)}. Encrypted mail the user has not allowed,
        mail the user corrected and mail that failed this session are left out."""
        from coremail_desktop.ai.understand import CARD_VERSION
        if not self._understand_on() or self.feature_hidden('ai.understand'):
            return {'ids': [], 'missing': [], 'left': 0}
        memory = self.memory
        if not getattr(self, '_cards_tidied', False):
            self._cards_tidied = True
            memory.drop_cards(lambda mid: self.cache.summary(mid) is not None)

        def todo(row):
            card = memory.card(row['id']) or {}
            if card.get('actor') == 'user' or card.get('done') or card.get('v') == CARD_VERSION or row['id'] in self._understand_failed:
                return False
            return self._ai_access(row['id'], 'decrypted' if row['flags'].get('encrypted') else 'none') == 'ok'
        rows = sorted((r for r in self._understand_rows() if todo(r)), key=lambda r: r.get('ts') or 0, reverse=True)
        ids = [r['id'] for r in rows[:UNDERSTAND_ROUND]]
        return {'ids': ids, 'missing': [m for m in ids if not self.cache.has_body(m)], 'left': len(rows)}

    def understand_fetch(self, ids):
        """Download the bodies of a round (mail thread; never marks read). -> how many failed."""
        if not isinstance(ids, list) or len(ids) > UNDERSTAND_ROUND:
            raise AppError('UNDERSTAND_INVALID')
        if not ids:
            return 0
        failed = 0
        if len(ids) == 1:
            mid = str(ids[0])
            try:
                self._raw(mid)
            except AppError as error:
                if error.code in REAUTH_CODES + NETWORK_CODES:
                    raise
                self._understand_failed[mid] = error.code
                failed += 1
            return failed
        with ThreadPoolExecutor(max_workers=min(4, len(ids)), thread_name_prefix='hongyan-uc') as pool:
            futures = [(str(mid), pool.submit(self._raw, str(mid))) for mid in ids]
            for mid, fut in futures:
                try:
                    fut.result()
                except AppError as error:
                    if error.code in REAUTH_CODES + NETWORK_CODES:
                        raise
                    self._understand_failed[mid] = error.code
                    failed += 1
        return failed

    def _open_tasks(self):
        """Unfinished tasks of the 任务中心 when it is already open (never opened for this)."""
        if self.tasks is None:
            return []
        try:
            from coremail_desktop.tasks.rules import OPEN_STATUSES
            if self.tasks.status()['mode'] == 'off':
                return []
            return [t for t in self.tasks.store.tasks.values() if t.get('status') in OPEN_STATUSES]
        except Exception:
            return []

    def _projects(self):
        """The project list (工作记忆 5.3): projects added by hand, then the 系统 of unfinished tasks."""
        from coremail_desktop.memory.merge import project_list
        manual = (self.memory.get('projects') if self.memory else None) or []
        return project_list(manual, sorted({t['system'].strip() for t in self._open_tasks() if str(t.get('system') or '').strip()}))

    def understand_mail(self, mid):
        """Read one mail and keep its card (AI thread). A matching 忽略 rule needs no AI call."""
        from coremail_desktop.ai import understand
        from coremail_desktop.memory import merge
        mid = str(mid)
        memory = self._memory()
        refs, note_refs = {}, {}
        row = self.cache.summary(mid) or {}
        rule = understand.rule_for(list(memory.rules.values()), row)
        if rule and rule['kind'] == 'ignore':
            card = {'kind': 'ignore', 'sure': True, 'gist': '', 'ask': '', 'due': '', 'project': '', 'facts': [], 'rule': rule['id'], 'model': ''}
        else:
            client = self._ai()
            try:
                document, _ = self._ai_document(mid, False)
            except AppError as error:
                if error.code in ('AI_ENCRYPTED_CONFIRM', 'CERT_LOCKED', 'AI_MAIL_UNAVAILABLE'):
                    self._understand_failed[mid] = error.code
                raise
            from coremail_desktop.ai.attachments import attachment_texts, material as attachment_material
            projects, tasks = self._projects(), self._open_tasks()
            keep = self.prefs()['memoryFacts']  # R3c: off, the card only sorts the mail; no project facts.
            with memory._lock:
                facts = dict(memory.facts)  # A snapshot: other mails' facts may land meanwhile.
            refs = merge.prompt_facts(facts, projects) if keep else {}
            brief = [
                (t['id'], ' '.join(filter(None, (t.get('system'), t.get('content'), f'进展:{t["latest"]}' if t.get('latest') else ''))))
                for t in sorted(tasks, key=lambda t: t['id'])
            ][-understand.TASKS:]
            learn = self.prefs()['notesFromMail']  # Me4: 资料 kept from mail too.
            folders = self._folders or (self.cache.get('folders') if self.cache else None) or []
            thread_ctx = harness.thread_context(
                mid, row, folders,
                self.cache.matching if self.cache else (lambda fn: []),
                self.cache.has_body if self.cache else (lambda m: False),
                self._document, [self.account or '', *self.identities],
            )
            att_text = attachment_material(attachment_texts(document, self.pdf_text, total=1500)).strip()
            sender = row.get('fromEmail') or parseaddr(row.get('from') or '')[1]
            corr_hints = harness.correction_hints(memory, sender)
            notes_bodies = []
            messages = understand.build_messages(
                document, self.display_name, [self.account or '', *self.identities], projects,
                row.get('date') or '', datetime.now().date(), tasks=brief, facts=refs, notes=learn,
                thread_context=thread_ctx, attachment_text=att_text, corrections=corr_hints,
            )
            messages = self._with_about(
                messages, projects=False, numbered=True,  # The card lists the projects itself.
                seen=self._seen([document]), refs_out=note_refs,
                stable=True, attach_bodies=False, bodies_out=notes_bodies,
            )
            if notes_bodies:
                messages[1]['content'] = messages[1]['content'].replace(
                    '请理解下面这封邮件。', '\n'.join(notes_bodies) + '\n请理解下面这封邮件。', 1
                )
            me_refs = self._about_refs()
            repair_hint = ('请仅输出一个合法的 JSON 对象，不要附加解释或 markdown 代码块；'
                           '字段必须包含 kind (act/know/ignore)、sure (布尔值)、gist、tag、ask、due、project、facts、task。')
            try:
                card, repaired = harness.parse_with_repair(
                    lambda msgs: self._ai_call(msgs, max_tokens=understand.CARD_TOKENS + (understand.NOTES_TOKENS if learn else 0), json_mode=True)[0],
                    messages,
                    lambda raw: understand.apply_rule(understand.parse(raw, {i for i, _ in brief}, refs, me_refs, learn), rule),
                    repair_hint,
                    repair_rounds=1,
                )
                if repaired:
                    harness.bump_feedback(memory, understandRepaired=1)
            except AppError:
                self._understand_failed[mid] = 'AI_BAD_RESPONSE'  # Not asked again this session.
                raise
            card['model'] = getattr(client, 'model', '')
        with self._docs_lock:
            doc_cached = self._docs.get(mid)
        card.update(v=understand.CARD_VERSION, at=datetime.now().strftime('%Y-%m-%d %H:%M'), actor='ai',
                    messageId=(doc_cached.headers.get('message-id', ('',))[0].strip('<> ') if doc_cached else ''))
        ideas, changes = card.pop('me', None), card.pop('notes', None)
        sender = row.get('fromEmail') or parseaddr(row.get('from') or '')[1]
        # Up to three mails are understood at once (AI background pool): the AI calls overlap,
        # the writes to memory (card, 关于我, 资料, facts, usage) go one mail at a time.
        with self._understand_write:
            memory.put_card(mid, card)
            if ideas and card['kind'] != 'ignore':
                self._about_propose(mid, ideas, self._internal(sender), me_refs)
            if changes and card['kind'] != 'ignore':
                self._notes_learn(mid, changes, sender, self._internal(sender), note_refs)
            if card.get('facts') and card['kind'] != 'ignore' and self.prefs()['memoryFacts']:
                self._remember(mid, card, row, refs)
            month = datetime.now().strftime('%Y-%m')
            usage = memory.get('usage') or {}
            memory.set('usage', {'month': month, 'mails': (usage.get('mails', 0) if usage.get('month') == month else 0) + 1})
        return _card_view(card)

    def _internal(self, address):
        """A colleague: the account's own domain (or one of its identities')."""
        domains = {a.rpartition('@')[2].casefold() for a in [self.account or '', *self.identities] if '@' in a}
        return address.rpartition('@')[2].casefold() in domains if '@' in (address or '') else False

    def _remember(self, mid, card, row, refs):
        """工作记忆: the card's facts merged into the project memory (memory/merge.py)."""
        from coremail_desktop.memory import merge
        source = {'mid': mid, 'messageId': card.get('messageId', ''), 'subject': (row.get('subject') or '')[:120],
                  'date': datetime.fromtimestamp(row['ts']).strftime('%Y-%m-%d') if row.get('ts') else '',
                  'from': (row.get('fromName') or '')[:60], 'internal': self._internal(row.get('fromEmail') or '')}
        with self.memory._lock:
            facts = dict(self.memory.facts)  # Never iterate the live dict while another thread writes it.
        for fact in merge.merge(facts, card['facts'], source, refs, self._projects()):
            self.memory.put_fact(fact)

    def understand_cards(self, ids):
        """{mid: card} for the rows on screen (fast thread); nothing while the 理解层 is off."""
        if not isinstance(ids, list) or len(ids) > 1000:
            raise AppError('UNDERSTAND_INVALID')
        if not self._understand_on():
            return {}
        found = {}
        for mid in ids:
            card = self.memory.card(str(mid))
            if card:
                found[str(mid)] = _card_view(card)
        return found

    def understand_view(self, kind='act'):
        """要我做 (act: sure, not done; by due date, then newest) or 知会 (know: newest
        first). Rows are the cached summaries with their card."""
        if kind not in ('act', 'know'):
            raise AppError('UNDERSTAND_INVALID')
        if not self._understand_on():
            return {'rows': [], 'total': 0}
        rows = []
        for row in self._understand_rows():
            card = self.memory.card(row['id'])
            if not card or card.get('kind') != kind or (kind == 'act' and (card.get('done') or not card.get('sure'))):
                continue
            rows.append({**row, 'card': _card_view(card)})
        if kind == 'act':
            rows.sort(key=lambda r: -(r.get('ts') or 0))
            rows.sort(key=lambda r: r['card']['due'] or '9999')
            rows.sort(key=lambda r: bool(r['card']['answered']))  # Answered (R3a): after the ones still waiting on me.
        else:
            rows.sort(key=lambda r: r.get('ts') or 0, reverse=True)
        return {'rows': rows, 'total': len(rows)}

    def understand_status(self):
        on = self._understand_on()
        counts = {'act': 0, 'know': 0, 'wait': 0}
        if on:
            for row in self._understand_rows():
                card = self.memory.card(row['id']) or {}
                if card.get('kind') == 'act' and card.get('sure') and not card.get('done'):
                    counts['act'] += 1
                elif card.get('kind') == 'know' and not row['flags'].get('read'):
                    counts['know'] += 1
            counts['wait'] = len(self.followups())
        usage = (self.memory.get('usage') if self.memory else None) or {}
        month = datetime.now().strftime('%Y-%m')
        error = getattr(self, '_memory_error', '')
        return {'state': self.prefs()['understand'] if self.cache else '', 'available': self.memory is not None,
                'unavailableCode': error if self.memory is None and error else '',
                'encrypted': self.ai_encrypted(), 'counts': counts, 'rules': len(self.memory.rules) if self.memory else 0,
                'month': usage.get('mails', 0) if usage.get('month') == month else 0, 'failed': len(self._understand_failed)}

    def set_understand(self, state):
        if state not in ('on', 'off'):
            raise AppError('UNDERSTAND_INVALID')
        self._memory()
        self.set_prefs({'understand': state})
        return self.understand_status()

    def understand_correct(self, mid, kind=None, project=None, done=None):
        """The user's own word on one card; the 理解层 never reads that mail again."""
        from coremail_desktop.ai.understand import KINDS, PROJECT, _text
        memory, mid = self._memory(), str(mid)
        card = memory.card(mid)
        if card is None:
            raise AppError('UNDERSTAND_NOT_FOUND')
        old_kind = card.get('kind', '')
        card = dict(card)
        if kind is not None:
            if kind not in KINDS:
                raise AppError('UNDERSTAND_INVALID')
            card.update(kind=kind, sure=True, actor='user')
            if kind != 'act':
                card.update(ask='', due='')
            row = self.cache.summary(mid) or {} if self.cache else {}
            sender = row.get('fromEmail') or parseaddr(row.get('from') or '')[1]
            harness.record_correction(memory, sender, row.get('subject', ''), old_kind, kind)
        if project is not None:
            if not isinstance(project, str) or len(project) > 200:
                raise AppError('UNDERSTAND_INVALID')
            card.update(project=_text(project, PROJECT), actor='user')
        if done is not None:
            card['done'] = bool(done)
        memory.put_card(mid, card)
        harness.bump_feedback(memory, corrected=1)
        return _card_view(card)

    def understand_set_done(self, ids, done=True):
        """全部标为已处理 (and its 撤销): the 要我做 cards among ids set to done; returns the
        ids that changed, so 撤销 puts back exactly those."""
        if not isinstance(ids, list) or len(ids) > 1000:
            raise AppError('UNDERSTAND_INVALID')
        memory, changed = self._memory(), []
        for mid in map(str, ids):
            card = memory.card(mid)
            if card and card.get('kind') == 'act' and bool(card.get('done')) != bool(done):
                memory.put_card(mid, {**card, 'done': bool(done)})
                changed.append(mid)
        return {'changed': changed, 'status': self.understand_status()}

    def understand_answered(self, mid, how='reply'):
        """回复后只标「已回复」(R3a): a reply ('reply') or forward ('forward') of mid went out. A
        reply is not the work done, so the 要我做 card only says so and stays on the list, after
        the ones not yet answered; the user marks it 已处理. Returns the ids that changed."""
        if not isinstance(mid, str) or not mid or len(mid) > 300 or how not in ('reply', 'forward'):
            raise AppError('UNDERSTAND_INVALID')
        card = self.memory.card(mid) if self._understand_on() else None
        if not card or card.get('kind') != 'act' or not card.get('sure') or card.get('done') or card.get('answered') == how:
            return {'changed': []}
        self.memory.put_card(mid, {**card, 'answered': how})
        return {'changed': [mid]}

    # 在等别人 (R2a; reached from the 命令框) ------------------------------------
    def today_waiting(self):
        """在等别人: sent mail nobody answered and 受阻 tasks."""
        center = self._tasks()
        tasks = [t for t in center.overview('open')['rows'] if t['status'] == '受阻'] if center.status()['mode'] != 'off' else []
        return {'mail': self.followups() if self._understand_on() else [], 'tasks': tasks}

    def understand_rules(self):
        return sorted(self._memory().rules.values(), key=lambda r: (r['sender'], r['keyword']))

    def understand_add_rule(self, sender='', keyword='', kind='know'):
        """以后这样处理: a rule from a correction. It also applies at once to the cards it
        matches that the user has not corrected by hand."""
        from coremail_desktop.ai.understand import RULE_LIMIT, apply_rule, new_rule, rule_for
        memory = self._memory()
        rule = new_rule(sender, keyword, kind)
        same = [r for r in memory.rules.values() if (r['sender'], r['keyword']) == (rule['sender'], rule['keyword'])]
        if same:
            rule['id'] = same[0]['id']
        elif len(memory.rules) >= RULE_LIMIT:
            raise AppError('UNDERSTAND_RULE_LIMIT')
        memory.put_rule(rule)
        changed = 0
        for mid, card in list(memory.cards.items()):
            row = self.cache.summary(mid)
            if row and card.get('actor') != 'user' and rule_for([rule], row):
                memory.put_card(mid, apply_rule(card, rule))
                changed += 1
        return {'rule': rule, 'changed': changed}

    def understand_delete_rule(self, rule_id):
        self._memory().delete_rule(str(rule_id))
        return self.understand_rules()

    def understand_clear(self):
        """清除理解与记忆: cards, rules and counts of this account; the 理解层 stays as set."""
        self._memory().clear()
        self._understand_failed = {}
        return self.understand_status()

    # 工作记忆 (M2) ----------------------------------------------------------------
    def memory_projects(self):
        """The project list (projects, each followed by its systems) with each one's number of
        current facts and of facts waiting for the user."""
        facts = self._memory().facts.values()
        listed = self._projects()
        order = [p for top in listed if not top['parent'] for p in [top] + [x for x in listed if x['parent'] == top['name']]]
        return [{**p, 'facts': sum(f['project'] == p['name'] and f['state'] == 'current' for f in facts),
                 'pending': sum(f['project'] == p['name'] and f['state'] == 'pending' for f in facts),
                 'systems': sum(x['parent'] == p['name'] for x in listed)} for p in order]

    def memory_project(self, name, role=None, aliases=None, remove=False, parent=None, rename=None):
        """Add or change an entry of the project list: role (own / watch, a project's), aliases
        (other names of the same one, whose facts move to it), parent (the project a system
        belongs to, '' for a project of its own), rename (the old name becomes an alias); or
        take a hand-added one off the list. A 系统 from the task center is changed by keeping
        a copy of it here (source 'task')."""
        from coremail_desktop.memory.merge import NAME, PROJECTS, ROLES, norm
        memory = self._memory()
        clean = lambda v: v.strip() if isinstance(v, str) else ''
        name, rename = clean(name), clean(rename) if rename is not None else None
        if not name or len(name) > NAME or (role is not None and role not in ROLES) or (rename is not None and not 0 < len(rename) <= NAME) or (
                parent is not None and (not isinstance(parent, str) or len(parent) > NAME)) or (aliases is not None and (
                not isinstance(aliases, list) or len(aliases) > 10 or not all(isinstance(a, str) and 0 < len(a.strip()) <= NAME for a in aliases))):
            raise AppError('MEMORY_INVALID')
        listed = self._projects()
        manual = [p for p in memory.get('projects') or [] if isinstance(p, dict) and p.get('name')]
        found = next((p for p in manual if norm(p['name']) == norm(name)), None)
        moved = set()  # Names whose facts now belong to found.
        if remove:
            manual = [p for p in manual if p is not found]
            for p in manual:
                if found and p.get('parent') == found['name']:
                    p['parent'] = ''
        else:
            if found is None:
                if len(manual) >= PROJECTS:
                    raise AppError('MEMORY_INVALID')
                known = next((p for p in listed if norm(p['name']) == norm(name)), None)
                found = {'name': known['name'] if known else name, 'role': known['role'] if known else 'watch', 'aliases': [],
                         'parent': '', 'source': known['source'] if known else 'manual'}
                manual.append(found)
            if role is not None:
                found['role'] = role
            if rename is not None and norm(rename) != norm(found['name']):
                if any(norm(rename) in {norm(n) for n in [p['name'], *p['aliases']]} for p in listed if norm(p['name']) != norm(found['name'])):
                    raise AppError('MEMORY_INVALID')  # Another entry has that name: merge with 别名 instead.
                old = found['name']
                found['aliases'] = [a for a in found.get('aliases') or [] if norm(a) != norm(rename)] + [old]
                found['name'] = rename
                moved.add(norm(old))
                for p in manual:
                    if p.get('parent') == old:
                        p['parent'] = rename
            if aliases is not None:
                found['aliases'] = [a.strip() for a in aliases if norm(a) != norm(found['name'])]
                merged = {norm(a) for a in found['aliases']}
                for p in [p for p in manual if p is not found and norm(p['name']) in merged]:
                    manual.remove(p)  # Merged into this one; its systems come along.
                    for q in manual:
                        if q.get('parent') == p['name']:
                            q['parent'] = found['name'] if not found.get('parent') else ''
                moved |= merged
            if parent is not None:
                target = next((p for p in listed if norm(p['name']) == norm(parent)), None) if parent.strip() else None
                if parent.strip() and (target is None or target['parent'] or norm(target['name']) == norm(found['name'])
                                       or any(x['parent'] == found['name'] for x in listed)):
                    raise AppError('MEMORY_INVALID')  # One level only: a project with systems stays a project.
                if target and not any(norm(p['name']) == norm(target['name']) for p in manual):
                    manual.append({'name': target['name'], 'role': target['role'], 'aliases': list(target['aliases']), 'parent': '', 'source': target['source']})
                found['parent'] = target['name'] if target else ''
        memory.set('projects', manual)
        if found and not remove and moved:
            for fact in list(memory.facts.values()):
                if norm(fact['project']) in moved:
                    memory.put_fact({**fact, 'project': found['name']})
        return self.memory_projects()

    # 关于我 (Me1, memory/profile.py): the user's profile, sent along with the AI calls that
    # judge or write for the user. Drafted once by the AI from what is on this computer;
    # only what the user saves is kept, and the AI never changes it on its own.
    def _profile_items(self):
        from coremail_desktop.memory.profile import entries
        return entries(self._memory().get('profile'))

    def _about(self, projects=True, numbered=False, seen=None, refs_out=None, stable=False, attach_bodies=True, bodies_out=None):
        """The 关于我 text for an AI call's system prompt ('' without one). projects: add the
        project list (理解新邮件 lists it itself); numbered: lines carry their A1… refs, for
        the calls that may propose a change (理解新邮件, 问鸿雁's remember_me). The 资料 catalog
        follows (Me3); seen ({'addresses', 'text'}: the mail at hand) attaches the notes it
        matches (Me4); refs_out receives the catalog's {'N1': note id}."""
        from coremail_desktop.memory.profile import entries, prompt
        if self.memory is None:
            return ''
        try:
            about = prompt(entries(self.memory.get('profile')), self._projects() if projects else (), numbered)
        except AppError:
            about = ''  # A help only: no AI call fails for want of it.
        return '\n\n'.join(t for t in (about, self._notes_prompt(seen, refs_out, stable=stable, attach_bodies=attach_bodies, bodies_out=bodies_out)) if t)

    def _with_about(self, messages, projects=True, numbered=False, seen=None, refs_out=None, stable=False, attach_bodies=True, bodies_out=None):
        from coremail_desktop.memory.profile import with_profile
        return with_profile(messages, self._about(projects, numbered, seen, refs_out, stable=stable, attach_bodies=attach_bodies, bodies_out=bodies_out))

    def _seen(self, documents=(), addresses=(), text=''):
        """What a call's mail shows for matching 资料: everyone on it but the user, and the subject."""
        own = {a.casefold() for a in [self.account or '', *self.identities] if a}
        found, subjects = list(addresses), [text] if text else []
        for document in documents:
            if document is None:
                continue
            found += [a for _, a in getaddresses([', '.join(document.headers.get(k, ())) for k in ('from', 'to', 'cc')])]
            subjects.append(', '.join(document.headers.get('subject', ())))
        return {'addresses': [a for a in dict.fromkeys(a.casefold() for a in found if '@' in a) if a not in own][:100],
                'text': ' '.join(subjects)[:500]}

    # 关于我 · 资料 (Me3–Me5, memory/notes.py): reference notes kept in the 工作记忆 store.
    # The AI writes them from mail at once (each change undoable); the user's lines and
    # locked notes it never changes. One lock: the page, the 理解层 and 问鸿雁 all write.
    def _notes_items(self):
        from coremail_desktop.memory.notes import notes
        return notes(self.memory.get('notes')) if self.memory is not None else []

    def _notes_change(self, change):
        """change(items) -> new items (or (items, extra)), written under the lock -> extra."""
        lock = self.__dict__.setdefault('_notes_lock', threading.RLock())
        with lock:
            out = change(self._notes_items())
            items, extra = out if isinstance(out, tuple) else (out, None)
            self._memory().set('notes', items)
            return extra

    def _notes_prompt(self, seen=None, refs_out=None, stable=False, attach_bodies=True, bodies_out=None):
        from coremail_desktop.memory import notes as N
        try:
            items = self._notes_items()
            numbered = N.refs(items, stable=stable)
            attached, related = N.match(items, seen) if seen else ([], [])
            if refs_out is not None:
                refs_out.update(numbered)
            text = N.prompt(items, attached, related, stable=stable, include_bodies=attach_bodies)
            if bodies_out is not None and attached:
                bodies = N.attached_bodies(items, attached)
                if bodies:
                    bodies_out.append(bodies)
            if attached:
                self._notes_change(lambda now: N.touch(now, attached))
            return text
        except AppError:
            return ''

    def _note_read(self, note_id):
        """read_note (问鸿雁): the note's text, counted as used."""
        from coremail_desktop.memory import notes as N
        items = self._notes_items()
        found = next((n for n in N.current(items) if n['id'] == note_id), None)
        if found is None:
            raise AppError('NOTE_INVALID')
        self._notes_change(lambda now: N.touch(now, [note_id]))
        return found['title'], N.read(items, 'N1', {'N1': note_id})[1]

    def _note_write(self, change, refs, by='user'):
        """save_note (问鸿雁, Me5): written with `by` ('user' for direct user requests, 'ai' when tainted).
        -> {'note', 'title', 'logs', counts}; logs undo it in one go."""
        from coremail_desktop.memory import notes as N

        def write(items):
            before = {n['id']: {e['id'] for e in n.get('log') or []} for n in items}
            items, result = N.apply(items, change, by, numbered=refs)
            found = next((n for n in items if n['id'] == result['note']), None)
            logs = [e['id'] for e in (found or {}).get('log') or [] if e['id'] not in before.get(result['note'], set())]
            return items, {**result, 'title': found['title'] if found else '', 'logs': logs}
        return self._notes_change(write)

    def _notes_learn(self, mid, changes, sender, inside, refs):
        """理解新邮件 (Me4): the card's notes changes written at once (at most MAIL_NOTES per mail)."""
        from coremail_desktop.memory import notes as N
        changes = harness.sanitize_notes_changes(changes)
        if not changes or not self.prefs()['notesFromMail'] or self.feature_hidden('ai.notes'):
            return

        def write(items):
            gone = self.memory.get('notesGone') or []
            for change in changes[:N.MAIL_NOTES]:
                items, _ = N.apply(items, change, 'ai', mid, inside, sender, refs, gone)
            return items
        try:
            self._notes_change(write)
        except AppError:
            pass  # Never in the way of the card itself.

    def notes_list(self):
        """The 资料 page: current and archived notes, AI 最近整理 (7 days), the switch."""
        from coremail_desktop.memory import notes as N
        items = self._notes_items()
        numbered = {v: k for k, v in N.refs(items).items()}
        catalog = N.prompt(items)
        shown = sum(1 for line in catalog.split('\n') if re.match(r'^- N\d+ ', line))
        rows = sorted(items, key=lambda n: (n.get('folder') or '￿', n['title'].casefold()))
        return {'notes': [{**N.view(n), 'ref': numbered.get(n['id'], '')} for n in rows], 'recent': N.recent(items)[:100],
                'cut': len(N.current(items)) - shown, 'on': self.prefs()['notesFromMail'], 'max': N.MAX_NOTES, 'body': N.BODY}

    def note_save(self, id='', title='', folder='', about='', match=None, text=''):
        from coremail_desktop.memory import notes as N
        if not isinstance(id, str) or not isinstance(text, str) or len(text) > N.BODY * 2 or not isinstance(match, (dict, type(None))):
            raise AppError('NOTE_INVALID')
        saved = self._notes_change(lambda items: N.save(items, id, title, folder, about, match, text))
        return {**self.notes_list(), 'saved': saved['id']}

    def note_remove(self, id=''):
        """删除 (only the user): a note the AI made from mail is not made again from the same
        domain within GONE_DAYS."""
        from coremail_desktop.memory import notes as N

        def drop(items):
            items, gone = N.remove(items, id)
            if gone.get('src') == 'mail':
                domains = gone['match'].get('domains') or []
                self.memory.set('notesGone', ((self.memory.get('notesGone') or []) + [{'title': gone['title'], 'domain': domains[0] if domains else '',
                                                                                       'at': time.time()}])[-100:])
            return items
        self._notes_change(drop)
        return self.notes_list()

    def note_state(self, id='', archived=None, locked=None, checked=False):
        """归档 / 恢复, 只由我维护, 仍然有效."""
        from coremail_desktop.memory import notes as N
        if not all(v is None or isinstance(v, bool) for v in (archived, locked, checked)):
            raise AppError('NOTE_INVALID')

        def change(items):
            if archived is not None:
                items = N.archive(items, id) if archived else N.unarchive(items, id)
            if locked is not None:
                items = N.lock(items, id, locked)
            return N.check(items, id) if checked else items
        self._notes_change(change)
        return self.notes_list()

    def note_undo(self, note='', logs=()):
        """撤销 one change of AI 最近整理, or all of one save_note answer (logs: newest last)."""
        from coremail_desktop.memory import notes as N
        if not isinstance(logs, list) or not 0 < len(logs) <= 40 or not all(isinstance(i, str) for i in logs):
            raise AppError('NOTE_INVALID')

        def undo(items):
            for log_id in reversed(logs):
                if not any(n['id'] == note for n in items):
                    break  # The note it made is gone with the first undo.
                items, gone = N.undo(items, note, log_id)
                if gone and gone['domain']:
                    self.memory.set('notesGone', ((self.memory.get('notesGone') or []) + [gone])[-100:])
            return items
        self._notes_change(undo)
        if self.memory is not None:
            harness.bump_feedback(self.memory, notesUndone=1)
        return self.notes_list()

    def note_stale(self, note='', stale='', fix=False):
        """可能过时: 按邮件改 (fix) or 不是过时."""
        from coremail_desktop.memory import notes as N
        if not isinstance(fix, bool):
            raise AppError('NOTE_INVALID')
        self._notes_change(lambda items: N.stale_fix(items, note, stale) if fix else N.stale_drop(items, note, stale))
        return self.notes_list()

    def note_import(self, text=''):
        """导入 .md (the shell reads the file): one note, every line the user's."""
        from coremail_desktop.memory import notes as N
        if not isinstance(text, str) or len(text) > 64 * 1024:
            raise AppError('NOTE_IMPORT')
        try:
            made = N.from_md(text)
        except AppError as error:
            raise AppError('NOTE_FULL' if error.code == 'NOTE_FULL' else 'NOTE_IMPORT') from None

        def add(items):
            if len(N.current(items)) >= N.MAX_NOTES:
                raise AppError('NOTE_FULL')
            return items + [made]
        self._notes_change(add)
        return {**self.notes_list(), 'saved': made['id']}

    def note_export(self, id=''):
        """导出 .md -> (file name, text); the shell asks where to save it."""
        from coremail_desktop.memory import notes as N
        found = next((n for n in self._notes_items() if n['id'] == id), None) if isinstance(id, str) else None
        if found is None:
            raise AppError('NOTE_INVALID')
        return re.sub(r'[\\/:*?"<>|\s]+', '_', found['title']).strip('_')[:60] + '.md', N.to_md(found)

    # Me5: 从最近 30 天邮件整理 — the page runs it mail by mail (and can stop), like the 理解层.
    BACKFILL_DAYS, BACKFILL_TOKENS = 30, 2500  # Tokens per mail, for the estimate shown first.

    def notes_backfill_plan(self):
        """-> {ids (newest first), missing (bodies to download first), tokens}: received mail of
        the last 30 days, not 可以忽略, encrypted only when allowed for all."""
        if self.memory is None or self.cache is None:
            raise AppError('MEMORY_UNAVAILABLE')
        self._ai()
        folders = self._folders or self.cache.get('folders') or []
        roles = {f['id']: f.get('role') for f in folders}
        cutoff = self._mail_now() - self.BACKFILL_DAYS * 86400
        rows = self.cache.matching(lambda r: not r.get('mailbox') and r['fid'] in roles and roles[r['fid']] not in UNDERSTAND_SKIP
                                   and (r.get('ts') or 0) >= cutoff and not r['flags'].get('draft'))
        rows = [r for r in rows if (self.memory.card(r['id']) or {}).get('kind') != 'ignore'
                and self._ai_access(r['id'], 'decrypted' if r['flags'].get('encrypted') else 'none') == 'ok']
        rows.sort(key=lambda r: r.get('ts') or 0, reverse=True)
        ids = [r['id'] for r in rows[:500]]
        return {'ids': ids, 'missing': [m for m in ids if self.cache.get_body(m) is None], 'tokens': len(ids) * self.BACKFILL_TOKENS}

    def notes_backfill(self, mid=''):
        """One mail read for its 资料 only (AI thread) -> {'changed': n notes touched}."""
        from coremail_desktop.ai import understand
        mid = str(mid)
        if self.cache is None or self.cache.summary(mid) is None:
            raise AppError('AI_MAIL_UNAVAILABLE')
        self._ai()
        document, _ = self._ai_document(mid, False)
        refs, row = {}, self.cache.summary(mid)
        messages = self._with_about(understand.notes_messages(document, self.display_name, row.get('date') or ''),
                                    projects=False, seen=self._seen([document]), refs_out=refs)
        content, _ = self._ai_call(messages, max_tokens=understand.NOTES_TOKENS + 300, json_mode=True)
        changes = understand.parse_notes_only(content)
        sender = row.get('fromEmail') or parseaddr(row.get('from') or '')[1]
        before = len(self._notes_recent_ids())
        if changes:
            from coremail_desktop.memory import notes as N
            gone = self.memory.get('notesGone') or []

            def write(items):
                for change in changes[:N.MAIL_NOTES]:
                    items, _ = N.apply(items, change, 'ai', mid, self._internal(sender), sender, refs, gone)
                return items
            self._notes_change(write)
        return {'changed': len(self._notes_recent_ids()) - before}

    def _notes_recent_ids(self):
        from coremail_desktop.memory import notes as N
        return [e['log_id'] for e in N.recent(self._notes_items(), days=1)]

    def about_to_note(self, ids=(), note='', title=''):
        """从「人」移到资料 (Me5): the ticked entries appended to a note (or a new one titled
        title) as the user's lines; the entries become 以前 (恢复 brings them back)."""
        from coremail_desktop.memory import notes as N
        from coremail_desktop.memory.profile import state, trim_past
        if not isinstance(ids, list) or not 0 < len(ids) <= 80 or not all(isinstance(i, str) for i in ids) or not isinstance(note, str) or not isinstance(title, str):
            raise AppError('PROFILE_INVALID')
        items = self._profile_items()
        moving = [e for e in items if e['id'] in set(ids) and state(e) == 'current']
        if not moving:
            raise AppError('PROFILE_INVALID')
        lines = [e['text'] + (f'（{e["email"]}）' if e.get('email') else '') for e in moving]

        def write(notes_now):
            numbered = {'N0': note} if note else {}
            if note and not any(n['id'] == note for n in N.current(notes_now)):
                raise AppError('NOTE_INVALID')
            notes_now, result = N.apply(notes_now, {'note': 'N0' if note else '', 'title': title, 'add': lines}, 'user', numbered=numbered)
            if not result['note']:
                raise AppError('NOTE_INVALID' if result['full'] == 0 else 'NOTE_FULL')
            return notes_now, result
        result = self._notes_change(write)
        now, gone = time.time(), {e['id'] for e in moving}
        self._memory().set('profile', trim_past([{**e, 'state': 'past', 'until': now} if e['id'] in gone else e for e in items]))
        return {**self.about_me(), 'note': result['note'], 'added': result['added']}

    def _about_refs(self):
        """{'A1': entry id}: the numbering _about(numbered=True) sent."""
        from coremail_desktop.memory.profile import entries, refs
        try:
            return refs(entries(self.memory.get('profile'))) if self.memory is not None else {}
        except AppError:
            return {}

    def _about_propose(self, mid, ideas, inside, numbered):
        """Me2: what the 理解层 read about the user in this mail waits in 关于我 (鸿雁想记住)."""
        from coremail_desktop.memory.profile import propose
        try:
            items, added = propose(self._profile_items(), ideas, mid, inside, self.memory.get('profileRejected') or [], numbered)
            if added:
                self.memory.set('profile', items)
        except AppError:
            pass  # Never in the way of the card itself.

    def about_me(self):
        """The profile page: the four groups (with how many lines are too long to be sent)
        and their entries."""
        from coremail_desktop.memory.profile import GROUPS, cut
        items = self._profile_items()
        fitted = cut(items)
        try:
            ai = bool(self._ai())
        except AppError:
            ai = False
        texts = {e['id']: e['text'] for e in items}
        view = lambda e: {**{k: e.get(k, '') for k in ('id', 'group', 'text', 'email', 'by', 'src', 'mid')}, 'state': e.get('state') or 'current',
                          'replaces': texts.get(e.get('replaces'), ''),
                          'until': datetime.fromtimestamp(e['until']).strftime('%Y-%m-%d') if e.get('until') else ''}
        return {'groups': [{'key': k, 'title': title, 'left': fitted[k][1]} for k, (title, _, _) in GROUPS.items()],
                'entries': [view(e) for e in items], 'ai': ai}

    def about_remove(self, ids=()):
        """批量删除: the ticked entries, at once (any state)."""
        if not isinstance(ids, list) or not 0 < len(ids) <= 200 or not all(isinstance(i, str) for i in ids):
            raise AppError('PROFILE_INVALID')
        gone = set(ids)
        self._memory().set('profile', [e for e in self._profile_items() if e['id'] not in gone])
        return self.about_me()

    def about_pending(self, id='', keep=True):
        """鸿雁想记住: 记住 (keep) or 不用 (the same words are never proposed again)."""
        from coremail_desktop.memory.profile import REJECTED, keep_one, state
        memory, items = self._memory(), self._profile_items()
        found = next((e for e in items if e['id'] == id and state(e) == 'pending'), None) if isinstance(id, str) else None
        if found is None or not isinstance(keep, bool):
            raise AppError('PROFILE_INVALID')
        if keep:
            items = keep_one(items, id)
        else:
            items = [e for e in items if e['id'] != id]
            memory.set('profileRejected', ((memory.get('profileRejected') or []) + [found['text']])[-REJECTED:])
        memory.set('profile', items)
        return self.about_me()

    def about_restore(self, id=''):
        """恢复 a replaced (past) entry."""
        from coremail_desktop.memory.profile import restore
        if not isinstance(id, str):
            raise AppError('PROFILE_INVALID')
        self._memory().set('profile', restore(self._profile_items(), id))
        return self.about_me()

    def about_entry(self, id='', group='', text='', email='', remove=False, src='', mid=''):
        """Add (no id), change or remove one entry; what the user writes or changes is theirs
        (by 'user'). src 'fix' with mid: the reason given when correcting that mail's card (Me2)."""
        from coremail_desktop.memory.profile import clean_text, entry, merged
        memory, items = self._memory(), self._profile_items()
        if not isinstance(id, str) or len(id) > 20 or not isinstance(remove, bool) or src not in ('', 'fix') or (
                not isinstance(mid, str) or (mid and (src != 'fix' or self.cache.summary(mid) is None))):
            raise AppError('PROFILE_INVALID')
        if id:
            found = next((e for e in items if e['id'] == id), None)
            if found is None:
                raise AppError('PROFILE_INVALID')
            if remove:
                items = [e for e in items if e['id'] != id]
            else:
                made = entry(group or found['group'], text, 'user', found.get('src', ''), email)
                items = [{**made, 'id': id} if e['id'] == id else e for e in items]
        else:
            items, _ = merged(items, [entry(group, clean_text(text), 'user', src, email, mid=mid)])
        memory.set('profile', items)
        return self.about_me()

    def about_add(self, entries=()):
        """Keep the draft lines the user ticked: as the AI wrote them (by 'ai') or as the user
        changed them (edited: by 'user'). Lines already there are skipped."""
        from coremail_desktop.memory.profile import CURRENT, entry, merged
        if not isinstance(entries, list) or len(entries) > CURRENT or not all(isinstance(e, dict) for e in entries):
            raise AppError('PROFILE_INVALID')
        made = [entry(e.get('group'), e.get('text'), 'user' if e.get('edited') is True else 'ai',
                      e.get('src') if e.get('src') in ('ref', 'mail', 'dir', 'task') else '', e.get('email') or '') for e in entries]
        items, added = merged(self._profile_items(), made)
        self._memory().set('profile', items)
        return {**self.about_me(), 'added': added}

    def _about_sent(self):
        """My sent mail of the last SENT_DAYS days on this computer, newest first."""
        from coremail_desktop.ai.profile import SENT_DAYS
        sent = next((f['id'] for f in self._folders if f['role'] == 'sent'), '3')
        cutoff = self._mail_now() - SENT_DAYS * 86400
        return [r for r in self.cache.summaries(str(sent), 0, 1000)[0] if (r.get('ts') or 0) >= cutoff and not r['flags'].get('draft')]

    def _about_people(self, rows):
        """Whom I wrote to most (To only), with the directory card when it is on this computer."""
        from coremail_desktop.ai.profile import PEOPLE
        own, counts, names = {i.casefold() for i in [self.account or '', *self.identities] if i}, {}, {}
        for r in rows:
            for p in _people(r.get('to') or ''):
                email = p['email'].casefold()
                if email and email not in own:
                    counts[email] = counts.get(email, 0) + 1
                    names.setdefault(email, p['name'])
        top = sorted(counts, key=lambda e: (-counts[e], e))[:PEOPLE]
        result = []
        for email in top:
            card = self._cached_person(email) if self._internal(email) else {}
            result.append({'email': email, 'name': card.get('name') or names[email], 'count': counts[email], 'internal': self._internal(email),
                           'dept': card.get('dept', ''), 'title': card.get('title', '')})
        return result

    def _cached_person(self, email):
        """A directory card already kept on this computer ({} when there is none): the AI
        thread never asks the server."""
        key = 'person:' + hashlib.sha256((email or '').casefold().encode('utf-8')).hexdigest()[:24]
        value = (self.cache.get(key) if self.cache else None) or {}
        data = value.get('data') or {}
        return data if data.get('found') else {}

    def about_prepare(self):
        """Before 生成初版 (mail thread): list the sent folder, download the newest SENT_READ
        bodies of the last SENT_DAYS days and the directory cards of the user and of the
        colleagues written to most. Read-only, never marks anything. -> counts."""
        from coremail_desktop.ai.profile import SENT_DAYS, SENT_READ
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        sent, cutoff = next((f['id'] for f in self._folders if f['role'] == 'sent'), '3'), self._mail_now() - SENT_DAYS * 86400
        for offset in range(0, SENT_PAGES * 100, 100):  # The server lists at most 100 a page.
            page = self.messages(str(sent), offset, 100)
            if not page['more'] or min((r.get('ts') or 0) for r in page['rows']) < cutoff:
                break
        rows, failed = self._about_sent(), 0
        for r in rows[:SENT_READ]:
            if self.cache.get_body(r['id']) is None:
                try:
                    self._raw(r['id'])
                except AppError as error:
                    if error.code in REAUTH_CODES + NETWORK_CODES:
                        raise
                    failed += 1
        for email in [self.account or ''] + [p['email'] for p in self._about_people(rows) if p['internal']]:
            try:
                self.person(email)
            except AppError as error:
                if error.code in REAUTH_CODES:
                    raise
        return {'sent': len(rows), 'failed': failed}

    def about_draft(self, reference=''):
        """生成初版 (AI thread): one call over the reference file (a path the user picked; read,
        never kept), the directory, my sent mail, tasks, the project list and the 理解 rules.
        -> {entries: the draft, not kept, used: what went in}. Without the AI: the directory only."""
        from coremail_desktop.ai import profile as draft
        from coremail_desktop.ai.summary import visible_text
        from coremail_desktop.ai.writing import style_sample
        from coremail_desktop.memory.profile import entry, same
        memory = self._memory()
        if not isinstance(reference, str) or len(reference) > 1000:
            raise AppError('PROFILE_REFERENCE')
        text = ''
        if reference:
            path = Path(reference)
            if path.suffix.casefold() not in ('.md', '.markdown', '.txt'):
                raise AppError('PROFILE_REFERENCE')
            try:
                text = draft.reference_text(path.read_bytes())
            except OSError:
                raise AppError('PROFILE_REFERENCE') from None
        me = self._cached_person(self.account or '')
        directory = {'name': me.get('name') or self.display_name, 'dept': me.get('dept', ''),
                     'title': ' · '.join(v for v in (me.get('title', ''), f'上级 {me["manager"]}' if me.get('manager') else '') if v)}
        try:
            self._ai()
        except AppError as error:
            if error.code != 'AI_NOT_CONFIGURED':
                raise
            line = ' · '.join(v for v in (directory['dept'], directory['title']) if v)
            return {'entries': [entry('role', line, 'ai', 'dir')] if line else [], 'ai': False, 'used': {'directory': bool(line)}}
        rows = self._about_sent()
        people, signature = self._about_people(rows), visible_text(self.prefs().get('signature') or '')
        sent, skipped = [], 0
        for r in rows[:draft.SENT_READ]:
            try:
                document, _ = self._ai_document(r['id'], False)
            except AppError as error:
                skipped += error.code == 'AI_ENCRYPTED_CONFIRM'
                continue
            body = style_sample(document, signature)
            if body:
                to = '、'.join(p['name'] or p['email'] for p in _people(r.get('to') or ''))[:80]
                sent.append({'date': (r.get('date') or '')[:10], 'to': to, 'subject': (r.get('subject') or '')[:120], 'text': body})
        tasks = [(t['id'], str(t.get('system') or ''), str(t.get('content') or '')) for t in sorted(self._open_tasks(), key=lambda t: t['id'])]
        kinds = {'act': '要我做', 'know': '知会', 'ignore': '可以忽略'}
        rules = [((r['sender'] or '任何发件人') + (f'，主题含「{r["keyword"]}」' if r['keyword'] else ''), kinds.get(r['kind'], ''))
                 for r in memory.rules.values()]
        from coremail_desktop.memory.profile import GROUPS, current
        known = [(GROUPS[e['group']][0], e['text']) for e in current(self._profile_items())]
        material = draft.material(text, directory, people, sent, tasks, self._projects(), rules, skipped, known)
        content, _ = self._ai_call(draft.build_messages(self.display_name, material), max_tokens=draft.DRAFT_TOKENS, json_mode=True)
        current = self._profile_items()
        items = [i for i in draft.parse(content, [p['email'] for p in people])
                 if not any(e['group'] == i['group'] and same(e['text'], i['text']) for e in current)]
        return {'entries': items, 'ai': True, 'used': {'reference': bool(text), 'directory': bool(directory['dept'] or directory['title']),
                                                       'sent': len(sent), 'skipped': skipped, 'people': len(people), 'tasks': len(tasks)}}

    def memory_facts(self, project):
        """One project's memory (a project with its systems'), newest first, with what each
        fact replaced (the 时间线); 'parent' names the project of a system."""
        from coremail_desktop.memory.merge import resolve, timeline
        listed = self._projects()
        name = resolve(project, listed) if isinstance(project, str) else ''
        if not name:
            raise AppError('MEMORY_NOT_FOUND')
        entry = next(p for p in listed if p['name'] == name)
        return {'project': name, 'parent': entry['parent'], 'systems': [p['name'] for p in listed if p['parent'] == name],
                'facts': [_fact_view(f) for f in timeline(self._memory().facts, name, listed)]}

    def memory_recent(self, project):
        """这个项目最近 (the reader's strip): the newest two current facts and how many wait."""
        from coremail_desktop.memory.merge import family, resolve, search
        if not self._understand_on() or not isinstance(project, str):
            return {'project': '', 'facts': [], 'pending': 0}
        listed = self._projects()
        name = resolve(project, listed)
        if not name:
            return {'project': '', 'facts': [], 'pending': 0}
        # A system's own facts first; its project's (and the other systems') fill up to two.
        entry = next(p for p in listed if p['name'] == name)
        rows = search(self.memory.facts, name, projects=listed)
        if len(rows) < 2 and entry['parent']:
            rows += [f for f in search(self.memory.facts, entry['parent'], projects=listed) if f not in rows]
        names = family(entry['parent'] or name, listed)
        return {'project': name, 'parent': entry['parent'], 'facts': [_fact_view(f) for f in rows[:2]],
                'pending': sum(f['project'] in names and f['state'] == 'pending' for f in self.memory.facts.values())}

    def memory_correct(self, fact_id, action, text=''):
        """这条不对 (wrong), 已过时 (stale), 改成 (edit), or accept / reject a waiting replacement."""
        from coremail_desktop.ai.understand import FACT
        from coremail_desktop.memory.merge import correct
        memory = self._memory()
        text = re.sub(r'\s+', ' ', text).strip() if isinstance(text, str) else ''
        if action not in ('wrong', 'stale', 'edit', 'accept', 'reject') or (action == 'edit' and not 0 < len(text) <= FACT):
            raise AppError('MEMORY_INVALID')
        changed = correct(memory.facts, str(fact_id), action, text)
        if changed is None:
            raise AppError('MEMORY_NOT_FOUND')
        for fact in changed:
            memory.put_fact(fact)
        return self.memory_facts(self._top(changed[0]['project']))

    def _top(self, name):
        from coremail_desktop.memory.merge import top
        return top(name, self._projects())

    def _memory_search(self, project, text, history=False):
        """问邮箱's memory_search: (project as listed or '', facts with their source mail rows)."""
        from coremail_desktop.memory.merge import resolve, search
        if not self._understand_on():
            return None
        listed = self._projects()
        name = resolve(project, listed) if project else ''
        if project and not name:
            return '', []
        rows = search(self.memory.facts, name, text, history, listed)
        return name, [{**_fact_view(f), 'rows': [r for r in (self.cache.summary(s['mid']) for s in f['sources'] if s.get('mid')) if r]} for f in rows]

    # 每周需要知道、人物卡片、催办 (M3) -------------------------------------------------
    @staticmethod
    def _memory_week_range(offset):
        today = datetime.now().date()
        sunday = today - timedelta(days=(today.weekday() + 1) % 7 + offset * 7)
        return sunday.isoformat(), ((sunday + timedelta(days=6)) if offset else today).isoformat()

    def memory_week(self, offset=0):
        """本周你需要知道的 (offset 1: last week): per project, the facts of the week."""
        from coremail_desktop.memory.merge import week
        if offset not in (0, 1):
            raise AppError('MEMORY_INVALID')
        if not self._understand_on():
            return {'from': '', 'to': '', 'groups': []}
        start, end = self._memory_week_range(offset)
        return {'from': start, 'to': end, 'groups': [{'project': g['project'], 'facts': [_fact_view(f) for f in g['facts']], 'key': g['key']}
                                                     for g in week(self.memory.facts, start, end, self._projects())]}

    def memory_week_brief(self, offset=0, refresh=False):
        """本周你需要知道的, summed up by the AI: per project one sentence and up to 3 points.
        Kept for the same facts of the same week; a new or changed fact makes it again."""
        from coremail_desktop.ai.weekly import WEEK_TOKENS, build_messages, parse
        from coremail_desktop.memory.merge import week
        if offset not in (0, 1):
            raise AppError('MEMORY_INVALID')
        if not self._understand_on():
            return {'from': '', 'to': '', 'projects': {}}
        start, end = self._memory_week_range(offset)
        groups = week(self.memory.facts, start, end, self._projects())
        if not groups:
            return {'from': start, 'to': end, 'projects': {}}
        client = self._ai()
        key = hashlib.sha256(json.dumps([start, end, [[g['project'], [(f['id'], f['state'], f['text']) for f in g['facts']]] for g in groups]],
                                        ensure_ascii=False).encode()).hexdigest()[:24]
        saved = self.cache.get('memoryBriefs') or {}
        if not refresh and key in saved:
            return {**saved[key], 'cached': True}
        content, _ = self._ai_call(build_messages(groups, start, end), max_tokens=WEEK_TOKENS, json_mode=True)
        result = {'from': start, 'to': end, 'projects': parse(content, [g['project'] for g in groups]),
                  'model': getattr(client, 'model', ''), 'at': datetime.now().strftime('%Y-%m-%d %H:%M')}
        saved.pop(key, None)
        saved[key] = result
        self.cache.set('memoryBriefs', dict(list(saved.items())[-8:]))
        return result

    def _mine(self):
        return {a.casefold() for a in [self.account or '', *self.identities] if a}

    def memory_person(self, email, name=''):
        """人物卡片: what this person is in charge of (owner facts naming them), the latest mail
        with them, their mail still waiting for me (要我做) and mine waiting for them (在等别人)."""
        from coremail_desktop.memory.merge import norm
        email = email.strip().casefold() if isinstance(email, str) else ''
        if not email or len(email) > 200 or '@' not in email or not isinstance(name, str) or len(name) > 100:
            raise AppError('MEMORY_INVALID')
        if not self._understand_on():
            return {'on': False}
        cutoff = self._mail_now() - 90 * 86400
        rows = self.cache.matching(lambda r: not r.get('mailbox') and (r.get('ts') or 0) >= cutoff and not r['flags'].get('draft') and (
            (r.get('fromEmail') or '').casefold() == email or email in (r.get('to') or '').casefold()))
        rows.sort(key=lambda r: r.get('ts') or 0, reverse=True)
        names = {norm(n) for n in [name, *(r.get('fromName') for r in rows if (r.get('fromEmail') or '').casefold() == email)] if norm(n) and norm(n) != email}
        names |= {norm(email.partition('@')[0])}
        owner = [_fact_view(f) for f in self.memory.facts.values()
                 if f['state'] == 'current' and f['type'] == 'owner' and any(n in norm(f['text']) for n in names if len(n) >= 2)]
        light = lambda r: {'id': r['id'], 'subject': r.get('subject') or '', 'date': r.get('date') or ''}
        waiting = []
        for r in rows:
            card = self.memory.card(r['id']) or {}
            if (r.get('fromEmail') or '').casefold() == email and card.get('kind') == 'act' and card.get('sure') and not card.get('done'):
                waiting.append({**light(r), 'ask': card.get('ask') or card.get('gist') or ''})
        chase = [{**light(r), 'waiting': r['waiting']} for r in self.followups() if email in (r.get('to') or '').casefold()]
        about = [e['text'] for e in self._profile_items() if e['group'] == 'people' and e.get('email') == email]  # 关于我 first.
        return {'on': True, 'about': about[:3], 'owner': owner[:5], 'recent': [light(r) for r in rows[:5]], 'waiting': waiting[:5], 'chase': chase[:5]}

    def followups(self):
        """在等别人: mail I sent in the last 30 days, at least FOLLOWUP_DAYS ago, that asked
        something (a question mark or a request word in the subject or preview) of its To
        recipients, with no later mail from anyone else in its conversation and no later one
        of mine. Mail the user said needs no follow-up is left out. Only cached mail counts."""
        if not self._understand_on():
            return []
        folders = self._folders or self.cache.get('folders') or []
        sent = {f['id'] for f in folders if f.get('role') == 'sent'}
        now, mine = self._mail_now(), self._mine()
        cutoff, ready = now - UNDERSTAND_DAYS * 86400, now - FOLLOWUP_DAYS * 86400
        dismissed = set(self.memory.get('followupDismissed') or [])
        skip = skip_folders(folders)
        mail = self.cache.matching(lambda r: not r.get('mailbox') and (r.get('ts') or 0) >= cutoff and r['fid'] not in skip
                                   and not r['flags'].get('draft') and not r['flags'].get('scheduleDelivery'))
        threads = {}
        for r in mail:
            threads.setdefault(conversation_key(r.get('subject') or ''), []).append(r)
        out = []
        for r in mail:
            if r['fid'] not in sent or r['ts'] > ready or r['id'] in dismissed or not ASKING.search(f"{r.get('subject') or ''} {r.get('preview') or ''}"):
                continue
            to = [(n, a) for n, a in getaddresses([r.get('to') or '']) if a and a.casefold() not in mine]
            if not to:
                continue
            key = conversation_key(r.get('subject') or '')
            later = [x for x in threads.get(key, ()) if x['ts'] > r['ts'] and x['id'] != r['id']] if key else []
            if any(x['fid'] in sent or (x.get('fromEmail') or '').casefold() not in mine for x in later):
                continue  # Answered, or followed up already (the newest of mine is the one to chase).
            out.append({**r, 'waiting': int((now - r['ts']) // 86400), 'toNames': '、'.join(n or a for n, a in to[:5])})
        out.sort(key=lambda r: r['waiting'], reverse=True)
        return out

    def followup_dismiss(self, mid, undo=False):
        """不用跟进 (or its 撤销) for one sent mail."""
        if not isinstance(mid, str) or not mid or len(mid) > 200:
            raise AppError('MEMORY_INVALID')
        memory = self._memory()
        kept = [m for m in memory.get('followupDismissed') or [] if m != mid]
        memory.set('followupDismissed', kept[-FOLLOWUP_KEEP:] if undo else (kept + [mid])[-FOLLOWUP_KEEP:])
        return len(self.followups())

    def poll(self):
        """Refresh folder counts and the newest inbox page; report new unread mail."""
        if self.cache is None:
            raise AppError('NOT_AUTHENTICATED')
        if not self._signed_in and self._password:
            self._connect()
        inbox = next((f['id'] for f in self._folders if f['role'] == 'inbox'), '1')
        known = self.cache.known_ids(inbox)
        first_sync = not known and not self.cache.get('inboxSynced')
        f_page = self._io.submit(self.messages, inbox, 0, 50)
        f_folders = self._io.submit(self.folders, True)
        f_shared = self._io.submit(self.shared_mailboxes, True) if self._shared and not self.feature_hidden('mail.shared') else None
        page = f_page.result()
        folders = f_folders.result()
        self.cache.set('inboxSynced', True)
        fresh = [] if first_sync else [r for r in page['rows'] if r['id'] not in known and not r['flags'].get('read')]
        if not self._identity_fresh:  # Fast start used the cached identities: refresh them once.
            self._refresh_identity()
        result = {'folders': folders, 'inbox': inbox, 'rows': page['rows'], 'total': page['total'], 'new': fresh}
        if f_shared is not None:
            try:
                result['shared'] = f_shared.result()  # Counts only; no notifications.
            except AppError as error:
                if error.code in REAUTH_CODES:
                    raise
        return result
