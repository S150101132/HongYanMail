"""Qt host for the web interface: window, bridge, tray, notifications, file dialogs.

The interface is served from the private hongyan://app/ scheme. Mail bodies are
rendered by the page inside a script-less sandboxed frame; all network access
from the web view is blocked except remote images the user allowed per message.
"""
import base64
import json
import logging
import mimetypes
import os
import threading
import time
import traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import quote

from PySide6.QtCore import QBuffer, QByteArray, QFile, QIODevice, QMarginsF, QMimeData, QObject, QSize, QTimer, QUrl, Qt, Signal, Slot
from PySide6.QtGui import QAction, QDesktopServices, QGuiApplication, QKeySequence, QPageLayout, QPageSize, QShortcut
from PySide6.QtPrintSupport import QPrintDialog, QPrinter
from PySide6.QtWebChannel import QWebChannel
from PySide6.QtWebEngineCore import (QWebEngineContextMenuRequest, QWebEnginePage, QWebEngineProfile, QWebEngineSettings,
                                     QWebEngineUrlRequestInfo, QWebEngineUrlRequestInterceptor,
                                     QWebEngineUrlRequestJob, QWebEngineUrlScheme, QWebEngineUrlSchemeHandler)
from PySide6.QtWebEngineWidgets import QWebEngineView
from PySide6.QtWidgets import QApplication, QDialog, QFileDialog, QMainWindow, QMenu, QSystemTrayIcon

from coremail_desktop.errors import AppError
from coremail_desktop.app.backend import NETWORK_CODES
from coremail_desktop.app.tray_check import tray_registered
from coremail_desktop.ui.branding import app_icon
from coremail_desktop.ui.messages import login_message, user_message, with_text

WEB_ROOT = Path(__file__).resolve().parent / 'web'
# 拼写检查: Chromium's en-US Hunspell dictionary (chromium/deps/hunspell_dictionaries,
# en-US-10-2.bdic). Qt reads the folder once, before the first profile exists.
os.environ.setdefault('QTWEBENGINE_DICTIONARIES_PATH', str(Path(__file__).resolve().parent / 'dictionaries'))
SCHEME = b'hongyan'
APP_URL = 'hongyan://app/index.html'

_scheme = QWebEngineUrlScheme(SCHEME)
_scheme.setSyntax(QWebEngineUrlScheme.Syntax.Host)
_scheme.setFlags(QWebEngineUrlScheme.Flag.SecureScheme | QWebEngineUrlScheme.Flag.LocalAccessAllowed)
QWebEngineUrlScheme.registerScheme(_scheme)

# Methods the page may call. Everything else is refused.
BACKEND_METHODS = {
    'savedLogin': 'saved_login', 'login': 'login', 'autoLogin': 'auto_login', 'logout': 'logout',
    'profile': 'profile', 'prefs': 'prefs', 'setPrefs': 'set_prefs', 'folders': 'folders',
    'cachedView': 'cached_view', 'messages': 'messages', 'openMessage': 'open_message',
    'setFlags': 'set_flags', 'move': 'move', 'delete': 'delete', 'searchLocal': 'search_local',
    'searchServer': 'search_server', 'suggest': 'suggest', 'compose': 'compose', 'saveDraft': 'save_draft',
    'listDrafts': 'list_drafts', 'restoreDraft': 'restore_draft', 'deleteDraft': 'delete_draft',
    'send': 'send', 'poll': 'poll', 'prefetch': 'prefetch', 'networkCheck': 'network_check', 'encryptionCheck': 'encryption_check',
    'certificateStatus': 'certificate_status', 'forgetCertificate': 'forget_certificate',
    'deliveryStatus': 'delivery_status', 'recall': 'recall', 'scheduled': 'scheduled', 'unschedule': 'unschedule',
    'editScheduled': 'edit_scheduled', 'reschedule': 'reschedule',
    'sharedMailboxes': 'shared_mailboxes',
    'directory': 'directory', 'members': 'members', 'personalContacts': 'personal_contacts', 'findPeople': 'find_people',
    'person': 'person', 'contactsScan': 'contacts_scan', 'contactCompanies': 'contact_companies',
    'renameContactCompany': 'rename_contact_company', 'setContactHidden': 'set_contact_hidden',
    'searchCapabilities': 'search_capabilities',
    'rules': 'rules', 'saveRule': 'save_rule', 'setRuleEnabled': 'set_rule_enabled', 'deleteRule': 'delete_rule', 'moveRule': 'move_rule',
    'ruleMatches': 'rule_matches', 'applyRule': 'apply_rule', 'undoRuleApply': 'undo_rule_apply',
    'autoReply': 'auto_reply', 'setAutoReply': 'set_auto_reply', 'tags': 'tags', 'saveTag': 'save_tag', 'deleteTag': 'delete_tag',
    'tagMessages': 'tag_messages', 'tagView': 'tag_view', 'respondInvitation': 'respond_invitation',
    'recipientGroups': 'recipient_groups', 'saveRecipientGroup': 'save_recipient_group',
    'deleteRecipientGroup': 'delete_recipient_group', 'applyRecipientGroups': 'apply_recipient_groups',
    'messageRecipients': 'message_recipients',
    'cancelSend': 'cancel_send', 'heldSends': 'held_sends', 'outbox': 'outbox', 'outboxRemove': 'outbox_remove',
    'dismissReview': 'dismiss_review', 'flushOutbox': 'flush_outbox', 'editServerDraft': 'edit_server_draft',
    'createFolder': 'create_folder', 'renameFolder': 'rename_folder', 'deleteFolder': 'delete_folder', 'markAllRead': 'mark_all_read',
    'reportSpam': 'report_spam', 'purge': 'purge', 'emptyFolder': 'empty_folder',
    'senderLists': 'sender_lists', 'addSenders': 'add_senders', 'removeSender': 'remove_sender',
    'previewAttachment': 'attachment_preview', 'openAttachment': 'open_attachment',
    'threadCounts': 'thread_counts', 'thread': 'thread',
    'aiSettings': 'ai_settings', 'setAiSettings': 'set_ai_settings', 'aiTest': 'ai_test', 'aiModels': 'ai_models', 'summarize': 'summarize',
    'mcpStatus': 'mcp_status', 'setMcp': 'set_mcp',
    'askMailbox': 'ask_mailbox', 'cancelAsk': 'cancel_ask', 'assistantPlanRun': 'assistant_plan_run',
    'assistantDraftCompose': 'assistant_draft_compose', 'assistantDraftWrite': 'assistant_draft_write',
    'assistantNudge': 'assistant_nudge', 'assistantNudgeDismiss': 'assistant_nudge_dismiss', 'assistantLinkRun': 'assistant_link_run',
    'assistantMailRun': 'assistant_mail_run', 'assistantMailUndo': 'assistant_mail_undo',
    'replyIdeas': 'reply_ideas', 'draftReply': 'draft_reply', 'writeFromNote': 'write_from_note', 'styleTables': 'style_tables', 'cancelAi': 'cancel_ai',
    'precheck': 'precheck', 'threadAiStatus': 'thread_ai_status', 'summarizeThread': 'summarize_thread',
    'archiveStatus': 'archive_status', 'setArchiveFolder': 'set_archive_folder', 'archiveScan': 'archive_scan',
    'archiveView': 'archive_view', 'searchArchive': 'search_archive',
    'tasksStatus': 'tasks_status', 'tasksSetFolder': 'tasks_set_folder', 'tasksOverview': 'tasks_overview', 'taskGet': 'task_get',
    'taskCreate': 'task_create', 'taskUpdate': 'task_update', 'taskProgress': 'task_progress', 'taskComplete': 'task_complete',
    'taskCancel': 'task_cancel', 'taskReopen': 'task_reopen', 'taskReview': 'task_review', 'tasksPending': 'tasks_pending',
    'tasksVerify': 'tasks_verify', 'tasksImportPreview': 'tasks_import_preview', 'tasksImport': 'tasks_import',
    'tasksExport': 'tasks_export', 'tasksResolve': 'tasks_resolve', 'tasksStopLive': 'tasks_stop_live', 'tasksRestore': 'tasks_restore',
    'tasksCompare': 'tasks_compare', 'taskLink': 'task_link', 'taskUnlink': 'task_unlink',
    'tasksCommand': 'tasks_command', 'tasksCommandRun': 'tasks_command_run',
    'tasksFromMail': 'tasks_from_mail', 'taskUndo': 'task_undo', 'tasksMailIndex': 'tasks_mail_index',
    'taskStory': 'task_story', 'taskStoryTitles': 'task_story_titles',
    'tasksNewMail': 'tasks_new_mail', 'tasksAutoMail': 'tasks_auto_mail',
    'weeklyOpen': 'weekly_open', 'weeklyGenerate': 'weekly_generate', 'weeklySave': 'weekly_save',
    'aiEncrypted': 'ai_encrypted', 'setAiEncrypted': 'set_ai_encrypted',
    'understandStatus': 'understand_status', 'setUnderstand': 'set_understand', 'understandPending': 'understand_pending',
    'understandFetch': 'understand_fetch', 'understandMail': 'understand_mail', 'understandCards': 'understand_cards',
    'understandView': 'understand_view', 'understandCorrect': 'understand_correct', 'understandSetDone': 'understand_set_done', 'understandRules': 'understand_rules',
    'understandAddRule': 'understand_add_rule', 'understandDeleteRule': 'understand_delete_rule', 'understandClear': 'understand_clear',
    'memoryProjects': 'memory_projects', 'memoryProject': 'memory_project', 'memoryFacts': 'memory_facts', 'memoryRecent': 'memory_recent',
    'memoryCorrect': 'memory_correct', 'memoryWeek': 'memory_week', 'memoryWeekBrief': 'memory_week_brief', 'memoryPerson': 'memory_person', 'followups': 'followups',
    'todayWaiting': 'today_waiting',
    'followupDismiss': 'followup_dismiss',
    'aboutMe': 'about_me', 'aboutEntry': 'about_entry', 'aboutAdd': 'about_add', 'aboutPrepare': 'about_prepare', 'aboutDraft': 'about_draft',
    'aboutPending': 'about_pending', 'aboutRestore': 'about_restore', 'aboutRemove': 'about_remove', 'assistantRememberRun': 'assistant_remember_run',
    'notesList': 'notes_list', 'noteSave': 'note_save', 'noteRemove': 'note_remove', 'noteState': 'note_state', 'noteUndo': 'note_undo',
    'noteStale': 'note_stale', 'notesBackfill': 'notes_backfill', 'notesBackfillPlan': 'notes_backfill_plan',
    'aboutToNote': 'about_to_note',
    'usageReport': 'usage_report', 'usageTrack': 'usage_track', 'setFeatureHidden': 'set_feature_hidden',
}
# Read-only calls may run beside a long send or list fetch. 撤销 (cancelSend) must not
# wait behind other mail work: the backend's hold lock decides between undo and release.
FAST_METHODS = {'savedLogin', 'profile', 'prefs', 'cachedView', 'searchLocal', 'suggest', 'encryptionCheck', 'certificateStatus',
                'searchCapabilities', 'directory', 'members', 'personalContacts', 'findPeople', 'person',
                'recipientGroups', 'aiSettings', 'mcpStatus', 'setMcp', 'cancelAsk', 'cancelAi', 'precheck', 'archiveStatus', 'archiveView', 'searchArchive',
                'cancelSend', 'heldSends', 'threadCounts', 'openAttachment',
                'aiEncrypted', 'understandStatus', 'understandPending', 'understandCards', 'understandView', 'understandRules',
                'memoryProjects', 'memoryFacts', 'memoryRecent', 'memoryWeek', 'memoryPerson', 'followups', 'aboutMe', 'notesList',
                'weeklyOpen', 'weeklySave', 'usageReport', 'usageTrack'}
