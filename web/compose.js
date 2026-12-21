'use strict';
/* 鸿雁 · v0.5 compose and send: undo send, offline outbox, server drafts, body images,
   tables, forward as attachment. Uses app.js globals ($, api, C, S...). */

// ---------------------------------------------------------------- 撤销发送
// The backend holds the draft for the delay and the main window's timer releases it;
// this page only shows the countdown and asks for the undo.
const HOLDS = new Map();  // localId -> { el, until, timer, meta }
function showHold(res, meta = {}) {
  dropHold(res.localId);
  const el = document.createElement('div');
  el.className = 'toast hold';
  el.innerHTML = `<span class="hold-text"></span><button>${T('撤销')}</button>`;
  const until = Date.now() + (res.delayMs || 0);
  const subject = meta.subject || T('（无主题）');
  const tick = () => {
    const left = Math.ceil((until - Date.now()) / 1000);
    $('.hold-text', el).textContent = left > 0 ? T`正在发送「${subject}」… ${left} 秒后发出` : T`正在发送「${subject}」…`;
    $('button', el).classList.toggle('hidden', left <= 0);
  };
  tick();
  const timer = setInterval(tick, 250);
  $('button', el).onclick = () => undoSend(res.localId);
  $('#toasts').appendChild(el);
  // If no result ever arrives (the main window went away), the bar does not stay forever.
  HOLDS.set(res.localId, { el, until, timer, meta, stale: setTimeout(() => dropHold(res.localId), (res.delayMs || 0) + 120000) });
}
function dropHold(localId) {
  const h = HOLDS.get(localId); if (!h) return null;
  clearInterval(h.timer); clearTimeout(h.stale); MOTION.leave(h.el); HOLDS.delete(localId);
  return h;
}
async function undoSend(localId) {
  try {
    const draft = await api('cancelSend', { local_id: localId });
    dropHold(localId);
    if (C.draft && !$('#composer').classList.contains('hidden') && C.dirty) await saveDraft(true);
    openComposer(draft);
    toast(T('已撤销发送，邮件已回到写信窗口'));
  } catch (err) { fail(err); }
}
// The outcome of a send, immediate or after the undo delay.
function sendOutcome(res, meta = {}) {
  const subject = res.subject || meta.subject || '';
  if (res.state === 'Accepted') {
    const sentText = meta.encrypt ? (meta.sign ? T('已签名并加密发送') : T('加密邮件已发送')) : meta.sign ? T('已签名发送') : T('邮件已发送');
    toast(res.scheduledAt ? T`${meta.sign ? T('已签名的') : ''}邮件已定时，将于 ${scheduleText(res.scheduledAt)} 发送` : sentText);
    if (res.scheduledAt) refreshScheduled();
    refreshDraftCount();
    const f = folderById(S.folderId);
    if (!S.local && !S.search && f && (f.role === 'sent' || ((res.serverDraft || res.scheduledAt) && f.role === 'drafts'))) loadList(true);
  } else if (res.state === 'Queued') {
    toast(T('网络不可用：邮件已放入发件箱，恢复连接后自动发送。'), { ms: 7000, action: { label: T('查看发件箱'), run: () => $('#nav-outbox').click() } });
  } else if (res.state === 'Unknown') {
    toast(T('发送结果不确定：请先在“已发送”中核对，本应用不会自动重发。草稿已保留。'), { error: true, ms: 9000,
      action: { label: T('查看发件箱'), run: () => $('#nav-outbox').click() } });
  } else if (res.state === 'Cancelled') {
    return;
  } else {
    const open = res.localId ? { label: T('打开草稿'), run: () => openLocalDraft(res.localId) } : null;
    toast(res.failureMessage || res.message || T`「${subject || T('（无主题）')}」发送失败，草稿已保存在本机，可修改后重试。`, { error: true, ms: 9000, action: open });
    refreshDraftCount();
  }
  refreshOutbox();
}
on('sendResult', (v) => {
  const h = dropHold(v.localId);
  // A pop-out that sent this may be gone: the main window then reports it.
  if (h || !READER_MID) sendOutcome(v, h ? h.meta : {});
  if (!READER_MID) showAfter(v.after);
});
// 发后跟进 (F1): what the backend did or offers once the server took a reply / forward
// (已回复 / 已转发, closing linked tasks, the assistant's progress line). Shown in the main
// window, where 任务 and the assistant are; a pop-out passes it on.
function showAfter(after) {
  if (!after) return;
  if (READER_MID) { api('notifyMain', { name: 'afterSend', value: after }).catch(() => {}); return; }
  if (after.answered) ucShowAnswered(after.answered);
  tkShowClose(after.tasks || [], after.how);
  if (after.plan) assistShowProgress(after.plan);
}
on('afterSend', showAfter);

