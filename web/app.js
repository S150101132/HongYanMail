'use strict';
/* 鸿雁 — web interface. Talks to Python only through the Qt bridge. */

// Neither ever finds a ghost (motion.js: the picture of something just removed, still fading): a removed recipient must not be sent to.
const GHOSTS = document.getElementsByClassName('mo-ghost');
const notGhost = (el) => !el.closest('.mo-ghost');
const $$ = (sel, root = document) => { const all = Array.from(root.querySelectorAll(sel)); return GHOSTS.length ? all.filter(notGhost) : all; };
const $ = (sel, root = document) => { const el = root.querySelector(sel); return el && GHOSTS.length && !notGhost(el) ? $$(sel, root)[0] || null : el; };
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------------------------------------------------------------- bridge
let bridge = null;
let seq = 0;
const pending = new Map();
const handlers = {};
function api(method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = 'r' + (++seq);
    pending.set(id, { resolve, reject });
    bridge.call(id, method, JSON.stringify(params));
  });
}
function on(name, fn) { handlers[name] = fn; }

// ---------------------------------------------------------------- state
const localNames = (list) => list.map((f) => (f.role ? { ...f, name: T(f.name) } : f));
const S = {
  profile: null, prefs: {},  folderId: null, local: null,
  rows: [], total: null, more: false, loading: false, listToken: 0,
  selected: null, message: null, filter: 'all', search: null,
  allowRemote: new Set(), drafts: [], items: [], multi: new Set(), anchor: null,
   openBoxes: new Set(), open: new Set(), thread: new Map(), threadLoading: new Set(), counts: new Map(), sentSync: 0,
  // 系统文件夹的名字服务器只给中文：收进来时换成界面语言。
  get folders() { return this.folderList; }, set folders(list) { this.folderList = localNames(list); }, folderList: [],
  get shared() { return this.sharedList; }, set shared(list) { this.sharedList = list.map((b) => (b.folders ? { ...b, folders: localNames(b.folders) } : b)); }, sharedList: [],
};
// A pop-out reader window loads this page as index.html#reader=<mid>.
const READER_MID = (/^#reader=(.+)$/.exec(location.hash) || [])[1] ? decodeURIComponent(location.hash.slice(8)) : null;
// A letter's window loads it as index.html#letter=<n> (letters.js). POPOUT: any window but the main one.
const LETTER = (/^#letter=(\d+)$/.exec(location.hash) || [])[1] || null, POPOUT = READER_MID || LETTER;

// ---------------------------------------------------------------- helpers
const PALETTE = ['#2563eb', '#7c3aed', '#db2777', '#ea580c', '#059669', '#0891b2', '#4f46e5', '#b45309', '#0d9488', '#9333ea'];
function colorFor(key) { let h = 0; for (const c of String(key || '?')) h = (h * 31 + c.charCodeAt(0)) >>> 0; return PALETTE[h % PALETTE.length]; }
function initials(name, email) {
  const n = String(name || email || '?').replace(/["'<>]/g, '').trim();
  if (/^[一-龥]/.test(n)) return n.length === 3 ? n.slice(-2) : n.slice(0, 2);  // 张晓明→晓明, 研发团队→研发
  const parts = n.split(/[\s._@-]+/).filter(Boolean);
  if (parts[0] && /^[A-Za-z0-9]{1,3}$/.test(parts[0]) && parts[0] === parts[0].toUpperCase()) return parts[0];  // IT 服务台→IT
  return ((parts[0] || '?')[0] + (parts[1] ? parts[1][0] : '')).toUpperCase();
}
function avatar(el, name, email) { el.textContent = initials(name, email); el.style.background = colorFor(email || name); }
function avatarHtml(name, email, cls = 'xs') { return `<span class="avatar ${cls}" style="background:${colorFor(email || name)}">${esc(initials(name, email))}</span>`; }
// 邮件时间 (Z1): mail times arrive as stored Riyadh text (protocol/mailtime.py); the Date shows them
// where the computer is. The only place the UI reads that text.
function mailTime(text) {
  const m = /^(\d{4}-\d{2}-\d{2})(?:[ T](\d{2}:\d{2})(:\d{2})?)?/.exec(String(text || ''));
  return m ? new Date(`${m[1]}T${m[2] || '00:00'}${m[3] || ':00'}+03:00`) : new Date(NaN);
}
function parseTs(row) { return row.ts ? new Date(row.ts * 1000) : mailTime(row.date); }
function sameDay(a, b) { return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate(); }
function shortDate(d) {
  if (isNaN(d)) return '';
  const now = new Date();
  const hm = d.toTimeString().slice(0, 5);
  if (sameDay(d, now)) return hm;
  const y = new Date(now); y.setDate(now.getDate() - 1);
  if (sameDay(d, y)) return T('昨天');
  const diff = (now - d) / 86400000;
  if (diff < 6) return weekday(d);
  if (d.getFullYear() === now.getFullYear()) return T`${d.getMonth() + 1}月${d.getDate()}日`;
  return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()}`;
}
function longDate(d) {
  if (isNaN(d)) return '';
  return T`${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日 ${weekday(d)} ${d.toTimeString().slice(0, 5)}`;
}
function groupOf(d) {
  const now = new Date();
  if (sameDay(d, now)) return T('今天');
  const y = new Date(now); y.setDate(now.getDate() - 1);
  if (sameDay(d, y)) return T('昨天');
  const startWeek = new Date(now); startWeek.setHours(0, 0, 0, 0); startWeek.setDate(now.getDate() - ((now.getDay() + 6) % 7));
  if (d >= startWeek) return T('本周');
  const lastWeek = new Date(startWeek); lastWeek.setDate(startWeek.getDate() - 7);
  if (d >= lastWeek) return T('上周');
  if (d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth()) return T('本月');
  return T`${d.getFullYear()}年${d.getMonth() + 1}月`;
}
function size(n) {
  if (n == null) return '';
  if (n < 1024) return n + ' B';
  if (n < 1048576) return (n / 1024).toFixed(n < 10240 ? 1 : 0) + ' KB';
  return (n / 1048576).toFixed(1) + ' MB';
}
function extColor(name) {
  const e = (name.split('.').pop() || '').toLowerCase();
  const map = { pdf: '#d92d20', doc: '#2563eb', docx: '#2563eb', xls: '#16a34a', xlsx: '#16a34a', csv: '#16a34a', ppt: '#ea580c', pptx: '#ea580c',
    zip: '#7c3aed', rar: '#7c3aed', '7z': '#7c3aed', png: '#0891b2', jpg: '#0891b2', jpeg: '#0891b2', gif: '#0891b2', txt: '#64748b' };
  return [map[e] || '#64748b', (e || 'FILE').slice(0, 4).toUpperCase()];
}
const EMAIL_RE = /^[^\s<>@,;]+@[^\s<>@,;]+\.[^\s<>@,;]+$/;
function parseAddressList(text) {
  const out = [];
  for (const part of String(text).split(/[,;，；\n]+/)) {
    const t = part.trim(); if (!t) continue;
    const m = t.match(/^(.*?)<([^>]+)>$/);
    if (m) out.push({ name: m[1].replace(/["']/g, '').trim(), email: m[2].trim() });
    else out.push({ name: '', email: t });
  }
  return out;
}

// ---------------------------------------------------------------- toasts, menus, prompts
function toast(text, opts = {}) {
  const box = $('#toasts');
  const active = () => $$('.toast:not(.leaving)', box);
  const key = `${opts.error ? 1 : 0}|${text}|${(opts.action && opts.action.label) || ''}`;
  const life = opts.ms || (opts.action ? 8000 : opts.error ? 6000 : 3500);
  // The same words with an 撤销 or 继续写 still belong to different mail: each keeps its own.
  if (!opts.expire && !opts.onClose && !(opts.action && (!opts.error || opts.action.label === T('撤销')))) {
    const same = active().find((t) => !t.classList.contains('hold') && !t.dataset.expire && !t.dataset.unique && t.dataset.toastKey === key);
    if (same && same._refresh) { same._refresh(opts, life); return same; }
  }
  const drop = active().filter((t) => !t.classList.contains('hold') && !t.dataset.keep);
  for (let over = active().length - 2; over > 0 && drop.length; over--) {
    const old = drop.shift();
    if (old._dismiss) old._dismiss(); else MOTION.leave(old);
  }
  const el = document.createElement('div');
  el.className = 'toast' + (opts.error ? ' err' : '');
  el.dataset.toastKey = key;
  if (opts.expire) el.dataset.expire = '1';
  if (opts.onClose) el.dataset.unique = '1';
  if (opts.expire || (opts.action && [T('撤销'), T('撤销整理'), T('改用原文')].includes(opts.action.label))) el.dataset.keep = '1';
  el.innerHTML = `<span>${esc(text)}</span>`;
  let settled = false, curOpts = opts;
  const gone = (acted) => {
    clearTimeout(timer);
    if (settled) return;
    settled = true;
    const b = $('button', el); if (b) b.disabled = true;
    MOTION.leave(el);
    if (curOpts.onClose) curOpts.onClose();
    if (!acted && curOpts.expire) curOpts.expire();
  };
  if (opts.action) {
    const b = document.createElement('button'); b.textContent = opts.action.label;
    b.onclick = () => { if (settled) return; gone(true); curOpts.action.run(); }; el.appendChild(b);
  }
  MOTION.shift(box, () => box.appendChild(el), { enter: null });  // The others make room; its own entrance is in style.css.
  // Anything that can be undone stays as long everywhere (8 s); the pointer resting on a toast keeps it.
  let timer = setTimeout(gone, life);
  el._dismiss = () => gone(false);
  el._refresh = (nextOpts, nextLife) => {
    curOpts = nextOpts;
    clearTimeout(timer);
    timer = setTimeout(gone, nextLife);
    MOTION.bump(el);
  };
  el.onmouseenter = () => clearTimeout(timer);
  el.onmouseleave = () => { clearTimeout(timer); timer = setTimeout(gone, 2000); };
  return el;
}
function goSettings(page) {
  if (POPOUT) api('notifyMain', { name: 'openSettings', value: page }).catch(() => {});
  else openSettings(page);
}
const FAIL_ACTION = {
  AI_NOT_CONFIGURED: () => ({ label: T('去设置'), run: () => goSettings('ai') }),
  AI_AUTH_FAILED: () => ({ label: T('去设置'), run: () => goSettings('ai') }),
  CERT_LOCKED: () => ({ label: T('解锁证书…'), run: () => unlockCertificate() }),
  ARCHIVE_CHANGED: () => ({ label: T('去设置'), run: () => goSettings('archive') }),
  ARCHIVE_NOT_FOUND: () => ({ label: T('去设置'), run: () => goSettings('archive') }),
  ARCHIVE_PST_NOT_FOUND: () => ({ label: T('去设置'), run: () => goSettings('archive') }),
  TASK_NOT_IMPORTED: () => ({ label: T('去设置'), run: () => goSettings('tasks') }),
  WEEKLY_WEEK_CHANGED: () => ({ label: T('重新打开'), run: () => { if (typeof Weekly !== 'undefined') Weekly.open(); } }),
  AUTOREPLY_UNCONFIRMED: () => ({ label: T('刷新'), run: () => { if (typeof AR !== 'undefined') AR.load(); } }),
};
function fail(err) {
  const make = err && FAIL_ACTION[err.code];
  toast((err && err.message) || T('操作未完成，请稍后重试。'), { error: true, action: make ? make() : null });
}
// Something that cannot be taken back once done (a local draft deleted) is done only after its
// 撤销 toast has gone; 撤销 puts it back. Closing the app meanwhile keeps it (the safe side).
function afterUndo(text, commit, restore) {
  toast(text, { action: { label: T('撤销'), run: () => restore && restore() }, expire: commit });
}
// Undo of a DOM edit (table/row/column or image deletion) stays offered only until the
// editor changes again, so clicking 撤销 never overwrites typing done meanwhile.
function undoHtml(editor, before, text) {
  if (editor._undoDismiss) editor._undoDismiss();
  const snap = editor.innerHTML;
  let obs = null;
  const stop = () => {
    editor.removeEventListener('input', dismiss);
    if (obs) { obs.disconnect(); obs = null; }
    if (editor._undoDismiss === dismissNow) editor._undoDismiss = null;
  };
  const dismissNow = () => { stop(); if (el && el._dismiss) el._dismiss(); };
  const dismiss = () => { if (editor.innerHTML !== snap) dismissNow(); };
  const el = toast(text, {
    onClose: stop,
    action: {
      label: T('撤销'),
      run: () => {
        stop();
        if (editor.innerHTML !== snap) return;
        editor.innerHTML = before;
        if (editor.id === 'cmp-editor') C.dirty = true;
      },
    },
  });
  editor._undoDismiss = dismissNow;
  editor.addEventListener('input', dismiss);
  obs = new MutationObserver(dismiss);
  obs.observe(editor, { childList: true, subtree: true, characterData: true, attributes: true });
  return el;
}
function loadFailed(el, message, retry) {
  el.innerHTML = `<div class="list-foot">${esc(message || T('操作未完成，请稍后重试。'))}<br><br><button class="btn ghost sm" data-retry>${T('重试')}</button></div>`;
  $('[data-retry]', el).onclick = retry;
}

// Any path shown with class path-link (its data-path) opens in Explorer on click.
function setPath(el, path) { el.dataset.path = path || ''; el.textContent = path || el.dataset.empty || ''; el.classList.toggle('unset', !path); const b = $('button', el.closest('.path-item')); if (b) b.textContent = path ? T('更改') : T('选择…'); }
document.addEventListener('click', (e) => {
  const el = e.target.closest('.path-link');
  const path = el && (el.dataset.path || '').trim();
  if (!path) return;
  e.preventDefault();
  api('revealPath', { path }).then((ok) => ok || toast(T('找不到这个位置，可能已移动或删除'), { error: true })).catch(fail);
});

function showMenu(x, y, items, anchor) {
  const m = $('#menu');
  const ev = window.event;
  if (!anchor && ev && ev.type === 'click' && ev.target && ev.target.closest) {
    anchor = ev.target.closest('button, .tb, .icon-btn, a');
  }
  if (anchor && !m.classList.contains('hidden') && m._anchor === anchor) { hideMenu(); return; }
  m.innerHTML = '';
  for (const it of items) {
    if (it === '-') { m.appendChild(document.createElement('hr')); continue; }
    if (it.chips) {  // One row of small choices: {label, chips: [{label, run, on?, swatch?, danger?}]}.
      const row = document.createElement('div');
      row.className = 'menu-chips';
      row.innerHTML = `<span>${esc(it.label)}</span>`;
      for (const c of it.chips) {
        const b = document.createElement('button');
        b.className = [c.on ? 'on' : '', c.swatch ? 'swatch' : '', c.danger ? 'danger' : ''].filter(Boolean).join(' ');
        b.title = c.label;
        if (c.swatch) b.style.setProperty('--swatch', c.swatch === 'none' ? 'transparent' : c.swatch); else b.textContent = c.label;
        b.onclick = () => { hideMenu(); c.run(); };
        row.appendChild(b);
      }
      m.appendChild(row);
      continue;
    }
    const b = document.createElement('button');
    b.innerHTML = `${it.icon ? `<i data-icon="${it.icon}"></i>` : '<i></i>'}<span>${esc(it.label)}</span>`;
    b.onclick = () => { hideMenu(); it.run(); };
    m.appendChild(b);
  }
  renderIcons(m);
  m.opener = window.event;  // The click that opens a menu must not also close it on its way up to document.
  m.classList.remove('hidden');
  // Always inside the window: a tall menu moves up, and scrolls when even that is not enough.
  // Measured at the corner, where it has its full width (chip rows wrap where it is narrower).
  m.style.left = m.style.top = '0px';
  const r = m.getBoundingClientRect();
  m.style.left = Math.max(8, Math.min(x, innerWidth - r.width - 8)) + 'px';
  m.style.top = Math.max(8, Math.min(y, innerHeight - r.height - 8)) + 'px';
  MOTION.morphMenu(m, x, y, anchor);
  m._anchor = anchor || null;
}
function hideMenu() {
  const m = $('#menu');
  MOTION.unmorphMenu(m);
  m.classList.add('hidden');
  m._anchor = null;
}

// Required-field markers and in-page validation helpers (used by promptDialog and inline forms).
const reqMark = (on = true, key = '') => `<span class="req-mark${on ? '' : ' hidden'}"${key ? ` data-req-for="${esc(key)}"` : ''} title="${T('必填')}" aria-label="${T('必填')}">*</span>`;
function clearFieldInvalid(root) {
  if (!root) return;
  $$('.is-invalid', root).forEach((el) => { el.classList.remove('is-invalid'); el.removeAttribute('aria-invalid'); });
}
function markFieldInvalid(root, field) {
  clearFieldInvalid(root);
  if (!root || !field) return;
  const list = Array.isArray(field) ? field : [field];
  let first = null;
  for (const item of list) {
    const el = typeof item === 'string' ? $(item, root) : item;
    if (!el) continue;
    el.classList.add('is-invalid');
    el.setAttribute('aria-invalid', 'true');
    if (!first) first = el;
  }
  if (first) {
    if (typeof first.scrollIntoView === 'function') first.scrollIntoView({ block: 'center', behavior: 'smooth' });
    const target = first.matches('input, textarea, select') ? first : $('input, textarea, select', first) || first;
    if (typeof target.focus === 'function') setTimeout(() => target.focus(), 20);
  }
}
function showFormError(root, errorEl, message, field) {
  if (errorEl) MOTION.shift(errorEl.parentElement, () => MOTION.text(errorEl, message || ''));
  if (field) markFieldInvalid(root, field);
}
function clearFormError(root, errorEl) {
  clearFieldInvalid(root);
  if (errorEl && errorEl.textContent) MOTION.shift(errorEl.parentElement, () => { errorEl.textContent = ''; });
}
function bindClearInvalid(root, errorEl) {
  if (!root || root._clearInvalidWired) return;
  root._clearInvalidWired = true;
  const clearOne = (e) => {
    const inv = e.target && e.target.closest ? e.target.closest('.is-invalid') : null;
    if (inv) { inv.classList.remove('is-invalid'); inv.removeAttribute('aria-invalid'); }
    if (errorEl && errorEl.textContent && !$('.is-invalid', root)) MOTION.shift(errorEl.parentElement, () => { errorEl.textContent = ''; });
  };
  root.addEventListener('input', clearOne);
  root.addEventListener('change', clearOne);
}

let promptSeq = 0;
const promptStack = [];
function promptDialog({ title, text = '', body = '', okText = T('确定'), closeText, extra, onOpen, collect, submit, danger }) {
  return new Promise((resolve) => {
    const d = $('#prompt'), ok = $('#prompt-ok'), error = $('#prompt-error'), host = $('#prompt-body');
    const foot = $('.modal-foot', d), closeFoot = $('[data-close]', foot);
    const clearExtra = () => $$('.prompt-extra', foot).forEach((n) => n.remove());
    const stacked = !d.classList.contains('hidden');
    if (stacked) {
      const frag = document.createDocumentFragment();
      frag.append(...host.childNodes);
      const extraFrag = document.createDocumentFragment();
      extraFrag.append(...$$('.prompt-extra', foot));
      promptStack.push({
        seq: promptSeq, title: $('#prompt-title').textContent,
        text: $('#prompt-text').textContent, textHidden: $('#prompt-text').classList.contains('hidden'),
        frag, extraFrag, error: error.textContent,
        okText: ok.textContent, okHidden: ok.classList.contains('hidden'),
        okDanger: ok.classList.contains('danger-solid'), okDisabled: ok.disabled, okClick: ok.onclick,
        closeText: closeFoot.textContent, closeClicks: $$('[data-close]', d).map((b) => [b, b.onclick]),
        keydown: d.onkeydown, active: document.activeElement,
      });
    }
    const seq = ++promptSeq;
    let busy = false, closed = false;
    clearExtra();
    ok.classList.toggle('danger-solid', !!danger); ok.disabled = false; error.textContent = '';
    $('#prompt-title').textContent = title;
    $('#prompt-text').textContent = text;
    $('#prompt-text').classList.toggle('hidden', !text);
    host.innerHTML = body;
    if (stacked) [$('#prompt-title'), $('#prompt-text'), host].forEach((el) => MOTION.swap(el));
    clearFieldInvalid(host);
    bindClearInvalid(host, error);
    ok.textContent = okText;
    ok.classList.toggle('hidden', !collect);
    const hasPicker = !!$('.pick-list, .rl-pick, .tk-pick-list', host);
    closeFoot.textContent = closeText || (!collect && !hasPicker ? T('关闭') : T('取消'));
    const done = (value) => {
      if (closed) return;
      closed = true;
      clearExtra();
      if (promptStack.length) {
        const f = promptStack.pop();
        promptSeq = f.seq;
        $('#prompt-title').textContent = f.title;
        $('#prompt-text').textContent = f.text;
        $('#prompt-text').classList.toggle('hidden', f.textHidden);
        host.replaceChildren(f.frag);
        [$('#prompt-title'), $('#prompt-text'), host].forEach((el) => MOTION.swap(el, { lift: -4 }));
        foot.insertBefore(f.extraFrag, ok);
        error.textContent = f.error;
        ok.textContent = f.okText;
        ok.classList.toggle('hidden', f.okHidden);
        ok.classList.toggle('danger-solid', f.okDanger);
        ok.disabled = f.okDisabled;
        ok.onclick = f.okClick;
        closeFoot.textContent = f.closeText;
        f.closeClicks.forEach(([b, fn]) => { b.onclick = fn; });
        d.onkeydown = f.keydown;
        if (f.active && f.active.isConnected) setTimeout(() => f.active.focus(), 0);
      } else {
        d.classList.add('hidden'); d.onkeydown = null; error.textContent = ''; closeFoot.textContent = T('取消');
      }
      resolve(value);
    };
    if (extra) {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'btn ghost prompt-extra' + (extra.danger ? ' danger' : '');
      if (extra.id) b.id = extra.id;
      b.textContent = extra.label;
      b.onclick = () => { if (!busy) extra.onClick(done); };
      foot.insertBefore(b, ok);
    }
    renderIcons(d);
    d.classList.remove('hidden');
    $$('[data-close]', d).forEach((b) => (b.onclick = () => { if (!busy) done(null); }));
    // With submit: the dialog stays while it runs; an error (thrown {message, field}) shows in the dialog, nothing closes and reopens.
    const finish = async () => {
      if (busy || seq !== promptSeq) return;
      const value = collect ? collect() : true;
      if (!submit) { done(value); return; }
      busy = true; ok.disabled = true; error.textContent = ''; clearFieldInvalid(host);
      try { const r = await submit(value); if (seq === promptSeq) done(r === undefined ? value : r); }
      catch (err) {
        if (seq !== promptSeq) return;
        showFormError(host, error, (err && err.message) || T('操作未完成，请稍后重试。'), err && err.field);
        ok.disabled = false;
      } finally { busy = false; }
    };
    ok.onclick = finish;
    d.onkeydown = (e) => { if (e.key === 'Enter' && collect && e.target.tagName === 'INPUT') { e.preventDefault(); finish(); } };
    if (onOpen) onOpen(d, done);
    const first = $('input, textarea, select', host); if (first) setTimeout(() => first.focus(), 30);
  });
}
// danger: the confirm button is red — for anything that deletes, discards or cannot be undone.
const confirmDialog = (title, text, okText = T('确定'), danger = false) => promptDialog({ title, text, okText, danger, collect: () => true });

// ---------------------------------------------------------------- theme
// 正文大小: the steps offered in 设置; Ctrl+wheel and Ctrl +/-/0 over a mail walk the same ones. The frame is
// zoomed from outside, so the mail lays itself out again at the new size (wide tables included).
const bodyZoom = () => (S.prefs || {}).bodyZoom || 100;
let zoomToast = null;
function stepBodyZoom(dir) {
  const steps = $$('#pref-zoom option').map((o) => +o.value), i = steps.indexOf(bodyZoom());
  const next = dir ? steps[Math.max(0, Math.min(steps.length - 1, i + dir))] : 100;
  S.prefs.bodyZoom = next; $('#pref-zoom').value = next;
  document.documentElement.style.setProperty('--body-zoom', next / 100);
  if (zoomToast && zoomToast.isConnected) $('span', zoomToast).textContent = T`正文大小 ${next}%`; else zoomToast = toast(T`正文大小 ${next}%`, { ms: 1500 });
  settingChanged('bodyZoom', 500);
}
function zoomWheel(e) { if (!e.ctrlKey || !S.message) return; e.preventDefault(); stepBodyZoom(e.deltaY < 0 ? 1 : -1); }
$('.reader-scroll').addEventListener('wheel', zoomWheel, { passive: false });
function applyTheme(theme, density, surface) {
  const prevTheme = document.documentElement.dataset.theme;
  const dark = theme === 'dark' || (theme === 'system' && matchMedia('(prefers-color-scheme: dark)').matches);
  document.documentElement.dataset.theme = theme === 'color' ? 'color' : dark ? 'dark' : 'light';
  if (density) document.documentElement.dataset.density = density;
  let surf = surface || (S.prefs || {}).surface;
  if (!surf) { try { surf = localStorage.getItem('hy-surface') || 'glass'; } catch (e) { surf = 'glass'; } }
  document.documentElement.dataset.surface = surf === 'standard' ? 'standard' : 'glass';
  document.documentElement.classList.toggle('tb-lean', (S.prefs || {}).toolbar !== 'full');  // A4: 精简 unless 完整 was chosen.
  document.documentElement.style.setProperty('--body-zoom', bodyZoom() / 100);
  let accent = (S.prefs || {}).colorAccent;  // Before signing in: the last one used, so 多彩 does not flash violet.
  if (accent === undefined) { try { accent = localStorage.getItem('hy-accent') || ''; } catch (e) { accent = ''; } }
  else { try { localStorage.setItem('hy-accent', accent); } catch (e) { /* optional */ } }
  applyAccent(accent);
  try { localStorage.setItem('hy-theme', theme); if (density) localStorage.setItem('hy-density', density); localStorage.setItem('hy-surface', document.documentElement.dataset.surface); } catch (e) { /* optional */ }
  $$('.seg').forEach((s) => MOTION.syncSeg(s, true));
  if (S.message && document.documentElement.dataset.theme !== prevTheme) renderBody(S.message);
}
// 多彩 with the user's own colour: the theme's tokens worked out from one colour, at the
// hue offsets and lightness of the built-in violet palette (style.css), so any colour reads the same way.
const ACCENT_DEFAULT = '#7c3aed';
function hexHsl(hex) {
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  const max = Math.max(r, g, b), min = Math.min(r, g, b), l = (max + min) / 2, d = max - min;
  if (!d) return [0, 0, l * 100];
  const s = d / (1 - Math.abs(2 * l - 1));
  const h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [(h * 60 + 360) % 360, s * 100, l * 100];
}
function hslHex(h, s, l) {
  h = ((h % 360) + 360) % 360; s = Math.max(0, Math.min(100, s)) / 100; l = Math.max(0, Math.min(100, l)) / 100;
  const f = (n) => { const k = (n + h / 30) % 12; return Math.round(255 * (l - s * Math.min(l, 1 - l) * Math.max(-1, Math.min(k - 3, 9 - k, 1)))); };
  return '#' + [f(0), f(8), f(4)].map((v) => v.toString(16).padStart(2, '0')).join('');
}
function accentTokens(hex) {
  const [h, s, l] = hexHsl(hex), soft = Math.min(100, s * 1.2);
  const side = [hslHex(h - 36, soft, 94), hslHex(h - 4, soft, 94), hslHex(h + 67, soft * 0.9, 94.5)];
  return {
    '--accent': hex, '--accent-2': hslHex(h, s * 0.85, Math.max(15, l - 8)), '--accent-soft': hslHex(h, soft, 95.5),
    '--sel': hslHex(h, soft, 94.5), '--hover': hslHex(h, soft, 97.5), '--bg': hslHex(h - 10, soft, 97.5), '--panel-2': hslHex(h, soft, 98.5),
    '--line': hslHex(h, s * 0.6, 92), '--line-2': hslHex(h, s * 0.6, 95.5), '--titlebar': side[0],
    '--side': `linear-gradient(170deg, ${side[0]} 0%, ${side[1]} 45%, ${side[2]} 100%)`,
    '--grad': `linear-gradient(135deg, ${hslHex(h - 23, s, 67)} 0%, ${hslHex(h + 9, s, 65)} 55%, ${hslHex(h + 68, s, 60)} 100%)`,
  };
}
function applyAccent(hex) {  // '' or another theme: the stylesheet's own values.
  const root = document.documentElement.style, tokens = accentTokens(ACCENT_DEFAULT);
  Object.keys(tokens).forEach((k) => root.removeProperty(k));
  if (hex && document.documentElement.dataset.theme === 'color') Object.entries(accentTokens(hex)).forEach(([k, v]) => root.setProperty(k, v));
  tintTitleBar();
}
function tintTitleBar() {  // The window's native title bar follows the theme.
  if (!bridge) return;
  api('setTitleBar', { color: getComputedStyle(document.documentElement).getPropertyValue('--titlebar').trim() }).catch(() => {});
}
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => applyTheme(S.prefs.theme || 'system'));

// ---------------------------------------------------------------- login
async function showLogin(message) {
  clearTimeout(schedTimer); schedIds = new Set();
  $('#app').classList.add('hidden');
  $('#login').classList.remove('hidden');
  $('#boot').classList.add('hidden');
  const saved = await api('savedLogin').catch(() => ({}));
  $('#login-server').value = saved.server || 'https://newmail.inspur.com/coremail/';
  if (!$('#login-user').value) $('#login-user').value = saved.username || '';
  $('#login-error').textContent = message || '';
  ($('#login-user').value ? $('#login-pass') : $('#login-user')).focus();
}
// Sign in; when the cache on this computer cannot be unlocked, offer to start a new one (the old files are kept aside).
async function signIn(method, args = {}) {
  try { return await api(method, args); } catch (err) {
    if (err.code !== 'CACHE_LOCKED') throw err;
    const text = T('重建后会重新从服务器收信。只存在旧缓存里的内容（发件箱里还没发出的邮件、收件人分组等）在新缓存里看不到；旧文件会改名保留在数据目录，不会删除。');
    if (!await confirmDialog(T('重建本机邮件缓存'), `${err.message}\n${text}`, T('重建缓存'))) throw err;
    await api('rebuildCache', { server: args.server || '', username: args.username || '' });
    return api(method, args);
  }
}
bindClearInvalid($('#login-form'), $('#login-error'));
$('#login-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const form = $('#login-form'), errEl = $('#login-error');
  const user = $('#login-user').value.trim(), pass = $('#login-pass').value, server = $('#login-server').value.trim();
  if (!user) { showFormError(form, errEl, T('请填写邮箱账号（必填）。'), '#login-user'); return; }
  if (!pass) { showFormError(form, errEl, T('请填写密码（必填）。'), '#login-pass'); return; }
  // Another account: letters still open belong to the one before, and are kept there first.
  const was = S.profile && S.profile.account.toLowerCase(), now = user.toLowerCase();
  const before = was ? await api('savedLogin').catch(() => ({})) : null;
  const same = before && before.server === server && (was === now || was.split('@')[0] === now);
  if (was && !same && !(await closeLetters())) { errEl.textContent = T('有一封正在写的邮件没能保存，请先处理它的写信窗口'); return; }
  $('#login-server').value = server;  // Closing them can bring this page up anew, with the earlier server filled in.
  const btn = $('#login-submit');
  btn.disabled = true; btn.textContent = T('正在登录…'); clearFormError(form, errEl);
  try {
    const profile = await signIn('login', { server, username: user,
      password: pass, remember: $('#login-remember').checked });
    $('#login-pass').value = '';
    await enterApp(profile);
  } catch (err) {
    errEl.textContent = err.message;
  } finally { btn.disabled = false; btn.textContent = T('登录'); }
});

// ---------------------------------------------------------------- app
async function enterApp(profile) {
  S.profile = profile; S.prefs = profile.prefs;
  applyTheme(S.prefs.theme, S.prefs.density);
  applyWidths();
  renderThreadToggle();
  $('#login').classList.add('hidden'); $('#boot').classList.add('hidden'); $('#app').classList.remove('hidden');
  $('#me-name').textContent = profile.name || profile.account;
  $('#me-mail').textContent = profile.account.split('@')[0];
  $('#btn-account').title = T`${profile.name || profile.account}
${profile.account}
点击打开设置`;
  avatar($('#me-avatar'), profile.name, profile.account);
  const cached = await api('cachedView', { folder_id: '1' }).catch(() => null);
  if (cached && cached.folders.length) { S.folders = cached.folders; renderFolders(); }
  const inbox = (S.folders.find((f) => f.role === 'inbox') || { id: '1' }).id;
  selectFolder(inbox);
  api('folders').then((f) => { S.folders = f; renderFolders(); }).catch(fail);
  loadShared();
  api('startSync');
  if (window.HY_USAGE) HY_USAGE.load();
  refreshDraftCount();
  refreshOutbox();
  setTimeout(refreshScheduled, 1500);
}

// ---------------------------------------------------------------- pop-out reader window
async function enterReader(mid) {
  document.documentElement.classList.add('reader-only');
  const profile = await api('profile').catch(() => null);
  $('#boot').classList.add('hidden');
  if (!profile || !profile.account) { $('#login').classList.add('hidden'); api('closeWindow'); return; }
  S.profile = profile; S.prefs = profile.prefs;
  applyTheme(S.prefs.theme, S.prefs.density);
  $('#app').classList.remove('hidden');
  [S.folders, S.shared] = await Promise.all([api('folders', { refresh: false }).catch(() => []), api('sharedMailboxes', { refresh: false }).catch(() => [])]);
  selectMessage(mid);
}
function popOut(id) { if (id) api('openReader', { mid: id }).catch(fail); }
// Changes made in a pop-out reach the main window's list (read state, star, deletion).
function notifyMain(value) { if (POPOUT) api('notifyMain', { name: 'mailChanged', value }).catch(() => {}); }
async function readerAct(act, m) {
  if (m.imported && ['flag', 'unread', 'delete', 'move'].includes(act)) { toast(m.archived ? T('这是本地存档中的邮件，只能阅读、回复和转发') : T('这是从本机文件打开的邮件，只能阅读、回复和转发')); return true; }
  if (m.mailbox && !m.mailbox.rw && ['flag', 'unread', 'delete', 'move'].includes(act)) return true;
  if (act === 'flag' || act === 'unread') {
    const flags = act === 'flag' ? { flagged: !m.flags.flagged } : { read: false };
    const before = { ...m.flags };
    Object.assign(m.flags, flags); renderFlagButton();
    try {
      await api('setFlags', { mid: m.id, read: flags.read ?? null, flagged: flags.flagged ?? null });
      notifyMain({ kind: 'flags', id: m.id, flags });
      if (flags.read === false) toast(T('已标为未读'));
    } catch (err) { m.flags = before; renderFlagButton(); fail(err); }
    return true;
  }
  const leave = async (call, value) => {
    try { await call; notifyMain(value); api('closeWindow'); } catch (err) { fail(err); }
  };
  if (act === 'delete') {
    const trash = foldersFor(m.fid).find((f) => f.role === 'trash');
    if (trash && m.fid === trash.id) { toast(T('共享邮箱的邮件已在已删除文件夹中，不支持在这里彻底删除。')); return true; }
    leave(api('delete', { mid: m.id }), { kind: 'removed', id: m.id, from: m.fid, deleted: true });
    return true;
  }
  if (act === 'move') {
    await promptDialog({ title: T('移动到文件夹'),
      body: '<div class="pick-list">' + foldersFor(m.fid).filter((f) => f.id !== m.fid && f.role !== 'virus').map((f) =>
        `<button data-fid="${esc(f.id)}"><i data-icon="${ROLE_ICON[f.role] || 'folder'}"></i>${esc(f.name)}</button>`).join('') + '</div>',
      onOpen: (d, done) => $$('[data-fid]', d).forEach((b) => (b.onclick = () => {
        done(true); leave(api('move', { mid: m.id, folder_id: b.dataset.fid }), { kind: 'removed', id: m.id, from: m.fid, to: b.dataset.fid });
      })) });
    return true;
  }
  return false;
}
on('mailChanged', (v) => {
  const r = rowOf(v.id);
  if (v.kind === 'flags') {
    if (r) {
      const was = r.flags.read;
      Object.assign(r.flags, v.flags); renderList();
      const f = folderById(r.fid);
      if ('read' in v.flags && was !== v.flags.read && f) { f.unread = Math.max(0, (f.unread || 0) + (v.flags.read ? -1 : 1)); renderFolders(); }
    }
    if (S.message && S.message.id === v.id) { Object.assign(S.message.flags, v.flags); renderFlagButton(); }
  } else if (v.kind === 'removed') {
    if (r) removeRow(v.id);
    if (v.purged) toast(T('已彻底删除'));
    else {
      const name = v.deleted ? T('已删除') : (folderById(v.to) || {}).name || T('文件夹');
      toast(T`已移到「${name}」`, { ms: 8000, action: v.from ? { label: T('撤销'), run: () => moveMessage(v.id, v.from, true) } : null });
    }
    api('folders', { refresh: false }).then((f) => { S.folders = f; renderFolders(); }).catch(() => {});
  } else if (v.kind === 'scheduled') {
    refreshScheduled();
    if (!S.local && !S.search && inDraftsFolder()) loadList(true);
  }
});

// ---------------------------------------------------------------- resizable columns
// `others` are the other fixed columns beside it; the last column (reader / contact
// details) never gets narrower than `rest` while dragging.
const SPLITS = { sidebarWidth: { el: '#split-side', prop: '--side-w', min: 180, max: 400, def: 232, others: ['.list-pane'], rest: 420 },
  listWidth: { el: '#split-list', prop: '--list-w', min: 280, max: 900, def: 400, others: ['.sidebar'], rest: 420 },
  ctTreeWidth: { el: '#split-ct-tree', prop: '--ct-tree-w', min: 160, max: 480, def: 250, others: ['.sidebar', '.ct-list-pane'], rest: 320 },
  ctListWidth: { el: '#split-ct-list', prop: '--ct-list-w', min: 240, max: 720, def: 340, others: ['.sidebar', '.ct-tree-pane'], rest: 320 },
  tkListWidth: { el: '#split-tk-list', prop: '--tk-list-w', min: 320, max: 900, def: 460, others: ['.sidebar'], rest: 420 } };
function applyWidths() {
  for (const [key, sp] of Object.entries(SPLITS)) $('#app').style.setProperty(sp.prop, (S.prefs[key] || sp.def) + 'px');
  $('#app').classList.toggle('side-hidden', !!S.prefs.sidebarHidden);
  if (S.prefs.sidebarHidden) $('#app').style.setProperty('--side-w', '0px');
}
function toggleSidebar() {
  S.prefs.sidebarHidden = !S.prefs.sidebarHidden; MOTION.layout(applyWidths);
  api('setPrefs', { values: { sidebarHidden: S.prefs.sidebarHidden } }).catch(() => {});
}
$('#btn-side-hide').onclick = toggleSidebar;
$('#btn-side-show').onclick = toggleSidebar;
function saveWidths() {
  const values = Object.fromEntries(Object.keys(SPLITS).map((k) => [k, S.prefs[k]]).filter(([, v]) => v != null));
  api('setPrefs', { values }).then((p) => { S.prefs = p; applyWidths(); }).catch(() => {});
}
for (const [key, sp] of Object.entries(SPLITS)) {
  const handle = $(sp.el);
  handle.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const pane = handle.parentElement, others = sp.others.map((s) => $(s).getBoundingClientRect().width).reduce((a, b) => a + b, 0);
    const startX = e.clientX, startW = pane.getBoundingClientRect().width;
    handle.setPointerCapture(e.pointerId); handle.classList.add('drag'); document.body.classList.add('resizing');
    let frame = 0;
    const move = (ev) => {
      const room = innerWidth - others - sp.rest;
      S.prefs[key] = Math.round(Math.max(sp.min, Math.min(sp.max, room, startW + ev.clientX - startX)));
      frame = frame || requestAnimationFrame(() => { frame = 0; applyWidths(); });  // Once a frame, however often the pointer reports.
    };
    const up = () => {
      handle.removeEventListener('pointermove', move); handle.removeEventListener('pointerup', up); handle.removeEventListener('pointercancel', up);
      handle.classList.remove('drag'); document.body.classList.remove('resizing');
      cancelAnimationFrame(frame); applyWidths(); saveWidths();
    };
    handle.addEventListener('pointermove', move); handle.addEventListener('pointerup', up); handle.addEventListener('pointercancel', up);
  });
  handle.addEventListener('dblclick', () => { S.prefs[key] = sp.def; MOTION.layout(applyWidths); saveWidths(); });
}

const ROLE_ICON = { inbox: 'inbox', drafts: 'drafts', sent: 'sent', trash: 'trash', spam: 'spam', virus: 'virus' };
// 设置 › 左侧栏显示: hidden folders (and their subfolders) stay out of the sidebar unless open.
const LOCAL_NAV = [
  ['archive', T('本地存档'), '#nav-archive'], ['tasks', T('任务'), '#nav-tasks'],
  ['contacts', T('通讯录'), '#nav-contacts']];
function folderShown(f) {
  const hidden = S.prefs.hiddenFolders || [];
  if (f.role === 'inbox' || f.id === S.folderId && !S.local) return true;
  for (let x = f; x; x = x.parent ? folderById(x.parent) : null) if (hidden.includes(x.id)) return false;
  return true;
}
function renderFolders() {
  const nav = $('#folder-list');
  for (const [key, , sel] of LOCAL_NAV) { const el = $(sel); if (el) el.classList.toggle('user-hidden', (S.prefs.hiddenFolders || []).includes('local:' + key) && S.local !== key); }
  const drafts = localDrafts().length, count = (f) => f.role === 'drafts' ? drafts || '' : f.unread && f.role !== 'sent' && f.role !== 'trash' ? f.unread : '';
  MOTION.patch(nav, S.folders.filter(folderShown).map((f) => `<a class="folder${f.id === S.folderId && (!S.local || S.local.startsWith('u-')) ? ' on' : ''}" data-id="${esc(f.id)}" title="${esc(f.name)}${f.role === 'drafts' && drafts ? T`：${drafts} 封只在这台电脑上` : ''}">
      <i data-icon="${ROLE_ICON[f.role] || 'folder'}"></i><span class="fname">${esc(f.name)}</span>
      <span class="count">${count(f)}</span></a>`).join(''));
  MOTION.bumpChanged('folder', $$('.folder', nav).map((a) => [a.dataset.id, $('.count', a)]));
  $$('.folder', nav).forEach((a) => {
    a.onclick = () => selectFolder(a.dataset.id);
    a.ondragover = (e) => { if (e.dataTransfer.types.includes('text/x-hongyan-mid')) { e.preventDefault(); a.classList.add('drop'); } };
    a.ondragleave = () => a.classList.remove('drop');
    a.ondrop = (e) => {
      e.preventDefault(); a.classList.remove('drop');
      const many = e.dataTransfer.getData('text/x-hongyan-mids');
      if (many) batchMove(a.dataset.id, { ids: JSON.parse(many) }); else moveMessage(e.dataTransfer.getData('text/x-hongyan-mid'), a.dataset.id);
    };
  });
  renderPending();
  MOTION.toggle($('#btn-threads'), !S.local, { enter: 'pop' });
  MOTION.toggle($('#filter-seg'), S.local !== 'scheduled', { enter: 'pop' });
  $('#nav-contacts').classList.toggle('on', S.local === 'contacts');
  $('#app').classList.toggle('contacts-mode', S.local === 'contacts');
  SF.renderChips();
  const current = folderById(S.folderId);
  if (current && !S.local && !S.search) MOTION.text($('#list-title'), folderTitle(current));
  const inbox = S.folders.find((f) => f.role === 'inbox');
  api('setUnread', { count: (inbox && inbox.unread) || 0 });
  renderShared();
}
function resetFilter() {
  S.filter = 'all';
  $$('#filter-seg button[data-filter]').forEach((x) => x.classList.toggle('on', x.dataset.filter === 'all'));
}
const folderById = (id) => S.folders.find((f) => f.id === String(id)) || S.shared.flatMap((b) => b.folders).find((f) => f.id === String(id));

// ---------------------------------------------------------------- shared mailboxes
// Folders of a shared mailbox have ids 'fid@box' and carry `mailbox`; its rights
// (rw: change state, send: send as it) are enforced again by the backend.
const boxById = (id) => S.shared.find((b) => b.id === id);
function boxOf(fid) { const f = folderById(fid); return f && f.mailbox ? boxById(f.mailbox) || null : null; }
function currentBox() { return !S.local && !S.search ? boxOf(S.folderId) : null; }
function foldersFor(fid) { const b = boxOf(fid); return b ? b.folders : S.folders; }
function folderTitle(f) { const b = f.mailbox && boxById(f.mailbox); return b ? `${f.name} · ${b.name || b.email}` : f.name; }
function isReadOnlyRow(r) {
  if (!r) return false;
  if (r.archived || r.imported || String(r.id || '').startsWith('arc:')) return true;
  const b = r.mailbox ? (typeof r.mailbox === 'object' ? r.mailbox : boxById(r.mailbox)) : boxOf(r.fid);
  return !!(b && !b.rw);
}
function writable(items, target) {
  const b = currentBox();
  const ro = S.local === 'archive' || !!(b && !b.rw) || (Array.isArray(target) ? target.some(isReadOnlyRow) : isReadOnlyRow(target));
  if (!ro) return items;
  return items.filter((it) => it === '-' || !it.write).filter((it, i, a) => it !== '-' || (i > 0 && i < a.length - 1 && a[i + 1] !== '-'));
}
function loadShared() { api('sharedMailboxes').then((b) => { S.shared = b; renderFolders(); }).catch(() => {}); }
function renderShared() {
  const nav = $('#shared-list');
  MOTION.toggle($('#shared-section'), S.shared.length > 0);
  const here = !S.local && !S.search;
  MOTION.patch(nav, S.shared.map((b) => {
    const open = S.openBoxes.has(b.id);
    const rights = (b.rw ? '' : T(' · 只读')) + (b.send ? '' : T(' · 不能以此身份发信'));
    return `<a class="folder box${open ? ' open' : ''}" data-box="${esc(b.id)}" title="${esc(b.email + rights)}">
      <i data-icon="chevron" class="chev"></i><i data-icon="shared"></i><span class="fname">${esc(b.name || b.email)}</span>
      <span class="count">${!open && b.unread ? b.unread : ''}</span></a>` + (open ? b.folders.filter((f) => f.role !== 'virus').map((f) =>
      `<a class="folder sub${here && f.id === S.folderId ? ' on' : ''}" data-id="${esc(f.id)}" title="${esc(f.name)}">
      <i data-icon="${ROLE_ICON[f.role] || 'folder'}"></i><span class="fname">${esc(f.name)}</span>
      <span class="count">${f.unread && f.role !== 'sent' && f.role !== 'trash' ? f.unread : ''}</span></a>`).join('') : '');
  }).join(''));
  $$('[data-box]', nav).forEach((a) => (a.onclick = () => {
    const id = a.dataset.box; if (S.openBoxes.has(id)) S.openBoxes.delete(id); else S.openBoxes.add(id); MOTION.shift(nav, renderShared);
  }));
  $$('[data-id]', nav).forEach((a) => (a.onclick = () => selectFolder(a.dataset.id)));
}
function applyFolders(res) { if (res.shared) S.shared = res.shared; if (res.folders.length) S.folders = res.folders; renderFolders(); }

function selectFolder(id) {
  clearTimeout(searchTimer); searchToken++;
  S.folderId = String(id); S.local = null; S.search = null; $('#search').value = ''; SF.reset();
  S.rows = []; S.total = null; S.more = false; S.multi.clear(); S.open.clear(); renderSelection();
  const box = boxOf(id); if (box) S.openBoxes.add(box.id);
  renderFolders();
  const f = folderById(id);
  MOTION.text($('#list-title'), f ? folderTitle(f) : T('邮件'));
  loadList(true);
}

async function loadList(reset) {
  const token = ++S.listToken;
  const fid = S.folderId;
  if (reset) {
    const cached = await api('cachedView', { folder_id: fid, limit: 50 }).catch(() => null);
    if (token !== S.listToken) return;
    if (cached && cached.rows.length) { S.rows = cached.rows; renderList(); }
    else { $('#mail-list').innerHTML = localRows() + '<div class="skeleton"></div>'.repeat(6); }
  }
  S.loading = true; S.moreFailed = false;
  if (!reset && $('#load-more')) $('#load-more').textContent = T('正在加载更多…');
  try {
    const offset = reset ? 0 : S.rows.length;
    const page = await api('messages', { folder_id: fid, offset, limit: 50 });
    if (token !== S.listToken) return;
    S.rows = reset ? page.rows : dedupe(S.rows.concat(page.rows));
    if (reset) S.counts.clear();  // Conversation sizes are re-read with the fresh page.
    S.total = page.total; S.more = page.more;
    hideOffline();
    S.loading = false;  // Before rendering, so the footer offers the next page.
    renderList();
    if (reset) api('prefetch', { ids: page.rows.slice(0, 15).map((r) => r.id) }).catch(() => {});
  } catch (err) {
    if (token !== S.listToken) return;
    if (!reset) { S.loading = false; S.moreFailed = true; renderList(); return; }
    // Only a network/TLS failure is an outage worth diagnosing; any other code is the server's answer.
    const offline = err && (err.code === 'NETWORK_ERROR' || err.code === 'TLS_ERROR');
    if (S.rows.length && offline) showOffline(T('无法连接服务器，正在显示本机缓存。'));
    else if (S.rows.length) showListError(T`${err.message || T('收信失败')} 正在显示本机缓存。`);
    else $('#mail-list').innerHTML = localRows() + `<div class="list-foot">${esc(err.message)}<br><br><button class="btn ghost" id="list-retry">${T('重试')}</button></div>`;
  } finally { if (token === S.listToken) S.loading = false; }
  // Still at the bottom (a short page, or the scroll ended while this page loaded): keep going.
  if (token === S.listToken) requestAnimationFrame(loadMoreIfNear);
}
// 网络检测: when the offline bar appears, find which link is broken and say so in the bar.
// Runs once each time the bar appears (not on every failed retry); 「重新检测」 runs it again.
const NET_STEP = { local: T('本机网络'), proxy: T('代理'), dns: T('域名解析'), tcp: T('连接服务器'), tls: T('安全连接'), http: T('服务器响应') };
function netVerdict(r) {
  const s = r.steps[r.steps.length - 1] || {}, web = r.internet ? T('外网正常，') : r.internet === false ? T('外网也不通，') : '';
  if (!r.failed) return T('网络检测正常，服务器可以访问：可能只是短暂中断。');
  if (r.failed === 'local') return T('本机没有联网：请检查网线或 Wi-Fi。');
  if (r.failed === 'proxy') return T('系统设置的代理服务器连不上：请检查代理设置或 VPN。');
  if (r.failed === 'dns') return r.internet === false ? T('解析不了邮件服务器地址，外网也不通：本机网络或 DNS 有问题。')
    : web + T('但解析不了邮件服务器地址：可能是 DNS 或 VPN 的问题。');
  if (r.failed === 'tcp') return r.internet === false ? T('连不上邮件服务器，外网也不通：本机网络有问题。')
    : web + T`但连不上邮件服务器（${s.code === 'TIMEOUT' ? T('超时') : T('被拒绝')}）：可能是防火墙、VPN 或服务器故障。`;
  if (r.failed === 'tls') return s.code === 'CERT_INVALID' ? T('服务器证书校验失败：可能有网络设备拦截了安全连接，或本机时间不对。')
    : T('安全连接（TLS）建立失败：可能被防火墙或代理拦截。');
  return s.code === 'SERVER_ERROR' ? T('连上了服务器，但服务器出错：服务器端故障，请稍后再试或联系 IT。')
    : T('连上了服务器，但没有响应：服务器繁忙，或被代理拦截。');
}
function showOffline(text) {
  const bar = $('#sync-bar'), shown = !bar.classList.contains('hidden') && bar.dataset.net;
  if (shown) return;  // Already diagnosed (or diagnosing) this outage.
  checkNetwork(text);
  MOTION.toggle(bar, true);
}
function checkNetwork(text) {
  const bar = $('#sync-bar');
  bar.dataset.net = '1';
  bar.innerHTML = `${esc(text)} <span class="muted">${T('正在检测网络…')}</span>`;
  api('networkCheck').then((r) => {
    if (bar.classList.contains('hidden')) return;  // Back online meanwhile.
    bar.title = r.steps.map((s) => `${NET_STEP[s.step]} ${s.ok ? '✓' : '✗'} ${s.ms}ms`).join('  ·  ');
    MOTION.shift(bar.parentElement, () => { bar.innerHTML = `${esc(text)}<br><b>${esc(netVerdict(r))}</b> <a href="#" class="net-again">${r.failed ? T('重新检测') : T('重新收信')}</a>`; });
    bar.querySelector('.net-again').onclick = (e) => { e.preventDefault(); r.failed ? checkNetwork(text) : $('#btn-refresh').click(); };
  }).catch(() => { if (!bar.classList.contains('hidden')) bar.textContent = text; });
}
function showListError(text) {
  const bar = $('#sync-bar');
  delete bar.dataset.net; bar.title = '';
  bar.innerHTML = `${esc(text)} <a href="#" class="net-again">${T('重新收信')}</a>`;
  MOTION.toggle(bar, true);
  bar.querySelector('.net-again').onclick = (e) => { e.preventDefault(); $('#btn-refresh').click(); };
}
function hideOffline() { const bar = $('#sync-bar'); MOTION.toggle(bar, false); delete bar.dataset.net; bar.title = ''; }
function dedupe(rows) { const seen = new Set(); return rows.filter((r) => !seen.has(r.id) && seen.add(r.id)); }

function visibleRows() {
  if (S.filter === 'unread') return S.rows.filter((r) => !r.flags.read);
  if (S.filter === 'flagged') return S.rows.filter((r) => r.flags.flagged);
  return S.rows;
}

// ---------------------------------------------------------------- conversations (Outlook-style, expanded in place)
// In conversation mode the list shows one row per conversation of the loaded rows (newest
// first). Its triangle expands the whole conversation right under it: received and sent
// mail from every folder (backend 'thread': the cache plus a subject search on the server).
const SUBJECT_PREFIX = /^\s*(?:re|fwd?|fw|回复|转发|答复)\s*(?:\[\d+\])?\s*[:：]\s*/i;
function threadKey(subject) {
  let s = String(subject || '').trim();
  for (let prev = null; prev !== s;) { prev = s; s = s.replace(SUBJECT_PREFIX, '').trim(); }
  s = s.replace(/\s+/g, ' ').toLowerCase();
  return [...s].length >= 6 ? s : '';  // As hy-core conversation.rs (a test compares both): a short subject is a conversation of its own.
}
function conversations(rows) {
  const byKey = new Map(); const items = [];
  for (const r of rows) {
    const key = threadKey(r.subject) || 'id:' + r.id;
    const item = byKey.get(key);
    if (item) { item.ids.push(r.id); item.rows.push(r); continue; }
    const fresh = { id: r.id, ids: [r.id], rows: [r], key };
    byKey.set(key, fresh);
    items.push(fresh);
  }
  for (const it of items) if (it.rows.length > 1) { it.rows.sort((a, b) => (b.ts || 0) - (a.ts || 0)); it.ids = it.rows.map((r) => r.id); it.id = it.ids[0]; }
  return items;
}
function listItems() {
  const rows = visibleRows();
  const single = (r) => ({ id: r.id, ids: [r.id], rows: [r] });
  if (!S.prefs.threads || S.local) return rows.map(single);
  return conversations(rows);
}
// The whole conversation once fetched (newest first), else the loaded rows of it.
// A list refresh replaces S.rows with new objects, so rows also in the list resolve to the
// current ones: flags changed on opening then show in the conversation too.
function threadRows(item) {
  const rows = item.key && S.thread.get(item.key); if (!rows) return item.rows;
  const live = new Map(S.rows.map((r) => [r.id, r]));
  return rows.map((r) => live.get(r.id) || r);
}
function threadSize(item) { return item.key ? Math.max(item.ids.length, S.counts.get(item.id) || 0, threadRows(item).length) : item.ids.length; }
function threadOf(id) { return S.items.find((it) => it.key && S.open.has(it.key) && threadRows(it).some((r) => r.id === id)); }
// A message's summary: loaded in the list, or shown in an expanded conversation (other folders).
function rowOf(id) { return S.rows.find((r) => r.id === id) || [...S.thread.values()].flat().find((r) => r.id === id); }
async function toggleThread(id, open) {
  const item = S.items.find((it) => it.id === id && it.key); if (!item) return;
  if (open === undefined) open = !S.open.has(item.key);
  if (!open) { S.open.delete(item.key); renderList(); return; }
  S.open.add(item.key); S.threadLoading.add(item.key); renderList();
  try {
    const res = await api('thread', { mid: item.id });
    // Rows already in the list stay the same objects, so flags change in one place.
    S.thread.set(item.key, res.rows.map((r) => S.rows.find((x) => x.id === r.id) || r));
  } catch (err) { fail(err); }
  S.threadLoading.delete(item.key);
  if (S.open.has(item.key)) renderList();
}
async function loadThreadCounts() {
  if (!S.prefs.threads || S.local) return;
  const ids = S.items.map((it) => it.id).filter((id) => !S.counts.has(id));
  if (!ids.length) return;
  ids.forEach((id) => S.counts.set(id, 0));
  // Sent mail joins conversations from the cache, so its newest page is kept fresh.
  const sent = S.folders.find((f) => f.role === 'sent');
  if (sent && Date.now() - S.sentSync > 600000) {
    S.sentSync = Date.now();
    await api('messages', { folder_id: sent.id, offset: 0, limit: 100 }).catch(() => {});
    S.items.forEach((it) => S.counts.set(it.id, 0));
  }
  try {
    const counts = await api('threadCounts', { ids: S.items.map((it) => it.id) });
    let changed = false;
    Object.entries(counts).forEach(([id, n]) => {
      if (S.counts.get(id) !== n) { S.counts.set(id, n); changed = true; }
    });
    if (changed) renderList();
  } catch { /* The triangle then shows only for conversations of the loaded rows. */ }
}
function itemOf(id) { return S.items.find((it) => it.ids.includes(id)) || { id, ids: [id], rows: S.rows.filter((r) => r.id === id) }; }
function participants(item) {
  const names = [...new Map(threadRows(item).map((r) => [r.fromEmail || r.fromName, r.fromName || r.fromEmail])).values()].filter(Boolean);
  return names.slice(0, 3).join(T('、')) + (names.length > 3 ? T` 等 ${names.length} 人` : '');
}

function iconHtml(name, cls = '') {
  return `<i${cls ? ` class="${cls}"` : ''} data-icon="${name}">${typeof iconSvg === 'function' ? iconSvg(name) : ''}</i>`;
}
function rowHtml(r, item = { ids: [r.id], rows: [r] }) {
  const d = parseTs(r);
  const size = threadSize(item), thread = size > 1, open = thread && S.open.has(item.key);
  const sentLike = ['sent', 'drafts'].includes((folderById(r.fid) || {}).role);
  const who = thread ? participants(item) : sentLike ? T('致 ') + (parseAddressList(r.to).map((p) => p.name || p.email).join(T('、')) || T('（无收件人）')) : (r.fromName || r.fromEmail || T('（未知发件人）'));
  const folderTag = r.archived && S.local !== 'archive' ? `<span class="tag">${T('本地存档')}</span>`
    : S.search && folderById(r.fid) && r.fid !== S.folderId ? `<span class="tag">${esc(folderById(r.fid).name)}</span>` : '';
  const any = (flag) => item.rows.some((x) => x.flags[flag]);
  const marks = (any('attached') ? iconHtml('clip') : '') + (any('flagged') ? iconHtml('star', 'star') : '') +
    (r.flags.encrypted ? iconHtml('lock') : '') + (r.flags.replied ? iconHtml('reply') : '');
  const role = (folderById(r.fid) || {}).role;
  const badge = schedPending(r) ? `<span class="row-badge" title="${T('定时发送')}">${r.scheduleAt ? T('定时 ') + esc(scheduleText(r.scheduleAt)) : T('定时')}</span>`
    : role === 'sent' && r.flags.rcptRead ? `<span class="row-badge" title="${T('收件人已阅读（服务器投递记录）')}">${T('已读')}</span>` : '';
  const unread = item.rows.some((x) => !x.flags.read);
  const uc = (window.UC && UC.row(r)) || {};  // 理解层 (understand.js): the 要点, a mark, a due date.
  const msel = S.multi.size && item.ids.every((id) => S.multi.has(id));
  const twisty = item.key ? `<button class="twisty${open ? ' open' : ''}${thread ? '' : ' none'}" data-twisty="${esc(item.id)}" tabindex="-1"
    title="${open ? T('收起会话 (←)') : T('展开会话：收到和发出的往来邮件 (→)')}">${iconHtml('chevron')}</button>` : '';
  return `<div class="row${item.key ? ' conv' : ''}${open ? ' open' : ''}${unread ? ' unread' : ''}${!open && item.ids.includes(S.selected) ? ' sel' : ''}${msel ? ' msel' : ''}${uc.cls || ''}" data-id="${esc(r.id)}" draggable="true" role="option">
    ${twisty}${avatarHtml(r.fromName, sentLike ? r.to : r.fromEmail)}
    <div class="main">
      <div class="line1"><span class="who">${esc(who)}</span>${thread ? `<span class="tcount" title="${T`${size} 封邮件`}">${size}</span>` : ''}${folderTag}<span class="marks">${marks}</span><span class="when">${esc(shortDate(d))}</span></div>
      <div class="subj">${uc.lead || ''}${badge}${esc(r.subject || T('（无主题）'))}</div>
      ${uc.prev || (r.preview ? `<div class="prev">${esc(r.preview)}</div>` : '')}
    </div></div>`;
}

// One message of an expanded conversation; mail from another folder (已发送…) says where it is.
function childHtml(r) {
  const role = (folderById(r.fid) || {}).role;
  const who = role === 'sent' ? T('我 → ') + (parseAddressList(r.to).map((p) => p.name || p.email).join(T('、')) || T('（无收件人）')) : (r.fromName || r.fromEmail || T('（未知发件人）'));
  const where = r.fid !== S.folderId && folderById(r.fid) ? `<span class="tag">${esc(folderById(r.fid).name)}</span>` : '';
  const marks = (r.flags.attached ? iconHtml('clip') : '') + (r.flags.flagged ? iconHtml('star', 'star') : '') +
    (r.flags.encrypted ? iconHtml('lock') : '');
  return `<div class="row child${role === 'sent' ? ' mine' : ''}${r.flags.read ? '' : ' unread'}${S.selected === r.id ? ' sel' : ''}${S.multi.has(r.id) ? ' msel' : ''}" data-id="${esc(r.id)}" data-child="1" draggable="true" role="option">
    <div class="main"><div class="line1"><span class="who">${esc(who)}</span>${where}<span class="marks">${marks}</span><span class="when">${esc(shortDate(parseTs(r)))}</span></div>
      ${r.preview ? `<div class="prev">${esc(r.preview)}</div>` : ''}</div></div>`;
}

function renderList() {
  const list = $('#mail-list');
  const rows = visibleRows();
  S.items = listItems();
  const html = [];  // One string for each child of the list.
  let group = null;
  for (const it of S.items) {
    const r = it.rows[0];
    const g = S.search ? null : (window.UC && UC.group(r)) || groupOf(parseTs(r));
    if (g && g !== group) { group = g; html.push(`<div class="group-head" data-flip="g:${esc(g)}">${g}</div>`); }
    html.push(rowHtml(r, it));
    if (it.key && S.open.has(it.key) && threadSize(it) > 1) {
      html.push(`<div class="thread-kids" role="group" data-flip="k:${esc(it.key)}">` + threadRows(it).map(childHtml).join('') +
        (S.threadLoading.has(it.key) ? `<div class="kids-note">${T('正在查找往来邮件…')}</div>` : '') + '</div>');
    }
  }
  const mine = localRows();
  if (!rows.length && !mine) {
    html.length = 0; html.push(`<div class="list-foot">${S.local === 'scheduled' ? S.pendingError || T('没有等待发出的邮件') : window.UC && UC.empty() ? UC.empty() : S.search ? T('没有找到匹配的邮件') : S.filter === 'unread' ? T('没有未读邮件 🎉') : S.filter === 'flagged' ? T('没有星标邮件') : T('这个文件夹是空的')}</div>`);
  } else if (S.more && !S.search) {
    // A button, not just a note: a page that failed or was skipped can always be asked for again.
    const shown = T`已显示 ${S.rows.length} 封` + (S.total != null ? T` / 共 ${S.total} 封` : '');
    html.push(`<div class="list-foot" id="load-more">${S.loading ? T('正在加载更多…') : `${shown} · <button class="btn ghost sm" id="list-more">${S.moreFailed ? T('加载失败，重试') : T('加载更多')}</button>`}</div>`);
  } else {
    html.push(`<div class="list-foot">${S.search && S.searchMore ? `${T`已显示 ${rows.length} 封 ·`} <button class="btn ghost sm" id="search-more">${T('加载更多结果')}</button>` : S.search ? T`共 ${rows.length} 封` : T('已全部加载')}</div>`);
  }
  const top = list.scrollTop, snap = MOTION.snapshot(list);
  if (mine) { const t = document.createElement('template'); t.innerHTML = mine; html.unshift(...[...t.content.children].map((el) => el.outerHTML)); }
  MOTION.patchRows(list, html);
  list.scrollTop = top;
  MOTION.flip(snap);
  const unread = S.rows.filter((r) => !r.flags.read).length;
  MOTION.text($('#list-sub'), S.search ? '' : (S.total != null ? T`${S.total} 封` : ''));
  if (S.local === 'scheduled') renderPending();
  if (S.filter !== 'all' && S.more && rows.length < 15 && !S.loading && !S.search) loadList(false);
  loadThreadCounts();
  void unread;
}

function loadMoreIfNear() {
  const l = $('#mail-list');
  if (S.more && !S.loading && !S.search && !S.local && !S.moreFailed && l.scrollTop + l.clientHeight > l.scrollHeight - 400) loadList(false);
}
$('#mail-list').addEventListener('scroll', loadMoreIfNear);
$('#mail-list').addEventListener('click', (e) => {
  if (e.target.closest('#search-more')) { moreSearch(); return; }
  if (e.target.closest('#outbox-retry')) { flushOutboxNow(); return; }
  if (e.target.closest('#list-more')) { S.moreFailed = false; loadList(false); return; }
  if (e.target.closest('#list-retry')) { loadList(true); return; }
  const twisty = e.target.closest('[data-twisty]');
  if (twisty) { toggleThread(twisty.dataset.twisty); return; }
  const row = e.target.closest('.row'); if (!row) return;
  if (row.dataset.local) { if (row.dataset.local === 'draft') openLocalDraft(row.dataset.id); else outboxOpen(row.dataset.id); return; }
  if (e.detail > 1) return;  // The second click of a double-click pops the message out instead.
  const child = !!row.dataset.child;
  if (e.ctrlKey || e.metaKey) { toggleItem(row.dataset.id, child); return; }
  if (e.shiftKey && !child) { selectRange(row.dataset.id); return; }
  clearSelection(false);
  S.anchor = row.dataset.id;
  selectMessage(row.dataset.id, { child });
});
function openRow(id) {
  if (!id) return;
  const r = rowOf(id);
  if (r && r.flags && schedPending(r)) { editScheduled(r.id); return; }
  const f = r && folderById(r.fid);
  if (f && f.role === 'drafts' && !f.mailbox && !r.archived) { editServerDraft(r.id); return; }
  if (!S.local) popOut(id);
}
$('#mail-list').addEventListener('dblclick', (e) => {
  if (e.target.closest('[data-twisty]')) return;
  const row = e.target.closest('.row');
  if (!row || row.dataset.local) return;
  openRow(row.dataset.id);
});
$('#mail-list').addEventListener('dragstart', (e) => {
  const row = e.target.closest('.row'); if (!row || S.local || row.dataset.local) return;
  const own = row.dataset.child ? [row.dataset.id] : itemOf(row.dataset.id).ids;
  const ids = S.multi.size > 1 && own.every((id) => S.multi.has(id)) ? [...S.multi] : own;
  e.dataTransfer.setData('text/x-hongyan-mid', row.dataset.id); e.dataTransfer.effectAllowed = 'move';
  if (ids.length > 1) e.dataTransfer.setData('text/x-hongyan-mids', JSON.stringify(ids));
});
$('#mail-list').addEventListener('contextmenu', (e) => {
  const row = e.target.closest('.row'); if (!row) return;
  e.preventDefault();
  if (row.dataset.local === 'out') { outboxMenu(e, row.dataset.id); return; }
  if (row.dataset.local === 'draft') {
    showMenu(e.clientX, e.clientY, [{ label: T('打开草稿'), icon: 'pen', run: () => openLocalDraft(row.dataset.id) },
      { label: T('丢弃草稿'), icon: 'trash', run: () => deleteLocalDraft(row.dataset.id) }]);
    return;
  }
  const r = rowOf(row.dataset.id); if (!r) return;
  if (S.multi.size > 1 && (row.dataset.child ? [r.id] : itemOf(r.id).ids).every((id) => S.multi.has(id))) {
    const items = writable([
      { label: T`标为已读（${S.multi.size} 封）`, icon: 'check', run: () => batchFlags({ read: true }), write: true },
      { label: T('标为未读'), icon: 'mail', run: () => batchFlags({ read: false }), write: true },
      { label: T('添加星标'), icon: 'star', run: () => batchFlags({ flagged: true }), write: true },
      { label: T('取消星标'), icon: 'star', run: () => batchFlags({ flagged: false }), write: true },
      { label: T('移动到…'), icon: 'folder', run: () => pickBatchFolder(), write: true },
      { label: T`作为附件转发（${S.multi.size} 封）`, icon: 'clip', run: () => startCompose('forward_attach', null, {}, [...S.multi]) },
      ...(typeof mailTaskItems === 'function' ? mailTaskItems([...S.multi]) : []),
      '-',
      { label: T('删除'), icon: 'trash', run: () => batchMove(null, { delete: true }), write: true },
    ], selectedRows());
    if (items.length) showMenu(e.clientX, e.clientY, items);
    return;
  }
  showMenu(e.clientX, e.clientY, writable([
    { label: T('回复'), icon: 'reply', run: () => startCompose('reply', r.id) },
    { label: T('全部回复'), icon: 'replyall', run: () => startCompose('reply_all', r.id) },
    { label: T('转发'), icon: 'forward', run: () => startCompose('forward', r.id) },
    { label: T('作为附件转发'), icon: 'clip', run: () => startCompose('forward_attach', r.id) },
    ...(inDraftsFolder() && !r.flags.scheduleDelivery ? [{ label: T('继续编辑草稿'), icon: 'pen', run: () => editServerDraft(r.id) }] : []),
    ...(schedPending(r) ? [
      { label: T('重新编辑定时邮件…'), icon: 'pen', run: () => editScheduled(r.id) },
      { label: T('修改发送时间…'), icon: 'clock', run: () => rescheduleMessage(r) },
      { label: T('取消定时发送'), icon: 'clock', run: () => unscheduleMessage(r) },
    ] : []),
    '-',
    { label: r.flags.read ? T('标为未读') : T('标为已读'), icon: 'mail', run: () => setFlags(r.id, { read: !r.flags.read }), write: true },
    { label: r.flags.flagged ? T('取消星标') : T('添加星标'), icon: 'star', run: () => setFlags(r.id, { flagged: !r.flags.flagged }), write: true },
    { label: T('移动到…'), icon: 'folder', run: () => pickFolder(r.id), write: true },
    ...(typeof mailTaskItems === 'function' ? mailTaskItems([r.id], r) : []),
    ...(typeof ruleFromMail === 'function' && !r.archived && !r.imported && !boxOf(r.fid) ? [{ label: T('用这封邮件创建规则…'), icon: 'rule', run: () => ruleFromMail(r) }] : []),
    ...(window.UC ? UC.menu(r) : []),
    '-',
    { label: T('删除'), icon: 'trash', run: () => deleteMessage(r.id), write: true },
  ], r));
});

$$('#filter-seg button[data-filter]').forEach((b) => (b.onclick = () => {
  $$('#filter-seg button[data-filter]').forEach((x) => x.classList.toggle('on', x === b));
  S.filter = b.dataset.filter; renderList();
}));
$('#btn-refresh').onclick = async () => {
  const b = $('#btn-refresh'); if (b.classList.contains('busy')) return;
  b.classList.add('busy');
  api('syncNow'); loadShared();
  const refreshView = !S.local ? loadList(true)
    : S.local === 'archive' && typeof showArchive === 'function' ? showArchive()
    : S.local === 'scheduled' ? refreshOutbox().then(refreshScheduled)
    : S.local === 'today' && typeof showToday === 'function' ? showToday(TD.sub, true)
    : null;
  await Promise.all([refreshView, api('folders').then((f) => { S.folders = f; renderFolders(); }).catch(() => {})]);
  spinDone(b);
};
// A spinning icon stops at the end of its turn, never mid-way.
function spinDone(b) {
  const i = $('i', b); if (!i || MOTION.reduced()) { b.classList.remove('busy'); return; }
  i.addEventListener('animationiteration', () => b.classList.remove('busy'), { once: true });
  setTimeout(() => b.classList.remove('busy'), 900);
}

// ---------------------------------------------------------------- search
let searchToken = 0;
async function runSearch(q) {
  q = q.trim();
  const filters = SF.active();  // Advanced-search conditions (contacts.js); a search may have only these.
  if (!q && !Object.keys(filters).length) { clearSearch(); return; }
  const token = ++searchToken;
  S.search = q || ' '; S.local = null; S.filter = 'all'; S.multi.clear(); S.searchMore = null; S.open.clear(); renderSelection(); renderFolders();
  $$('#filter-seg button[data-filter]').forEach((x) => x.classList.toggle('on', x.dataset.filter === 'all'));
  MOTION.text($('#list-title'), T('搜索结果'));
  SF.renderChips();
  const local = await api('searchLocal', { query: q, filters }).catch(() => []);
  if (token !== searchToken || !S.search) return;
  S.rows = local;
  renderList();
  MOTION.text($('#list-sub'), T('本机结果 · 正在搜索服务器…'));
  try {
    const [remote, archived] = await Promise.all([api('searchServer', { query: q, filters }),
      api('searchArchive', { query: q, filters }).catch(() => ({ rows: [], total: 0 }))]);
    if (token !== searchToken || !S.search) return;
    S.rows = dedupe(S.rows.concat(remote.rows, archived.rows)).sort((a, b) => (b.ts || 0) - (a.ts || 0));
    S.searchMore = remote.more ? { query: q, filters, offset: 50, token } : null;
    renderList();
    MOTION.text($('#list-sub'), T`服务器 ${remote.total} 封匹配` + (archived.total ? T` · 本地存档 ${archived.total} 封` : '') + (remote.local.length ? T(' · 部分条件仅筛选已取回的邮件') : ''));
    SF.renderChips(remote.local);
  } catch (err) {
    if (token === searchToken) MOTION.text($('#list-sub'), T('服务器搜索不可用，显示本机结果'));
  }
}
async function moreSearch() {
  const m = S.searchMore; if (!m || m.token !== searchToken || m.busy) return;
  m.busy = true;
  try {
    const remote = await api('searchServer', { query: m.query, filters: m.filters, offset: m.offset });
    if (m.token !== searchToken) return;
    S.rows = dedupe(S.rows.concat(remote.rows)).sort((a, b) => (b.ts || 0) - (a.ts || 0));
    S.searchMore = remote.more ? { ...m, offset: m.offset + 50, busy: false } : null;
    renderList();
  } catch (err) { m.busy = false; fail(err); }
}
function clearSearch() { if (S.search) { searchToken++; selectFolder(S.folderId); } else SF.reset(); }
$('#search').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') runSearch(e.target.value);
  if (e.key === 'Escape') { e.stopPropagation(); if (!closeTopLayer()) { e.target.value = ''; clearSearch(); e.target.blur(); } }
  if (e.key === 'ArrowDown' && e.altKey) { e.preventDefault(); SF.open(); }
});
var searchTimer = null;  // var: selectFolder may clear it before this line has run.
$('#search').addEventListener('input', (e) => {
  clearTimeout(searchTimer);
  if (!e.target.value.trim()) { if (Object.keys(SF.active()).length) runSearch(''); else clearSearch(); return; }
  searchTimer = setTimeout(async () => {  // Instant local results while typing.
    const q = e.target.value.trim(); if (!q) return;
    const token = ++searchToken;
    const rows = await api('searchLocal', { query: q, filters: SF.active() }).catch(() => []);
    if (token !== searchToken) return;
    // A search leaves 今天 and the other local views (V1), as Enter does: the list is the results.
    if (S.local) { S.local = null; S.multi.clear(); S.open.clear(); renderSelection(); renderFolders(); }
    S.search = q; S.searchMore = null; S.rows = rows;
    MOTION.text($('#list-title'), T('搜索结果')); renderList(); MOTION.text($('#list-sub'), T('本机结果 · 稍候搜索服务器'));
    searchTimer = setTimeout(() => { if ($('#search').value.trim() === q && token === searchToken && !S.local) runSearch(q); }, 700);
  }, 220);
});

// ---------------------------------------------------------------- reading
let openToken = 0;
let openLoadTimer = null;
function clearReaderExtras() {
  ['#uc-strip', '#mem-strip', '#ds-panel', '#ai-panel', '#iv-card'].forEach((s) => { const el = $(s); if (el) el.remove(); });
}
async function selectMessage(id, opts = {}) {
  S.selected = id;
  const item = itemOf(id);
  // In an expanded conversation the message's own line is selected; otherwise the list row.
  const inThread = opts.child || !!threadOf(id);
  $$('#mail-list .row').forEach((r) => r.classList.toggle('sel', r.dataset.child ? r.dataset.id === id
    : !inThread && !r.classList.contains('open') && item.ids.includes(r.dataset.id)));
  const row = inThread ? $(`#mail-list .row.child[data-id="${CSS.escape(id)}"]`) : $(`#mail-list .row[data-id="${CSS.escape(item.id)}"]`);
  if (row && !opts.noScroll) row.scrollIntoView({ block: 'nearest' });
  if (S.multi.size >= 2) return;  // The selection toolbar stays; J/K only move the cursor.
  const token = ++openToken;
  clearTimeout(openLoadTimer); openLoadTimer = null;
  if (!S.message || S.message.id !== id) clearReaderExtras();
  const summary = rowOf(id);
  $('#reader-empty').classList.add('hidden'); $('#reader-body').classList.remove('hidden');
  if (summary) {
    $('#r-subject').textContent = summary.subject || T('（无主题）');
    $('#r-from-name').textContent = summary.fromName; $('#r-from-mail').textContent = summary.fromEmail ? `<${summary.fromEmail}>` : '';
    avatar($('#r-avatar'), summary.fromName, summary.fromEmail);
    $('#r-date').textContent = longDate(parseTs(summary)); $('#r-to').textContent = '';
    $('#r-attachments').classList.add('hidden'); $('#r-banners').innerHTML = ''; $('#r-sec').innerHTML = '';
    if (!S.message || S.message.id !== id) MOTION.swap($('#reader-body .reader-scroll'), { lift: 3 });
    writeFrame('');  // Blank first: a body from the cache arrives before the eye notices; a slow one says so.
    openLoadTimer = setTimeout(() => { if (token === openToken && (!S.message || S.message.id !== id)) writeFrame(`<div style="color:#98a2b3">${T('正在加载…')}</div>`); }, 300);
  }
  api('allowRemoteImages', { allow: S.allowRemote.has(id) });
  const showRead = (read) => {
    summary.flags.read = read;
    row && row.classList.toggle('unread', row.dataset.child ? !read : itemOf(id).rows.some((r) => !r.flags.read));
    if (row && row.dataset.child) renderList();  // The conversation's own row may change too.
    const f = folderById(summary.fid); if (f) { f.unread = Math.max(0, (f.unread || 0) + (read ? -1 : 1)); renderFolders(); }
  };
  // Shown read at once: the server is told after the body has loaded, which can take a
  // while; if the backend does not mark it after all, the unread mark comes back.
  const box = currentBox();
  const early = !!(summary && !summary.flags.read && S.prefs && S.prefs.markReadOnOpen && (!box || box.rw) && !isReadOnlyRow(summary));
  if (early) showRead(true);
  try {
    const m = await api('openMessage', { mid: id });
    if (token !== openToken) { if (early && m.marking) showRead(false); return; }  // Never seen: it stays unread.
    S.message = m;
    MOTION.still(() => renderMessage(m));  // The mail as a whole fades in; what comes later (a summary, a strip) makes room for itself.
    if (m.autoSaved === 'saved') toast(T('已自动存档到本地文件夹'));  // W10: 文件夹右键「打开时自动存档」.
    else if (m.autoSaved === 'failed') toast(T('自动存档失败：无法写入选定的文件夹'), { error: true });
    if (typeof chatMailChanged === 'function') chatMailChanged();
    if (READER_MID) document.title = (m.subject || T('（无主题）')) + T(' · 鸿雁');
    if (m.marking) {
      if (summary && !early && !summary.flags.read) showRead(true);
      // The body is already on screen; the server is told now, and the unread mark comes back if it refuses.
      api('markOpened', { mid: id }).catch(() => false).then((done) => {
        if (done && READER_MID) notifyMain({ kind: 'flags', id, flags: { read: true } });
        const now = rowOf(id);
        if (!done) {
          m.flags.read = false;
          if (now) now.flags.read = false;
          renderList(); loadShared();
          api('folders').then((f) => { S.folders = f; renderFolders(); }).catch(() => {});
        // A sync in between may have brought the row back with the server's older state (not when the user marked it unread since).
        } else if (now && m.flags.read && !now.flags.read) { now.flags.read = true; renderList(); }
      });
    } else if (early && !(m.flags || {}).read) showRead(false);
  } catch (err) {
    if (early) showRead(false);
    if (token !== openToken) return;
    clearReaderExtras();
    S.message = null;
    writeFrame('');
    const addCert = err && err.code === 'DECRYPT_FAILED' ? `<button class="btn primary" id="r-add-cert">${T('添加证书…')}</button>` : '';
    $('#r-banners').innerHTML = `<div class="banner bad"><span>${esc(err.message)}</span><span class="spacer"></span>${addCert}<button class="btn" id="r-retry">${T('重试')}</button></div>`;
    if (addCert) $('#r-add-cert').onclick = () => unlockCertificate(id);
    $('#r-retry').onclick = () => selectMessage(id, { noScroll: true });
  } finally {
    if (token === openToken) { clearTimeout(openLoadTimer); openLoadTimer = null; }
  }
}

function renderRecipients(m) {
  const box = $('#r-to');
  const total = m.to.length + m.cc.length;
  const parts = [];
  if (m.to.length) parts.push(T('收件人：') + people(m.to));
  if (m.cc.length) parts.push(T('抄送：') + people(m.cc));
  box.innerHTML = `<span class="r-list">${parts.join('<span class="r-sep">·</span>')}</span>` +
    `<a class="r-more hidden" title="${T('显示全部收件人和抄送')}">${T`展开（共 ${total} 人）`}</a>`;
  box.classList.add('clamped');
  $$('.r-list a', box).forEach((a) => (a.onclick = () => personPopover(a, { name: a.dataset.name || '', email: a.dataset.mailto })));
  const more = $('.r-more', box);
  more.onclick = () => {
    let open; MOTION.shift(box.parentElement, () => { open = box.classList.toggle('clamped'); });
    more.textContent = open ? T`展开（共 ${total} 人）` : T('收起');
  };
  // Only offer the toggle when the single line actually overflows.
  requestAnimationFrame(() => { const list = $('.r-list', box); more.classList.toggle('hidden', !list || list.scrollWidth <= list.clientWidth + 1); });
}
function people(list) { return list.map((p) => `<a title="${esc(p.email)}" data-mailto="${esc(p.email)}" data-name="${esc(p.name || '')}">${esc(p.name || p.email)}</a>`).join(T('、')); }
function renderMessage(m) {
  $('#r-subject').textContent = m.subject || T('（无主题）');
  const from = m.from[0] || { name: '', email: '' };
  $('#r-from-name').textContent = from.name || from.email; $('#r-from-mail').textContent = from.email ? `<${from.email}>` : '';
  avatar($('#r-avatar'), from.name, from.email);
  const d = m.date ? mailTime(m.date) : null;
  $('#r-date').textContent = d && !isNaN(d) ? longDate(d) : (m.date || '');
  // Held on the way (the backend only sends sentDate for a gap of 30 minutes or more): show when it left.
  const s = m.sentDate ? mailTime(m.sentDate) : null;
  if (s && !isNaN(s) && d && !isNaN(d)) {
    const mins = Math.round(Math.abs(d - s) / 60000), gap = mins >= 60 ? T`${Math.floor(mins / 60)} 小时${mins % 60 ? T` ${mins % 60} 分` : ''}` : T`${mins} 分钟`;
    const sameDay = s.toDateString() === d.toDateString();
    $('#r-date').append(Object.assign(document.createElement('div'), {
      className: 'r-sent', title: T('对方邮件里写的发出时间；上面是服务器收到的时间'),
      textContent: T`对方 ${sameDay ? s.toTimeString().slice(0, 5) : longDate(s)} 发出 · ${s < d ? T('晚到') : T('时间相差')} ${gap}` }));
  }
  renderRecipients(m);
  renderFlagButton();
  const role = (folderById(m.fid) || {}).role;
  const panel = $('#ds-panel'); if (panel) panel.remove();
  $$('#reader-body .sent-only').forEach((b) => b.classList.toggle('hidden', role !== 'sent'));
  const box = m.mailbox;
  $$('#reader-body .rw-only').forEach((b) => b.classList.toggle('hidden', (!!box && !box.rw) || !!m.imported));
  setRecallAllowed(!box, T('共享邮箱的邮件请在网页版中撤回'));
  $$('#reader-body .sched-only').forEach((b) => b.classList.toggle('hidden', !m.scheduled));
  // Banners
  const banners = [];
  if (box) banners.push(`<div class="banner info"><i data-icon="shared"></i><span>${T`共享邮箱「${esc(box.name || box.email)}」${box.rw ? '' : T(' · 只读')} · 回复${box.send ? T('将以该邮箱身份发出') : T('将以你自己的地址发出')}。`}</span></div>`);
  if (m.scheduled) banners.push(`<div class="banner info"><i data-icon="clock"></i><span>${T`这是一封定时邮件${m.scheduleAt ? `${T('，将于')} <b>${esc(scheduleText(m.scheduleAt))}</b> ${T('由服务器发出')}` : T('，到时间由服务器发出')}。`}</span><span class="spacer"></span><button class="btn primary" data-act="edit_scheduled">${T('重新编辑')}</button><button class="btn ghost" data-act="reschedule">${T('修改时间')}</button><button class="btn ghost" data-act="unschedule">${T('取消定时')}</button></div>`);
  if (m.imported) banners.push(m.archived ? `<div class="banner info"><i data-icon="archive"></i><span>${T('这是官方客户端「本地存档」中的邮件（只读，只在这台电脑上，不在服务器上）。可以回复或转发。')}</span></div>`
    : `<div class="banner info"><i data-icon="open"></i><span>${T('这是从本机 .eml 文件打开的邮件（只读，不在服务器上）。可以回复或转发。')}</span></div>`);
  if (m.serverDraft) banners.push(`<div class="banner info"><i data-icon="draft"></i><span>${T('这是服务器草稿箱中的草稿（网页版、手机或其他客户端保存）。')}</span><span class="spacer"></span><button class="btn primary" id="b-edit-draft">${T('继续编辑')}</button></div>`);
  if (m.encryption === 'locked') banners.push(`<div class="banner"><i data-icon="lock"></i><span>${T('这是一封证书加密邮件，解锁个人证书后即可阅读。')}</span><span class="spacer"></span><button class="btn primary" id="b-unlock">${T('解锁证书')}</button></div>`);
  // Decrypted / valid signature: a quiet icon beside the date (hover for detail); problems stay as banners.
  const sec = [];
  if (m.encryption === 'decrypted') sec.push(`<span class="r-sec-ic" title="${T('此邮件已使用你的证书在本机解密')}"><i data-icon="lock"></i></span>`);
  const sig = signatureBanner(m.signature);
  if (sig && sig.startsWith('<div class="banner ok"')) sec.push(sig.replace(/^<div class="banner ok" title="([^"]*)"><i data-icon="seal"><\/i><span>([^<]*)<\/span><\/div>$/,
    (_, t, x) => `<span class="r-sec-ic ok" title="${x}${t ? '&#10;' + t : ''}"><i data-icon="seal"></i></span>`));
  else if (sig) banners.push(sig);
  $('#r-sec').innerHTML = sec.join(''); renderIcons($('#r-sec'));
  if (m.hasRemoteImages && !S.allowRemote.has(m.id)) banners.push(`<div class="banner"><i data-icon="image"></i><span>${T('为保护隐私，已阻止远程图片。')}</span><span class="spacer"></span><button class="btn ghost" id="b-images">${T('显示图片')}</button></div>`);
  $('#r-banners').innerHTML = banners.join('');
  renderIcons($('#r-banners'));
  const unlock = $('#b-unlock'); if (unlock) unlock.onclick = () => unlockCertificate();
  const editDraft = $('#b-edit-draft'); if (editDraft) editDraft.onclick = () => editServerDraft(m.id);
  const images = $('#b-images'); if (images) images.onclick = async () => { S.allowRemote.add(m.id); await api('allowRemoteImages', { allow: true }); renderMessage(m); };
  // Attachments
  const atts = $('#r-attachments');
  if (m.attachments.length) {
    const n = m.attachments.length, fold = n > 4, total = m.attachments.reduce((s, a) => s + (a.size || 0), 0);
    atts.innerHTML = `<div class="att-head"><i data-icon="clip"></i><span>${T`${n} 个附件 · 共 ${size(total)}`}</span>` +
      (n > 1 ? `<a id="save-all">${T('全部保存')}</a>` : '') + '</div><div class="att-list">' +
      m.attachments.map((a, i) => { const [c, e] = extColor(a.name); return `<div class="att${fold && i >= 3 ? ' extra hidden' : ''}" draggable="true" data-part="${esc(a.part)}" title="${T`${esc(a.name)}（可以拖到写信窗口）`}">
      <span class="ext" style="background:${c}">${esc(e)}</span><span class="name">${esc(a.name)}</span><span class="size">${size(a.size)}</span>
      <button class="icon-btn" data-open="${esc(a.part)}" title="${T('打开')}"><i data-icon="open"></i></button>
      <button class="icon-btn" data-save="${esc(a.part)}" title="${T('另存为')}"><i data-icon="download"></i></button></div>`; }).join('') +
      (fold ? `<button class="att-more" id="att-more">${T`+${n - 3} 个`}</button>` : '') + '</div>';
    renderIcons(atts);
    atts.classList.remove('hidden');
    $$('[data-open]', atts).forEach((b) => (b.onclick = () => api('openAttachment', { mid: m.id, part: b.dataset.open })
      .then(() => toast(T('正在用系统中的程序打开…'))).catch(fail)));
    $$('[data-save]', atts).forEach((b) => (b.onclick = () => api('saveAttachment', { mid: m.id, part: b.dataset.save }).then((ok) => ok && toast(T('附件已保存'))).catch(fail)));
    $$('.att[data-part]', atts).forEach((el) => {
      const open = () => { const b = $('[data-open]', el); if (b) b.click(); };
      const name = $('.name', el); name.classList.add('pv-link'); name.onclick = open;
      el.ondblclick = (e) => { if (!e.target.closest('button, .name')) open(); };
      el.ondragstart = (e) => { e.dataTransfer.effectAllowed = 'copy'; e.dataTransfer.setData(ATT_DRAG, JSON.stringify({ mid: m.id, part: el.dataset.part })); };
    });
    const all = $('#save-all'); if (all) all.onclick = () => api('saveAllAttachments', { mid: m.id }).then((n) => n && toast(T`已保存 ${n} 个附件`)).catch(fail);
    const moreAtts = $('#att-more', atts);
    if (moreAtts) moreAtts.onclick = () => {
      const hidden = $$('.att.extra', atts).some((el) => el.classList.contains('hidden'));
      MOTION.shift($('.att-list', atts), () => $$('.att.extra', atts).forEach((el) => el.classList.toggle('hidden', !hidden)), { enter: 'pop' });
      moreAtts.textContent = hidden ? T('收起') : T`+${$$('.att.extra', atts).length} 个`;
    };
  } else { atts.classList.add('hidden'); atts.innerHTML = ''; }
  renderBody(m);
  $('.reader-scroll').scrollTop = 0;
  if (role === 'sent') loadDeliveryStatus(m, false);
}

// Sent mail: per-recipient delivery state, straight from the server's records.
async function loadDeliveryStatus(m, open) {
  const box = document.createElement('div');
  box.className = 'ds-panel'; box.id = 'ds-panel';
  box.innerHTML = `<div class="ds-head"><i data-icon="route"></i><span class="muted">${T('正在查询投递状态…')}</span></div>`;
  MOTION.shift($('#r-banners').parentElement, () => { const old = $('#ds-panel'); if (old) old.remove(); $('#r-banners').after(box); });
  renderIcons(box);
  let st;
  try { st = await api('deliveryStatus', { mid: m.id }); } catch (err) {
    if (S.message !== m) return;
    box.innerHTML = `<div class="ds-head"><i data-icon="route"></i><span class="muted">${T`投递状态暂不可用：${esc(err.message)}`}</span><span class="spacer"></span><button class="btn ghost" data-ds="retry">${T('重试')}</button></div>`;
    renderIcons(box); $('[data-ds="retry"]', box).onclick = () => loadDeliveryStatus(m, true); return;
  }
  if (S.message !== m) return;
  // The server's own per-recipient flag decides: when no recipient is recallable the
  // button is greyed out with the reason, instead of failing after a confirmation.
  const blocked = st.rows.length > 0 && !st.recallable;
  const reason = st.read === st.rows.length ? RECALL_READ_TEXT : RECALL_BLOCKED_TEXT;
  setRecallAllowed(!blocked, reason);
  const summary = st.rows.length ? T`共 ${st.rows.length} 位收件人：` + Object.entries(st.counts).map(([t, n]) => T`${n} 位${t}`).join(T('，')) : T('暂无投递记录（邮件可能仍在处理中，或记录已过期）');
  box.innerHTML = `<div class="ds-head"><i data-icon="route"></i><span>${esc(summary)}</span><span class="spacer"></span>
    ${st.rows.length ? `<button class="btn ghost" data-ds="toggle">${open ? T('收起') : T('详情')}</button>` : ''}<button class="btn ghost" data-ds="retry" title="${T('刷新')}">${T('刷新')}</button></div>
    ${blocked ? `<div class="ds-note muted small"><i data-icon="undo"></i>${reason}${T('。')}</div>` : ''}
    <table class="ds-table${open ? '' : ' hidden'}">${st.rows.map((r) => `<tr><td class="who"><b>${esc(r.name || r.email)}</b>${r.name ? ` <span class="muted small">${esc(r.email)}</span>` : ''}</td>
      <td><span class="ds-state ${esc(r.kind)}">${esc(r.text)}</span></td><td class="when">${esc(r.time)}</td></tr>`).join('')}</table>`;
  renderIcons(box);
  const t = $('[data-ds="toggle"]', box);
  if (t) t.onclick = () => { const tbl = $('.ds-table', box); MOTION.toggle(tbl, tbl.classList.contains('hidden')); t.textContent = tbl.classList.contains('hidden') ? T('详情') : T('收起'); };
  $('[data-ds="retry"]', box).onclick = () => loadDeliveryStatus(m, !$('.ds-table', box) || !$('.ds-table', box).classList.contains('hidden'));
}

const RECALL_BLOCKED_TEXT = T('服务器标记这封邮件不可撤回：本邮箱未开放撤回功能（服务器策略）');
const RECALL_READ_TEXT = T('收件人均已阅读，服务器不再允许撤回这封邮件');
function setRecallAllowed(allowed, reason = RECALL_BLOCKED_TEXT) {
  $$('#reader-body [data-act="recall"]').forEach((b) => {
    b.disabled = !allowed;
    b.title = allowed ? T('撤回这封已发送邮件') : reason;
  });
}

async function recallMessage(m) {
  const button = $('#reader-body [data-act="recall"]');
  if (button && button.disabled) { toast(button.title, { error: true }); return; }
  if (!(await confirmDialog(T('撤回邮件'), T('确定撤回这封邮件吗？只能撤回发给本公司邮箱、且对方尚未阅读的邮件。撤回结果以服务器返回为准。'), T('撤回')))) return;
  let res;
  try { res = await api('recall', { mid: m.id }); } catch (err) {
    if (err && err.code === 'RECALL_UNSUPPORTED' && S.message === m) setRecallAllowed(false);
    fail(err); return;
  }
  const rows = res.rows.map((r) => `<tr><td class="who"><b>${esc(r.email)}</b></td><td><span class="ds-state ${esc(r.kind)}">${esc(r.text)}</span></td></tr>`).join('');
  const title = res.recalled === res.rows.length && res.rows.length ? T('已撤回') : res.recalled ? T`部分撤回（${res.recalled}/${res.rows.length}）` : T('未能撤回');
  await promptDialog({ title, text: res.recalled ? T('以下是服务器返回的每位收件人的撤回结果：') : T('服务器返回的结果如下，邮件没有被撤回：'),
    body: `<table class="ds-table">${rows || `<tr><td class="muted">${T('服务器没有返回收件人结果')}</td></tr>`}</table>` });
  if (S.message === m) loadDeliveryStatus(m, true);
}

async function unscheduleMessage(target) {
  if (!(await confirmDialog(T('取消定时发送'), T('取消后这封邮件不会发出，会作为普通草稿保留在服务器草稿箱中。'), T('取消定时')))) return;
  try {
    const res = await api('unschedule', { mid: target.id });
    const draftId = (res && res.draftId) || target.id;
    toast(T('已取消定时发送，邮件保留在草稿箱'));
    if (S.message && S.message.id === target.id) {
      S.message.id = draftId; S.selected = draftId;
      S.message.scheduled = false; S.message.scheduleAt = null; S.message.serverDraft = true;
      renderMessage(S.message);
    }
    if (!S.local && !S.search) loadList(true);
    refreshScheduled();
    notifyMain({ kind: 'scheduled' });
  } catch (err) { fail(err); }
}

async function editScheduled(mid) {
  if (!(await confirmDialog(T('重新编辑定时邮件'), T('开始编辑会先取消当前的定时发送，转为草稿在写信窗口打开；修改内容或时间后，请重新点击「定时发送」。'), T('重新编辑')))) return;
  try {
    const draft = await api('editScheduled', { mid });
    if (S.message && S.message.id === mid) {
      S.message.scheduled = false; S.message.scheduleAt = null; S.message.serverDraft = true;
      if (draft.serverDraftId) { S.message.id = draft.serverDraftId; S.selected = draft.serverDraftId; }
      renderMessage(S.message);
    }
    refreshScheduled();
    if (!S.local && !S.search) loadList(true);
    notifyMain({ kind: 'scheduled' });
    await openLetter(draft, { dirty: true });
    toast(T('已取消原定时，请在修改后重新点击「定时发送」'));
  } catch (err) { fail(err); }
}

async function rescheduleMessage(target) {
  const value = await pickScheduleTime(target.scheduleAt, {
    title: T('修改定时发送时间'), okText: T('确定修改'),
    text: T('选择新的发送时间。确认后会取消原定时并按新时间重新排程，邮件内容和收件人保持不变。'),
  });
  if (value === null) return;
  try {
    const res = await api('reschedule', { mid: target.id, schedule_at: value });
    if (res.state === 'Accepted') {
      toast(T`定时发送时间已修改为 ${scheduleText(res.scheduledAt)}`);
      if (S.message && S.message.id === target.id) {
        S.message.scheduleAt = res.scheduledAt;
        if (res.newMid) { S.message.id = res.newMid; S.selected = res.newMid; }
        renderMessage(S.message);
      }
    } else {
      if (S.message && S.message.id === target.id) {
        S.message.scheduled = false; S.message.scheduleAt = null; S.message.serverDraft = true;
        if (res.draftId) { S.message.id = res.draftId; S.selected = res.draftId; }
        renderMessage(S.message);
      }
      sendOutcome(res, { subject: target.subject });
    }
    refreshScheduled();
    if (!S.local && !S.search) loadList(true);
    notifyMain({ kind: 'scheduled' });
  } catch (err) { fail(err); }
}

function linkify(text) {
  return esc(text).replace(/(https?:\/\/[^\s<>"']+)/g, '<a href="$1">$1</a>');
}
// Links in a mail frame open in the default browser (mailto: in compose). The page CSP
// stops the frame itself from navigating, so clicks never reach the shell on their own.
function externalLinks(doc) {
  const open = (e) => {
    const a = e.target.closest && e.target.closest('a[href]'); if (!a) return;
    e.preventDefault();
    if (e.button > 1 || !/^(https?|mailto):/i.test(a.href)) return;
    api('openExternal', { url: a.href }).catch(fail);
  };
  doc.addEventListener('click', open);
  doc.addEventListener('auxclick', open);
}
function renderFlagButton() { $$('.reader-toolbar [data-act="flag"]').forEach((b) => b.classList.toggle('on', !!(S.message && S.message.flags.flagged))); }
function renderBody(m) {
  MOTION.swap($('#r-frame'), { lift: 0, from: 0 });
  const hideMon = window.HY_USAGE && HY_USAGE.isHidden('mail.monitor');
  const report = !m.html && !hideMon && monitorReport(m.subject, m.text);  // 服务器巡检邮件（H1，web/monitor.js）
  if (report && window.HY_USAGE) HY_USAGE.track('mail.monitor', true);
  if (m.html) writeFrame(m.html, { remote: S.allowRemote.has(m.id), paper: true });
  else if (report) writeFrame(report, {});
  else writeFrame(`<div style="white-space:pre-wrap">${linkify(m.text || '')}</div>`, {});
}
function writeFrame(html, opts = {}) {
  const frame = $('#r-frame');
  const dark = document.documentElement.dataset.theme === 'dark';
  const paper = opts.paper && dark;
  const fg = dark && !paper ? '#e6e9ef' : '#1d2433';
  const csp = `default-src 'none'; style-src 'unsafe-inline'; img-src data: ${opts.remote ? 'https: http:' : ''}; font-src data:`;
  frame.srcdoc = `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp}">
    <style>html{color-scheme:${dark && !paper ? 'dark' : 'light'};background:${paper ? '#fff' : 'transparent'};${paper ? 'border-radius:10px;' : ''}overflow-y:hidden}
    body{margin:0;padding:${paper ? '18px 20px' : '0'};color:${fg};font:14.5px/1.7 "Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif;word-wrap:break-word;overflow-wrap:anywhere;overflow-x:auto}
    img{max-width:100%;height:auto} a{color:${dark && !paper ? '#7aa2ff' : '#2563eb'}} pre{white-space:pre-wrap}
    blockquote{margin:0 0 0 4px;padding-left:12px;border-left:3px solid #d0d5dd;color:${dark && !paper ? '#b3bac7' : '#475467'}}
    .hy-wide{overflow-x:auto;max-width:100%} ::selection{background:#bfd3ff}</style></head><body>${html}</body></html>`;
}
// Tables wider than the pane: shrink a little to fit (not below 75%, still readable),
// and give what is still too wide its own horizontal scroller right at the table instead
// of one scrollbar at the very bottom of a long mail. Redone when the pane resizes.
function fitWideTables(doc) {
  if (!doc.defaultView) return;  // 换了邮件：迟到的计时器量的是已经移走的正文。
  const body = doc.body, cs = doc.defaultView.getComputedStyle(body);
  const avail = body.clientWidth - (parseFloat(cs.paddingLeft) || 0) - (parseFloat(cs.paddingRight) || 0);
  doc.querySelectorAll('table').forEach((t) => {
    if (t.parentElement.closest('table')) return;  // Outermost tables only.
    t.style.zoom = '';
    const w = t.getBoundingClientRect().width;
    if (w <= avail + 1) return;
    let box = t.parentElement.classList.contains('hy-wide') ? t.parentElement : null;
    const zoom = Math.max(0.75, avail / w);
    t.style.zoom = String(zoom);
    if (w * zoom > avail + 1 && !box) {
      box = doc.createElement('div'); box.className = 'hy-wide';
      box.dir = doc.defaultView.getComputedStyle(t).direction;  // RTL tables start at their right edge.
      t.before(box); box.append(t);
    }
  });
}
$('#r-frame').addEventListener('load', () => {
  const frame = $('#r-frame');
  const doc = frame.contentDocument; if (!doc) return;
  let last = 0;
  // The frame grows to its content and never scrolls itself: one scroll area (the
  // reading pane) is easier to read long mail in than a scroller inside a scroller.
  // Measure the content itself, not body/document scrollHeight: those are never smaller
  // than the frame (each fit then grew it 8px), and mail CSS can pin <body> to the viewport
  // so body never resizes while its content still grows (fallback fonts for Arabic/CJK
  // load late). So watch body's children too.
  const fit = () => {
    if (!doc.defaultView) return;
    const body = doc.body, range = doc.createRange(); range.selectNodeContents(body);
    const kids = [...body.children].map((k) => k.getBoundingClientRect().bottom);
    const pad = parseFloat(doc.defaultView.getComputedStyle(body).paddingBottom) || 0;
    const bar = body.offsetHeight - body.clientHeight;  // Horizontal scrollbar of wide mail.
    const bottom = Math.max(range.getBoundingClientRect().bottom, ...kids) + doc.defaultView.scrollY + pad + bar;
    const h = Math.ceil(Math.max(120, bottom)) + 8;
    if (Math.abs(h - last) > 2) { last = h; frame.style.height = h + 'px'; }
  };
  fitWideTables(doc);
  fit();
  let wideTimer = 0, wideW = doc.body.clientWidth;
  doc.defaultView.addEventListener('resize', () => {
    if (doc.body.clientWidth === wideW) return;  // Our own height changes also fire resize.
    wideW = doc.body.clientWidth;
    clearTimeout(wideTimer); wideTimer = setTimeout(() => { fitWideTables(doc); fit(); }, 150);
  });
  [250, 1000, 3000].forEach((t) => setTimeout(() => { fitWideTables(doc); fit(); }, t));  // Late fonts widen tables.  // Fonts and data: images settle after load.
  $$('img', doc).forEach((img) => img.addEventListener('load', fit));
  try { doc.fonts.ready.then(fit); doc.fonts.addEventListener('loadingdone', fit); } catch (e) { /* optional */ }
  try {
    const ro = new ResizeObserver(() => requestAnimationFrame(fit));
    [doc.body, ...doc.body.children].forEach((el) => ro.observe(el));
  } catch (e) { /* optional */ }
  doc.addEventListener('keydown', (e) => handleKey(e));
  doc.addEventListener('wheel', zoomWheel, { passive: false });
  externalLinks(doc);
});

$('#reader-body').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-act]'); if (!b || !S.message) return;
  const m = S.message;
  if (READER_MID && (await readerAct(b.dataset.act, m))) return;
  ({
    reply: () => startCompose('reply', m.id), reply_all: () => startCompose('reply_all', m.id), forward: () => startCompose('forward', m.id),
    delete: () => deleteMessage(m.id), move: () => pickFolder(m.id), unread: () => setFlags(m.id, { read: false }),
    flag: () => setFlags(m.id, { flagged: !m.flags.flagged }), find: openFind,
    recall: () => recallMessage(m), status: () => loadDeliveryStatus(m, true),
    edit_scheduled: () => editScheduled(m.id), reschedule: () => rescheduleMessage(m), unschedule: () => unscheduleMessage(m),
    print: () => printMessage(m), more: () => moreMenu(b, m), summarize: () => aiMenu(b.offsetParent ? b : $('#reader-body [data-act="more"]'), m), aireply: () => replyAssist(m),
    ask: () => {
      const here = chatHere();
      if (chatOpen() && (!here || S.chat.attach === here.key)) { hideAsk(); return; }
      if (here) S.chat.attach = here.key;
      showAsk();
    },
  }[b.dataset.act] || (() => {}))();
});

// ---------------------------------------------------------------- print and export
function printMessage(m) {
  if (m.encryption === 'locked') { toast(T('加密邮件需要先解锁证书才能打印'), { error: true, action: { label: T('解锁证书…'), run: () => unlockCertificate(m.id) } }); return; }
  api('printMessage', { mid: m.id, remote: S.allowRemote.has(m.id) }).catch(fail);
}
const PLAIN_COPY_TEXT = T('导出的文件不再加密，任何能打开这个文件的人都能阅读邮件内容。请只保存到受保护的位置。');
async function exportPdf(m) {
  if (m.encryption === 'locked') { toast(T('加密邮件需要先解锁证书才能导出 PDF'), { error: true, action: { label: T('解锁证书…'), run: () => unlockCertificate(m.id) } }); return; }
  if (m.encryption === 'decrypted' && !(await confirmDialog(T('导出未加密的 PDF'), PLAIN_COPY_TEXT, T('仍然导出')))) return;
  api('exportPdf', { mid: m.id, remote: S.allowRemote.has(m.id) }).catch(fail);
}
// Ctrl+C on a mail (or the selected mails) copies them as .eml files, to paste into a folder,
// a chat or another mail. Selected text still copies as text. Encrypted mail goes as its original.
function copyMail(e) {
  const t = e.target, doc = (t && t.ownerDocument) || document;
  const sel = doc.getSelection();
  if (isTyping(t) || (sel && !sel.isCollapsed)) return false;  // A selection (text or a picture) copies as itself.
  const ids = !READER_MID && S.multi.size >= 2 ? [...S.multi]
    : S.message && (READER_MID || !$('#reader-body').classList.contains('hidden')) ? [S.message.id] : [];
  if (!ids.length) return false;
  e.preventDefault();
  const sealed = ids.length === 1 && S.message.encryption !== 'none';
  api('copyMail', { mids: ids }).then((n) => toast((n > 1 ? T`已复制 ${n} 封邮件` : T('已复制邮件')) +
    (sealed ? T('（加密原件，对方需要证书才能打开）') : '') + T('，可以粘贴到文件夹或聊天窗口'))).catch(fail);
  return true;
}
// Right-click on a picture in a mail body (main reader or its own window, attached mail too).
on('imageMenu', ({ x, y }) => showMenu(x, y, [{ label: T('复制图片'), icon: 'copy', run: () => api('copyImage').then(() => toast(T('已复制图片'))).catch(fail) }]));
// 精简工具栏 (A4): the buttons folded away in scope, as they stand for this mail (sent, scheduled,
// read-only), offered as menu items that click them — the same handlers and checks as on the bar
// (总结 opens its menu at ⋯ when its own button is folded).
const ACT_FEATURE = { summarize: 'ai.summary', aireply: 'compose.ai_reply', ask: 'ask.chat', unschedule: 'mail.scheduled' };
const actHidden = (act) => !!(window.HY_USAGE && ACT_FEATURE[act] && HY_USAGE.isHidden(ACT_FEATURE[act]));
const leanBars = () => document.documentElement.classList.contains('tb-lean');
function foldedItems(scope) {
  if (!leanBars()) return [];
  return $$('.lean-hide[data-label]', scope).filter((b) => !b.classList.contains('hidden') && !b.disabled && !actHidden(b.dataset.act) && !(READER_MID && b.classList.contains('main-only')))
    .map((b) => ({ label: b.dataset.label, icon: b.dataset.menuIcon, run: () => setTimeout(() => b.click()) }));  // After this click: 总结 opens a menu.
}
function moreMenu(button, m) {
  const r = button.getBoundingClientRect();
  const folded = foldedItems($('#reader-body .reader-toolbar'));
  showMenu(r.left, r.bottom + 4, [
    ...folded, ...(folded.length ? ['-'] : []),
    { label: T('作为附件转发'), icon: 'clip', run: () => startCompose('forward_attach', m.id) },
    ...(m.imported ? [] : [{ label: T('将收件人存为收件人组…'), icon: 'contacts', run: () => groupFromMessage(m) }]),
    ...(typeof mailTaskItems === 'function' ? mailTaskItems([m.id], m).slice(1) : []),
    ...(typeof ruleFromMail === 'function' && !m.imported && !boxOf(m.fid) ?[{ label: T('用这封邮件创建规则…'), icon: 'rule', run: () => ruleFromMail(m) }] : []),
    '-',
    { label: T('打印…'), icon: 'print', run: () => printMessage(m) },
    { label: T('导出为 PDF…'), icon: 'file', run: () => exportPdf(m) },
  ], button);
}
on('printed', (v) => {
  if (v.ok) toast(v.kind === 'pdf' ? T('PDF 已导出') : T('已发送到打印机'));
  else toast(v.message || T('打印未完成'), { error: true });
});

async function setFlags(id, flags) {
  const r = rowOf(id);
  const before = r ? { ...r.flags } : null;
  if (r) { Object.assign(r.flags, flags); renderList(); }
  if (S.message && S.message.id === id) { Object.assign(S.message.flags, flags); renderFlagButton(); }
  try {
    await api('setFlags', { mid: id, read: flags.read ?? null, flagged: flags.flagged ?? null });
    if ('read' in flags && r && before && before.read !== flags.read) {
      const f = folderById(r.fid); if (f) { f.unread = Math.max(0, (f.unread || 0) + (flags.read ? -1 : 1)); renderFolders(); }
    }
    if (flags.read === false) toast(T('已标为未读'));
  } catch (err) { if (r && before) { r.flags = before; renderList(); } fail(err); }
}

function neighbour(id) {
  const i = S.items.findIndex((it) => it.ids.includes(id)); if (i < 0) return null;
  const rest = S.items[i].ids.filter((x) => x !== id);
  if (rest.length) return { id: rest[0] };
  const next = S.items[i + 1] || S.items[i - 1];
  return next ? { id: next.id } : null;
}
function removeRow(id) {
  const next = S.selected === id ? neighbour(id) : null;
  S.rows = S.rows.filter((r) => r.id !== id);
  for (const [key, rows] of S.thread) S.thread.set(key, rows.filter((r) => r.id !== id));
  renderList();
  if (S.selected === id) {
    if (next) selectMessage(next.id); else { S.selected = null; S.message = null; $('#reader-body').classList.add('hidden'); $('#reader-empty').classList.remove('hidden'); }
  }
}
async function deleteMessage(id) {
  const r = rowOf(id);
  if (isReadOnlyRow(r || (S.message && S.message.id === id ? S.message : null))) return;
  const trash = foldersFor(r ? r.fid : S.folderId).find((f) => f.role === 'trash');
  if (r && trash && r.fid === trash.id) { toast(T('共享邮箱的邮件已在已删除文件夹中，不支持在这里彻底删除。')); return; }
  removeRow(id);
  try {
    await api('delete', { mid: id });
    toast(T('已移到「已删除」'), { action: trash && r ? { label: T('撤销'), run: () => moveMessage(id, r.fid, true) } : null });
    api('folders').then((f) => { S.folders = f; renderFolders(); }).catch(() => {});
    if (r && boxOf(r.fid)) loadShared();
  } catch (err) { fail(err); if (S.search) runSearch(S.search); else if (!S.local) loadList(true); }
}
async function moveMessage(id, folderId, undo) {
  const r = rowOf(id);
  if (r && r.fid === String(folderId)) return;
  if (r && !S.search) removeRow(id);
  try {
    const from = r && r.fid;
    await api('move', { mid: id, folder_id: String(folderId) });
    if (r) r.fid = String(folderId);
    if (undo) { toast(T('已撤销')); if (S.search) runSearch(S.search); else if (!S.local) loadList(true); }
    else {
      if (S.search) renderList();
      toast(T`已移到「${(folderById(folderId) || {}).name || T('文件夹')}」`, { action: from ? { label: T('撤销'), run: () => moveMessage(id, from, true) } : null });
    }
    api('folders').then((f) => { S.folders = f; renderFolders(); }).catch(() => {});
    if (boxOf(folderId)) loadShared();
  } catch (err) { fail(err); if (S.search) runSearch(S.search); else if (!S.local) loadList(true); }
}
async function pickFolder(id) {
  const r = rowOf(id) || {};
  await promptDialog({ title: T('移动到文件夹'),
    body: '<div class="pick-list">' + foldersFor(r.fid || S.folderId).filter((f) => f.id !== r.fid && f.role !== 'virus').map((f) =>
      `<button data-fid="${esc(f.id)}"><i data-icon="${ROLE_ICON[f.role] || 'folder'}"></i>${esc(f.name)}</button>`).join('') + '</div>',
    onOpen: (d, done) => $$('[data-fid]', d).forEach((b) => (b.onclick = () => { done(true); moveMessage(id, b.dataset.fid); })) });
}

// ---------------------------------------------------------------- multi-select and batch actions
function toggleItem(id, single = false) {
  if (!S.multi.size && S.selected && S.selected !== id) (threadOf(S.selected) ? [S.selected] : itemOf(S.selected).ids).forEach((m) => S.multi.add(m));
  const ids = single ? [id] : itemOf(id).ids;
  const on = ids.every((m) => S.multi.has(m));
  ids.forEach((m) => (on ? S.multi.delete(m) : S.multi.add(m)));
  S.anchor = id; renderSelection();
}
function selectRange(id) {
  const a = S.items.findIndex((it) => it.ids.includes(S.anchor || S.selected));
  const b = S.items.findIndex((it) => it.ids.includes(id));
  if (b < 0) return;
  const [lo, hi] = a < 0 ? [b, b] : [Math.min(a, b), Math.max(a, b)];
  S.multi = new Set(S.items.slice(lo, hi + 1).flatMap((it) => it.ids));
  renderSelection();
}
function selectAll() { S.multi = new Set(S.items.flatMap((it) => it.ids)); renderSelection(); }
function clearSelection(reopen = true) {
  if (!S.multi.size) return false;
  const many = S.multi.size >= 2;
  S.multi.clear(); renderSelection();
  if (reopen && many && S.selected && (!S.message || S.message.id !== S.selected)) selectMessage(S.selected, { noScroll: true });
  return true;
}
function selectedRows() { return [...S.multi].map(rowOf).filter(Boolean); }
function renderSelection() {
  $$('#mail-list .row').forEach((el) => el.classList.toggle('msel', S.multi.size > 0 && (el.dataset.child ? [el.dataset.id] : itemOf(el.dataset.id).ids).every((m) => S.multi.has(m))));
  const n = S.multi.size, many = n >= 2;
  if (!many && S.selected && !$('#reader-multi').classList.contains('hidden')) MOTION.swap($('#reader-body'), { lift: 0 });
  $('#reader-multi').classList.toggle('hidden', !many);
  if (typeof chatMailChanged === 'function') chatMailChanged();  // 问邮箱 (ai.js) attaches only a single open mail.
  $('#reader-body').classList.toggle('hidden', many || !S.selected);
  $('#reader-empty').classList.toggle('hidden', many || !!S.selected);
  if (!many) return;
  const rows = selectedRows();
  const senders = [...new Map(rows.map((r) => [r.fromEmail || r.fromName, r])).values()];
  MOTION.text($('#multi-count'), n); MOTION.text($('#multi-count-big'), n);
  const faces = senders.slice(0, 5).map((r) => avatarHtml(r.fromName, r.fromEmail, '')).join('') +
    (senders.length > 5 ? `<span class="avatar more">+${senders.length - 5}</span>` : '');
  MOTION.shift('#multi-stack', () => MOTION.patch($('#multi-stack'), faces), { scope: '#multi-stack', enter: 'pop' });
  const unread = rows.filter((r) => !r.flags.read).length, flagged = rows.filter((r) => r.flags.flagged).length;
  MOTION.text($('#multi-sub'), [T`来自 ${senders.length} 位发件人`, unread ? T`${unread} 封未读` : '', flagged ? T`${flagged} 封星标` : ''].filter(Boolean).join(' · '));
  $('#multi-flag').textContent = rows.length && flagged === rows.length ? T('取消星标') : T('添加星标');
  const ro = S.local === 'archive' || !!(currentBox() && !currentBox().rw) || rows.some(isReadOnlyRow);
  $$('#reader-multi [data-batch]').forEach((b) => {
    if (['read', 'unread', 'flag', 'move', 'delete'].includes(b.dataset.batch)) b.classList.toggle('hidden', ro);
  });
}
$('#reader-multi').addEventListener('click', (e) => {
  const b = e.target.closest('[data-batch]'); if (!b) return;
  const rows = selectedRows();
  const ro = S.local === 'archive' || !!(currentBox() && !currentBox().rw) || rows.some(isReadOnlyRow);
  if (ro && ['read', 'unread', 'flag', 'move', 'delete'].includes(b.dataset.batch)) return;
  ({
    read: () => batchFlags({ read: true }), unread: () => batchFlags({ read: false }),
    flag: () => batchFlags({ flagged: !(rows.length && rows.every((r) => r.flags.flagged)) }),
    move: () => pickBatchFolder(), attach: () => startCompose('forward_attach', null, {}, [...S.multi]), delete: () => batchMove(null, { delete: true }), clear: () => clearSelection(),
  }[b.dataset.batch] || (() => {}))();
});

async function batchFlags(flags) {
  const ids = [...S.multi]; const rows = selectedRows();
  const before = new Map(rows.map((r) => [r.id, { ...r.flags }]));
  const redraw = () => { renderList(); renderSelection(); };
  rows.forEach((r) => Object.assign(r.flags, flags)); redraw();
  if (S.message && S.multi.has(S.message.id)) Object.assign(S.message.flags, flags);
  try {
    const res = await api('setFlags', { mid: ids, read: flags.read ?? null, flagged: flags.flagged ?? null });
    for (const id of res.failed) { const r = rows.find((x) => x.id === id); if (r) r.flags = before.get(id); }
    applyFolders(res);
    redraw();
    const what = 'read' in flags ? (flags.read ? T('标为已读') : T('标为未读')) : (flags.flagged ? T('添加星标') : T('取消星标'));
    if (res.failed.length) toast(T`${res.done.length} 封已${what}，${res.failed.length} 封未完成，请稍后重试`, { error: true });
    else toast(T`已将 ${res.done.length} 封${what}`);
  } catch (err) { rows.forEach((r) => (r.flags = before.get(r.id))); redraw(); fail(err); }
}
function removeRows(ids) {
  const gone = new Set(ids);
  S.rows = S.rows.filter((r) => !gone.has(r.id));
  if (gone.has(S.selected)) { S.selected = null; S.message = null; }
  renderList();
}
async function batchMove(folderId, opts = {}) {
  const ids = opts.ids || [...S.multi];
  const trash = foldersFor(S.folderId).find((f) => f.role === 'trash');
  const target = opts.delete ? (trash ? trash.id : '4') : String(folderId);
  const rows = S.rows.filter((r) => ids.includes(r.id));
  const origin = new Map(rows.map((r) => [r.id, r.fid]));
  const moving = rows.filter((r) => r.fid !== target).map((r) => r.id);
  if (!moving.length) { toast(opts.delete ? T('所选共享邮箱邮件已在已删除文件夹中，不支持在这里彻底删除。') : T('所选邮件已在该文件夹中')); return; }
  S.multi.clear();
  if (S.search) { rows.forEach((r) => moving.includes(r.id) && (r.fid = target)); renderList(); } else removeRows(moving);
  renderSelection();
  try {
    const res = opts.delete ? await api('delete', { mid: moving }) : await api('move', { mid: moving, folder_id: target });
    applyFolders(res);
    const name = (folderById(target) || {}).name || (opts.delete ? T('已删除') : T('文件夹'));
    toast(T`已将 ${res.done.length} 封移到「${name}」` + (res.failed.length ? T`，${res.failed.length} 封未完成` : ''),
      { ms: 8000, error: !!res.failed.length, action: res.done.length ? { label: T('撤销'), run: () => undoMove(res.done, origin) } : null });
    if (res.failed.length && !S.local) loadList(true);
  } catch (err) { fail(err); if (!S.local) loadList(true); }
}
async function undoMove(ids, origin) {
  const groups = new Map();
  for (const id of ids) { const fid = origin.get(id); if (fid) groups.set(fid, [...(groups.get(fid) || []), id]); }
  try {
    for (const [fid, group] of groups) { const res = await api('move', { mid: group, folder_id: fid }); if (res.folders.length) S.folders = res.folders; }
    renderFolders(); toast(T('已撤销'));
  } catch (err) { fail(err); }
  if (S.search) runSearch(S.search); else if (!S.local) loadList(true);
}
async function pickBatchFolder() {
  const n = S.multi.size;
  await promptDialog({ title: T`移动 ${n} 封邮件到文件夹`,
    body: '<div class="pick-list">' + foldersFor(S.folderId).filter((f) => f.role !== 'virus').map((f) =>
      `<button data-fid="${esc(f.id)}"><i data-icon="${ROLE_ICON[f.role] || 'folder'}"></i>${esc(f.name)}</button>`).join('') + '</div>',
    onOpen: (d, done) => $$('[data-fid]', d).forEach((b) => (b.onclick = () => { done(true); batchMove(b.dataset.fid); })) });
}

// ---------------------------------------------------------------- conversation toggle
function renderThreadToggle() {
  const b = $('#btn-threads');
  b.classList.toggle('on', !!S.prefs.threads);
  b.title = S.prefs.threads ? T('会话视图：已开启（点击邮件左侧的三角，在原位展开收到和发出的往来邮件）') : T('会话视图：已关闭');
}
$('#btn-threads').onclick = async () => {
  S.prefs.threads = !S.prefs.threads; S.open.clear();
  renderThreadToggle(); renderList(); renderSelection(); MOTION.swap($('#mail-list'), { from: .25, lift: 0 });
  if (S.selected) selectMessage(S.selected, { noScroll: true });
  try { S.prefs = await api('setPrefs', { values: { threads: S.prefs.threads } }); } catch (err) { fail(err); }
};

// S/MIME signature badge: valid (with any warnings), invalid, or unverifiable.
const SIG_REASONS = { SIGNER_CERT_MISSING: T('邮件中没有附带签名证书'), SIGNATURE_ALGORITHM_UNSUPPORTED: T('签名算法暂不支持'),
  SIGNED_CONTENT_MISSING: T('签名内容缺失'), INVALID_SIGNED_MESSAGE: T('签名结构无法识别') };
function signatureBanner(s) {
  if (!s) return '';
  if (s.status === 'invalid') return `<div class="banner bad"><i data-icon="alert"></i><span>${T('签名无效：邮件内容在签名后被修改过，请谨慎对待。')}</span></div>`;
  if (s.status !== 'valid') return `<div class="banner"><i data-icon="alert"></i><span>${T`邮件带有数字签名，但无法验证（${esc(SIG_REASONS[s.code] || T('原因未知'))}）。`}</span></div>`;
  const warnings = [];
  if (s.emailMatch === false) warnings.push(T('签名证书上的邮箱与发件人不一致'));
  if (s.timeValid === false) warnings.push(T('签名证书不在有效期内'));
  const text = T`签名有效，证书由 ${esc(s.issuer || T('未知机构'))} 签发` + (s.directory ? T('，与公司通讯录中的证书一致') : '');
  const title = esc([s.subject, ...(s.emails || []), s.digest ? T('摘要算法 ') + s.digest.toUpperCase() : ''].filter(Boolean).join('\n'));
  return warnings.length
    ? `<div class="banner" title="${title}"><i data-icon="alert"></i><span>${T`${text}；但${esc(warnings.join(T('，')))}。`}</span></div>`
    : `<div class="banner ok" title="${title}"><i data-icon="seal"></i><span>${text}${T('。')}</span></div>`;
}

async function unlockCertificate(reloadId) {
  const hasCert = !!(S.profile && S.profile.certificate && S.profile.certificate.unlocked);
  let picked;
  try { picked = await api('unlockCertificate'); } catch (err) { fail(err); return; }
  if (!picked || !picked.path) return;
  const res = await promptDialog({
    title: hasCert ? T('添加个人证书') : T('解锁个人证书'),
    text: hasCert ? T`已选择「${picked.name}」。输入密码以添加（会保留已解锁的旧证书用于读取历史邮件）。`
      : T`已选择「${picked.name}」。输入证书密码以解锁。`,
    body: `<input type="password" id="cert-pw" placeholder="${T('证书密码')}"><label class="check" style="display:flex;gap:8px;margin-top:10px"><input type="checkbox" id="cert-remember" checked> ${T('记住证书（Windows 加密保存，下次自动解锁）')}</label>`,
    okText: hasCert ? T('添加') : T('解锁'),
    collect: () => ({ password: $('#cert-pw').value, remember: $('#cert-remember').checked }),
    submit: async (got) => {
      try { return await api('unlockCertificate', { path: picked.path, ...got }); }
      catch (err) { throw { message: (err && err.message) || T('操作未完成，请稍后重试。'), field: '#cert-pw' }; }
    },
  });
  if (!res) return;
  S.profile.certificate = res;
  renderCertStatus();
  toast(hasCert ? T('已添加个人证书') : T('证书已解锁'));
  const targetId = (typeof reloadId === 'string' && reloadId) || (S.message && S.message.id);
  if (targetId) selectMessage(targetId, { noScroll: true });
  return true;
}

// find in body
function openFind() { $('#find-bar').classList.remove('hidden'); $('#find-input').focus(); $('#find-input').select(); }
function closeFind() { $('#find-bar').classList.add('hidden'); api('findText', { text: '' }); }
$('#find-input').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') api('findText', { text: e.target.value, backward: e.shiftKey });
  if (e.key === 'Escape') { e.stopPropagation(); closeFind(); }
});
$('#find-next').onclick = () => api('findText', { text: $('#find-input').value });
$('#find-prev').onclick = () => api('findText', { text: $('#find-input').value, backward: true });
$('#find-close').onclick = closeFind;