# Fast methods that write: one at a time, in the order the page sent them (a later save never loses to an earlier one).
FAST_WRITE_METHODS = {'weeklySave', 'setMcp', 'setFeatureHidden'}
# AI calls take up to a minute: their own thread, so mail work never waits behind them.
AI_METHODS = {'summarize', 'aiTest', 'aiModels', 'askMailbox', 'tasksCommand', 'tasksFromMail', 'taskStoryTitles', 'tasksAutoMail', 'weeklyGenerate',
              'replyIdeas', 'draftReply', 'writeFromNote', 'styleTables', 'summarizeThread', 'understandMail', 'assistantDraftWrite',
              'memoryWeekBrief', 'aboutDraft', 'contactCompanies', 'notesBackfill'}
# Background AI work runs in its own pool so interactive AI (问鸿雁 / 总结 / 写信) never waits behind it.
AI_BACKGROUND_METHODS = {'understandMail', 'tasksAutoMail', 'contactCompanies', 'notesBackfill'}
# Streamed AI text: each piece reaches the page as an aiStream event.
STREAM_METHODS = {'draftReply', 'writeFromNote', 'assistantDraftWrite'}
# Scanning the local archive takes minutes the first time: a thread of its own.
ARCHIVE_METHODS = {'archiveScan'}
# 任务中心: one thread, so every task change and its export run one after another.
TASK_METHODS = {name for name in BACKEND_METHODS if name.startswith('task')} | {'assistantPlanRun',
                                                                                'assistantNudgeDismiss', 'assistantLinkRun', 'todayWaiting'}
# assistantNudge reads the task's conversation from the server: the mail thread, like thread.
# Called only by the app itself (the undo timer), never by the page.
INTERNAL_METHODS = {'releaseSend': 'release_send'}
# Events a pop-out reader may pass on to the main window.
POPOUT_EVENTS = {'mailChanged', 'authRequired', 'afterSend'}  # afterSend: 发后跟进 shows in the main window.
# One-shot documents for printing, served at hongyan://app/print/<token>.html.
_PRINT_DOCS = {}
BACKGROUND_METHODS = {'prefetch', 'networkCheck', 'understandFetch'}
# Opening a mail has its own thread: a cached mail shows at once, never behind a sync, a
# folder load or a move on the mail thread. Its mark-read goes to the mail thread (defer).
READER_METHODS = {'openMessage'}
# Sending (encrypting, uploading attachments) takes seconds to minutes: its own thread, so
# reading and moving mail never waits behind it. 'send' first passes the mail thread, so
# the composer's earlier saves land before it.
SEND_METHODS = {'send', 'releaseSend', 'flushOutbox'}
_LAST_SAVE_DIR = []  # Folder of the last successful save this session.


def _warm_imports():
    """Load the HTML sanitizer after the window is up, so opening the first mail does not wait for it."""
    import bleach  # noqa: F401


class _LogFile(logging.FileHandler):
    """A log file whose folder is made again if it went away (deleted data folder, test scratch)."""

    def _open(self):
        Path(self.baseFilename).parent.mkdir(parents=True, exist_ok=True)
        return super()._open()


def _writable(folder):
    try:
        folder.mkdir(parents=True, exist_ok=True)
        probe = folder / ('.write-test-%d' % os.getpid())
        probe.write_bytes(b'x')
        probe.unlink()
        return True
    except OSError:
        return False


def _save_dir(backend):
    """Where save dialogs open: the last folder used, else 下载, else 下载 inside the
    data folder. Some managed PCs forbid this program from writing the user profile,
    and Windows' own dialog would then refuse 下载 with a permission box."""
    for folder in (*_LAST_SAVE_DIR, Path.home() / 'Downloads'):
        if _writable(folder):
            return folder
    return backend.data_dir / '下载'


def _saved(target):
    _LAST_SAVE_DIR[:] = [Path(target).parent]


def _copy_dir(backend):
    """A fresh folder for the .eml files of the last Ctrl+C (the clipboard names files,
    so they must exist until pasted). Earlier copies are removed first; the system temp
    folder is preferred, the data folder is the fallback on PCs that forbid it."""
    import shutil
    import tempfile
    temp = Path(tempfile.gettempdir()) / 'Hongyan-copy'
    folder = temp if _writable(temp) else backend.data_dir / '复制的邮件'
    shutil.rmtree(folder, ignore_errors=True)
    return folder


def _png_from_image(data):
    """Image bytes Chromium cannot show (TIFF) as PNG, decoded by Qt's image plugins.
    Called on a worker thread: QImage needs no GUI thread."""
    from PySide6.QtGui import QImage
    image = QImage.fromData(QByteArray(bytes(data)))
    if image.isNull() or image.width() * image.height() > 80_000_000:
        return None
    out = QBuffer()
    out.open(QIODevice.OpenModeFlag.WriteOnly)
    image.save(out, 'PNG')
    return bytes(out.data())