// ---------------------------------------------------------------- 离线发件箱
async function refreshOutbox() {
  if (READER_MID) return;
  try { S.outbox = await api('outbox'); } catch (e) { return; }
  const n = S.outbox.queued.length + S.outbox.review.length;
  $('#outbox-count').textContent = n || '';
  if (S.outbox.abandoned.length) {
    const n2 = S.outbox.abandoned.length;
    toast(T`上次退出时有 ${n2} 封邮件还在撤销等待中，没有发出，已保留在本机草稿。`, { ms: 10000, action: { label: T('查看草稿'), run: () => $('#nav-drafts').click() } });
  }
  if (S.local === 'outbox') renderOutbox();
}
function renderOutbox() {
  const o = S.outbox || { queued: [], review: [] };
  const list = $('#mail-list');
  const rows = o.queued.map((q) => `<div class="row" data-id="q:${esc(q.localId)}">
      <span class="avatar xs" style="background:#2563eb"><i data-icon="clock"></i></span>
      <div class="main"><div class="line1"><span class="who">${esc(q.subject || T('（无主题）'))}</span><span class="when">${esc(q.queuedAt)}</span></div>
      <div class="prev">${T('等待联网后自动发送 · 点击编辑，右键更多')}</div></div></div>`).concat(o.review.map((r) => `<div class="row" data-id="r:${esc(r.id)}">
      <span class="avatar xs" style="background:#b54708"><i data-icon="alert"></i></span>
      <div class="main"><div class="line1"><span class="who">${esc(r.subject || T('（无主题）'))}</span><span class="when">${esc(r.at)}</span></div>
      <div class="prev">${T('发送结果待确认：可能已经发出。请先到“已发送”核对，本应用不会自动重发')}</div></div></div>`));
  list.innerHTML = rows.length ? rows.join('') + (o.queued.length ? `<div class="list-foot"><button class="btn ghost" id="outbox-retry">${T('立即重试发送')}</button></div>` : '')
    : `<div class="list-foot">${T('发件箱是空的')}</div>`;
  $('#list-sub').textContent = o.queued.length ? T`${o.queued.length} 封等待联网发送` : o.review.length ? T`${o.review.length} 封待核对` : T('离线时发送的邮件会在这里等待');
  const retry = $('#outbox-retry'); if (retry) retry.onclick = flushOutboxNow;
  renderIcons(list);
}
$('#nav-outbox').onclick = async () => {
  S.local = 'outbox'; S.search = null; S.listToken++; S.multi.clear(); renderSelection();
  renderFolders();
  $('#list-title').textContent = T('发件箱'); $('#list-sub').textContent = '';
  renderOutbox(); refreshOutbox();
};
async function flushOutboxNow() {
  try {
    const res = await api('flushOutbox');
    if (!res.results.length) toast(T('发件箱里没有等待发送的邮件'));
    else outboxFlushed(res);
  } catch (err) { fail(err); }
}
function outboxFlushed(v) {
  const sent = v.results.filter((r) => r.state === 'Accepted').length;
  const still = v.results.some((r) => r.state === 'Queued');
  if (sent) toast(T`发件箱：${sent} 封邮件已发出`);
  if (still && !sent) toast(T('网络仍不可用，发件箱中的邮件稍后自动重试'));
  v.results.filter((r) => !['Accepted', 'Queued'].includes(r.state)).forEach((r) => sendOutcome(r));
  if (!READER_MID) v.results.forEach((r) => showAfter(r.after));
  refreshOutbox(); refreshDraftCount();
}
on('outboxFlushed', outboxFlushed);
async function outboxOpen(id) {
  const kind = id.slice(0, 2), key = id.slice(2);
  if (kind === 'q:') {
    await api('outboxRemove', { local_id: key }).catch(() => {});
    toast(T('已移出发件箱：修改后重新发送即可')); refreshOutbox();
    openLocalDraft(key);
  } else {
    const r = (S.outbox.review || []).find((x) => x.id === key);
    if (r) openLocalDraft(r.localId);
  }
}
function outboxMenu(e, id) {
  const kind = id.slice(0, 2), key = id.slice(2);
  const sent = () => { const f = S.folders.find((x) => x.role === 'sent'); if (f) selectFolder(f.id); };
  showMenu(e.clientX, e.clientY, kind === 'q:' ? [
    { label: T('立即重试发送'), icon: 'send', run: flushOutboxNow },
    { label: T('编辑'), icon: 'pen', run: () => outboxOpen(id) },
    { label: T('移出发件箱（保留为本机草稿）'), icon: 'draft', run: async () => { S.outbox = await api('outboxRemove', { local_id: key }).catch(fail) || S.outbox; refreshOutbox(); } },
  ] : [
    { label: T('查看“已发送”'), icon: 'sent', run: sent },
    { label: T('打开草稿'), icon: 'pen', run: () => outboxOpen(id) },
    { label: T('已核对，从列表移除'), icon: 'check', run: async () => { S.outbox = await api('dismissReview', { job_id: key }).catch(fail) || S.outbox; refreshOutbox(); } },
  ]);
}

