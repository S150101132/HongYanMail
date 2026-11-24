"""U11/U12 walkthrough on the demo build: uses the changed interactions, checks their outcome,
measures frame intervals while things move, and saves screenshots in each theme and width.

Usage: python -m tools.walk_u12 [OUTDIR]   (demo data only, never the network)
Prints one line per check and writes OUTDIR/walk.json.
"""
import json
import os
import shutil
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
os.environ.setdefault('QTWEBENGINE_DISABLE_SANDBOX', '1')  # Demo data only; the sandbox fails on this machine.

from coremail_desktop.app import shell  # noqa: E402
from PySide6.QtCore import QTimer  # noqa: E402
from PySide6.QtWidgets import QApplication  # noqa: E402
from coremail_desktop.app.backend import MailBackend  # noqa: E402
from coremail_desktop.app.demo import DemoAdapter, DemoNetProbe  # noqa: E402

out = Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / 'build' / 'u12')
out.mkdir(parents=True, exist_ok=True)
app = QApplication(sys.argv)
data = tempfile.mkdtemp(prefix='hongyan-u12-', dir=str(ROOT / 'build'))
backend = MailBackend(data, adapter_factory=DemoAdapter)
backend.login('https://demo.invalid/coremail/', 'demo@example.invalid', 'demo', True)
backend.net_probe = DemoNetProbe(backend)
backend.set_prefs({'theme': 'light', 'undoSeconds': 0})
window = shell.AppShell(backend, demo=True)
window.resize(1440, 900)
window.show()
results = {}

# In-page helpers: frame intervals while something moves, and a mid-transition probe.
HELPERS = r"""
window.__r = {};
window.__fps = (label, ms) => new Promise((done) => {
  const t = []; let last = performance.now(); const end = last + ms;
  const tick = (now) => { t.push(now - last); last = now; if (now < end) requestAnimationFrame(tick); else {
    const s = [...t].sort((a, b) => a - b); const p95 = s[Math.floor(s.length * .95)] || 0;
    __r[label] = { frames: t.length, max: Math.round(Math.max(...t)), p95: Math.round(p95), long: t.filter((x) => x > 25).length }; done(); } };
  requestAnimationFrame(tick);
});
window.__probe = (label, el, after) => setTimeout(() => { const cs = getComputedStyle(el); __r[label] = { display: cs.display, opacity: (+cs.opacity).toFixed(2) }; }, after);
window.__toast = () => { const t = [...document.querySelectorAll('#toasts .toast:not(.leaving)')].pop(); return t ? { text: t.textContent, undo: !!t.querySelector('button') } : null; };
window.__click = (label) => { const b = [...document.querySelectorAll('#toasts .toast:not(.leaving) button')].filter((x) => x.textContent === label).pop(); if (b) b.click(); return !!b; };
'ok'
"""