// ---------------------------------------------------------------- local drafts
async function refreshDraftCount() {
  if (POPOUT) return;
  const before = JSON.stringify(S.drafts);
  try { S.drafts = await api('listDrafts'); } catch (e) { return; /* local storage optional */ }
  renderFolders();
  if (inDraftsFolder() && !S.loading && JSON.stringify(S.drafts) !== before) renderList();
}
// A letter waiting in 待发送 keeps its local copy: it is shown there, not as a draft too.
function localDrafts() {
  const o = S.outbox || { queued: [], review: [] }, waiting = new Set([...o.queued, ...o.review].map((x) => x.localId));
  return (S.drafts || []).filter((d) => !waiting.has(d.local_id) && !PENDING_DELETE.has(d.local_id));
}
function showDrafts() { const f = S.folders.find((x) => x.role === 'drafts'); if (f) selectFolder(f.id); }
// Letters only this computer has stand first in the list they belong to: local drafts in 草稿箱,
// mail sent while offline or with an unclear outcome in 待发送 (after them, the scheduled mail on the server).
function localRows() {
  const row = (kind, id, icon, color, subject, when, note) => `<div class="row" data-local="${kind}" data-id="${esc(id)}">
      <span class="avatar xs" style="background:${color}">${iconHtml(icon)}</span>
      <div class="main"><div class="line1"><span class="who">${esc(subject || T('（无主题）'))}</span><span class="when">${esc(when)}</span></div>
      <div class="prev">${note}</div></div></div>`;
  const group = (name, rows) => rows.length ? `<div class="group-head" data-flip="g:${name}">${name}</div>` + rows.join('') : '';
  if (inDraftsFolder()) return group(T('只在这台电脑上'), localDrafts().map((d) => row('draft', d.local_id, 'draft', '#64748b', d.subject, d.modified, T('点击继续编辑 · 右键丢弃'))));
  if (S.local !== 'scheduled' || !S.outbox) return '';
  const { queued, review } = S.outbox;
  return group(T('结果待确认'), review.map((r) => row('out', 'r:' + r.id, 'alert', '#b54708', r.subject, r.at, T('可能已经发出。请先到“已发送”核对，本应用不会自动重发'))))
    + group(T('等待联网'), queued.map((q) => row('out', 'q:' + q.localId, 'clock', '#2563eb', q.subject, q.queuedAt, T('联网后自动发送 · 点击编辑，右键更多'))))
    + (queued.length ? `<div class="list-foot"><button class="btn ghost" id="outbox-retry">${T('立即重试发送')}</button></div>` : '');
}
// ---------------------------------------------------------------- scheduled mail (server drafts with a send time)
// The server keeps scheduleDelivery on mail it has sent; only mail still in 草稿箱 waits to go out.
function schedPending(r) {
  return !!r.flags.scheduleDelivery && ((folderById(r.fid) || {}).role || (r.fid === '2' ? 'drafts' : '')) === 'drafts';
}
var schedTimer = null, schedIds = new Set();  // var: showLogin clears it.
function armScheduled(rows) {  // From its send time, ask the server every 15 s until the mail has left 草稿箱 (up to 10 min late).
  clearTimeout(schedTimer);
  const now = Date.now(), live = rows.map((r) => r.scheduleAt).filter((at) => at && at > now - 600000);
  if (!live.length) return;
  const next = Math.min(...live);
  schedTimer = setTimeout(refreshScheduled, Math.min(next > now ? next - now + 5000 : 15000, 2 ** 31 - 1));
}
function scheduledGone(rows) {  // Sent by the server: off the list, the reader's banner and the folder it sat in.
  const ids = new Set(rows.map((r) => r.id)), gone = [...schedIds].filter((id) => !ids.has(id));
  schedIds = ids;
  if (!gone.length) return;
  if (S.message && S.message.scheduled && gone.includes(S.message.id)) { S.message.scheduled = false; renderMessage(S.message); }
  if (!S.local && !S.search && ['drafts', 'sent'].includes((folderById(S.folderId) || {}).role)) loadList(true);
}
async function refreshScheduled() {
  try {
    const res = await api('scheduled');
    armScheduled(res.rows); scheduledGone(res.rows);
    S.scheduled = res.rows.length; S.pendingError = '';
    if (S.local === 'scheduled') { S.rows = res.rows; S.total = res.rows.length; S.more = false; renderList(); }
    renderPending();
  } catch (e) { S.pendingError = esc(e.message); if (S.local === 'scheduled') { S.rows = []; S.total = 0; S.more = false; renderList(); } }
}
// 待发送 stands in the sidebar only while something waits (or it is open).
function renderPending() {
  const o = S.outbox || { queued: [], review: [] }, n = (S.scheduled || 0) + o.queued.length + o.review.length, here = S.local === 'scheduled';
  MOTION.toggle($('#nav-scheduled'), !!n || here); $('#nav-scheduled').classList.toggle('on', here);
  $('#scheduled-count').textContent = n || '';
  if (here) MOTION.text($('#list-sub'), n ? T`${n} 封等待发出` : '');
}
function showPending() {
  S.local = 'scheduled'; S.search = null; S.listToken++; S.multi.clear(); resetFilter(); renderSelection();
  S.rows = []; S.total = null; renderFolders();
  MOTION.text($('#list-title'), T('待发送'));
  $('#mail-list').innerHTML = localRows() + '<div class="skeleton"></div>'.repeat(3);
  refreshOutbox().then(refreshScheduled);
}
$('#nav-scheduled').onclick = showPending;
// ---------------------------------------------------------------- composer
const C = { draft: null, dirty: false, timer: null, fields: {} };
const WIDE = matchMedia('(min-width: 1200px)');  // Room for 问鸿雁 beside the list and the mail; style.css uses the same width.
function openComposer(draft, title = '') {
  draft.fromScheduledEncrypt = !!(draft.fromScheduled && draft.encrypt === false);
  C.draft = draft; C.dirty = false; C.encrypt = draft.encrypt === true ? true : draft.encrypt === false ? false : null;
  C.sign = draft.sign === true ? true : draft.sign === false ? false : null;
  $('#composer').classList.remove('hidden');
  $('#cmp-title').textContent = { new: T('写邮件'), reply: T('回复'), reply_all: T('全部回复'), forward: T('转发'), forward_attach: T('作为附件转发') }[draft.title || draft.mode] || T('写邮件');
  $('#cmp-title').textContent += title;
  $('#cmp-status').textContent = '';
  const ids = draft.fromChoices || S.profile.identities || [S.profile.account];
  $('#cmp-from').innerHTML = ids.map((i) => `<option${i === draft.from ? ' selected' : ''}>${esc(i)}</option>`).join('');
  $('#row-from').classList.toggle('hidden', ids.length < 2);
  for (const field of ['to', 'cc', 'bcc']) setChips(field, draft[field] || []);
  $('#row-cc').classList.toggle('hidden', !(draft.cc || []).length);
  $('#row-bcc').classList.toggle('hidden', !(draft.bcc || []).length);
  $('#cmp-subject').value = draft.subject || ''; letterTitle();
  $('#cmp-editor').innerHTML = draft.html || '<p><br></p>';
  renderAtts();
  renderEncrypt();
  $('#cmp-receipt').checked = !!draft.receipt;
  renderSchedule();
  composerOpened(draft);
  mentionsReset();
  if (typeof renderComposeAi === 'function') { C.ai = null; renderComposeAi(); }
  setTimeout(() => {
    if (!(draft.to || []).length) $('.chips[data-field="to"] input').focus();
    else { const ed = $('#cmp-editor'); ed.focus(); const r = document.createRange(); r.setStart(ed, 0); r.collapse(true); const s = getSelection(); s.removeAllRanges(); s.addRange(r); }
  }, 30);
  startAutosave();
}
function startAutosave() {
  clearInterval(C.timer);
  C.timer = setInterval(() => { if (C.dirty && !C.sending) saveDraft(true, false); }, 20000);  // Autosave stays local.
}