// ---------------------------------------------------------------- 服务器草稿箱
function inDraftsFolder() { const f = folderById(S.folderId); return !S.local && !S.search && !!f && f.role === 'drafts' && !f.mailbox; }
async function editServerDraft(mid) {
  try {
    const draft = await api('editServerDraft', { mid });
    if (C.draft && !$('#composer').classList.contains('hidden') && C.dirty) await saveDraft(true);
    openComposer(draft);
  } catch (err) { fail(err); }
}
// After a server save the draft has a new id there: refresh the folder if it is shown.
function serverDraftSaved() { if (inDraftsFolder()) loadList(true); }
function composerOpened(draft) {
  if (draft.fromScheduled) $('#cmp-status').textContent = T('已取消原定时 · 修改内容或时间后请重新点击「定时发送」');
  else if (draft.serverDraftId) $('#cmp-status').textContent = T('正在编辑服务器草稿 · Ctrl+S 保存到草稿箱');
  if (draft.encryptedOriginal) toast(T('原邮件是加密邮件：附件是加密原件，收件人需要能解密它的证书才能打开。'), { ms: 9000 });
}

// ---------------------------------------------------------------- 写信插入图片
// Body pictures stay data: URIs in the editor and drafts; sending makes them inline parts.
const BODY_IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/bmp'];
const isBodyImage = (f) => BODY_IMAGE_TYPES.includes(String(f.type).toLowerCase());
function insertImageData(list, range) {
  const ok = list.filter((a) => {
    if (a.size > 10 * 1048576) { toast(T`「${a.name}」超过 10 MB，未插入`, { error: true }); return false; }
    return true;
  });
  if (!ok.length) return;
  const editor = $('#cmp-editor');
  editor.focus();
  if (range) { const s = getSelection(); s.removeAllRanges(); s.addRange(range); }
  document.execCommand('insertHTML', false, ok.map((a) => `<img src="data:${esc(a.type)};base64,${a.data}" alt="${esc(a.name)}" style="max-width:100%">`).join(''));
  C.dirty = true;
}
async function insertImageFiles(files, range) { insertImageData(await Promise.all(files.map(readFile)), range); }
$('#cmp-image').onmousedown = (e) => e.preventDefault();
$('#cmp-image').onclick = async () => {
  const s = getSelection(); const range = s.rangeCount && $('#cmp-editor').contains(s.anchorNode) ? s.getRangeAt(0).cloneRange() : null;
  try {
    const picked = await api('pickFiles', { images: true });
    insertImageData(picked.filter(isBodyImage), range);
    const others = picked.filter((a) => !isBodyImage(a));
    if (others.length) { addAttachments(others); toast(T('不是图片的文件已作为附件添加')); }
  } catch (err) { fail(err); }
};