STEPS = [
    (2500, HELPERS, None, None),
    (400, "selectMessage(visibleRows()[0].id)", 'main', None),
    # Overlays fade in and out; display stays until the exit has played.
    (500, "moreMenu($('#reader-body [data-act=\"more\"]'), S.message); __probe('menu-in', $('#menu'), 60)", None, None),
    (500, "hideMenu(); __probe('menu-out-mid', $('#menu'), 50); __probe('menu-out-end', $('#menu'), 400)", None,
     "JSON.stringify([__r['menu-in'], __r['menu-out-mid'], __r['menu-out-end']])"),
    (500, "openSettings(); __probe('modal-in', $('#settings'), 60); __fps('modal-open', 400)", None, None),
    (600, "$('#settings [data-close]').click(); __probe('modal-out-mid', $('#settings'), 50)", None,
     "JSON.stringify([__r['modal-in'], __r['modal-out-mid'], __r['modal-open']])"),
    # Long list scroll stays at frame rate.
    (600, "(async () => { const l = $('#mail-list'); const p = __fps('scroll', 900); const t0 = performance.now();"
          " const step = () => { const k = (performance.now() - t0) / 800; l.scrollTop = Math.min(1, k) * (l.scrollHeight - l.clientHeight); if (k < 1) requestAnimationFrame(step); }; step(); await p; l.scrollTop = 0; })()",
     None, None),
    (1300, "0", None, "JSON.stringify(__r.scroll)"),
    # Delete: rows close the gap, the toast offers 撤销 for 8 s, 撤销 brings it back.
    (400, "window.__n = S.rows.length; __fps('delete', 500); deleteMessage(S.rows[1].id)", 'delete', None),
    (800, "0", None, "JSON.stringify({ fps: __r.delete, toast: __toast(), rows: S.rows.length, before: __n })"),
    (300, "__click('撤销')", None, None),
    (1500, "0", None, "JSON.stringify({ afterUndo: S.rows.length, before: __n })"),
    # Single move: now with 撤销 as batch move has.
    (300, "moveMessage(S.rows[2].id, S.folders.find((f) => f.role === 'trash').id)", None, None),
    (900, "0", None, "JSON.stringify(__toast())"),
    (300, "__click('撤销')", None, None),
    # 全部标为已读 → 撤销 restores unread.
    (1500, "window.__u = S.rows.filter((r) => !r.flags.read).length; MG.markAllRead(S.folderId)", None, None),
    (900, "0", None, "JSON.stringify({ toast: __toast(), unreadBefore: __u, unreadNow: S.rows.filter((r) => !r.flags.read).length })"),
    (300, "__click('撤销')", None, None),
    (1200, "0", None, "JSON.stringify({ unreadAfterUndo: S.rows.filter((r) => !r.flags.read).length })"),
    # Refresh: the icon turns while it fetches.
    (300, "$('#btn-refresh').click(); window.__busy = $('#btn-refresh').classList.contains('busy')", None, None),
    (1500, "0", None, "JSON.stringify({ busyAtClick: __busy, busyAfter: $('#btn-refresh').classList.contains('busy') })"),
    # Composer: opens with motion; discard is immediate with 撤销.
    (300, "__fps('compose-open', 400); startCompose('new', null, { to: ['partner@external.example'], subject: 'U12 丢弃测试' })", 'compose', None),
    (900, "$('#cmp-editor').innerHTML = '<p>草稿正文</p>'; C.dirty = true; $('#cmp-discard').click()", None, None),
    (1200, "0", None, "JSON.stringify({ fps: __r['compose-open'], toast: __toast(), composerHidden: $('#composer').classList.contains('hidden') })"),
    (300, "__click('撤销')", None, None),
    (1500, "0", None, "JSON.stringify({ reopened: !$('#composer').classList.contains('hidden'), subject: $('#cmp-subject').value, body: $('#cmp-editor').innerText.trim() })"),
    # Backspace removes the external recipient: encryption is re-decided (colleague only → on).
    (300, "closeComposer(true); startCompose('new', null, { to: ['zhangxm@example.invalid', 'partner@external.example'] })", None, None),
    (900, "window.__enc0 = encryptOn(); const i = $('.chips[data-field=\"to\"] input'); i.focus(); i.dispatchEvent(new KeyboardEvent('keydown', { key: 'Backspace', bubbles: true }))", None, None),
    (400, "0", None, "JSON.stringify({ before: __enc0, after: encryptOn(), toggle: $('#cmp-encrypt') ? $('#cmp-encrypt').className : null })"),
    # Folder name refused: said inside the dialog, which stays open.
    (300, "closeComposer(true); MG.createFolder()", None, None),
    (500, "$('#mg-fname').value = 'a/b'; $('#prompt-ok').click()", None, None),
    (900, "0", 'folder-error', "JSON.stringify({ open: !$('#prompt').classList.contains('hidden'), error: $('#prompt-error').textContent })"),
    (300, "$$('#prompt [data-close]')[0].click()", None, None),
    # A double Enter / double click on 创建 makes one folder, not two.
    (500, "MG.createFolder()", None, None),
    (500, "$('#mg-fname').value = 'U12双击'; $('#prompt-ok').click(); $('#mg-fname').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))", None, None),
    (1200, "0", None, "JSON.stringify({ folders: S.folders.filter((f) => f.name === 'U12双击').length, open: !$('#prompt').classList.contains('hidden') })"),
    # Leaving a search before the server answers: the folder keeps its own list.
    (300, "{ const s = $('#search'); s.value = '演示'; s.dispatchEvent(new Event('input')); }", None, None),
    (400, "selectFolder(S.folders.find((f) => f.role === 'inbox').id)", None, None),
    (1800, "0", None, "JSON.stringify({ search: S.search, title: $('#list-title').textContent })"),
    (300, "$('#search').value = ''", None, None),
    # Search: the server is asked after a pause, without Enter.
    (500, "{ const s = $('#search'); s.value = '项目'; s.dispatchEvent(new Event('input')); }", None, None),
    (1800, "0", 'search', "JSON.stringify({ sub: $('#list-sub').textContent, rows: S.rows.length })"),
    (300, "$('#search').value = ''; clearSearch()", None, None),
    # Conversations expand with rows moving down; chat column and sidebar as view transitions.
    (900, "S.prefs.threads = true; renderThreadToggle(); renderList()", None, None),
    (700, "__fps('thread', 500); toggleThread(S.items.find((it) => it.ids.length > 1 || S.counts.get(it.id) > 1).id, true)", 'thread-open', None),
    (900, "0", None, "JSON.stringify(__r.thread)"),
    (300, "S.open.clear(); S.prefs.threads = false; renderThreadToggle(); renderList(); __fps('chat', 500); showAsk()", 'chat', None),
    (900, "0", None, "JSON.stringify(__r.chat)"),
    (300, "__fps('chat-close', 500); hideAsk()", None, None),
    (800, "__fps('sidebar', 500); toggleSidebar()", 'sidebar-hidden', None),
    (900, "toggleSidebar()", None, "JSON.stringify([__r['chat-close'], __r.sidebar])"),
    # 设置 saves as it changes: a click on 紧凑, a signature edit, then close — no 保存 anywhere.
    (500, "openSettings()", None, None),
    (600, "$('#density-seg [data-density=\"compact\"]').click()", None, None),
    (700, "window.__saved = $('#st-saved').classList.contains('on'); $('#pref-signature').innerHTML = '<b>U12 签名</b>'; $('#pref-signature').dispatchEvent(new Event('input'))", 'settings-saved', None),
    (1200, "$('#settings [data-close]').click(); api('prefs').then((p) => (window.__p = p))", None, None),
    (600, "0", None, "JSON.stringify({ shownSaved: __saved, density: __p.density, signature: __p.signature, foot: !!$('#st-foot'), closed: $('#settings').classList.contains('hidden') })"),
    (300, "openSettings()", None, None),
    (100, "$('#density-seg [data-density=\"comfortable\"]').click(); $('#settings [data-close]').click()", None, None),
    # Close and reopen at once: the page shows the edit just made, and only changed keys are written.
    (600, "openSettings()", None, None),
    (100, "$('#pref-signature').innerHTML = '<b>二次</b>'", None, None),
    (100, "$('#settings [data-close]').click(); openSettings(); window.__sig = $('#pref-signature').innerHTML; $('#settings [data-close]').click()", None, None),
    (900, "api('prefs').then((p) => (window.__p2 = p))", None, None),
    (400, "0", None, "JSON.stringify({ reopened: __sig, saved: __p2.signature, density: __p2.density, aiSave: $('#ai-save').textContent })"),
    # AI 总结 on a single mail: no menu in between.
    (700, "selectMessage(visibleRows()[0].id)", None, None),
    (700, "$('#reader-body [data-act=\"summarize\"]').click()", None, None),
    (500, "0", None, "JSON.stringify({ menuOpen: !$('#menu').classList.contains('hidden') })"),
]
# HONGYAN_U12_PERF=1: the same moves with and without motion.js, against an idle baseline.
if os.environ.get('HONGYAN_U12_PERF'):
    OFF = "window.__m = { s: MOTION.snapshot, w: MOTION.swap, l: MOTION.layout }; MOTION.snapshot = () => null; MOTION.swap = () => {}; MOTION.layout = (f) => f();"
    ON = "Object.assign(MOTION, { snapshot: __m.s, swap: __m.w, layout: __m.l });"
    STEPS = STEPS[:2] + [
        (600, "__fps('idle', 600)", None, None),
        (900, "0", None, "JSON.stringify(__r.idle)"),
    ]
    for mode, js in (('off', OFF), ('on', ON), ('off2', OFF), ('on2', ON)):
        STEPS += [
            (300, js + f"__fps('del-{mode}', 600); deleteMessage(S.rows[3].id)", None, None),
            (1000, "0", None, f"JSON.stringify(__r['del-{mode}'])"),
            (300, "__click('撤销')", None, None),
            (1500, f"__fps('sel-{mode}', 600); selectMessage(S.rows[5].id)", None, None),
            (1000, "0", None, f"JSON.stringify(__r['sel-{mode}'])"),
            (300, f"__fps('chat-{mode}', 600); showAsk()", None, None),
            (1000, "hideAsk()", None, f"JSON.stringify(__r['chat-{mode}'])"),
        ]