function chipEl(addr) {
  const p = typeof addr === 'string' ? parseAddressList(addr)[0] || { name: '', email: addr } : addr;
  const el = document.createElement('span');
  el.className = 'chip' + (EMAIL_RE.test(p.email) ? '' : ' bad');
  el.dataset.email = p.email; el.dataset.name = p.name || '';
  if (!EMAIL_RE.test(p.email)) el.title = p.email;  // A valid address gets the card on hover (contacts.js).
  el.innerHTML = `<span>${esc(p.name ? `${p.name}` : p.email)}</span><button tabindex="-1" title="${T('移除')}">×</button>`;
  el.querySelector('button').onclick = () => { MOTION.shift(el.parentElement, () => el.remove(), { enter: 'pop' }); C.dirty = true; renderEncrypt(); };
  el.draggable = true;
  el.ondragstart = (e) => { dragChip = el; e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', p.email); el.classList.add('dragging'); };
  el.ondragend = () => { el.classList.remove('dragging'); dragChip = null; C.dirty = true; renderEncrypt(); };
  return el;
}
// Drag a chip to reorder it or move it between 收件人/抄送/密送; it follows the pointer live.
let dragChip = null;
function wireChipDrop(box, input) {
  box.ondragover = (e) => {
    if (!dragChip) return;
    e.preventDefault(); e.dataTransfer.dropEffect = 'move';
    const over = e.target.closest('.chip');
    if (over === dragChip) return;
    const before = over ? (e.clientX < over.getBoundingClientRect().left + over.offsetWidth / 2 ? over : over.nextSibling) : input;
    if (before !== dragChip && before !== dragChip.nextSibling) MOTION.shift(box, () => box.insertBefore(dragChip, before), { enter: null });
  };
  box.ondrop = (e) => { if (dragChip) e.preventDefault(); };
}
function setChips(field, list) {
  const box = $(`.chips[data-field="${field}"]`);
  box.innerHTML = '';
  for (const a of list) box.appendChild(chipEl(a));
  const input = document.createElement('input');
  input.type = 'text'; input.spellcheck = false;
  box.appendChild(input);
  wireChipInput(box, input);
  wireChipDrop(box, input);
  box.onclick = (e) => { if (e.target === box) input.focus(); };
}
function addChip(box, input, addr) {
  MOTION.shift(box, () => { box.insertBefore(chipEl(addr), input); input.value = ''; }, { enter: 'pop' }); C.dirty = true; hideSuggest(); renderEncrypt();
}

// ---- encryption: colleagues encrypted by default, any external recipient turns it off
function allRecipients() { return ['to', 'cc', 'bcc'].flatMap((f) => $$(`.chips[data-field="${f}"] .chip`).map((c) => c.dataset.email)); }
function isInternal(addr) { return (S.profile.internalDomains || []).includes(String(addr).split('@').pop().toLowerCase()); }
function autoEncrypt() { const r = allRecipients(); return r.length > 0 && r.every(isInternal); }
function encryptOn() { return C.encrypt === null || C.encrypt === undefined ? autoEncrypt() : C.encrypt; }
function renderEncrypt() {
  if (C.draft) setTimeout(renderSchedule, 0);
  if (!C.draft) return;
  const on = encryptOn();
  const external = allRecipients().filter((a) => !isInternal(a));
  $('#cmp-encrypt').classList.toggle('on', on);
  MOTION.text($('#cmp-encrypt span'), on ? T('加密发送') : T('不加密'));
  MOTION.text($('#cmp-enc-hint'), C.draft.fromScheduledEncrypt ? T('原定时邮件未加密')
    : C.encrypt === null || C.encrypt === undefined
      ? (on ? T('收件人均为同事，自动加密') : external.length ? T('含外部收件人，默认不加密') : '')
      : (on ? T('已手动开启') : T('已手动关闭')));
  const sign = signOn();
  $('#cmp-sign').classList.toggle('on', sign);
  MOTION.text($('#cmp-sign span'), sign ? T('签名') : T('不签名'));
}
$('#cmp-encrypt').onclick = () => { if (C.draft) C.draft.fromScheduledEncrypt = false; C.encrypt = !encryptOn(); C.dirty = true; renderEncrypt(); };
// ---- signature: follows encryption unless toggled on its own
function signOn() { return C.sign === null || C.sign === undefined ? encryptOn() : C.sign; }
$('#cmp-sign').onclick = () => { if (C.draft) C.draft.fromScheduledEncrypt = false; C.sign = !signOn(); C.dirty = true; renderEncrypt(); };
function commitInput(box, input) {
  const list = parseAddressList(input.value);
  for (const p of list) addChip(box, input, p);
  input.value = '';
}
function chipsValue(field) {
  const box = $(`.chips[data-field="${field}"]`);
  const input = $('input', box);
  if (input.value.trim()) commitInput(box, input);
  return $$('.chip', box).map((c) => (c.dataset.name ? `"${c.dataset.name.replace(/"/g, '')}" <${c.dataset.email}>` : c.dataset.email));
}

let sug = { items: [], index: 0, box: null, input: null, token: 0 };
function wireChipInput(box, input) {
  let timer = null;
  input.addEventListener('input', () => {
    C.dirty = true;
    if (/[,;，；]$/.test(input.value)) { commitInput(box, input); return; }
    clearTimeout(timer);
    const q = input.value.trim();
    if (!q) { hideSuggest(); return; }
    timer = setTimeout(async () => {
      const token = ++sug.token;
      const items = await api('suggest', { query: q }).catch(() => []);
      if (token !== sug.token || input.value.trim() !== q) return;
      showSuggest(box, input, items);
    }, 160);
  });
  input.addEventListener('keydown', (e) => {
    const open = !$('#suggest').classList.contains('hidden') && sug.input === input;
    if (open && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault(); sug.index = (sug.index + (e.key === 'ArrowDown' ? 1 : -1) + sug.items.length) % sug.items.length; drawSuggest(); return;
    }
    if ((e.key === 'Enter' || e.key === 'Tab') && open && sug.items.length) {
      e.preventDefault(); addChip(box, input, sug.items[sug.index]); return;
    }
    if (e.key === 'Enter' && input.value.trim()) { e.preventDefault(); commitInput(box, input); return; }
    if (e.key === 'Backspace' && !input.value) { const chips = $$('.chip', box); if (chips.length) { MOTION.shift(box, () => chips[chips.length - 1].remove(), { enter: 'pop' }); C.dirty = true; renderEncrypt(); } }
    if (e.key === 'Escape' && open) { e.stopPropagation(); hideSuggest(); }
  });
  input.addEventListener('blur', () => setTimeout(() => { if (input.value.trim() && sug.input !== input) commitInput(box, input); }, 150));
  input.addEventListener('paste', (e) => {
    const text = e.clipboardData.getData('text');
    if (/[,;\n]/.test(text)) { e.preventDefault(); for (const p of parseAddressList(text)) addChip(box, input, p); }
  });
}
// opts.pick replaces adding a chip (group editor, @mention); opts.rect places the list.
function showSuggest(box, input, items, opts = {}) {
  sug.items = items; sug.index = 0; sug.box = box; sug.input = input; sug.pick = opts.pick || null;
  if (!items.length) { hideSuggest(); return; }
  const r = opts.rect || input.getBoundingClientRect();
  const el = $('#suggest');
  el.style.left = '0px'; el.style.top = '0px';
  el.classList.remove('hidden');
  drawSuggest();
  const w = el.offsetWidth, h = el.offsetHeight;
  const topEdge = r.top != null ? r.top : r.bottom - 18;
  const below = r.bottom + 4 + h <= innerHeight - 8;
  el.style.left = Math.max(8, Math.min(r.left, innerWidth - w - 8)) + 'px';
  el.style.top = (below ? r.bottom + 4 : Math.max(8, topEdge - h - 4)) + 'px';
}
function drawSuggest() {
  const el = $('#suggest');
  el.innerHTML = sug.items.map((p, i) => `<div class="sug${i === sug.index ? ' on' : ''}" data-i="${i}">${avatarHtml(p.name, p.email, 'sm')}
    <div class="t"><div>${esc(p.name || p.email)}</div><div class="muted small">${esc(p.email)}</div></div>
    <span class="src">${{ directory: T('通讯录'), recipient: T('收件人') }[p.source] || T('最近联系')}</span></div>`).join('');
  $$('.sug', el).forEach((d) => (d.onmousedown = (e) => { e.preventDefault(); pickSuggest(+d.dataset.i); }));
}
function pickSuggest(i) {
  const item = sug.items[i], input = sug.input;
  if (sug.pick) { const pick = sug.pick; hideSuggest(); pick(item); } else { addChip(sug.box, input, item); input.focus(); }
}
function hideSuggest() { $('#suggest').classList.add('hidden'); sug.input = null; sug.pick = null; }

function renderAtts() {
  const atts = C.draft.attachments || [];
  MOTION.shift('#cmp-atts', () => MOTION.patch($('#cmp-atts'), atts.map((a, i) => `<span class="cmp-att" data-key="${esc(a.name)}:${a.size}"><i data-icon="file"></i>${esc(a.name)} <span class="muted">${size(a.size)}</span><button data-i="${i}" title="${T('移除')}">×</button></span>`).join('')), { enter: 'pop' });
  $$('#cmp-atts button').forEach((b) => (b.onclick = () => { atts.splice(+b.dataset.i, 1); C.dirty = true; renderAtts(); }));
  const total = atts.reduce((s, a) => s + (a.size || 0), 0);
  MOTION.text($('#cmp-size'), atts.length ? T`${atts.length} 个附件 · ${size(total)}` : '');
}
// A selection as positions in the tree, so that it can be found again after the same HTML is put back.
function caretPath(root) {
  const s = getSelection(); if (!s.rangeCount || !root.contains(s.anchorNode) || !root.contains(s.focusNode)) return null;
  root.normalize();  // As it will be read back: neighbouring text in one piece.
  const path = (n) => { const out = []; for (; n !== root; n = n.parentNode) out.unshift([...n.parentNode.childNodes].indexOf(n)); return out; };
  const r = s.getRangeAt(0);
  return [[path(r.startContainer), r.startOffset], [path(r.endContainer), r.endOffset]];
}
function setCaret(root, at) {
  const r = document.createRange(), s = getSelection();
  try {
    const [a, b] = at.map(([path, off]) => [path.reduce((n, i) => n.childNodes[i], root), off]);
    r.setStart(...a); r.setEnd(...b);
  } catch (e) { r.selectNodeContents(root); r.collapse(false); }
  s.removeAllRanges(); s.addRange(r);
}
function addAttachments(list) {
  const atts = C.draft.attachments || (C.draft.attachments = []), big = [];
  let added = 0;
  for (const a of list) {
    if (a.size > 10 * 1048576) { big.push(a.name); continue; }
    atts.push(a); added++;
  }
  if (big.length === 1) toast(T`「${big[0]}」超过 10 MB，未添加`, { error: true });
  else if (big.length > 1) toast(T`${big.map((n) => T`「${n}」`).join(T('、'))}超过 10 MB，未添加`, { error: true });
  if (!added) return 0;
  const total = atts.reduce((s, a) => s + (a.size || 0), 0);
  if (total > 20 * 1048576 || atts.length > 20) toast(T('附件总计不能超过 20 MB / 20 个，发送前请删减'), { error: true });
  C.dirty = true; renderAtts();
  return added;
}
$('#cmp-attach').onclick = async () => { try { const files = await api('pickFiles'); if (files.length) addAttachments(files); } catch (err) { fail(err); } };
function readFile(file) {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onload = () => resolve({ name: file.name, type: file.type || 'application/octet-stream', size: file.size, data: String(fr.result).split(',')[1] || '' });
    fr.onerror = reject; fr.readAsDataURL(file);
  });
}
const composer = $('#composer');
composer.addEventListener('dragover', (e) => { if (['Files', ATT_DRAG].some((t) => e.dataTransfer.types.includes(t))) { e.preventDefault(); $('#cmp-drop').classList.remove('hidden'); } });
composer.addEventListener('dragleave', (e) => { if (!composer.contains(e.relatedTarget)) $('#cmp-drop').classList.add('hidden'); });
composer.addEventListener('drop', async (e) => {
  const dragged = e.dataTransfer.getData(ATT_DRAG);
  if (!dragged && !e.dataTransfer.files.length) return;
  e.preventDefault(); $('#cmp-drop').classList.add('hidden');
  if (dragged) { dropAttachment(dragged); return; }
  let files = Array.from(e.dataTransfer.files);
  if (e.target.closest && e.target.closest('#cmp-editor')) {
    // Pictures dropped onto the text go into the body where they were dropped.
    const images = files.filter(isBodyImage);
    files = files.filter((f) => !isBodyImage(f));
    if (images.length) await insertImageFiles(images, document.caretRangeFromPoint(e.clientX, e.clientY));
  }
  if (files.length) addAttachments(await Promise.all(files.map(readFile)));
});
// Excel / Word / WPS put the look of a copied table (borders, fills, bold headers) in a <style>
// block by class name; Chromium drops that block on paste and keeps only the bare classes, so
// the table goes out without borders. Copy each rule onto its elements as inline style first
// (more specific rules win, the element's own style last). null when there is no <style>.
const isInternalCopy = (plain) => Boolean(C.internalCopy && plain && plain.replace(/\r\n?/g, '\n') === C.internalCopy);
$('#cmp-editor').addEventListener('copy', () => { C.internalCopy = getSelection().toString().replace(/\r\n?/g, '\n') || null; });
$('#cmp-editor').addEventListener('cut', () => { C.internalCopy = getSelection().toString().replace(/\r\n?/g, '\n') || null; });
document.addEventListener('copy', (e) => { if (!$('#cmp-editor').contains(e.target)) C.internalCopy = null; });
window.addEventListener('blur', () => { C.internalCopy = null; });
$('#cmp-editor').addEventListener('paste', async (e) => {
  // Excel and Word put an HTML table AND a picture of it on the clipboard: when HTML
  // is there, let the normal paste keep the table. A pure image (a screenshot) goes
  // into the body; other pasted files become attachments.
  const types = Array.from(e.clipboardData.types || []);
  // Copied Markdown (an AI answer, a README) goes in formatted; editors like VS Code add
  // coloured-code HTML that is not the formatting wanted. Ctrl+Shift+V keeps the plain text.
  const plain = e.clipboardData.getData('text/plain'), keepPlain = C.plainPaste;
  C.plainPaste = false;
  if (!keepPlain && (!types.includes('text/html') || types.includes('vscode-editor-data')) && !(e.clipboardData.files || []).length && mdLooksLike(plain)) {
    e.preventDefault();
    const ed = $('#cmp-editor'), raw = plain.replace(/\r\n?/g, '\n');
    const before = ed.innerHTML, at = caretPath(ed);
    const md = tbPaste(mdToHtml(plain));  // Its tables get the same look as any other.
    document.execCommand('insertHTML', false, md ? md.html : mdToHtml(plain));
    C.dirty = true;
    const after = ed.innerHTML;
    toast(T('已按 Markdown 排版'), { ms: 8000, action: { label: T('改用原文'), run: () => {
      if (ed.innerHTML !== after) { toast(T('正文已经改动，无法自动替换')); return; }
      ed.innerHTML = before; ed.focus(); setCaret(ed, at);  // Not the browser's undo: that may take back the subject or the recipients.
      document.execCommand('insertText', false, raw);
      C.dirty = true;
    } } });
    return;
  }
  if (types.includes('text/html')) {
    if (keepPlain) {
      if (plain) { e.preventDefault(); document.execCommand('insertText', false, plain.replace(/\r\n?/g, '\n')); C.dirty = true; }
      return;
    }
    if (isInternalCopy(plain)) return;
    // Tables are laid out on the way in (table/*.js); 撤销整理 brings them back as they came.
    const rawHtml = e.clipboardData.getData('text/html');
    const pasted = tbPaste(e.clipboardData.getData('text/html'));
    if (pasted && pasted.count) {
      e.preventDefault();
      const cleaned = cleanPastedHtml(pasted.html, { keepTables: true });
      document.execCommand('insertHTML', false, cleaned ? cleaned.html : pasted.html);
      C.dirty = true;
      toast(T`已整理 ${pasted.count > 1 ? T`${pasted.count} 张` : ''}表格的排版（内容没有改动）`, { ms: 8000, action: { label: T('撤销整理'), run: () => { tbUndoPaste(pasted.id, pasted.raw); C.dirty = true; } } });
      return;
    }
    const cleaned = cleanPastedHtml(rawHtml, { plain });
    if (!cleaned) return;
    e.preventDefault();
    if (cleaned.mode === 'text') document.execCommand('insertText', false, cleaned.text);
    else document.execCommand('insertHTML', false, cleaned.html);
    C.dirty = true;
    return;
  }
  const files = Array.from(e.clipboardData.files || []);
  if (!files.length) return;
  e.preventDefault();
  const images = files.filter(isBodyImage), others = files.filter((f) => !isBodyImage(f));
  if (images.length) await insertImageFiles(images);
  if (others.length && addAttachments(await Promise.all(others.map(readFile)))) toast(T('粘贴的文件已作为附件添加'));
});
$('#cmp-editor').addEventListener('keydown', (e) => { C.plainPaste = e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'v'; });
$('#cmp-editor').addEventListener('input', () => { C.dirty = true; });
$('#cmp-subject').addEventListener('input', () => { C.dirty = true; letterTitle(); });
$$('.cmp-toggles a').forEach((a) => (a.onclick = () => { MOTION.toggle($('#row-' + a.dataset.show), true); $(`.chips[data-field="${a.dataset.show}"] input`).focus(); }));