def _pdf_text(data, limit=20000, pages=30):
    """The text of a PDF (附件速读), page by page until limit characters; None when it
    cannot be read (damaged, password-protected, scanned). Called on the AI thread."""
    from PySide6.QtPdf import QPdfDocument
    buffer = QBuffer()
    buffer.setData(QByteArray(bytes(data)))
    buffer.open(QIODevice.OpenModeFlag.ReadOnly)
    document = QPdfDocument(None)
    try:
        document.load(buffer)
        if document.status() != QPdfDocument.Status.Ready:
            return None
        out, size = [], 0
        for page in range(min(document.pageCount(), pages)):
            text = document.getAllText(page).text()
            out.append(text)
            size += len(text)
            if size >= limit:
                break
        return '\n'.join(out).strip() or None
    finally:
        document.close()
        buffer.close()


class _SchemeHandler(QWebEngineUrlSchemeHandler):
    def requestStarted(self, job):
        url = job.requestUrl()
        name = url.path().lstrip('/') or 'index.html'
        if url.host() != 'app' or job.requestMethod() != b'GET':
            job.fail(QWebEngineUrlRequestJob.Error.UrlNotFound)
            return
        if name.startswith('print/'):
            data = _PRINT_DOCS.pop(name[6:].removesuffix('.html'), None)
            if data is None:
                job.fail(QWebEngineUrlRequestJob.Error.UrlNotFound)
                return
        elif name == 'qwebchannel.js':
            source = QFile(':/qtwebchannel/qwebchannel.js')
            source.open(QIODevice.OpenModeFlag.ReadOnly)
            data = bytes(source.readAll())
        else:
            path = (WEB_ROOT / name).resolve()
            if WEB_ROOT not in path.parents or not path.is_file():
                job.fail(QWebEngineUrlRequestJob.Error.UrlNotFound)
                return
            data = path.read_bytes()
        kind = {'.js': 'text/javascript', '.css': 'text/css', '.html': 'text/html', '.svg': 'image/svg+xml'}.get(
            Path(name).suffix, 'application/octet-stream')
        buffer = QBuffer(job)
        buffer.setData(QByteArray(data))
        buffer.open(QIODevice.OpenModeFlag.ReadOnly)
        job.reply(kind.encode('ascii'), buffer)


class _Interceptor(QWebEngineUrlRequestInterceptor):
    def __init__(self, parent):
        super().__init__(parent)
        self.allow_remote_images = False

    def interceptRequest(self, info):
        url = info.requestUrl()
        scheme = url.scheme().lower()
        if scheme in ('hongyan', 'data', 'about', 'blob', 'qrc'):
            return
        image = info.resourceType() == QWebEngineUrlRequestInfo.ResourceType.ResourceTypeImage
        if scheme in ('http', 'https') and image and self.allow_remote_images:
            return
        info.block(True)


class _Page(QWebEnginePage):
    link_requested = Signal(QUrl)

    def acceptNavigationRequest(self, url, navigation_type, is_main_frame):
        scheme = url.scheme().lower()
        if navigation_type == QWebEnginePage.NavigationType.NavigationTypeLinkClicked:
            if scheme in ('http', 'https', 'mailto'):
                self.link_requested.emit(url)
            return False
        if is_main_frame:
            return url.toString().startswith('hongyan://app/')
        return scheme in ('about', 'data')

    def createWindow(self, window_type):
        return None

    def javaScriptConsoleMessage(self, level, message, line, source):
        if os.environ.get('HONGYAN_DEBUG'):
            print(f'[js] {source}:{line} {message}')


def _lock_down(page, javascript=True):
    settings = page.settings()
    for attribute, value in ((QWebEngineSettings.WebAttribute.LocalContentCanAccessRemoteUrls, False),
                             (QWebEngineSettings.WebAttribute.LocalContentCanAccessFileUrls, False),
                             (QWebEngineSettings.WebAttribute.PluginsEnabled, False),
                             (QWebEngineSettings.WebAttribute.PdfViewerEnabled, False),
                             (QWebEngineSettings.WebAttribute.JavascriptCanOpenWindows, False),
                             (QWebEngineSettings.WebAttribute.JavascriptEnabled, javascript),
                             (QWebEngineSettings.WebAttribute.AutoLoadImages, True)):
        settings.setAttribute(attribute, value)


def _make_web(owner):
    """An off-the-record profile serving the private scheme, with its own request
    interceptor (so remote images are allowed per window), and a locked-down page."""
    profile = QWebEngineProfile(owner)  # Off-the-record: nothing persisted by Chromium.
    profile.installUrlSchemeHandler(SCHEME, _SchemeHandler(profile))
    interceptor = _Interceptor(profile)
    profile.setUrlRequestInterceptor(interceptor)
    profile.setSpellCheckLanguages(['en-US']); profile.setSpellCheckEnabled(True)  # Only where the page asks (the composer).
    page = _Page(profile, owner)
    _lock_down(page)
    return profile, interceptor, page


def _spelling_menu(view, bridge):
    """No Chromium menu: the page draws its own. A right-click on a misspelled word in the
    composer (spellcheck on, page did not take the click) sends the suggestions to it; one
    on a picture in a mail body or the composer asks the page for its 复制图片 menu (native copyImage)."""
    view.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)

    def requested(pos):
        request = view.lastContextMenuRequest()
        if request is None: return
        if request.isContentEditable() and request.misspelledWord():
            bridge.emit_event('spelling', {'word': request.misspelledWord(), 'suggestions': list(request.spellCheckerSuggestions())[:6]})
        elif request.mediaType() == QWebEngineContextMenuRequest.MediaType.MediaTypeImage:
            # Read or being written (the composer, quoted mail too); a picture in a table cell
            # gets the page's table menu instead (the page takes that click).
            bridge.emit_event('imageMenu', {'x': pos.x(), 'y': pos.y()})
    view.customContextMenuRequested.connect(requested)