THEMES = [] if os.environ.get('HONGYAN_U12_PERF') else [('light', 1440), ('dark', 1440), ('color', 1440), ('light', 1000), ('dark', 1000)]


def run(index=0):
    if index >= len(STEPS):
        return shots(0)
    delay, script, name, check = STEPS[index]

    def act():
        if script:
            window.page.runJavaScript(script)

        def after():
            if name:
                window.grab().save(str(out / f'{name}.png'))
            if check:
                def got(value, index=index):
                    results[f'{index:02d}'] = value
                    print(f'check {index:02d}: {value}', flush=True)
                    run(index + 1)
                window.page.runJavaScript(check, 0, got)
            else:
                run(index + 1)
        QTimer.singleShot(600, after)
    QTimer.singleShot(delay, act)


def shots(i):
    if i >= len(THEMES):
        (out / 'walk.json').write_text(json.dumps(results, ensure_ascii=False, indent=1), encoding='utf-8')
        window.close(); app.quit(); return
    theme, width = THEMES[i]
    window.resize(width, 860)
    window.page.runJavaScript(f"applyTheme('{theme}'); selectMessage(visibleRows()[0].id)")

    def snap():
        window.grab().save(str(out / f'main-{theme}-{width}.png'))
        window.page.runJavaScript("openSettings()")
        QTimer.singleShot(600, lambda: (window.grab().save(str(out / f'settings-{theme}-{width}.png')),
                                        window.page.runJavaScript("$('#settings [data-close]').click(); startCompose('new')"),
                                        QTimer.singleShot(800, lambda: (window.grab().save(str(out / f'compose-{theme}-{width}.png')),
                                                                        window.page.runJavaScript('closeComposer(true)'),
                                                                        QTimer.singleShot(400, lambda: shots(i + 1))))))
    QTimer.singleShot(900, snap)


run()
app.exec()
if backend.tasks:
    backend.tasks.close()
backend.logout()
shutil.rmtree(data, True)
print('saved to', out)