// Tab / Shift+Tab in the long writing boxes (AI 写信要点, 自动回复, a task's content / history /
// confirmation) indent and outdent the selected lines, or the caret's line on Shift+Tab; a caret
// alone gets four spaces. Short boxes keep Tab for moving to the next field. Undo works (insertText).
const TAB_AREAS = '#ai-note, #ar-text, textarea[data-f="history"], textarea[data-f="content"], textarea[data-f="text"]';
document.addEventListener('keydown', (e) => {
  const ta = e.target;
  if (e.key !== 'Tab' || e.ctrlKey || e.altKey || e.defaultPrevented || !(ta instanceof HTMLTextAreaElement) || !ta.matches(TAB_AREAS)) return;
  e.preventDefault();
  const v = ta.value, s = ta.selectionStart, end = ta.selectionEnd;
  if (s === end && !e.shiftKey) { document.execCommand('insertText', false, '    '); return; }
  const from = v.lastIndexOf('\n', s - 1) + 1, to = end > s && v[end - 1] === '\n' ? end - 1 : end;
  let stop = v.indexOf('\n', to); if (stop < 0) stop = v.length;
  const done = v.slice(from, stop).split('\n').map((l) => (e.shiftKey ? l.replace(/^( {1,4}|\t)/, '') : '    ' + l)).join('\n');
  if (done === v.slice(from, stop)) return;
  ta.setSelectionRange(from, stop);
  document.execCommand('insertText', false, done);
  if (s === end) { const at = Math.max(from, s + done.length - (stop - from)); ta.setSelectionRange(at, at); }
  else ta.setSelectionRange(from, from + done.length);
});
function execIn(editor, cmd, value) {
  if (cmd === 'removeFormat') { clearFormatting(editor); return; }
  editor.focus(); document.execCommand(cmd, false, value);
}
async function insertLink(editor) {
  const sel = getSelection(); const range = sel.rangeCount ? sel.getRangeAt(0).cloneRange() : null;
  const url = await promptDialog({ title: T('插入链接'),
    body: `<label class="field-label" for="link-url">${T`链接地址${reqMark()}`}</label><input type="text" id="link-url" placeholder="https://">`,
    collect: () => $('#link-url').value.trim(),
    submit: (v) => { if (!v) throw { message: T('请填写链接地址（必填）。'), field: '#link-url' }; return v; } });
  if (!url) return;
  editor.focus(); if (range) { sel.removeAllRanges(); sel.addRange(range); }
  const href = /^(https?:|mailto:)/i.test(url) ? url : 'https://' + url;
  if (range && !range.collapsed) document.execCommand('createLink', false, href);
  else document.execCommand('insertHTML', false, `<a href="${esc(href)}">${esc(url)}</a>`);
}
function wireToolbar(bar, editor) {
  $$('button[data-cmd]', bar).forEach((b) => {
    b.onmousedown = (e) => e.preventDefault();
    b.onclick = () => (b.dataset.cmd === 'link' ? insertLink(editor) : execIn(editor, b.dataset.cmd));
  });
}
wireToolbar($('#cmp-toolbar'), $('#cmp-editor'));
wireToolbar($('#sig-toolbar'), $('#pref-signature'));
$('#fmt-size').onchange = (e) => { if (e.target.value) execIn($('#cmp-editor'), 'fontSize', e.target.value); e.target.value = ''; };
$('#fmt-color').oninput = (e) => execIn($('#cmp-editor'), 'foreColor', e.target.value);
$('#fmt-hilite').oninput = (e) => execIn($('#cmp-editor'), 'hiliteColor', e.target.value);
$('#sig-color').oninput = (e) => execIn($('#pref-signature'), 'foreColor', e.target.value);