class Bridge(QObject):
    reply = Signal(str, bool, str)
    event = Signal(str, str)
    _done = Signal(str, bool, str)

    def __init__(self, shell, host=None, share=None):
        """host: the window whose page this bridge serves (natives are looked up on it
        first). share: another bridge whose worker threads to use, so the backend is
        still called from one mail thread in order."""
        super().__init__(host or shell)
        self.shell = shell
        self.host = host or shell
        self.backend = shell.backend
        self._owns_pools = share is None
        if share is None:
            self._serial = ThreadPoolExecutor(max_workers=1, thread_name_prefix='hongyan-mail')
            self._fast = ThreadPoolExecutor(max_workers=4, thread_name_prefix='hongyan-fast')
            self._fast_write = ThreadPoolExecutor(max_workers=1, thread_name_prefix='hongyan-fast-write')
            self._background = ThreadPoolExecutor(max_workers=1, thread_name_prefix='hongyan-prefetch')
            self._ai = ThreadPoolExecutor(max_workers=3, thread_name_prefix='hongyan-ai')
            self._ai_bg = ThreadPoolExecutor(max_workers=3, thread_name_prefix='hongyan-ai-bg')
            self._archive = ThreadPoolExecutor(max_workers=1, thread_name_prefix='hongyan-archive')
            self._tasks = ThreadPoolExecutor(max_workers=1, thread_name_prefix='hongyan-tasks')
            self._send = ThreadPoolExecutor(max_workers=1, thread_name_prefix='hongyan-send')
            self._reader = ThreadPoolExecutor(max_workers=2, thread_name_prefix='hongyan-reader')
            self.backend.defer = self._later
        else:
            self._serial, self._fast, self._background, self._ai, self._ai_bg = share._serial, share._fast, share._background, share._ai, share._ai_bg
            self._fast_write = share._fast_write
            self._archive, self._tasks, self._send, self._reader = share._archive, share._tasks, share._send, share._reader
        self._done.connect(self._deliver, Qt.ConnectionType.QueuedConnection)
        self._mcp = None
        if share is None:  # 本机只读 MCP 服务 (X1): one listener, its calls on the AI thread.
            from coremail_desktop.mcp.server import Host
            self._mcp = Host(self.backend.mcp_answer, lambda fn: self._ai.submit(fn).result())
            self.mcp_sync()

    def mcp_sync(self):
        """Listen while 允许本机 AI 工具读取邮箱 is on (a new key each time it is turned on)."""
        if self._mcp is None:
            return
        record = self.backend.mcp_record()
        try:
            self._mcp.start(record['pipe'], record['key'].encode('ascii')) if record else self._mcp.stop()
        except OSError as error:
            self.shell.log_internal_error('mcp', error)

    def _later(self, work):
        """Server work after a reply (mark read on open), queued on the mail thread."""
        try:
            self._serial.submit(work)
        except RuntimeError:
            pass  # Closing: the next sync settles it.

    def emit_event(self, name, value=None):
        self.event.emit(name, json.dumps(value, ensure_ascii=False))

    @Slot(str, bool, str)
    def _deliver(self, request_id, ok, payload):
        if request_id.startswith('internal:'):
            self.shell.internal_result(request_id, ok, payload)
        else:
            self.reply.emit(request_id, ok, payload)

    def run(self, request_id, name, params):
        if name == 'askMailbox':  # Each search and read shows on the page as it happens.
            params = {**params, 'progress': lambda step: self.emit_event('askProgress', step)}
        elif name in STREAM_METHODS:
            params = {**params, 'progress': lambda piece: self.emit_event('aiStream', piece)}
        elif name == 'archiveScan':
            params = {**params, 'progress': lambda step: self.emit_event('archiveProgress', step)}

        def work():
            try:
                result = with_text(getattr(self.backend, BACKEND_METHODS.get(name) or INTERNAL_METHODS[name])(**params))  # Codes -> text (K4).
                if name == 'send' and isinstance(result, dict) and result.get('state') == 'Held':
                    # The undo delay runs in the main window, so closing to the tray (or
                    # closing the pop-out that sent it) still sends when it ends.
                    self.shell.send_held.emit(result['localId'], result['revision'], result['delayMs'])
                if name in ('setMcp', 'setFeatureHidden'):
                    self.mcp_sync()  # 设置 is in the main window, whose bridge holds the listener.
                self._done.emit(request_id, True, json.dumps(result, ensure_ascii=False, default=str))
            except Exception as error:  # Only fixed codes and fixed text reach the page.
                code = getattr(error, 'code', 'INTERNAL_ERROR') if isinstance(error, AppError) or hasattr(error, 'code') else 'INTERNAL_ERROR'
                if code == 'INTERNAL_ERROR':
                    self.shell.log_internal_error(name, error)
                text = login_message(code) if name in ('login', 'autoLogin') else user_message(code)
                if code in ('SESSION_EXPIRED', 'NOT_AUTHENTICATED') and name not in ('login', 'autoLogin'):
                    self.emit_event('authRequired')
                elif code in ('AUTH_REJECTED', 'AUTH_CHALLENGE') and name not in ('login', 'autoLogin'):
                    # Fast start signs in on the first server call: a changed password shows up here.
                    self.emit_event('authRequired', {'message': login_message(code)})
                self._done.emit(request_id, False, json.dumps({'code': code, 'message': text}, ensure_ascii=False))
        pool = (self._background if name in BACKGROUND_METHODS else self._reader if name in READER_METHODS
                else self._fast_write if name in FAST_WRITE_METHODS
                else self._fast if name in FAST_METHODS
                else self._ai_bg if name in AI_BACKGROUND_METHODS
                else self._ai if name in AI_METHODS else self._archive if name in ARCHIVE_METHODS
                else self._tasks if name in TASK_METHODS else self._send if name in SEND_METHODS else self._serial)

        def hop():
            try:
                self._send.submit(work)
            except RuntimeError:
                pass
        try:
            self._serial.submit(hop) if name == 'send' else pool.submit(work)
        except RuntimeError:
            pass  # The window is closing: its mail thread no longer takes work.

    @Slot(str, str, str)
    def call(self, request_id, method, args_json):
        try:
            params = json.loads(args_json or '{}')
            if not isinstance(params, dict):
                raise ValueError
        except ValueError:
            self.reply.emit(request_id, False, json.dumps({'code': 'INVALID_REQUEST', 'message': '请求无效。'}))
            return
        native = getattr(self.host, 'native_' + method, None) or getattr(self.shell, 'native_' + method, None)
        if native is not None:
            try:
                self.backend.usage.record_method('native_' + method, params)
            except Exception:
                pass
            try:
                result = with_text(native(**params))  # As backend results (K4).
                self.reply.emit(request_id, True, json.dumps(result, ensure_ascii=False))
            except Exception as error:
                code = error.code if isinstance(error, AppError) else 'WRITE_DENIED' if isinstance(error, PermissionError) else 'INTERNAL_ERROR'
                if code == 'INTERNAL_ERROR':
                    self.shell.log_internal_error(method, error)
                self.reply.emit(request_id, False, json.dumps({'code': code, 'message': user_message(code)}, ensure_ascii=False))
            return
        if method not in BACKEND_METHODS:
            self.reply.emit(request_id, False, json.dumps({'code': 'OPERATION_NOT_ALLOWED', 'message': user_message('OPERATION_NOT_ALLOWED')}))
            return
        try:
            self.backend.usage.record_method(method, params)
        except Exception:
            pass
        self.run(request_id, method, params)

    def shutdown(self):
        if not self._owns_pools:
            return
        if self._mcp is not None:
            self._mcp.stop()
        self._serial.shutdown(wait=False, cancel_futures=True)
        self._fast.shutdown(wait=False, cancel_futures=True)
        self._fast_write.shutdown(wait=False, cancel_futures=True)
        self._background.shutdown(wait=False, cancel_futures=True)
        self._ai.shutdown(wait=False, cancel_futures=True)
        self._ai_bg.shutdown(wait=False, cancel_futures=True)
        self._archive.shutdown(wait=False, cancel_futures=True)
        self._send.shutdown(wait=False, cancel_futures=True)
        self._reader.shutdown(wait=False, cancel_futures=True)
        self._tasks.shutdown(wait=False)  # Task changes already asked for still run (and export).


def _colorref(value):
    """'#rrggbb' → Windows COLORREF (0x00bbggrr); None for anything else."""
    value = str(value or '').strip()
    if len(value) != 7 or value[0] != '#':
        return None
    try:
        r, g, b = bytes.fromhex(value[1:])
    except ValueError:
        return None
    return r | g << 8 | b << 16


def _tint_caption(window, color):
    """The native title bar takes the theme's or the user's colour, with dark or light
    text to match (Windows 11; older Windows ignores the attributes and keeps its own bar)."""
    caption = _colorref(color)
    if os.name != 'nt' or caption is None:
        return False
    import ctypes
    hwnd = ctypes.c_void_p(int(window.winId()))
    dark = (caption & 0xff) * 0.3 + (caption >> 8 & 0xff) * 0.59 + (caption >> 16) * 0.11 < 140
    text = 0xf7f4f2 if dark else 0x281810  # #f2f4f7 / #101828.
    values = [(20, int(dark)), (35, caption), (34, caption), (36, text)]  # Dark mode, caption, border, title text.
    try:
        for attribute, value in values:
            value = ctypes.c_uint(value)
            ctypes.windll.dwmapi.DwmSetWindowAttribute(hwnd, attribute, ctypes.byref(value), ctypes.sizeof(value))
    except (AttributeError, OSError):
        return False
    return True