// ---------------------------------------------------------------- 表格
// A new table is ours from the start (table/*.js lays it out); data-hy-new finds it once inserted.
function tableHtml(rows, cols) {
  const row = '<tr>' + '<td><br></td>'.repeat(cols) + '</tr>';
  return `<table data-hy-table="1" data-hy-new="1"><tbody>${row.repeat(rows)}</tbody></table><p><br></p>`;
}
function currentCell() {
  const s = getSelection(); if (!s.rangeCount) return null;
  let n = s.anchorNode; n = n && (n.nodeType === 1 ? n : n.parentElement);
  const cell = n && n.closest('td,th');
  return cell && $('#cmp-editor').contains(cell) ? cell : null;
}
function caretIn(cell) {
  const r = document.createRange(); r.selectNodeContents(cell); r.collapse(true);
  const s = getSelection(); s.removeAllRanges(); s.addRange(r);
}
function newCell(like) {
  const td = document.createElement(like && like.tagName === 'TH' ? 'th' : 'td');
  if (like && like.getAttribute('style')) td.setAttribute('style', like.getAttribute('style'));
  for (const key of ['hyAl', 'hyW']) if (like && like.dataset[key]) td.dataset[key] = like.dataset[key];  // The column's own choices.
  td.innerHTML = '<br>';
  return td;
}
const colOf = (cell) => { let x = 0; for (let c = cell.previousElementSibling; c; c = c.previousElementSibling) x += c.colSpan || 1; return x; };
function cellAt(tr, x) { let pos = 0; for (const c of tr.cells) { if (x < pos + (c.colSpan || 1)) return c; pos += c.colSpan || 1; } return null; }
const TABLE_OPS = {
  rowAbove: (cell) => addRow(cell, false), rowBelow: (cell) => addRow(cell, true),
  colLeft: (cell) => addCol(cell, false), colRight: (cell) => addCol(cell, true),
  delRow: (cell) => { const t = cell.closest('table'); cell.parentElement.remove(); if (!t.rows.length) t.remove(); },
  delCol: (cell) => {
    const t = cell.closest('table'), x = colOf(cell);
    for (const tr of Array.from(t.rows)) { const c = cellAt(tr, x); if (!c) continue; if (c.colSpan > 1) c.colSpan--; else c.remove(); }
    for (const tr of Array.from(t.rows)) if (!tr.cells.length) tr.remove();
    if (!t.rows.length) t.remove();
  },
  merge: (cell) => {
    const next = cell.nextElementSibling; if (!next) { toast(T('右侧没有可合并的单元格')); return; }
    if (next.textContent.trim() || next.querySelector('img')) cell.insertAdjacentHTML('beforeend', ' ' + next.innerHTML);
    cell.colSpan = (cell.colSpan || 1) + (next.colSpan || 1); next.remove();
  },
  delTable: (cell) => cell.closest('table').remove(),
};
function addRow(cell, after) {
  const tr = cell.parentElement, row = document.createElement('tr');
  for (const c of tr.cells) { const n = newCell(c); if (c.colSpan > 1) n.colSpan = c.colSpan; row.appendChild(n); }
  tr.parentElement.insertBefore(row, after ? tr.nextSibling : tr);
  return row;
}
function addCol(cell, after) {
  const x = colOf(cell) + (after ? (cell.colSpan || 1) - 1 : 0);
  for (const tr of Array.from(cell.closest('table').rows)) {
    const c = cellAt(tr, x);
    if (!c) { tr.appendChild(newCell(tr.cells[tr.cells.length - 1])); continue; }
    tr.insertBefore(newCell(c), after ? c.nextSibling : c);
  }
}
// A changed table is laid out again; one that is not ours yet becomes ours by being worked on.
function tableOp(cell, op) {
  const t = cell.closest('table');
  TABLE_OPS[op](cell); C.dirty = true;
  if (t.isConnected && t.rows.length) { t.dataset.hyTable = '1'; tbFormat(t); }
}
// The cells a selection runs over, or the one right-clicked.
function selectedCells(cell) {
  const s = getSelection(), t = cell.closest('table');
  if (!s.rangeCount || s.isCollapsed) return [cell];
  const r = s.getRangeAt(0), list = $$('td,th', t).filter((c) => c.closest('table') === t && r.intersectsNode(c));
  return list.length ? list : [cell];
}
const CELL_FILLS = [[T('无'), ''], [T('浅灰'), '#f2f4f7'], [T('浅黄'), '#fff4d6'], [T('浅绿'), '#e6f4ea'], [T('浅蓝'), '#e8f0fe'], [T('浅红'), '#fde8e8']];
// By hand, after the automatic layout or the AI: what is chosen here stays (table/controller.js).
function tableMenu(x, y, cell, picker) {
  const t = cell.closest('table'), tr = cell.parentElement, r = tr.rowIndex, cells = selectedCells(cell);
  const an = tbAnalyze(t, tbPlainFromTable(t)), c = tbColumnOf(cell), col = an.cols[c] || {};
  const role = an.roles[r], align = cell.dataset.hyAl || col.align || 'left', width = cell.dataset.hyW || '';
  const set = (kind, target, value) => () => tbSet(t, kind, target, value);
  const ops = (pairs) => pairs.map(([label, op]) => ({ label, run: () => tableOp(cell, op) }));
  const manual = t.querySelector('[data-hy-al],[data-hy-w],[data-hy-fill],tr[data-hy-role]') || t.dataset.hyTheme || t.dataset.hyHeadAl || t.dataset.hyKeep;
  const colours = t.querySelector('[data-hy-src*="bg="],[data-hy-src*="fg="]');
  showMenu(x, y, [
    ...(picker ? [{ label: T('插入新表格…'), icon: 'table', run: picker }, '-'] : []),
    { label: T('插入'), chips: ops([[T('上方行'), 'rowAbove'], [T('下方行'), 'rowBelow'], [T('左侧列'), 'colLeft'], [T('右侧列'), 'colRight']]) },
    { label: T('删除'), chips: ops([[T('行'), 'delRow'], [T('列'), 'delCol'], [T('整张表'), 'delTable']]) },
    { label: T('与右侧单元格合并'), run: () => tableOp(cell, 'merge') },
    '-',
    { label: T('本列对齐'), chips: [[T('左'), 'left'], [T('中'), 'center'], [T('右'), 'right']].map(([label, a]) => ({ label, on: align === a, run: set('align', cell, a) })) },
    { label: T('本列宽度'), chips: [[T('不折行'), 'narrow'], [T('自动'), ''], [T('加宽'), 'wide']].map(([label, w]) => ({ label, on: width === w, run: set('width', cell, w) })) },
    { label: T('本行是'), chips: [[T('表头'), 'head'], [T('分组'), 'group'], [T('合计'), 'total'], [T('普通'), 'data']].map(([label, k]) => ({ label, on: role === k, run: set('role', cell, k) })) },
    ...(role === 'head' ? [{ label: T('表头对齐'), chips: [[T('随列'), 'column'], [T('左'), 'left'], [T('中'), 'center']].map(([label, a]) => ({ label, on: an.headAlign === a, run: set('headAlign', cell, a) })) }] : []),
    { label: cells.length > 1 ? T`底色（${cells.length} 格）` : T('底色'), chips: CELL_FILLS.map(([label, v]) => ({ label, swatch: v || 'none', run: set('fill', cells, v) })) },
    ...(colours ? [{ label: T('原表颜色'), chips: [[T('保留'), true], [T('去掉'), false]].map(([label, v]) => ({ label, on: an.keepColors === v, run: set('keepColors', cell, v) })) }] : []),
    { label: T('表格样式'), chips: TB_THEME_NAMES.map((name) => ({ label: TB_THEMES[name].label, on: an.theme === name, run: set('theme', cell, name) })) },
    '-',
    ...(manual ? [{ label: T('清除我的调整'), run: () => tbClearManual(t) }] : []),
    { label: tbAiPlan(t) ? T('让 AI 重新考虑这张表') : T('AI 优化这张表'), icon: 'write-ai', run: () => styleTablesByAi([t], !!tbAiPlan(t)) },
  ]);
}
function tablePicker(button) {
  const range = (() => { const s = getSelection(); return s.rangeCount && $('#cmp-editor').contains(s.anchorNode) ? s.getRangeAt(0).cloneRange() : null; })();
  let box = $('#tbl-picker');
  if (!box) { box = document.createElement('div'); box.id = 'tbl-picker'; box.className = 'tbl-picker'; document.body.appendChild(box); }
  box.innerHTML = '<div class="tbl-grid">' + Array.from({ length: 80 }, (_, i) => `<span data-r="${Math.floor(i / 10) + 1}" data-c="${i % 10 + 1}"></span>`).join('') +
    `</div><div class="tbl-size muted small">${T('选择表格大小')}</div>`;
  const r = button.getBoundingClientRect();
  box.style.left = Math.min(r.left, innerWidth - 260) + 'px'; box.style.top = r.bottom + 4 + 'px';
  box.classList.remove('hidden');
  box.onmouseover = (e) => {
    const s = e.target.closest('span'); if (!s) return;
    $$('span', box).forEach((c) => c.classList.toggle('on', +c.dataset.r <= +s.dataset.r && +c.dataset.c <= +s.dataset.c));
    $('.tbl-size', box).textContent = T`${s.dataset.r} 行 × ${s.dataset.c} 列`;
  };
  box.onmousedown = (e) => e.preventDefault();
  box.onclick = (e) => {
    const s = e.target.closest('span'); if (!s) return;
    box.classList.add('hidden');
    const editor = $('#cmp-editor'); editor.focus();
    if (range) { const sel = getSelection(); sel.removeAllRanges(); sel.addRange(range); }
    document.execCommand('insertHTML', false, tableHtml(+s.dataset.r, +s.dataset.c));
    const added = $('#cmp-editor table[data-hy-new]');
    if (added) { delete added.dataset.hyNew; tbFormat(added); }
    C.dirty = true;
  };
  setTimeout(() => document.addEventListener('mousedown', function away(e) {
    if (!box.contains(e.target)) { box.classList.add('hidden'); document.removeEventListener('mousedown', away); }
  }), 0);
}
$('#cmp-table').onmousedown = (e) => e.preventDefault();
$('#cmp-table').onclick = (e) => {
  const cell = currentCell(), b = e.currentTarget;
  if (!cell) { tablePicker(b); return; }
  const r = b.getBoundingClientRect();
  tableMenu(r.left, r.bottom + 4, cell, () => tablePicker(b));
};
// 精简工具栏 (A4): 格式 holds the formats folded off the bar; ▾ beside 发送 holds 定时发送.
// Each item does what its folded button does; the editor keeps its selection meanwhile.
function formatMenu(button) {
  const editor = $('#cmp-editor'), sel = getSelection();
  const range = sel.rangeCount && editor.contains(sel.anchorNode) ? sel.getRangeAt(0).cloneRange() : null;
  const keep = (run) => () => { editor.focus(); if (range) { sel.removeAllRanges(); sel.addRange(range); } run(); };
  const cmd = (label, name, icon) => ({ label, icon, run: keep(() => execIn(editor, name)) });
  const r = button.getBoundingClientRect();
  showMenu(r.left, r.bottom + 4, [
    ...[['2', T('小')], ['3', T('正常')], ['4', T('大')], ['5', T('特大')]].map(([v, n]) => ({ label: T`字号：${n}`, run: keep(() => execIn(editor, 'fontSize', v)) })),
    '-', cmd(T('下划线'), 'underline'), cmd(T('删除线'), 'strikeThrough'),
    { label: T('文字颜色…'), run: keep(() => $('#fmt-color').click()) }, { label: T('高亮…'), run: keep(() => $('#fmt-hilite').click()) },
    '-', cmd(T('减少缩进'), 'outdent', 'outdent'), cmd(T('增加缩进'), 'indent', 'indent'), cmd(T('分隔线'), 'insertHorizontalRule'),
    { label: T('表格…'), icon: 'table', run: keep(() => setTimeout(() => $('#cmp-table').onclick({ currentTarget: button }))) },
    '-', cmd(T('清除格式'), 'removeFormat', 'eraser'),
  ]);
  $$('#menu button').forEach((b) => (b.onmousedown = (e) => e.preventDefault()));
}
$('#cmp-format').onmousedown = (e) => e.preventDefault();
$('#cmp-format').onclick = (e) => formatMenu(e.currentTarget);
$('#cmp-send-more').onclick = (e) => {
  const b = e.currentTarget, r = b.getBoundingClientRect();
  showMenu(r.left, r.top, [
    { label: C.draft && C.draft.scheduleAt ? T('修改定时…') : T('定时发送…'), icon: 'clock', run: () => $('#cmp-schedule').click() },
  ]);
  const m = $('#menu'), h = m.getBoundingClientRect().height;  // Above the button: the foot is at the window's bottom.
  m.style.top = Math.max(8, r.top - h - 4) + 'px';
};
$('#cmp-editor').addEventListener('contextmenu', (e) => {
  const cell = e.target.closest && e.target.closest('td,th');
  if (!cell) return;
  e.preventDefault();
  const s = getSelection();  // A selection over several cells stays, for 底色.
  if (!(s.rangeCount && !s.isCollapsed && s.getRangeAt(0).intersectsNode(cell))) caretIn(cell);
  tableMenu(e.clientX, e.clientY, cell);
});
// 拼写检查: Chromium underlines misspelled English words in the subject and body; a
// right-click on one brings its suggestions from the shell (_spelling_menu), shown where
// the click was. Picking one replaces the word in place.
let spellAt = [0, 0];
$('#composer').addEventListener('contextmenu', (e) => { spellAt = [e.clientX, e.clientY]; });
on('spelling', ({ word, suggestions }) => {
  if ($('#composer').classList.contains('hidden')) return;
  showMenu(spellAt[0], spellAt[1], suggestions.length
    ? suggestions.map((s) => ({ label: s, run: () => { api('replaceMisspelled', { word: s }).then(() => { C.dirty = true; }).catch(fail); } }))
    : [{ label: T`没有「${word}」的拼写建议`, run: () => {} }]);
  $$('#menu button').forEach((b) => (b.onmousedown = (e) => e.preventDefault()));  // Keep the word selected.
});
// Tab / Shift+Tab move between cells; Tab in the last cell adds a row.
$('#cmp-editor').addEventListener('keydown', (e) => {
  if (e.key !== 'Tab' || e.ctrlKey || e.altKey) return;
  const cell = currentCell(); if (!cell) return;
  e.preventDefault();
  const table = cell.closest('table');
  const cells = () => $$('td,th', table).filter((c) => c.closest('table') === table);
  let list = cells(), i = list.indexOf(cell) + (e.shiftKey ? -1 : 1);
  if (i < 0) return;
  if (i >= list.length) { addRow(list[list.length - 1], true); C.dirty = true; list = cells(); }
  caretIn(list[i]);
});
// Tab / Shift+Tab outside a table: a list item moves a level in / out; selected lines move
// 2em in / out by margin — not Chromium's indent <blockquote>, which mail clients show as a
// quote; a caret alone gets four spaces. Same in the signature editor.
const INDENT_BLOCKS = 'p,div,h1,h2,h3,h4,h5,h6,pre,blockquote';
function indentLines(editor, out) {
  const sel = getSelection();
  const blocks = () => { const r = sel.getRangeAt(0); return $$(INDENT_BLOCKS, editor).filter((b) => r.intersectsNode(b) && !$$(INDENT_BLOCKS, b).some((c) => r.intersectsNode(c))); };
  let list = blocks();
  if (!list.length) { document.execCommand('formatBlock', false, 'div'); list = blocks(); }
  list.forEach((b) => {
    const now = /em$/.test(b.style.marginLeft) ? parseFloat(b.style.marginLeft) : 0;
    const next = Math.max(0, Math.min(16, now + (out ? -2 : 2)));
    b.style.marginLeft = next ? next + 'em' : '';
    if (!b.getAttribute('style')) b.removeAttribute('style');
  });
}
function wireTabIndent(editor) {
  editor.addEventListener('keydown', (e) => {
    if (e.key !== 'Tab' || e.ctrlKey || e.altKey || e.defaultPrevented) return;
    if (sug.input === editor && !$('#suggest').classList.contains('hidden')) return;  // Tab picks the mention.
    const sel = getSelection(); if (!sel.rangeCount || !editor.contains(sel.anchorNode)) return;
    e.preventDefault();
    const start = sel.getRangeAt(0).startContainer;
    if ((start.nodeType === 1 ? start : start.parentElement).closest('li')) document.execCommand(e.shiftKey ? 'outdent' : 'indent');
    else if (sel.isCollapsed && !e.shiftKey) document.execCommand('insertText', false, '    ');
    else indentLines(editor, e.shiftKey);
    editor.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
wireTabIndent($('#cmp-editor'));
wireTabIndent($('#pref-signature'));