// send: the copy that leaves (mentions lose their editing-only attributes).
function collectDraft(send = false) {
  const html = cleanPicked(settledHtml());
  const value = { ...C.draft, from: $('#cmp-from').value || C.draft.from, to: chipsValue('to'), cc: chipsValue('cc'), bcc: chipsValue('bcc'),
    subject: $('#cmp-subject').value, html: send ? outgoingHtml(html) : html };
  value.encrypt = encryptOn();
  value.sign = signOn();
  value.receipt = $('#cmp-receipt').checked;
  value.scheduleAt = C.draft.scheduleAt || null;
  return value;
}

// Scheduled send: the time is picked in local time and travels as epoch milliseconds.
function pad2(n) { return String(n).padStart(2, '0'); }
function localInput(d) { return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}T${pad2(d.getHours())}:${pad2(d.getMinutes())}`; }
function scheduleText(ms) {
  const d = new Date(ms), now = new Date(), tomorrow = new Date(now.getTime() + 86400000);
  const day = sameDay(d, now) ? T('今天') : sameDay(d, tomorrow) ? T('明天') : T`${d.getMonth() + 1}月${d.getDate()}日`;
  return `${d.getFullYear() !== now.getFullYear() ? d.getFullYear() + '/' : ''}${day} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}
function renderSchedule() {
  const at = C.draft && C.draft.scheduleAt;
  const chip = $('#cmp-schedule-chip');
  const show = () => {
    if (at) $('span', chip).textContent = scheduleText(at) + T(' 发送');
    chip.classList.toggle('hidden', !at);
    $('#cmp-schedule').classList.toggle('hidden', !!at);
    $('#cmp-send-more').classList.toggle('hidden', !!at);
  };
  if (chip.classList.contains('hidden') === !!at) { MOTION.shift(chip.parentElement, show, { enter: 'pop' }); if (!at) MOTION.pop($('#cmp-send-more')); } else show();
  const clash = !!at && encryptOn();
  chip.classList.toggle('warn', clash);
  chip.title = clash ? T('服务器不接受加密邮件的定时发送：发送时会请你选择立即加密发送') : T('点击修改定时时间');
  const btn = $('#cmp-send');
  if (!btn.disabled) { btn.innerHTML = at ? `<i data-icon="clock"></i>${T('定时发送')}` : `<i data-icon="send"></i>${T('发送')}`; renderIcons(btn); }
  renderIcons(chip);
}
async function pickScheduleTime(initialMs, opts = {}) {
  const now = new Date();
  const at = (h, m, days = 0) => { const d = new Date(now); d.setDate(d.getDate() + days); d.setHours(h, m, 0, 0); return d; };
  const quick = [[T('1 小时后'), new Date(Math.ceil((now.getTime() + 3600000) / 300000) * 300000)],
    ...(now.getHours() < 17 ? [[T('今天 18:00'), at(18, 0)]] : []), [T('明天 09:00'), at(9, 0, 1)], [T('明天 14:00'), at(14, 0, 1)]];
  const start = initialMs && initialMs > now.getTime() + 120000 ? new Date(initialMs) : quick[0][1];
  const value = await promptDialog({ title: opts.title || T('定时发送'), okText: opts.okText || T('确定'),
    text: opts.text || (T('邮件会先保存在服务器的草稿箱，到时间由服务器发出；在此之前可以随时取消。') +
      (encryptOn() ? T('\n注意：这封邮件会加密，服务器不接受加密邮件定时发送——到发送时会请你选择立即加密发送，或关闭加密再定时。') : '')),
    body: `<div class="sched-form"><div class="sched-quick">${quick.map(([label, d]) => `<button data-at="${d.getTime()}">${label}</button>`).join('')}</div>
      <label class="field-label" for="sched-at">${T`发送时间${reqMark()}`}</label>
      <input type="datetime-local" id="sched-at" value="${localInput(start)}" min="${localInput(now)}"></div>`,
    onOpen: (d) => $$('[data-at]', d).forEach((b) => (b.onclick = () => { const el = $('#sched-at', d); el.value = localInput(new Date(+b.dataset.at)); el.dispatchEvent(new Event('input', { bubbles: true })); })),
    collect: () => { const v = $('#sched-at').value; return v ? new Date(v).getTime() : NaN; },
    submit: (ms) => {
      if (isNaN(ms)) throw { message: T('请选择发送时间（必填）。'), field: '#sched-at' };
      if (!(ms > Date.now() + 120000)) throw { message: T('定时发送时间至少要在 2 分钟之后。'), field: '#sched-at' };
      if (ms > Date.now() + 365 * 86400000) throw { message: T('定时发送时间不能超过一年。'), field: '#sched-at' };
      return ms;
    } });
  if (value === null) return null;
  return value;
}
async function pickSchedule() {
  const value = await pickScheduleTime(C.draft.scheduleAt);
  if (value === null) return;
  C.draft.scheduleAt = value; C.dirty = true; renderSchedule();
}
$('#cmp-schedule').onclick = pickSchedule;
$('#cmp-schedule-chip span').onclick = pickSchedule;
$('#cmp-schedule-chip button').onclick = () => {
  C.draft.scheduleAt = null; C.dirty = true; renderSchedule();
  if (C.draft.fromScheduledEncrypt) { C.draft.fromScheduledEncrypt = false; C.encrypt = null; C.sign = null; renderEncrypt(); }
};
$('#cmp-receipt').onchange = () => { C.dirty = true; };
// server: a draft opened from the server's 草稿箱 is written back there (never when encrypted).
// One save at a time; C.dirty is cleared as the copy is taken, so what is typed meanwhile counts as unsaved.
async function saveDraft(quiet, server) {
  while (C.saving) await C.saving;
  const letter = C.draft; if (!letter) return null;
  let done; C.saving = new Promise((r) => { done = r; });
  const say = (text) => { $('#cmp-status').textContent = text; };
  try {
    const value = collectDraft(); C.dirty = false;
    const res = await api('saveDraft', { value, server: server === undefined ? !!letter.serverDraftId : server });
    letter.revision = res.revision;
    const time = new Date().toTimeString().slice(0, 5);
    if (res.serverDraftId) { letter.serverDraftId = res.serverDraftId; await api('letterIds', { token: LETTER, local: letter.localId, server: res.serverDraftId }).catch(() => {}); }
    say(res.serverError ? T('已保存到本机 ') + time : (res.serverDraftId ? T('已保存到服务器草稿箱 ') : T('已保存 ')) + time);
    if (res.serverError) toast(res.serverError, { error: res.serverErrorCode !== 'DRAFT_ENCRYPTED_LOCAL' });
    else if (!quiet) toast(res.serverDraftId ? T('草稿已保存到服务器草稿箱') : T('草稿已保存到本机'));
    tellMain('letterSaved', { localId: letter.localId, server: !!res.serverDraftId, serverDraftId: res.serverDraftId || '' });
    return res;
  } catch (err) {
    // The sign-in ran out after this computer had kept the copy: count it, or every later save would look out of date.
    if (letter.serverDraftId && ['SESSION_EXPIRED', 'NOT_AUTHENTICATED'].includes(err.code)) letter.revision = (letter.revision || 0) + 1;
    C.dirty = true; say(T('草稿保存失败')); if (!quiet) fail(err); return null;
  } finally { C.saving = null; done(); }
}
bindClearInvalid($('#composer'));
async function sendMail() {
  if (C.sending || !C.draft || C.closing) return;
  C.sending = true;
  try { while (C.saving) await C.saving; await sendLetter(C.draft); } finally { C.sending = false; }
}
async function sendLetter(letter) {
  clearFieldInvalid($('#composer'));
  const value = collectDraft(true);
  if (!value.to.length && !value.cc.length && !value.bcc.length) { markFieldInvalid($('#composer'), '.chips[data-field="to"]'); toast(T('请至少填写一个收件人（必填）'), { error: true }); return; }
  const bad = [...value.to, ...value.cc, ...value.bcc].map((a) => parseAddressList(a)[0]).filter((p) => !EMAIL_RE.test(p.email));
  if (bad.length) { toast(T`收件人地址无效：${bad[0].email}`, { error: true }); return; }
  if (value.scheduleAt && value.scheduleAt < Date.now() + 60000) { toast(T('定时发送时间已过，请重新选择'), { error: true }); setTimeout(pickSchedule, 0); return; }
  if (value.scheduleAt && value.encrypt) {
    // The server accepts scheduling only for ordinary mail; never fall back to plaintext silently.
    const now = await promptDialog({ title: T('加密邮件不能定时发送'), okText: T('立即加密发送'), collect: () => true,
      text: T('服务器只接受普通邮件的定时发送。你可以现在就加密发送，或者取消后关闭加密再定时（关闭加密需要你自己确认）。') });
    if (!now) return;
    letter.scheduleAt = null; value.scheduleAt = null; renderSchedule();
  }
  if (!value.subject.trim() && !(await confirmDialog(T('没有主题'), T('这封邮件没有主题，仍要发送吗？'), T('仍然发送')))) return;
  const text = $('#cmp-editor').innerText;
  if (/附件|attach/i.test(text.split(/原始邮件|Original message/i)[0]) && !(value.attachments || []).length &&
      !(await confirmDialog(T('忘记添加附件？'), T('正文提到了“附件”，但还没有添加附件。仍要发送吗？'), T('仍然发送')))) return;
  if (S.prefs.precheck !== false && !(await precheckBeforeSend(value))) return;
  if (C.closing) return;  // Closed while a question was on screen: it stays a draft.
  let posted; C.posting = new Promise((r) => { posted = r; });
  const btn = $('#cmp-send'), moreBtn = $('#cmp-send-more');
  btn.disabled = moreBtn.disabled = true; btn.innerHTML = value.scheduleAt ? `<i data-icon="clock"></i>${T('提交中…')}` : `<i data-icon="send"></i>${T('发送中…')}`; renderIcons(btn);
  $('#cmp-status').textContent = (value.attachments || []).length ? T('正在上传附件并发送…') : T('正在发送…');
  try {
    const res = await api('send', { value, hold: true });
    letter.revision = res.revision;
    const meta = { encrypt: value.encrypt, sign: value.sign, subject: value.subject };
    if (['Held', 'Accepted', 'Queued'].includes(res.state)) {  // It has left this window; the main one shows the rest (letters.js).
      C.draft = null; C.dirty = false; clearInterval(C.timer);
      await tellMain('letterSent', { res, meta }); api('closeWindow');
      return;
    }
    C.posting = null; posted();
    if (res.state === 'NeedsCertificates') {
      $('#cmp-status').textContent = T('部分收件人没有加密证书');
      const plain = await promptDialog({ title: T('无法加密发送'),
        text: T('以下收件人在公司通讯录中没有加密证书，这封邮件无法加密发给他们：'),
        body: '<ul class="miss-list">' + res.missing.map((a) => `<li>${esc(a)}</li>`).join('') + '</ul>' +
          `<p class="muted small">${T('你可以移除这些收件人后加密发送，或改为不加密发送这一封。')}</p>`,
        okText: T('改为不加密发送'), collect: () => true });
      if (plain) { C.encrypt = false; renderEncrypt(); setTimeout(sendMail, 0); }
      return;
    }
    if (res.state === 'NeedsSigningKey') {
      $('#cmp-status').textContent = T('签名需要解锁个人证书');
      const go = await promptDialog({ title: T('需要个人证书'), text: T('这封邮件要求数字签名，需要先解锁你的个人证书。'),
        okText: T('解锁证书…'), collect: () => true, extra: { label: T('这封不签名，直接发送'), onClick: (done) => done('plain') } });
      if (go === 'plain') { C.sign = false; renderEncrypt(); setTimeout(sendMail, 0); return; }
      if (go && (await unlockCertificate())) setTimeout(sendMail, 0);
      return;
    }
    if (res.state === 'Unknown') {
      $('#cmp-status').textContent = T('发送结果待确认');
      tellMain('letterSent', { res, meta });
    } else {
      $('#cmp-status').textContent = T('发送失败，草稿已保留');
      fail({ message: res.failureMessage || T('发送失败，草稿已保存在本机，可修改后重试。') });
    }
  } catch (err) { $('#cmp-status').textContent = T('发送失败，草稿已保留'); fail(err); }
  finally { C.posting = null; posted(); btn.disabled = moreBtn.disabled = false; renderSchedule(); }
}
$('#cmp-send').onclick = sendMail;
$('#cmp-save').onclick = () => saveDraft(false);
$('#cmp-discard').onclick = () => discardLetter();
$('#btn-compose').onclick = () => startCompose('new');
composer.addEventListener('keydown', (e) => {
  if (e.ctrlKey && e.key === 'Enter') { e.preventDefault(); sendMail(); }
  else if (e.ctrlKey && (e.key === 's' || e.key === 'S')) { e.preventDefault(); saveDraft(false); }
  else if (e.key === 'Escape') { e.preventDefault(); if (!closeTopLayer()) closeLetter(false); }
  e.stopPropagation();
});