class _PrintHost:
    """Print and export for a window with a profile, a bridge and the backend.
    The document is built by the backend and laid out by a hidden, script-less view."""

    def native_setTitleBar(self, color=''):
        return _tint_caption(self, color)

    def _render_print(self, mid, remote, ready):
        token = os.urandom(12).hex()
        _PRINT_DOCS[token] = self.backend.print_html(mid, bool(remote)).encode('utf-8')
        view = QWebEngineView()  # Never shown.
        page = _Page(self.profile, view)
        _lock_down(page, javascript=False)
        view.setPage(page)
        self._printing = getattr(self, '_printing', set())
        self._printing.add(view)

        def loaded(ok):
            page.loadFinished.disconnect(loaded)
            _PRINT_DOCS.pop(token, None)
            ready(view, ok) if ok else self._print_done(view, False)
        page.loadFinished.connect(loaded)
        page.load(QUrl(f'hongyan://app/print/{token}.html'))

    def _print_done(self, view, ok, code='PRINT_FAILED', kind='print'):
        self._printing.discard(view)
        view.deleteLater()
        self.bridge.emit_event('printed', {'kind': kind, 'ok': bool(ok), 'message': '' if ok else user_message(code)})

    def native_printMessage(self, mid='', remote=False):
        printer = QPrinter(QPrinter.PrinterMode.HighResolution)
        printer.setDocName(self.backend.file_stem(mid))
        if QPrintDialog(printer, self).exec() != QDialog.DialogCode.Accepted:
            return False

        def ready(view, _ok):
            view.printFinished.connect(lambda done: self._print_done(view, done))
            view.print(printer)
        self._print_printer = printer  # Kept alive until printing finishes.
        self._render_print(mid, remote, ready)
        return True

    def native_exportPdf(self, mid='', remote=False):
        name = self.backend.file_stem(mid) + '.pdf'
        target, _ = QFileDialog.getSaveFileName(self, '导出为 PDF', str(_save_dir(self.backend) / name), 'PDF 文件 (*.pdf)')
        if not target:
            return False

        def ready(view, _ok):
            def written(data):
                try:
                    if not data:
                        raise ValueError
                    Path(target).write_bytes(bytes(data))
                except OSError:
                    self._print_done(view, False, 'WRITE_DENIED', 'pdf')
                except ValueError:
                    self._print_done(view, False, 'PRINT_FAILED', 'pdf')
                else:
                    _saved(target)
                    self._print_done(view, True, kind='pdf')
            layout = QPageLayout(QPageSize(QPageSize.PageSizeId.A4), QPageLayout.Orientation.Portrait,
                                 QMarginsF(15, 15, 15, 15), QPageLayout.Unit.Millimeter)
            view.page().printToPdf(written, layout)
        self._render_print(mid, remote, ready)
        return True

    def native_copyText(self, text):
        if not isinstance(text, str):
            raise AppError('INVALID_REQUEST')
        QApplication.clipboard().setText(text)
        return True

    def native_copyMail(self, mids=()):
        """Ctrl+C on mail: the messages go on the clipboard as .eml files, to paste into a
        folder, a chat or another mail. Encrypted mail is copied as its encrypted original."""
        if not isinstance(mids, list) or not 0 < len(mids) <= 200:
            raise AppError('INVALID_MAIL_ACTION')
        folder = _copy_dir(self.backend)
        try:
            folder.mkdir(parents=True, exist_ok=True)
        except OSError:
            raise AppError('COPY_FAILED') from None
        urls, used = [], set()
        for mid in mids:
            name, data = self.backend.export_eml(mid)
            stem, n = name[:-4], 1
            while name.casefold() in used:
                n += 1
                name = f'{stem} ({n}).eml'
            used.add(name.casefold())
            try:
                (folder / name).write_bytes(data)
            except OSError:
                raise AppError('COPY_FAILED') from None
            urls.append(QUrl.fromLocalFile(str(folder / name)))
        mime = QMimeData()
        mime.setUrls(urls)  # CF_HDROP on Windows: Explorer, chat and mail programs paste files.
        mime.setData('application/x-qt-windows-mime;value="Preferred DropEffect"', QByteArray(b'\x01\0\0\0'))  # Copy, not move.
        QApplication.clipboard().setMimeData(mime)
        return len(urls)


class ReaderWindow(_PrintHost, QMainWindow):
    """One message in its own window (双击弹出): the same page in reader-only layout,
    its own locked-down profile and interceptor, and a bridge that shares the main
    window's mail thread. Pop-outs stay usable while the main window is in the tray."""

    def __init__(self, shell, mid):
        super().__init__()
        self.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose)
        self.shell, self.backend, self.mid = shell, shell.backend, mid
        self.setWindowTitle('鸿雁 · 邮件')
        self.setWindowIcon(app_icon())
        self.resize(980, 820)
        self.setMinimumSize(560, 420)
        self.profile, self.interceptor, self.page = _make_web(self)
        self.page.link_requested.connect(shell._open_link)
        self.page.titleChanged.connect(lambda title: self.setWindowTitle(title or '鸿雁 · 邮件'))
        self.view = QWebEngineView(self)
        self.view.setPage(self.page)
        self.setCentralWidget(self.view)
        self.bridge = Bridge(shell, host=self, share=shell.bridge)
        _spelling_menu(self.view, self.bridge)
        self.channel = QWebChannel(self.page)
        self.channel.registerObject('bridge', self.bridge)
        self.page.setWebChannel(self.channel)
        self.page.load(QUrl(APP_URL + '#reader=' + quote(mid, safe='')))
        QShortcut(QKeySequence('Ctrl+W'), self, activated=self.close)

    def native_allowRemoteImages(self, allow=False):
        self.interceptor.allow_remote_images = bool(allow)
        return True

    def native_replaceMisspelled(self, word=''):
        self.page.replaceMisspelledWord(str(word))
        return True

    def native_copyImage(self):
        self.page.triggerAction(QWebEnginePage.WebAction.CopyImageToClipboard)  # The picture of the last right-click.
        return True

    def native_findText(self, text='', backward=False):
        flags = QWebEnginePage.FindFlag.FindBackward if backward else QWebEnginePage.FindFlag(0)
        self.page.findText(text, flags)
        return True

    def native_notifyMain(self, name='', value=None):
        if name not in POPOUT_EVENTS:
            raise AppError('OPERATION_NOT_ALLOWED')
        self.shell.bridge.emit_event(name, value)
        return True

    def native_closeWindow(self):
        QTimer.singleShot(0, self.close)
        return True

    def native_setUnread(self, count=0):
        return True  # The main window owns the tray count.

    def closeEvent(self, event):
        self.page.setWebChannel(None)
        event.accept()