// ---------------------------------------------------------------- settings
function openSettings() {
  const p = S.prefs;
  saveSettingsNow();  // Anything still waiting is written (and in S.prefs) before the page is filled from it.
  settingsFilling = true;
  const d = $('#settings'); d.classList.remove('hidden'); renderIcons(d);
  $$('#theme-seg button').forEach((b) => b.classList.toggle('on', b.dataset.theme === p.theme));
  $$('#density-seg button').forEach((b) => b.classList.toggle('on', b.dataset.density === p.density));
  $$('#toolbar-seg button').forEach((b) => b.classList.toggle('on', b.dataset.toolbar === (p.toolbar === 'full' ? 'full' : 'lean')));
  $$('#surface-seg button').forEach((b) => b.classList.toggle('on', b.dataset.surface === (p.surface === 'standard' ? 'standard' : 'glass')));
  $('#pref-accent').value = p.colorAccent || ACCENT_DEFAULT;
  $('#pref-accent').dataset.custom = p.colorAccent ? '1' : '';
  $('#pref-accent-row').classList.toggle('hidden', p.theme !== 'color');
  $('#pref-notify').checked = !!p.notify; $('#pref-markread').checked = !!p.markReadOnOpen;
  $('#pref-autostart').checked = !!p.autostart;
  $('#pref-close').value = p.closeAction || '';
  // The first-close dialog may have remembered a choice since the page last read prefs.
  const opened = settingsSeq;
  settingsQueue.then(() => api('prefs')).then((fresh) => { if (settingsSeq !== opened || settingsDirty.has('closeAction')) return; S.prefs.closeAction = fresh.closeAction; $('#pref-close').value = fresh.closeAction || ''; }).catch(() => {});
  $('#pref-undo').value = String(p.undoSeconds ?? 10); $('#pref-precheck').checked = p.precheck !== false;
  $('#pref-zoom').value = bodyZoom();
  showTablePrefs({ ...TB_PREFS, ...(p.tables || {}) });
  $('#pref-signature').innerHTML = p.signature || '';
  renderSidePicks();
  $('#settings-account').textContent = `${S.profile.name || ''} ${S.profile.account}`;
  renderCertStatus();
  renderAiSettings();  // ai.js: settings open only on a click, after every file has loaded.
  if (window.HY_USAGE && $('#st-usage') && $('#st-usage').open) HY_USAGE.render();
  api('runtimeStatus').then((r) => { $('#runtime-note').classList.toggle('hidden', r.sandboxed); setPath($('#data-dir'), r.dataDir); }).catch(() => {});
  api('certificateStatus').then((c) => { S.profile.certificate = c; renderCertStatus(); }).catch(() => {});
  queueMicrotask(() => { settingsFilling = false; });  // After the signature editor's own mutation records.
}
function renderSidePicks() {
  const hidden = S.prefs.hiddenFolders || [];
  const pick = (id, name, depth, locked) => `<label class="check" style="padding-left:${depth * 18}px"><input type="checkbox" data-side="${esc(id)}"${hidden.includes(id) ? '' : ' checked'}${locked ? ' checked disabled' : ''}> ${esc(name)}</label>`;
  const localItems = LOCAL_NAV.filter(([key]) => key !== 'archive' || (typeof archiveOn === 'function' && archiveOn(S.archive)));
  $('#pref-side').innerHTML = `<div class="side-col"><b>${T('邮件文件夹')}</b>` + S.folders.map((f) => pick(f.id, f.name, f.depth || 0, f.role === 'inbox')).join('')
    + `</div><div class="side-col"><b>${T('本机')}</b>` + localItems.map(([key, name]) => pick('local:' + key, name, 0, false)).join('') + '</div>';
}
function renderCertStatus() {
  const c = (S.profile && S.profile.certificate) || {};
  const certs = Array.isArray(c.certificates) ? c.certificates : [];
  const unavailable = Array.isArray(c.unavailable) ? c.unavailable : [];
  const count = c.count || certs.length || (c.unlocked ? 1 : 0);
  if (count > 1) {
    $('#cert-status').textContent = T`已解锁 ${count} 张个人证书 · 签名默认使用主证书（有效期至 ${c.expires}），解密自动匹配新旧私钥`;
  } else if (c.unlocked) {
    $('#cert-status').textContent = T`个人证书已解锁 · 有效期至 ${c.expires}${c.remembered ? T(' · 已记住') : ''}`;
  } else {
    $('#cert-status').textContent = T('个人证书未解锁（不影响加密发送；阅读加密邮件和签名发送需要解锁）');
  }
  const listEl = $('#cert-list');
  if (listEl) {
    const rows = certs.map((item) => {
      const title = esc((item.emails && item.emails[0]) || item.name || T('个人证书'));
      const badges = [
        item.primary ? `<span class="usage-badge high">${T('主证书')}</span>` : `<span class="usage-badge">${T('历史/备用')}</span>`,
        item.expired ? `<span class="usage-badge cand-tag">${T('已过期')}</span>` : '',
        item.remembered ? `<span class="usage-badge">${T('已记住')}</span>` : '',
      ].filter(Boolean).join(' ');
      const meta = [
        item.notBefore && item.expires ? `${item.notBefore} ~ ${item.expires}` : (item.expires ? T`有效期至 ${item.expires}` : ''),
        item.name || '',
        item.serial ? T`序列号 …${item.serial.slice(-8)}` : '',
      ].filter(Boolean).join(' · ');
      return `<div class="path-item"><div class="path-main"><div class="path-label">${title} ${badges}</div>` +
        `<span class="small muted">${esc(meta)}</span></div>` +
        `<button class="btn ghost sm danger" data-cert-remove data-fp="${esc(item.fingerprint)}" data-path="${esc(item.path || '')}">${T('移除')}</button></div>`;
    });
    for (const item of unavailable) {
      rows.push(`<div class="path-item"><div class="path-main"><div class="path-label">${esc(item.name || item.path || T('未知证书'))} <span class="usage-badge cand-tag">${T('文件不可用')}</span></div>` +
        `<span class="small muted">${esc(item.path || '')}</span></div>` +
        `<button class="btn ghost sm danger" data-cert-remove data-fp="${esc(item.fingerprint || '')}" data-path="${esc(item.path || '')}">${T('移除')}</button></div>`);
    }
    listEl.innerHTML = rows.join('');
    listEl.classList.toggle('hidden', !rows.length);
  }
  const total = certs.length + unavailable.length;
  $('#btn-cert').textContent = c.unlocked ? T('添加证书…') : T('解锁个人证书…');
  $('#btn-cert-forget').textContent = total > 1 ? T('全部忘记') : T('忘记证书');
  $('#btn-cert-forget').classList.toggle('hidden', !c.remembered && !c.unlocked && !unavailable.length);
}
$('#cert-list').onclick = async (e) => {
  const btn = e.target.closest('[data-cert-remove]');
  if (!btn) return;
  if (!(await confirmDialog(T('移除个人证书'), T('移除后将锁定该证书并清除本机记住的密码，之后阅读或签名相关邮件需要重新选择证书并输入密码。'), T('移除'), true))) return;
  try {
    S.profile.certificate = await api('forgetCertificate', {
      fingerprint: btn.dataset.fp || '',
      path: btn.dataset.path || '',
    });
    renderCertStatus();
    toast(T('已移除证书'));
  } catch (err) { fail(err); }
};
$('#btn-cert-forget').onclick = async () => {
  const c = (S.profile && S.profile.certificate) || {};
  const total = (c.certificates ? c.certificates.length : (c.unlocked ? 1 : 0)) + (c.unavailable ? c.unavailable.length : 0);
  const many = total > 1;
  if (!(await confirmDialog(many ? T('忘记全部证书') : T('忘记证书'),
    T('忘记后将锁定已解锁的证书并清除本机记住的密码，之后阅读加密邮件或签名发送需要重新选择证书并输入密码。'),
    many ? T('全部忘记') : T('忘记证书'), true))) return;
  try {
    S.profile.certificate = await api('forgetCertificate');
    renderCertStatus();
    toast(many ? T('已忘记全部证书') : T('已忘记证书'));
  } catch (err) { fail(err); }
};
$('#pref-lang').value = LANG;
$('#pref-lang').onchange = async (e) => {  // 重新载入页面才换文字；开着的写信窗口不受影响，下一封起换。
  try { await api('setLanguage', { language: e.target.value }); location.reload(); } catch (err) { e.target.value = LANG; fail(err); }
};
$$('#theme-seg button').forEach((b) => (b.onclick = () => {
  $$('#theme-seg button').forEach((x) => x.classList.toggle('on', x === b)); 
  MOTION.cross(() => { applyTheme(b.dataset.theme); applyAccent(accentDraft()); $('#pref-accent-row').classList.toggle('hidden', b.dataset.theme !== 'color'); });
}));
$$('#density-seg button').forEach((b) => (b.onclick = () => { $$('#density-seg button').forEach((x) => x.classList.toggle('on', x === b)); MOTION.cross(() => { document.documentElement.dataset.density = b.dataset.density; }); }));
$$('#toolbar-seg button').forEach((b) => (b.onclick = () => { $$('#toolbar-seg button').forEach((x) => x.classList.toggle('on', x === b)); document.documentElement.classList.toggle('tb-lean', b.dataset.toolbar !== 'full'); }));
$$('#surface-seg button').forEach((b) => (b.onclick = () => {
  $$('#surface-seg button').forEach((x) => x.classList.toggle('on', x === b));
  try { localStorage.setItem('hy-surface', b.dataset.surface); } catch (e) { /* optional */ }
  MOTION.cross(() => { document.documentElement.dataset.surface = b.dataset.surface; $$('.seg').forEach((s) => MOTION.syncSeg(s, true)); });
}));
// 多彩主题色: applied at once and saved (saveSettingsSoon).
function showTablePrefs(t) {
  $('#pref-tb-theme').value = t.theme; $('#pref-tb-head').value = t.headAlign; $('#pref-tb-date').value = t.dateAlign; $('#pref-tb-colors').checked = t.keepColors !== false;
}
$('#pref-tb-reset').onclick = () => showTablePrefs(TB_PREFS);
const tablePrefs = () => ({ theme: $('#pref-tb-theme').value, headAlign: $('#pref-tb-head').value, dateAlign: $('#pref-tb-date').value, keepColors: $('#pref-tb-colors').checked });
const accentDraft = () => ($('#pref-accent').dataset.custom ? $('#pref-accent').value : '');
$('#pref-accent').oninput = (e) => { e.target.dataset.custom = '1'; applyAccent(e.target.value); };
$('#pref-accent-reset').onclick = () => { $('#pref-accent').value = ACCENT_DEFAULT; $('#pref-accent').dataset.custom = ''; applyAccent(''); };
$('#btn-account').onclick = () => openSettings();  // Through the wrappers the other files add.
// 设置: every page saves as it changes — no 保存 / 取消. 常规 and 写信 go through saveSettingsSoon (text and the
// signature after a short pause); closing saves anything still pending. The header says 已保存 for a moment.
let settingsTimer = null, settingsQueue = Promise.resolve(), settingsFilling = false;
const settingsDirty = new Set();
const SETTING_READ = {  // pref key -> its value on the page now
  theme: () => $('#theme-seg .on').dataset.theme, density: () => $('#density-seg .on').dataset.density, toolbar: () => $('#toolbar-seg .on').dataset.toolbar,
  surface: () => $('#surface-seg .on').dataset.surface, bodyZoom: () => +$('#pref-zoom').value,
  colorAccent: () => accentDraft(), notify: () => $('#pref-notify').checked, markReadOnOpen: () => $('#pref-markread').checked,
  autostart: () => $('#pref-autostart').checked, undoSeconds: () => +$('#pref-undo').value, precheck: () => $('#pref-precheck').checked,
  signature: () => signatureHtml(), tables: () => tablePrefs(), closeAction: () => $('#pref-close').value,
  // Folders not drawn (not loaded yet) keep their saved choice.
  hiddenFolders: () => { const drawn = $$('#pref-side input[data-side]'), ids = new Set(drawn.map((c) => c.dataset.side));
    return [...(S.prefs.hiddenFolders || []).filter((id) => !ids.has(id)), ...drawn.filter((c) => !c.checked).map((c) => c.dataset.side)]; },
};
const SETTING_OF = { 'theme-seg': 'theme', 'density-seg': 'density', 'toolbar-seg': 'toolbar', 'surface-seg': 'surface', 'pref-zoom': 'bodyZoom', 'pref-accent': 'colorAccent', 'pref-accent-reset': 'colorAccent',
  'pref-notify': 'notify', 'pref-markread': 'markReadOnOpen', 'pref-autostart': 'autostart', 'pref-undo': 'undoSeconds',
  'pref-precheck': 'precheck', 'pref-close': 'closeAction', 'pref-side': 'hiddenFolders', 'pref-tb-reset': 'tables', 'pref-tb-theme': 'tables',
  'pref-tb-head': 'tables', 'pref-tb-date': 'tables', 'pref-tb-colors': 'tables' };