class AppShell(_PrintHost, QMainWindow):
    push_changed = Signal(str)
    sentence_ready = Signal()
    push_state = Signal(str, str)
    send_held = Signal(str, int, int)  # local id, revision, delay in ms
    PUSH_FALLBACK_SECONDS = 300  # Polling interval while the push channel is up.
    POLL_RETRY_SECONDS = 15  # After a network failure: the offline bar goes as soon as a retry succeeds.

    def __init__(self, backend, demo=False, sandboxed=True, relaunch_without_sandbox=None):
        super().__init__()
        self.backend = backend
        backend.convert_image = _png_from_image
        backend.pdf_text = _pdf_text
        self._network_log()
        self.demo = demo
        self.sandboxed = sandboxed
        self._relaunch_without_sandbox = relaunch_without_sandbox
        self._page_loaded = False
        self._renderer_restarts = 0
        self._quitting = False
        self._tray_ok = False  # Windows confirmed the tray icon (see _tray_shown).
        self._unread = 0
        self._poll_busy = False
        self._last_new = None
        self._show_title()
        self.setWindowIcon(app_icon())
        self.setMinimumSize(960, 600)
        self._fit_screen()

        self.readers = []  # Pop-out reader windows.
        self.profile, self.interceptor, self.page = _make_web(self)
        self.page.link_requested.connect(self._open_link)
        self.page.loadFinished.connect(self._load_finished)
        self.page.renderProcessTerminated.connect(self._renderer_ended)
        self.view = QWebEngineView(self)
        self.view.setPage(self.page)
        self.setCentralWidget(self.view)

        self.bridge = Bridge(self)
        _spelling_menu(self.view, self.bridge)
        self.channel = QWebChannel(self.page)
        self.channel.registerObject('bridge', self.bridge)
        self.page.setWebChannel(self.channel)
        self.page.load(QUrl(APP_URL))

        self._title_timer = QTimer(self)  # The sentence turns over at midnight, also when offline or after sleep.
        self._title_timer.timeout.connect(self._title_tick)
        self._title_timer.start(60_000)
        self.sentence_ready.connect(self._show_title)
        QTimer.singleShot(3000, self._title_tick)
        self.poll_timer = QTimer(self)
        self.poll_timer.timeout.connect(self.poll_now)
        self._poll_seconds = 60
        self._poll_retry = QTimer(self)
        self._poll_retry.setSingleShot(True)
        self._poll_retry.setInterval(self.POLL_RETRY_SECONDS * 1000)
        self._poll_retry.timeout.connect(self.poll_now)
        self.push = None
        self._push_pending = False
        self._push_debounce = QTimer(self)
        self._push_debounce.setSingleShot(True)
        self._push_debounce.setInterval(250)  # Short debounce so push events refresh immediately.
        self._push_debounce.timeout.connect(self.poll_now)
        self.push_changed.connect(self._push_event, Qt.ConnectionType.QueuedConnection)
        self.push_state.connect(self._push_state_changed, Qt.ConnectionType.QueuedConnection)
        self.send_held.connect(self.hold_send, Qt.ConnectionType.QueuedConnection)
        self._flush_busy = False
        self._make_tray()
        QShortcut(QKeySequence('Ctrl+Shift+I'), self, activated=self._devtools)

    def _fit_screen(self):
        """1360×860 when the screen has room; on a smaller or scaled screen start maximized,
        so the window never runs under the taskbar."""
        screen = QGuiApplication.primaryScreen()
        area = screen.availableGeometry() if screen else None
        if area is None or (area.width() >= 1360 + 40 and area.height() >= 860 + 60):
            self.resize(1360, 860)
            return
        self.resize(min(1360, area.width()), min(860, area.height()))
        self.setWindowState(self.windowState() | Qt.WindowState.WindowMaximized)

    # Renderer health ---------------------------------------------------------
    def _load_finished(self, ok):
        if ok and not self._page_loaded:
            self.bridge._background.submit(_warm_imports)
        self._page_loaded = self._page_loaded or ok

    def _renderer_ended(self, status, code):
        if status == QWebEnginePage.RenderProcessTerminationStatus.NormalTerminationStatus:
            return
        if not self._page_loaded and self.sandboxed and self._relaunch_without_sandbox:
            # The sandboxed renderer never came up on this machine: restart once without it.
            relaunch, self._relaunch_without_sandbox = self._relaunch_without_sandbox, None
            relaunch()
            self.quit_app()
        elif self._renderer_restarts < 3:
            self._renderer_restarts += 1
            QTimer.singleShot(500, lambda: self.page.load(QUrl(APP_URL)))

    def log_internal_error(self, method, error):
        """Local diagnostics: exception type and code locations only. Messages are
        never written, because they can carry URLs, session ids or file paths."""
        frames = traceback.extract_tb(error.__traceback__)
        lines = [f'{time.strftime("%Y-%m-%d %H:%M:%S")} {method}: {type(error).__module__}.{type(error).__name__}']
        lines += [f'    {Path(f.filename).name}:{f.lineno} in {f.name}' for f in frames[-12:]]
        if os.environ.get('HONGYAN_DEBUG'):
            print('\n'.join(lines))
        try:
            with open(self.backend.data_dir / 'hongyan-errors.log', 'a', encoding='utf-8') as stream:
                stream.write('\n'.join(lines) + '\n')
        except OSError:
            pass

    def native_runtimeStatus(self):
        return {'sandboxed': self.sandboxed, 'dataDir': str(self.backend.data_dir)}

    # Tray and notifications ------------------------------------------------
    def _make_tray(self):
        self.tray = QSystemTrayIcon(app_icon(), self)
        menu = QMenu()
        for text, handler in (('打开鸿雁', self.bring_to_front), ('写邮件', lambda: self._to_page('compose')),
                              ('立即收信', self.poll_now), (None, None), ('退出', self.quit_app)):
            if text is None:
                menu.addSeparator()
                continue
            action = QAction(text, menu)
            action.triggered.connect(handler)
            menu.addAction(action)
        self._tray_menu = menu
        self.tray.setContextMenu(menu)
        self.tray.setToolTip('鸿雁')
        self.tray.activated.connect(lambda reason: self.bring_to_front()
                                    if reason in (QSystemTrayIcon.ActivationReason.Trigger,
                                                  QSystemTrayIcon.ActivationReason.DoubleClick) else None)
        self.tray.messageClicked.connect(self._notification_clicked)
        if QSystemTrayIcon.isSystemTrayAvailable():
            self.tray.show()

    def _to_page(self, name, value=None):
        self.bring_to_front()
        self.bridge.emit_event(name, value)

    def bring_to_front(self):
        self.showNormal() if self.isMinimized() else self.show()
        self.raise_()
        self.activateWindow()

    def _notification_clicked(self):
        self._to_page('openMessage', self._last_new)

    def _show_title(self):
        """Unread count, name and the day's English sentence."""
        title = f'鸿雁　　{self.backend.daily_line()}'
        self.setWindowTitle(f'({self._unread}) {title}' if self._unread else title)

    def _title_tick(self):
        self._show_title()
        if not self.demo and self.backend.sentence_due():
            threading.Thread(target=self._fetch_sentence, name='hongyan-sentence', daemon=True).start()

    def _fetch_sentence(self):
        try:
            if self.backend.fetch_sentence():
                self.sentence_ready.emit()
        except Exception:  # The built-in sentence stays; the next try is half an hour away.
            pass

    def _set_unread(self, count):
        self._unread = count
        title = '鸿雁'
        self._show_title()
        self.tray.setToolTip(f'{title} · {count} 封未读' if count else title)

    def _tray_shown(self):
        """The tray icon is really on screen. Qt cannot tell when Windows refused it,
        so Windows' own record of accepted icons decides (tray_check)."""
        if not (QSystemTrayIcon.isSystemTrayAvailable() and self.tray.isVisible()):
            return False
        if not self._tray_ok:
            self._tray_ok = tray_registered() is not False
        return self._tray_ok

    def start_in_background(self):
        """开机自动启动: only the tray icon; without one, a minimized taskbar button."""
        if not self._tray_shown():
            self.showMinimized()

    def _to_background(self):
        if self._tray_shown():
            self.hide()
            if not getattr(self, '_told_tray', False):
                self._told_tray = True
                self.tray.showMessage('鸿雁仍在后台运行', '新邮件会在这里提醒。右键托盘图标可退出。', app_icon(), 4000)
        else:
            self.showMinimized()  # No tray icon on this PC: stay reachable on the taskbar.

    def _ask_close(self):
        """First ✕: keep running in the background, or exit. The choice can be remembered
        (设置 › 点击关闭按钮时). None when the user cancels."""
        from PySide6.QtWidgets import QCheckBox, QMessageBox
        box = QMessageBox(self)
        box.setWindowTitle('关闭鸿雁')
        box.setIcon(QMessageBox.Icon.Question)
        # Only the two text labels: a bare QLabel rule also widens the icon label.
        box.setStyleSheet('QLabel#qt_msgbox_label, QLabel#qt_msgbox_informativelabel { min-width: 420px; }')
        box.setText('关闭窗口后，鸿雁要继续在后台收信吗？')
        where = ('点右下角托盘里的鸿雁图标可重新打开，新邮件会弹出提醒。' if self._tray_shown() else
                 '这台电脑没有显示鸿雁的托盘图标，窗口会最小化到任务栏，点任务栏上的鸿雁即可重新打开。')
        box.setInformativeText(where + '\n之后可在「设置」中更改；随时可用「退出鸿雁」（Ctrl+Q）完全退出。')
        keep = box.addButton('最小化，继续收信', QMessageBox.ButtonRole.AcceptRole)
        leave = box.addButton('退出鸿雁', QMessageBox.ButtonRole.DestructiveRole)
        box.addButton('取消', QMessageBox.ButtonRole.RejectRole)
        box.setDefaultButton(keep)
        remember = QCheckBox('记住我的选择，不再询问')
        box.setCheckBox(remember)
        box.exec()
        action = {id(keep): 'tray', id(leave): 'quit'}.get(id(box.clickedButton()))
        if action and remember.isChecked():
            try:
                self.backend.set_prefs({'closeAction': action})
            except Exception as error:
                self.log_internal_error('setPrefs', error)
        return action

    def closeEvent(self, event):
        # Signed out (login page) or demo: nothing runs in the background, so ✕ exits.
        if not (self._quitting or self.demo or self.backend.cache is None):
            action = self.backend.prefs().get('closeAction') or self._ask_close()
            if action != 'quit':
                event.ignore()
                if action == 'tray':
                    self._to_background()
                return
        # Quitting during an undo delay never sends: those drafts stay in 本机草稿
        # and the next start lists them.
        self.backend.abandon_held()
        for timer in list(getattr(self, '_held_timers', {})):
            timer.stop()
        self.native_closeReaders()
        self._stop_push()
        self.bridge.shutdown()
        event.accept()
        QApplication.instance().quit()

    def quit_app(self):
        self._quitting = True
        self.close()

    def _devtools(self):
        if os.environ.get('HONGYAN_DEBUG'):
            self._dev = QWebEngineView()
            self.page.setDevToolsPage(self._dev.page())
            self._dev.show()

    # Polling -----------------------------------------------------------------
    def start_polling(self, seconds):
        self._poll_seconds = max(30, int(seconds))
        pushed = self.push is not None and self.push.state == 'connected'
        self.poll_timer.start(max(self._poll_seconds, self.PUSH_FALLBACK_SECONDS if pushed else 0) * 1000)

    def start_push(self):
        """Real-time refresh over the mail server's socket.io channel; polling stays as the fallback."""
        if self.demo:
            return
        from coremail_desktop.protocol.push import PushClient
        self._stop_push()
        adapter = self.backend.adapter
        self.push = PushClient(lambda: getattr(adapter, 'push_credentials', lambda: None)(), self.push_changed.emit,
                               lambda state, code=None: self.push_state.emit(state, code or ''))
        self.push.start()

    def _stop_push(self):
        if self.push is not None:
            self.push.stop()
            self.push = None

    def _network_log(self):
        # Failed server requests: endpoint, size and error kind only (protocol/coremail.py).
        log = logging.getLogger('hongyan.network')
        if not log.handlers:
            try:
                handler = _LogFile(self.backend.data_dir / 'hongyan-network.log', encoding='utf-8', delay=True)
            except OSError:
                return
            handler.setFormatter(logging.Formatter('%(asctime)s %(message)s', '%Y-%m-%d %H:%M:%S'))
            log.addHandler(handler)
            log.propagate = False

    def _push_log(self, line):
        # States, failure codes and event arrival times only.
        try:
            with open(self.backend.data_dir / 'hongyan-push.log', 'a', encoding='utf-8') as stream:
                stream.write(f'{time.strftime("%Y-%m-%d %H:%M:%S")} {line}\n')
        except OSError:
            pass

    def _push_event(self, name):
        self._push_log('event -> refresh')
        self._push_pending = self._poll_busy
        self._push_debounce.start()

    def _push_state_changed(self, state, code):
        self._push_log(f'{state} {code}'.rstrip())
        if state in ('connected', 'waiting'):
            self.start_polling(self._poll_seconds)
        if state == 'connected':
            self._push_debounce.start()  # Catch up on anything missed while disconnected.

    def poll_now(self):
        if self._poll_busy or self.backend.cache is None:
            return
        self._poll_busy = True
        self.bridge.run('internal:poll', 'poll', {})

    # 撤销发送 and 离线发件箱 ------------------------------------------------------
    def broadcast(self, name, value=None):
        """An event for the main window and every pop-out (a mail may be sent from either)."""
        self.bridge.emit_event(name, value)
        for window in list(self.readers):
            window.bridge.emit_event(name, value)

    def hold_send(self, local_id, revision, ms):
        self._held_timers = getattr(self, '_held_timers', {})
        timer = QTimer(self)
        timer.setSingleShot(True)
        timer.timeout.connect(lambda: self._release(local_id, revision, timer))
        self._held_timers[timer] = local_id
        timer.start(max(0, int(ms)))

    def _release(self, local_id, revision, timer):
        self._held_timers.pop(timer, None)
        timer.deleteLater()
        self.bridge.run('internal:release:' + local_id, 'releaseSend', {'local_id': local_id, 'revision': revision})

    def flush_outbox(self):
        if self._flush_busy or self.backend.cache is None or not self.backend.cache.get('outbox'):
            return
        self._flush_busy = True
        self.bridge.run('internal:flush', 'flushOutbox', {})

    def _sent_notice(self, results):
        """While the window is hidden in the tray, say how background sends ended."""
        if self.isVisible() or not results:
            return
        done = [r for r in results if r.get('state') == 'Accepted']
        bad = [r for r in results if r.get('state') not in ('Accepted', 'Cancelled', 'Queued')]
        if bad:
            self.tray.showMessage('邮件未发出', '有邮件发送失败或结果待确认，草稿已保留。打开鸿雁查看发件箱。', app_icon(), 8000)
        elif done:
            self.tray.showMessage('邮件已发送', done[0].get('subject') or '（无主题）', app_icon(), 4000)

    def internal_result(self, request_id, ok, payload):
        if request_id.startswith('internal:release:'):
            local_id = request_id[len('internal:release:'):]
            value = json.loads(payload) if ok else {'state': 'Error', 'localId': local_id, **json.loads(payload)}
            self.broadcast('sendResult', value)
            self._sent_notice([value])
            return
        if request_id == 'internal:flush':
            self._flush_busy = False
            if ok:
                value = json.loads(payload)
                if value['results']:
                    self.broadcast('outboxFlushed', value)
                    self._sent_notice(value['results'])
            return
        if request_id == 'internal:poll':
            self._poll_busy = False
            if self._push_pending:  # A push arrived while this poll was running.
                self._push_pending = False
                self._push_debounce.start()
            if not ok:
                error = json.loads(payload)
                if error.get('code') in NETWORK_CODES:
                    self._poll_retry.start()
                self.bridge.emit_event('syncError', error)
                return
            value = json.loads(payload)
            self.flush_outbox()  # The server answered: queued offline mail can go now.
            inbox = next((f for f in value['folders'] if f['id'] == value['inbox']), None)
            self._set_unread((inbox or {}).get('unread') or 0)
            self.bridge.emit_event('synced', value)
            fresh = value['new']
            # New mail and the top of the inbox are downloaded now, so opening them is instant.
            ids = [r['id'] for r in fresh] + [r['id'] for r in value['rows'][:20]]
            self.bridge.run('internal:prefetch', 'prefetch', {'ids': ids, 'limit': 20})
            if fresh and self.backend.prefs().get('notify', True):
                self._last_new = fresh[0]['id']
                if len(fresh) == 1:
                    self.tray.showMessage(f"新邮件 · {fresh[0]['fromName']}", fresh[0]['subject'] or '（无主题）', app_icon(), 8000)
                else:
                    self.tray.showMessage(f'{len(fresh)} 封新邮件', '\n'.join(r['subject'] for r in fresh[:3]), app_icon(), 8000)
                QApplication.alert(self, 0)

    # Native calls from the page (run on the UI thread) ---------------------
    def native_startSync(self, seconds=60):
        self.start_polling(seconds)
        self.start_push()
        QTimer.singleShot(0, self.poll_now)
        return True

    def native_syncNow(self):
        self.poll_now()
        return True

    def native_setUnread(self, count=0):
        self._set_unread(int(count))
        return True

    def native_allowRemoteImages(self, allow=False):
        self.interceptor.allow_remote_images = bool(allow)
        return True

    def native_openExternal(self, url=''):
        self._open_link(QUrl(url))
        return True

    def _open_link(self, url):
        if url.scheme().lower() == 'mailto':
            self._to_page('mailto', url.path())
        elif url.scheme().lower() in ('http', 'https') and url.host():
            QDesktopServices.openUrl(url)

    def _parent(self):
        """Dialogs open over the window the user is in: the main window or a pop-out."""
        return QApplication.activeWindow() or self

    def native_pickFolder(self, title=''):
        """A folder chosen by the user ('' when cancelled); only its path goes back."""
        return QFileDialog.getExistingDirectory(self._parent(), str(title)[:60] or '选择文件夹') or ''

    def native_revealPath(self, path=''):
        """A path shown in the page, opened in Explorer (a file is selected in its folder)."""
        from coremail_desktop.app.backend import shell_reveal
        return shell_reveal(path)

    def native_pickReference(self):
        """关于我: the user's own notes for the first draft ('' when cancelled); only the path goes back."""
        path, _ = QFileDialog.getOpenFileName(self._parent(), '选择参考资料', '', '文本 (*.md *.markdown *.txt)')
        return path or ''

    def native_noteImport(self):
        """资料 导入 .md: the file is read here, only its text reaches the backend (None when cancelled)."""
        path, _ = QFileDialog.getOpenFileName(self._parent(), '导入资料', '', '文本 (*.md *.markdown *.txt)')
        if not path:
            return None
        if Path(path).stat().st_size > 64 * 1024:
            raise AppError('NOTE_IMPORT')
        try:
            text = Path(path).read_bytes().decode('utf-8-sig')
        except (OSError, UnicodeDecodeError):
            raise AppError('NOTE_IMPORT') from None
        return self.backend.note_import(text)

    def native_noteExport(self, id=''):
        """资料 导出 .md: a plain file the user keeps themselves (the page says so)."""
        name, text = self.backend.note_export(id)
        target, _ = QFileDialog.getSaveFileName(self._parent(), '导出资料', str(_save_dir(self.backend) / name), 'Markdown (*.md)')
        if not target:
            return False
        try:
            Path(target).write_text(text, encoding='utf-8')
        except OSError:
            raise AppError('NOTE_EXPORT') from None
        _saved(target)
        return True

    def native_usageExport(self):
        """功能使用周报 导出 .md."""
        name, text = self.backend.usage_export()
        target, _ = QFileDialog.getSaveFileName(self._parent(), '导出功能使用周报', str(_save_dir(self.backend) / name), 'Markdown (*.md)')
        if not target:
            return False
        try:
            Path(target).write_text(text, encoding='utf-8')
        except OSError:
            raise AppError('WRITE_DENIED') from None
        _saved(target)
        return True

    def native_pickPst(self):
        """An Outlook data file chosen by the user ('' when cancelled); only its path goes back."""
        path, _ = QFileDialog.getOpenFileName(self._parent(), '选择 Outlook 数据文件', '', 'Outlook 数据文件 (*.pst)')
        return path or ''

    def native_pickFiles(self, images=False):
        if images:
            paths, _ = QFileDialog.getOpenFileNames(self._parent(), '插入图片', '', '图片 (*.png *.jpg *.jpeg *.gif *.bmp *.webp)')
        else:
            paths, _ = QFileDialog.getOpenFileNames(self._parent(), '添加附件')
        result = []
        for path in paths:
            data = Path(path).read_bytes() if Path(path).stat().st_size <= 10 * 1024 * 1024 else None
            if data is None:
                raise AppError('ATTACHMENT_TOO_LARGE')
            result.append({'name': Path(path).name, 'type': mimetypes.guess_type(path)[0] or 'application/octet-stream',
                           'size': len(data), 'data': base64.b64encode(data).decode('ascii')})
        return result

    def native_saveAttachment(self, mid='', part=''):
        name, _kind, data = self.backend.attachment(mid, part)
        target, _ = QFileDialog.getSaveFileName(self._parent(), '保存附件', str(_save_dir(self.backend) / name))
        if not target:
            return False
        Path(target).write_bytes(data)
        _saved(target)
        return True

    def native_saveAllAttachments(self, mid=''):
        from coremail_desktop.app.backend import safe_file_name
        document = self.backend._document(mid)
        folder = QFileDialog.getExistingDirectory(self._parent(), '保存全部附件到', str(_save_dir(self.backend)))
        if not folder:
            return 0
        count = 0
        for info in document.attachments:
            data = document.attachment_payloads.get(info.part_id)
            if data is None:
                continue
            target = Path(folder) / safe_file_name(info.name)  # Names Windows refuses (a:b.xlsx) would fail.
            stem, suffix, n = target.stem, target.suffix, 1
            while target.exists():
                target = target.with_name(f'{stem} ({n}){suffix}')
                n += 1
            target.write_bytes(data)
            _saved(target)
            count += 1
        return count

    # PDF preview. The Chromium PDF viewer stays off (PdfViewerEnabled False): it would
    # run as a page of its own next to the bridge. Instead QtPdf (PDFium, built without
    # PDF JavaScript or XFA forms) renders one page at a time into a bitmap, and the page
    # only ever receives PNG data: URIs -- no PDF content, links or scripts reach it.
    _pdf = None  # (mid, part, buffer, document) of the attachment being previewed.

    def _pdf_document(self, mid, part):
        if self._pdf and self._pdf[:2] == (mid, part):
            return self._pdf[3]
        from PySide6.QtPdf import QPdfDocument
        from coremail_desktop.app.backend import PREVIEW_PDF_LIMIT, preview_kind
        name, _kind, data = self.backend.attachment(mid, part)
        if preview_kind(name, data) != 'pdf' or len(data) > PREVIEW_PDF_LIMIT:
            raise AppError('PREVIEW_UNAVAILABLE')
        self.native_closePreview()
        buffer = QBuffer()
        buffer.setData(QByteArray(data))
        buffer.open(QIODevice.OpenModeFlag.ReadOnly)
        document = QPdfDocument(None)
        document.load(buffer)  # Synchronous for an in-memory device.
        if document.status() != QPdfDocument.Status.Ready or document.pageCount() < 1:
            raise AppError('PREVIEW_UNAVAILABLE')  # Damaged or password-protected.
        self._pdf = (mid, part, buffer, document)
        return document

    def native_previewPdfPage(self, mid='', part='', page=0, width=900):
        from PySide6.QtGui import QImage, QPainter
        document = self._pdf_document(mid, part)
        page = max(0, min(int(page), document.pageCount() - 1))
        points = document.pagePointSize(page)
        if points.width() <= 0 or points.height() <= 0:
            raise AppError('PREVIEW_UNAVAILABLE')
        width = max(200, min(int(width), 3000))
        height = max(1, min(int(width * points.height() / points.width()), 6000))
        image = QImage(width, height, QImage.Format.Format_RGB32)
        image.fill(Qt.GlobalColor.white)  # Pages without a background are drawn on paper white.
        painter = QPainter(image)
        painter.drawImage(0, 0, document.render(page, QSize(width, height)))
        painter.end()
        out = QBuffer()
        out.open(QIODevice.OpenModeFlag.WriteOnly)
        image.save(out, 'PNG')
        return {'page': page, 'pages': document.pageCount(), 'width': width, 'height': height,
                'ratio': points.height() / points.width(), 'data': 'data:image/png;base64,' + base64.b64encode(bytes(out.data())).decode('ascii')}

    def native_closePreview(self):
        if self._pdf:
            self._pdf[3].close()
            self._pdf = None
        return True

    def native_unlockCertificate(self, password='', remember=False):
        path, _ = QFileDialog.getOpenFileName(self._parent(), '选择个人证书', str(Path.home()), '证书 (*.pfx *.p12)')
        if not path:
            return False
        try:
            return self.backend.unlock_certificate(path, password, bool(remember))
        except Exception as error:
            raise AppError(getattr(error, 'code', 'CERT_UNLOCK_FAILED')) from None

    def native_replaceMisspelled(self, word=''):
        self.page.replaceMisspelledWord(str(word))
        return True

    def native_copyImage(self):
        self.page.triggerAction(QWebEnginePage.WebAction.CopyImageToClipboard)  # The picture of the last right-click.
        return True

    def native_findText(self, text='', backward=False):
        flags = QWebEnginePage.FindFlag.FindBackward if backward else QWebEnginePage.FindFlag(0)
        self.page.findText(text, flags)
        return True

    def native_openReader(self, mid=''):
        if not isinstance(mid, str) or not mid or len(mid) > 300:
            raise AppError('INVALID_MAIL_ACTION')
        window = next((w for w in self.readers if w.mid == mid), None)
        if window is None:
            window = ReaderWindow(self, mid)
            self.readers.append(window)
            window.destroyed.connect(lambda _=None, w=window: self.readers.remove(w) if w in self.readers else None)
            offset = 28 * (len(self.readers) % 6)
            window.move(self.x() + 160 + offset, self.y() + 40 + offset)
        window.showNormal() if window.isMinimized() else window.show()
        window.raise_()
        window.activateWindow()
        return True

    def open_eml_file(self, path):
        """A .eml file double-clicked in Explorer (passed on the command line, or handed
        over by a second launch): opened read-only in a pop-out reader once the page is up."""
        if not self._page_loaded:
            def later(ok, path=path):
                self.page.loadFinished.disconnect(later)
                self.open_eml_file(path)
            self.page.loadFinished.connect(later)
            return
        from coremail_desktop.app.backend import MAX_EML_BYTES
        try:
            try:
                if Path(path).stat().st_size > MAX_EML_BYTES:
                    raise AppError('EML_TOO_LARGE')
                raw = Path(path).read_bytes()
            except OSError:
                raise AppError('EML_UNREADABLE') from None
            self.native_openReader(self.backend.import_eml(raw))
        except AppError as error:
            from PySide6.QtWidgets import QMessageBox
            self.bring_to_front()
            QMessageBox.warning(self, '打开邮件文件', user_message(error.code))

    def native_openAttachedMail(self, mid='', part=''):
        """A mail attachment opens as a mail in a pop-out reader, not as raw text."""
        return self.native_openReader(self.backend.open_attached_mail(mid, part))

    def native_closeReaders(self):
        for window in list(self.readers):
            window.close()
        return True

    def native_quit(self):
        QTimer.singleShot(0, self.quit_app)
        return True