function settingChanged(key, ms = 0) {
  if (settingsFilling || !key) return;
  settingsDirty.add(key);
  clearTimeout(settingsTimer); settingsTimer = setTimeout(saveSettingsNow, ms);
}
const saveSettingsSoon = (ms = 0) => Object.keys(SETTING_READ).forEach((k) => settingChanged(k, ms));  // Tools: write the whole page.
// Writes the changed preferences (and only those). The page's own copy (S.prefs) takes them at once, so
// reopening 设置 while the write is on its way shows them; a reply is kept only if nothing newer was queued.
const VISUAL_PREFS = new Set(['theme', 'density', 'toolbar', 'surface', 'colorAccent']);
let settingsSeq = 0;
function saveSettingsNow() {
  clearTimeout(settingsTimer); settingsTimer = null;
  if (!settingsDirty.size) return settingsQueue;
  const values = Object.fromEntries([...settingsDirty].map((k) => [k, SETTING_READ[k]()]));
  settingsDirty.clear();
  Object.assign(S.prefs, values);
  const seq = ++settingsSeq;
  settingsQueue = settingsQueue.then(async () => {
    try {
      const prefs = await api('setPrefs', { values });
      if (seq === settingsSeq) S.prefs = prefs;
      if ('bodyZoom' in values) document.documentElement.style.setProperty('--body-zoom', bodyZoom() / 100);
      if (Object.keys(values).some((k) => VISUAL_PREFS.has(k))) applyTheme(S.prefs.theme, S.prefs.density);
      if ('hiddenFolders' in values) renderFolders();
      if ('autostart' in values && prefs.autostart !== values.autostart) { $('#pref-autostart').checked = !!prefs.autostart; toast(T('本机不允许修改开机启动项'), { error: true }); }
      else settingsSaved();
    } catch (err) { fail(err); }
  });
  return settingsQueue;
}
function settingsSaved() {
  const s = $('#st-saved'); s.textContent = T('已保存'); s.classList.add('on');
  clearTimeout(s.timer); s.timer = setTimeout(() => s.classList.remove('on'), 1600);
}
const settingOf = (el) => { for (let x = el; x && x !== document; x = x.parentElement) if (SETTING_OF[x.id]) return SETTING_OF[x.id]; return null; };
for (const pane of ['general', 'compose']) {
  const el = $(`#settings [data-pane="${pane}"]`);
  el.addEventListener('change', (e) => { if (!e.target.closest('#pref-signature, #sig-toolbar')) settingChanged(settingOf(e.target)); });
  el.addEventListener('click', (e) => { const b = e.target.closest('.seg button, #pref-tb-reset, #pref-accent-reset'); if (b) settingChanged(settingOf(b)); });
}
$('#pref-accent').addEventListener('input', () => settingChanged('colorAccent', 400));
// The signature changes by typing, pasting, its toolbar and its image tools (sizes, removal): watch the editor itself,
// ignoring hy-picked-only class toggles on images so picking an image to resize does not trigger a save.
const sigPickOnly = (m) => m.type === 'attributes' && m.attributeName === 'class' && m.target.tagName === 'IMG' &&
  (m.oldValue || '').replace(/\bhy-picked\b/g, '').trim() === (m.target.getAttribute('class') || '').replace(/\bhy-picked\b/g, '').trim();
new MutationObserver((list) => { if (list.some((m) => !sigPickOnly(m))) settingChanged('signature', 800); })
  .observe($('#pref-signature'), { childList: true, subtree: true, characterData: true, attributes: true, attributeOldValue: true });
let settingsClosing = false;
async function closeSettings() {
  if (settingsClosing) return;
  settingsClosing = true;
  try {
    if (typeof hideImageTools === 'function') hideImageTools();
    saveSettingsNow();
    // What cannot be saved as it is: stay and put it right, or let it go. Never a page that will not close.
    for (const [save, drop] of [[() => AR.saveIfDirty(), () => AR.render()],
      [saveAiIfDirty, () => { aiDirty = false; clearFormError($('[data-pane="ai"]'), $('#ai-error')); renderAiSettings(); }],
      [saveNoteIfDirty, () => { NT.editing = false; ntEditor(); }]]) {
      if (await save()) continue;
      if (!(await confirmDialog(T('放弃未保存的修改？'), T('这一页的改动还没有保存。可以留在这里改好，也可以放弃这些改动。'), T('放弃'), true))) return;
      drop();
    }
    $('#settings').classList.add('hidden');
  } finally { settingsClosing = false; }
}
$$('#settings [data-close]').forEach((b) => (b.onclick = closeSettings));
$('#btn-cert').onclick = () => unlockCertificate();
async function quitApp() {
  await saveSettingsNow();
  api('quit')  // Letters being written are kept as drafts first (the shell asks their windows).
   .catch(() => {});
}
$('#btn-quit').onclick = quitApp;
$('#btn-logout').onclick = async () => {
  if (!(await confirmDialog(T('退出登录'), T('退出后需要重新输入密码。本机缓存保持加密保存。'), T('退出登录'), true))) return;
  await saveSettingsNow();
  if (!(await closeLetters())) { toast(T('有一封正在写的邮件没能保存，请先处理它的写信窗口'), { error: true }); return; }
  $('#settings').classList.add('hidden');
  await api('logout', { forget: true }).catch(() => {});
  await api('closeReaders').catch(() => {});
  location.reload();
};

// ---------------------------------------------------------------- keyboard
// Close the topmost open floating layer / modal across main, letter and reader windows.
function closeTopLayer() {
  if ($('#person-pop')) { if (typeof closePersonPop === 'function') closePersonPop(); else $('#person-pop').remove(); return true; }
  const tp = $('#tbl-picker');
  if (tp && !tp.classList.contains('hidden')) { if (typeof hideTablePicker === 'function') hideTablePicker(); else tp.classList.add('hidden'); return true; }
  if (!$('#menu').classList.contains('hidden')) { hideMenu(); return true; }
  if (!$('#img-tools').classList.contains('hidden')) { hideImageTools(); return true; }
  if (!$('#suggest').classList.contains('hidden')) { if (typeof hideSuggestIfMention === 'function') hideSuggestIfMention(); hideSuggest(); return true; }
  if (!$('#prompt').classList.contains('hidden')) { const b = $('#prompt [data-close]'); if (b) b.click(); return true; }
  if (!$('#palette').classList.contains('hidden')) { if (window.CP) CP.close(); else $('#palette').classList.add('hidden'); return true; }
  if (!$('#weekly').classList.contains('hidden')) { const b = $('#weekly-close'); if (b) b.click(); return true; }
  if (!$('#settings').classList.contains('hidden')) { const b = $('#settings [data-close]'); if (b) b.click(); return true; }
  if (typeof PV !== 'undefined' && PV.isOpen()) { PV.close(); return true; }
  if (!$('#search-panel').classList.contains('hidden')) { if (typeof SF !== 'undefined') SF.close(); else $('#search-panel').classList.add('hidden'); return true; }
  if (!$('#find-bar').classList.contains('hidden')) { closeFind(); return true; }
  const cai = $('#cmp-ai-panel');
  if (cai && !cai.closest('.hidden')) { const b = $('[data-cai="close"]', cai); if (b) b.click(); return true; }
  const ai = $('#ai-panel');
  if (ai && !ai.closest('.hidden')) { const b = $('[data-ai="close"]', ai); if (b) b.click(); return true; }
  return false;
}
function handleKey(e) {
  const t = e.target;
  if (!$('#palette').classList.contains('hidden')) {
    if (e.key === 'Escape') { e.preventDefault(); closeTopLayer(); }
    else if ((e.key === 'k' || e.key === 'K') && e.ctrlKey) { e.preventDefault(); if (window.CP) CP.close(); }
    return;
  }
  if (!$('#prompt').classList.contains('hidden') || !$('#settings').classList.contains('hidden')) {
    if (e.key === 'Escape') { e.preventDefault(); closeTopLayer(); }
    return;
  }
  if (!$('#weekly').classList.contains('hidden')) {
    if (e.key === 'Escape' && !e.isComposing) { e.preventDefault(); closeTopLayer(); return; }
    Weekly.key(e); return;
  }
  if (e.ctrlKey && (e.key === 'q' || e.key === 'Q')) { e.preventDefault(); quitApp(); return; }
  if (e.ctrlKey && !e.shiftKey && !e.altKey && (e.key === 'c' || e.key === 'C') && (READER_MID || (!$('#app').classList.contains('hidden') && !['tasks', 'contacts'].includes(S.local)))
      && copyMail(e)) return;
  if (e.ctrlKey && !e.altKey && /^[-+=0]$/.test(e.key) && !['tasks', 'contacts'].includes(S.local) && S.message && !$('#reader-body').classList.contains('hidden') && !isTyping(t)) { e.preventDefault(); stepBodyZoom(e.key === '0' ? 0 : e.key === '-' ? -1 : 1); return; }
  if (LETTER) { if (e.key === 'Escape') { e.preventDefault(); if (!closeTopLayer()) closeLetter(false); } return; }
  if (READER_MID) { readerKey(e); return; }
  if (e.ctrlKey && (e.key === 'p' || e.key === 'P')) { e.preventDefault(); if (!['tasks', 'contacts'].includes(S.local) && S.message && S.multi.size < 2 && !$('#reader-body').classList.contains('hidden')) printMessage(S.message); return; }
  if (e.key === 'Escape') { if (!closeTopLayer() && !isTyping(t)) clearSelection(); return; }
  if (e.ctrlKey && (e.key === 'a' || e.key === 'A') && !isTyping(t) && t.ownerDocument === document && !(t.closest && t.closest('.reader-scroll, #composer'))
      && !$('#app').classList.contains('hidden') && !S.local) { e.preventDefault(); selectAll(); return; }
  if (e.ctrlKey && (e.key === 'n' || e.key === 'N')) { e.preventDefault(); startCompose('new'); return; }
  if (e.ctrlKey && (e.key === 'b' || e.key === 'B') && !isTyping(t) && !$('#app').classList.contains('hidden')) { e.preventDefault(); toggleSidebar(); return; }
  if (e.ctrlKey && (e.key === 'j' || e.key === 'J') && !$('#app').classList.contains('hidden') && !(window.HY_USAGE && HY_USAGE.isHidden('ask.chat'))) { e.preventDefault(); toggleChat(); return; }
  if (e.ctrlKey && (e.key === 'k' || e.key === 'K') && !$('#app').classList.contains('hidden') && window.CP) { e.preventDefault(); CP.open(); return; }
  if (e.key === 'F5') { e.preventDefault(); $('#btn-refresh').click(); return; }
  if ((e.ctrlKey && (e.key === 'f' || e.key === 'F')) || (e.key === '/' && !isTyping(t))) {
    e.preventDefault(); const box = $(S.local === 'tasks' ? '#tk-filter' : S.local === 'contacts' ? '#ct-search' : '#search'); box.focus(); box.select(); return;
  }
  if (isTyping(t) || e.ctrlKey || e.altKey || $('#app').classList.contains('hidden') || S.local === 'contacts') return;
  if (S.local === 'tasks') { if (typeof tkKey === 'function') tkKey(e); return; }
  if (S.local === 'today' && typeof tdKey === 'function' && tdKey(e)) return;
  const m = S.message;
  // J/K walk the lines as shown: list rows, and the messages of expanded conversations.
  const lines = $$('#mail-list .row:not([data-local])').filter((el) => !el.classList.contains('open'));
  let i = lines.findIndex((el) => el.dataset.id === S.selected);
  if (i < 0) i = lines.findIndex((el) => !el.dataset.child && itemOf(S.selected).ids.includes(el.dataset.id));
  const go = (el) => el && selectMessage(el.dataset.id, { child: !!el.dataset.child });
  const k = e.key;
  const many = S.multi.size >= 2;
  const manyRo = many && (S.local === 'archive' || !!(currentBox() && !currentBox().rw) || selectedRows().some(isReadOnlyRow));
  const mRo = isReadOnlyRow(m);
  const conv = S.items.find((it) => it.key && it.ids.includes(S.selected));
  if (k === 'j' || k === 'ArrowDown') { e.preventDefault(); go(lines[Math.min(lines.length - 1, i + 1)]); }
  else if (k === 'k' || k === 'ArrowUp') { e.preventDefault(); go(lines[Math.max(0, i - 1)]); }
  else if (k === 'ArrowRight' && conv && !threadOf(S.selected) && threadSize(conv) > 1) { e.preventDefault(); toggleThread(conv.id, true); }
  else if (k === 'ArrowLeft' && threadOf(S.selected)) { e.preventDefault(); const it = threadOf(S.selected); toggleThread(it.id, false); selectMessage(it.id); }
  else if (k === 'c') startCompose('new');
  else if (k === 'Enter' && i >= 0 && !many && (t === document.body || t.closest('#mail-list'))) { e.preventDefault(); openRow(S.selected); }
  else if (k === 'x') { if (S.selected && !S.local) toggleItem(S.selected); }
  else if (many && !manyRo && (k === 'Delete' || k === '#')) batchMove(null, { delete: true });
  else if (many && !manyRo && k === 'u') batchFlags({ read: false });
  else if (many && !manyRo && k === 's') batchFlags({ flagged: !selectedRows().every((r) => r.flags.flagged) });
  else if (many && !manyRo && k === 'v') pickBatchFolder();
  else if (many || !m) return;
  else if (k === 'r') startCompose('reply', m.id);
  else if (k === 'a') startCompose('reply_all', m.id);
  else if (k === 'f') startCompose('forward', m.id);
  else if (!mRo && (k === 'Delete' || k === '#')) deleteMessage(m.id);
  else if (!mRo && k === 'u') setFlags(m.id, { read: false });
  else if (!mRo && k === 's') setFlags(m.id, { flagged: !m.flags.flagged });
  else if (!mRo && k === 'v') pickFolder(m.id);
}
// A pop-out window: the open message only. Escape or Ctrl+W closes the window.
function readerKey(e) {
  const t = e.target, k = e.key, lo = k.toLowerCase(), m = S.message;
  if (e.ctrlKey && !e.altKey && !e.shiftKey) {
    if (lo === 'p') { e.preventDefault(); if (m) printMessage(m); return; }
    if (lo === 'w') { e.preventDefault(); api('closeWindow'); return; }
    if (lo === 'f') { e.preventDefault(); openFind(); return; }
    if (lo === 'n') { e.preventDefault(); startCompose('new'); return; }
  }
  if (k === 'Escape') {
    e.preventDefault();
    if (!closeTopLayer()) api('closeWindow');
    return;
  }
  if (isTyping(t) || e.ctrlKey || e.altKey || !m) return;
  const act = { r: 'reply', a: 'reply_all', f: 'forward', Delete: 'delete', '#': 'delete', u: 'unread', s: 'flag', v: 'move' }[k];
  if (!act) return;
  e.preventDefault();
  if (['reply', 'reply_all', 'forward'].includes(act)) startCompose(act, m.id); else readerAct(act, m);
}
function isTyping(t) { return t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable); }
document.addEventListener('keydown', handleKey);
document.addEventListener('click', (e) => { if (!e.target.closest('#menu') && $('#menu').opener !== e) hideMenu(); if (!e.target.closest('#suggest') && !e.target.closest('.chips')) hideSuggest(); });
document.addEventListener('contextmenu', (e) => { if (!isTyping(e.target) && !e.target.closest('.reader-scroll')) e.preventDefault(); });

// ---------------------------------------------------------------- push events from Python
function rowsSame(a, b) {
  if (a.length !== b.length) return false;
  // Every field: rowHtml shows many (sender, folder, flags, schedule), so a partial list misses changes.
  return a.every((x, i) => x === b[i] || JSON.stringify(x) === JSON.stringify(b[i]));
}
on('synced', (v) => {
  const sharedChanged = v.shared && JSON.stringify(v.shared) !== JSON.stringify(S.shared);
  const foldersChanged = JSON.stringify(v.folders) !== JSON.stringify(S.folders);
  if (sharedChanged) S.shared = v.shared;
  if (foldersChanged) S.folders = v.folders;
  if (sharedChanged || foldersChanged) renderFolders();
  if (!S.local && !S.search && S.folderId === v.inbox && !S.loading) {
    const prevRows = S.rows, prevTotal = S.total;
    const known = new Set(S.rows.map((r) => r.id));
    const fresh = v.rows.filter((r) => !known.has(r.id));
    // Merge without losing pages the user already scrolled to.
    const byId = new Map(v.rows.map((r) => [r.id, r]));
    let next = S.rows.map((r) => byId.get(r.id) || r);
    if (fresh.length) next = dedupe(fresh.concat(next)).sort((a, b) => (b.ts || 0) - (a.ts || 0));
    const nextTotal = v.total != null ? v.total : prevTotal;
    const changed = nextTotal !== prevTotal || !rowsSame(prevRows, next);
    S.rows = next;
    S.total = nextTotal;
    if (changed) renderList();
  }
  hideOffline();
});
on('syncError', (err) => {
  if (err && err.code === 'NETWORK_ERROR') showOffline(T('网络不可用，稍后自动重试。正在显示本机缓存。'));
  else if (err && err.code !== 'TLS_ERROR') hideOffline();  // The server answered, so the network is back.
});
on('authRequired', (v) => {
  if (READER_MID) { api('notifyMain', { name: 'authRequired', value: v }).catch(() => {}); api('closeWindow'); return; }
  api('closeReaders').catch(() => {});
  showLogin((v && v.message) || T('会话已失效，请重新登录。'));
});
// The first ✕: keep running in the background, or quit (设置 › 点击关闭按钮时 remembers it).
on('askClose', async ({ tray }) => {
  // A dialog is open (this one, on a second ✕, or one being filled in): go to the background, nothing in it is lost.
  if (!$('#prompt').classList.contains('hidden')) { api('closeWindow').catch(() => {}); return; }
  const where = tray ? T('点右下角托盘里的鸿雁图标可重新打开，新邮件会弹出提醒。')
    : T('这台电脑没有显示鸿雁的托盘图标，窗口会最小化到任务栏，点任务栏上的鸿雁即可重新打开。');
  let remember = false;
  const action = await promptDialog({
    title: T('关闭鸿雁'), text: T('关闭窗口后，鸿雁要继续在后台收信吗？'), okText: T('最小化，继续收信'),
    body: `<p class="muted">${esc(where)}</p><label class="check"><input type="checkbox" id="close-remember"> ${T('记住我的选择，不再询问')}</label>`,
    extra: { id: 'close-quit', label: T('退出鸿雁'), onClick: (done) => { remember = $('#close-remember').checked; done('quit'); } },
    collect: () => { remember = $('#close-remember').checked; return 'tray'; },
  });
  if (!action) return;
  if (remember) await api('setPrefs', { values: { closeAction: action } }).then((p) => { S.prefs = p; }).catch(() => {});
  if (action === 'quit') quitApp(); else api('closeWindow').catch(() => {});
});
on('compose', () => startCompose('new'));
on('mailto', (addr) => startCompose('new', null, { to: [decodeURIComponent(addr || '')] }));
on('showPending', () => showPending());
on('showDrafts', () => { const f = S.folders.find((x) => x.role === 'drafts'); if (f) selectFolder(f.id); });
on('openMessage', async (id) => {
  if (!id) return;
  const inbox = S.folders.find((f) => f.role === 'inbox');
  if (inbox && (S.folderId !== inbox.id || S.search || S.local)) { selectFolder(inbox.id); await sleep(400); }
  selectMessage(id);
});

// ---------------------------------------------------------------- boot
(function boot() {
  try { applyTheme(localStorage.getItem('hy-theme') || 'system', localStorage.getItem('hy-density') || 'comfortable', localStorage.getItem('hy-surface') || 'glass'); } catch (e) { applyTheme('system'); }
  renderIcons();
  MOTION.initSegments();
  MOTION.observeReaderToolbar();
  MOTION.bindGlassLight($('#menu'));
  MOTION.bindGlassLight($('#reader-body .reader-toolbar'));
  MOTION.bindGlassLight($('#reader-multi .reader-toolbar'));
  // Connect only after every script ran: the channel can answer while later scripts (contacts.js → SF …) still load.
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', connect); else connect();
})();
function connect() {
  new QWebChannel(qt.webChannelTransport, async (channel) => {
    bridge = channel.objects.bridge;
    bridge.reply.connect((id, ok, payload) => {
      const p = pending.get(id); if (!p) return;
      pending.delete(id);
      const value = payload ? JSON.parse(payload) : null;
      ok ? p.resolve(value) : p.reject(value || { message: T('操作未完成') });
    });
    tintTitleBar();
    bridge.event.connect((name, payload) => { const fn = handlers[name]; if (fn) fn(payload ? JSON.parse(payload) : null); });
    if (LETTER) { await enterLetter(); return; }
    if (READER_MID) { await enterReader(READER_MID); return; }
    const live = await api('profile').catch(() => null);  // 换语言后重新载入：会话还在，不必再登录。
    if (live && live.account) { await enterApp(live); return; }
    const saved = await api('savedLogin').catch(() => ({}));
    if (saved.remember) {
      try { await enterApp(await signIn('autoLogin')); return; }
      catch (err) { showLogin(err.message); return; }
    }
    showLogin();
  });
}
