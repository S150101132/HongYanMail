'use strict';
/* 鸿雁 · 任务中心: the task list kept by the backend (tasks/center.py). List, detail with
   its timeline, the change dialogs (each shows the differences before saving and the full
   list of unfinished tasks after), mail links, and the import / switch-over settings.
   Uses app.js and contacts.js globals. */

const TK = { view: 'open', query: '', rows: [], counts: null, selected: null, detail: null, status: null, token: 0, tab: 'story', story: null };
// 任务数据（状态、优先级、依赖写法、历史记录）一律存中文，和 Excel、原系统一致；只在显示时用 tkWord 换成界面语言。
const TK_WORDS = { 未开始: T('未开始'), 待处理: T('待处理'), 进行中: T('进行中'), 受阻: T('受阻'), 待验收: T('待验收'), 已完成: T('已完成'), 已取消: T('已取消'), 高: T('高'), 中: T('中等'), 低: T('低') };
const tkWord = (v) => (LANG === 'en' && TK_WORDS[v]) || v;
const TK_OPEN = ['未开始', '待处理', '进行中', '受阻', '待验收'];
const TK_LABEL = { id: T('编号'), system: T('系统'), content: T('任务内容'), priority: T('优先级'), status: T('状态'), latest: T('最新进展'), owner: T('负责人／责任边界'),
  start: T('开始日期'), due: T('计划完成日期'), end: T('结束日期'), blockers: T('阻塞与依赖'), next: T('下一步'), updated: T('最近更新日期'),
  history: T('进展与历史记录'), acceptance: T('完成／验收标准') };
const TK_KIND = { imported: T('导入'), created: T('新建'), edited: T('编辑'), progress: T('记录进展'), completed: T('标记完成'), canceled: T('取消任务'),
  reopened: T('重新打开'), linked: T('关联邮件'), unlinked: T('取消关联邮件'), external: T('Excel 外部修改'), undone: T('撤销'), suggested: T('AI 建议') };
const TK_TABS = { open: T('未完成'), done: T('已完成'), canceled: T('已取消'), all: T('全部') };
const TK_DATES = ['start', 'due', 'end', 'updated'];
const TK_LONG = ['content', 'latest', 'owner', 'blockers', 'next', 'acceptance', 'history'];
const tkStatusClass = (s) => ({ 受阻: 'blocked', 进行中: 'doing', 待验收: 'review', 待处理: 'pending', 已完成: 'done', 已取消: 'canceled' }[s] || 'todo');
const tkText = (v) => (v == null ? '' : typeof v === 'object' ? (v.text || '') : String(v));
const tkStatus = (s) => `<span class="tk-status s-${tkStatusClass(s)}">${esc(tkWord(s))}</span>`;
const tkToday = () => (TK.status && TK.status.today) || isoDay(new Date());

// ---------------------------------------------------------------- view switching
function renderTasksNav() {
  $('#nav-tasks').classList.toggle('on', S.local === 'tasks');
  $('#app').classList.toggle('tasks-mode', S.local === 'tasks');
  $('#tasks-count').textContent = TK.counts && TK.counts.open ? TK.counts.open : '';
}
const _tasksRenderFolders = renderFolders;
renderFolders = function () { _tasksRenderFolders(); renderTasksNav(); };

async function openTasks() {
  S.local = 'tasks'; S.search = null; S.listToken++; S.multi.clear(); renderSelection();
  renderFolders();
  await loadTasks();
}
$('#nav-tasks').onclick = openTasks;

async function loadTasks() {
  const token = ++TK.token;
  try {
    const [view, status] = await Promise.all([api('tasksOverview', { view: TK.view, query: TK.query }), api('tasksStatus')]);
    if (token !== TK.token) return;
    TK.rows = TK.ids ? view.rows.filter((r) => TK.ids.includes(r.id)) : view.rows; TK.counts = view.counts; TK.status = status;
    renderTaskList(); renderTasksNav();
    // Also a task that just left this list (完成, 重新打开): the card shows it as it is now.
    if (TK.selected && (TK.rows.some((r) => r.id === TK.selected) || TK.detail && TK.detail.task.id === TK.selected)) showTask(TK.selected);
    else if (TK.selected == null || !TK.detail) renderTaskEmpty();
  } catch (err) { loadFailed($('#tk-list'), err.message, () => loadTasks()); }
}

function taskExportReason(state) {
  return ({
    locked: T('Excel 正在打开任务文件，关闭 Excel 后重试'),
    in_use: T('任务文件被其他程序占用，关闭后重试'),
    denied: T('没有写入任务文件夹的权限'),
    external: T('任务文件在外部被改过，已暂停导出'),
  })[state] || T('请稍后重试');
}

function renderTaskList() {
  const st = TK.status, c = TK.counts;
  const n = { open: c.open, done: c.done, canceled: c.canceled, all: c.total };
  $$('#tk-tabs button').forEach((b) => { b.classList.toggle('on', b.dataset.view === TK.view); b.textContent = `${TK_TABS[b.dataset.view]} ${n[b.dataset.view]}`; });
  $('#tk-sub').textContent = st.mode === 'trial' ? T('演练模式') : '';
  $('#tk-new').classList.toggle('hidden', st.mode === 'off');
  $('#tk-ask').classList.toggle('hidden', st.mode === 'off');
  $('.tk-filter-row').classList.toggle('hidden', st.mode === 'off');
  $('#tk-tabs').classList.toggle('hidden', st.mode === 'off');
  renderTaskBanner();
  if (st.mode === 'off') {
    $('#tk-list').innerHTML = `<div class="list-foot">${T('还没有导入任务。')}<br>${T('在「设置 → 任务中心」中选择任务文件夹，检查并导入两份工作簿。')}<br><br><button class="btn primary sm" id="tk-setup">${T('打开设置')}</button></div>`;
    $('#tk-setup').onclick = openTaskSettings; $('#tk-foot').innerHTML = '';
    return;
  }
  const rows = TK.rows.length ? TK.rows.map((r) => `
    <div class="tk-row${r.id === TK.selected ? ' sel' : ''}" data-id="${r.id}" role="option">
      <div class="tk-line1"><b class="tk-id">#${r.id}</b><span class="tk-sys">${esc(r.system)}</span>${r.priority ? `<span class="tk-pri">${esc(tkWord(r.priority))}</span>` : ''}<span class="spacer"></span>${tkStatus(r.status)}</div>
      <div class="tk-content">${esc(r.content)}</div>
      <div class="tk-meta">${r.pending ? `<span class="tk-newmail">${T`待确认 ${r.pending}`}</span>` : ''}${r.newMail ? `<span class="tk-newmail">${T`有新邮件 ${r.newMail}`}</span>` : ''}${r.due ? `<span class="${r.overdue ? 'tk-overdue' : ''}">${T`计划 ${esc(r.due)}${r.overdue ? T(' · 已逾期') : ''}`}</span>` : ''}${r.end ? `<span>${T`结束 ${esc(r.end)}`}</span>` : ''}${r.updated ? `<span>${T`更新 ${esc(r.updated)}`}</span>` : ''}</div>
    </div>`).join('') : `<div class="list-foot">${TK.query || TK.ids ? T('没有符合条件的任务') : TK.view === 'open' ? T('当前无未完成任务') : T('没有任务')}</div>`;
  MOTION.list($('#tk-list'), () => MOTION.patch($('#tk-list'), rows));
  const ex = st.export || {};
  const where = st.mode === 'live' ? T('任务文件夹') : T('演练文件夹');
  const whereLink = st.mode === 'live' && st.folder ? `<a class="path-link" data-path="${esc(st.folder)}" title="${T('点击在资源管理器中打开')}">${where}</a>` : where;
  const line = ex.state === 'ok' ? T`已导出到${whereLink}${ex.at ? ' · ' + esc(ex.at.slice(5, 16)) : ''}` : ex.state === 'locked' ? T('待导出：Excel 正在打开任务文件')
    : ex.state === 'external' ? T('导出已暂停：任务文件在外部被改过') : ex.state === 'in_use' ? T('待导出：任务文件被其他程序占用')
    : ex.state === 'denied' ? T('待导出：没有写入任务文件夹的权限') : ex.state === 'failed' ? T('导出没有成功') : '';
  $('#tk-foot').innerHTML = `<span class="muted small">${line}</span><span class="spacer"></span><button class="link-btn" id="tk-verify">${T('核验清单')}</button>`;
  $('#tk-verify').onclick = async () => { try { showVerify({ verify: await api('tasksVerify'), export: TK.status.export }); } catch (err) { fail(err); } };
}

function renderTaskBanner() {
  const st = TK.status, ex = st.export || {}, parts = [];
  if (st.pending) parts.push(`<span>${T`有 ${st.pending} 条修改等待你确认（AI 根据新邮件的建议，或在 Excel 中做的修改）。`}</span><button class="btn sm" data-tk="review">${T('去确认')}</button>`);
  if (ex.state === 'external') {
    parts.push(`<span>${T`任务文件夹中的 ${esc((ex.external || []).join(T('、')))} 在鸿雁之外被改过，已暂停导出，没有覆盖。`}</span>
      <button class="btn sm" data-tk="ext-import">${T('读入外部修改')}</button><button class="btn sm" data-tk="ext-overwrite">${T('以鸿雁为准')}</button>`);
  } else if (ex.state === 'locked') parts.push(`<span>${T('任务文件正被 Excel 打开：修改已保存在鸿雁，还没有导出。关闭 Excel 后重试。')}</span><button class="btn sm" data-tk="export">${T('立即导出')}</button>`);
  else if (ex.state === 'in_use') parts.push(`<span>${T('任务文件被其他程序占用（如资源管理器预览窗格、WPS、同步软件），修改已保存在鸿雁，还没有导出。关闭占用的程序后重试。')}</span><button class="btn sm" data-tk="export">${T('立即导出')}</button>`);
  else if (ex.state === 'denied') parts.push(`<span>${T('鸿雁没有权限写入任务文件夹（可能被安全软件拦截），修改已保存在鸿雁，任务文件夹没有改动。')}</span><button class="btn sm" data-tk="export">${T('重试导出')}</button>`);
  else if (ex.state === 'failed') parts.push(`<span>${T('导出没有成功，修改已保存在鸿雁中。')}</span><button class="btn sm" data-tk="export">${T('重试导出')}</button>`);
  const bar = $('#tk-banner'), html = parts.map((p) => `<div class="tk-banner-row">${p}</div>`).join('');
  if (parts.length) MOTION.shift(bar.parentElement, () => MOTION.patch(bar, html));
  MOTION.toggle(bar, parts.length > 0);
}
$('#tk-banner').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-tk]'); if (!b) return;
  try {
    if (b.dataset.tk === 'review') { reviewPending(); return; }
    if (b.dataset.tk === 'export') { const ex = await api('tasksExport'); toast(ex.state === 'ok' ? T('已导出') : T`仍未能导出：${taskExportReason(ex.state)}`, { error: ex.state !== 'ok' }); }
    if (b.dataset.tk === 'ext-overwrite') {
      if (!(await confirmDialog(T('以鸿雁为准'), T('外部改过的文件会先复制一份到鸿雁数据目录的 tasks\\displaced 下，再用鸿雁中的任务覆盖。'), T('覆盖'), true))) return;
      await api('tasksResolve', { action: 'overwrite' }); toast(T('已按鸿雁中的任务重新导出'));
    }
    if (b.dataset.tk === 'ext-import') {
      const r = await api('tasksResolve', { action: 'import' });
      toast(r.pending ? T`读到 ${r.pending} 处外部修改，请逐条审核` : T('没有发现与鸿雁不同的修改'));
      if (r.pending) { await loadTasks(); reviewPending(); return; }
    }
    loadTasks();
  } catch (err) { fail(err); }
});

$('#tk-tabs').addEventListener('click', (e) => {
  const b = e.target.closest('button'); if (!b) return;
  TK.view = b.dataset.view; loadTasks();
});
$('#tk-list').addEventListener('click', (e) => {
  const row = e.target.closest('.tk-row'); if (row) showTask(Number(row.dataset.id));
});
// Keyboard navigation for 任务 (called from handleKey in app.js).
function tkKey(e) {
  if (S.local !== 'tasks') return false;
  if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'j' && e.key !== 'k') return false;
  if (!TK.rows.length) return true;
  const i = TK.rows.findIndex((r) => r.id === TK.selected);
  const step = e.key === 'ArrowDown' || e.key === 'j' ? 1 : -1;
  const next = TK.rows[i < 0 ? (step > 0 ? 0 : TK.rows.length - 1) : Math.max(0, Math.min(TK.rows.length - 1, i + step))];
  if (next) { e.preventDefault(); showTask(next.id); }
  return true;
}
$('#tk-list').tabIndex = 0;

// ---------------------------------------------------------------- detail
function renderTaskEmpty() {
  TK.detail = null;
  $('#tk-detail').innerHTML = `<div class="empty"><div class="empty-art">${iconHtml('tasks')}</div><p>${T('选择一条任务查看详情和时间线')}</p>
    <p class="muted small">${T('每次保存后都会核验，并列出全部未完成任务。')}</p></div>`;
}

async function showTask(id) {
  TK.selected = id;
  $$('#tk-list .tk-row').forEach((el) => el.classList.toggle('sel', Number(el.dataset.id) === id));
  const el = $(`#tk-list .tk-row[data-id="${id}"]`); if (el) el.scrollIntoView({ block: 'nearest' });
  try {
    const [d, story] = await Promise.all([api('taskGet', { id }), api('taskStory', { id }).catch(() => null)]);
    if (TK.selected !== id) return;
    TK.detail = d; TK.story = story; renderTaskDetail();
    if (typeof chatMailChanged === 'function') chatMailChanged();  // 问邮箱 (ai.js) can take the selected task along.
    nameSteps(id);
  } catch (err) { fail(err); }
}

// 事件演进图: the task's steps newest first, each a short title and one line; a click shows
// the full text, the mail it came from and what changed. Titles come from the AI once per step
// (kept by the backend) when it is set up and agreed to; until then from the text itself.
const STEP_ICON = { start: 'flag', analysis: 'search', contact: 'mail', wait: 'clock', blocked: 'alert', progress: 'pen',
  done: 'check', cancel: 'close', reopen: 'undo', change: 'settings', mail: 'mail' };
function stepDay(day) {
  if (!day) return T('早期');
  return day.slice(0, 4) === String(new Date().getFullYear()) ? day.slice(5) : day;
}
function storyHtml(story) {
  if (!story) return `<p class="muted">${T('演进图暂时无法生成。')}</p>`;
  if (!story.steps.length) return `<p class="muted">${T('还没有进展记录。')}</p>`;
  const naming = TK.naming === story.id ? `<span class="tk-spin"></span>${T('AI 正在为各个环节起标题…')}`
    : story.missing.length && TK.status && TK.status.mode !== 'off' ? `<button class="link-btn" id="tk-name-steps">${T`用 AI 为 ${story.missing.length} 个环节起标题`}</button>` : '';
  const waiting = (story.pending || []).filter((p) => p.kind === 'suggested').map((p) => `
    <div class="tk-step k-suggest">
      <div class="tk-step-icon"><i data-icon="spark"></i></div>
      <div class="tk-step-body"><div class="tk-step-title"><b>${T`待确认 — ${esc(TK_OP[(p.action || {}).op] || T('AI 建议'))}`}</b><span class="tk-pending">${T('AI 建议')}</span></div>
        <div class="tk-step-sum">${esc(p.note || p.basis || '')}</div>
        ${(p.mails || []).length ? `<div class="tk-mailrefs">${p.mails.map((m) => `<button class="tk-mailref" data-open="${esc(m.mid)}"><i data-icon="mail"></i>${esc(m.subject || T('（无主题）'))}<span>${esc(String(m.date || '').slice(5, 16))}</span></button>`).join('')}</div>` : ''}
        ${changeRows(p.changes)}
        <div class="row-gap tk-step-acts"><button class="btn sm primary" data-accept="${p.seq}">${T('采纳')}</button><button class="btn ghost sm" data-reject="${p.seq}">${T('不用')}</button></div>
      </div></div>`).join('');
  return `<div class="tk-story">${naming ? `<div class="tk-story-note muted small">${naming}</div>` : ''}${waiting}${story.steps.map((s, i) => `
    <div class="tk-step k-${s.kind}${i === 0 ? ' now' : ''}" data-key="${esc(s.key)}">
      <div class="tk-step-icon"><i data-icon="${STEP_ICON[s.kind] || 'pen'}"></i></div>
      <div class="tk-step-body"><div class="tk-step-main" title="${T('点击查看详情')}">
        <div class="tk-step-title"><b>${esc(stepDay(s.day))} — ${esc(s.title)}</b>${s.actor === 'ai' ? '<span class="tk-ai">AI</span>' : ''}${i === 0 ? tkStatus(story.status) : ''}</div>
        <div class="tk-step-sum">${esc(s.summary)}</div></div>
        <div class="tk-step-more">
          <div class="tk-step-text">${esc(s.shown || s.text)}</div>
          ${s.basis ? `<div class="tk-ev-note">${s.mails && s.mails.length ? T('依据') : T('指令')}${T`：「${esc(s.basis)}」`}</div>` : ''}
          ${(s.mails || []).length ? `<div class="tk-mailrefs">${s.mails.map((m) => `<button class="tk-mailref" data-open="${esc(m.mid)}" title="${T('打开邮件')}"><i data-icon="mail"></i>${esc(m.subject || T('（无主题）'))}<span>${esc(String(m.date || '').slice(5, 16))}</span></button>`).join('')}</div>` : ''}
          ${s.changes && Object.keys(s.changes).length ? changeRows(s.changes) : ''}
        </div>
        ${(story.undoable || []).includes(s.seq) ? `<div class="row-gap tk-step-undo"><button class="link-btn" data-undo="${s.seq}" title="${T('这一步记错了（例如 AI 把别的任务的邮件记到这里）：撤销它，变更记录里记一条撤销')}">${T('撤销这一步')}</button></div>` : ''}
      </div></div>`).join('')}</div>`;
}
async function nameSteps(id, asked) {
  const story = TK.story;
  if (!story || story.id !== id || !story.missing.length || TK.naming) return;
  let agreed = false;
  try { agreed = localStorage.getItem('hy-tk-ai') === '1'; } catch (e) { /* optional */ }
  if (!agreed) {
    // Only ask when the user explicitly clicks the link, never while browsing tasks.
    if (!asked) return;
    const ai = await api('aiSettings').catch(() => null);
    if (!ai || !ai.ready) { openSettings('ai'); return; }
    if (!(await tkAiConsent())) return;
    nameOpenTasks(id);
  }
  TK.naming = id; if (TK.tab === 'story' && TK.detail && TK.detail.task.id === id) renderTaskTab('story');
  try {
    const named = await api('taskStoryTitles', { id });
    if (TK.story && TK.story.id === id) TK.story = named;
  } catch (err) {
    if (asked && err.code !== 'AI_NOT_CONFIGURED') fail(err);
    if (asked && err.code === 'AI_NOT_CONFIGURED') openSettings('ai');
  } finally {
    TK.naming = null;
    if (TK.tab === 'story' && TK.detail && TK.detail.task.id === id) renderTaskTab('story');
  }
}

// Right after the user agrees: name the steps of every unfinished task in the background.
async function nameOpenTasks(skip) {
  let rows = [];
  try { rows = (await api('tasksOverview', { view: 'open' })).rows; } catch (e) { return; }
  for (const r of rows) {
    if (r.id === skip) continue;
    try {
      const named = await api('taskStoryTitles', { id: r.id });
      if (TK.story && TK.story.id === r.id) { TK.story = named; if (TK.tab === 'story') renderTaskTab('story'); }
    } catch (e) { return; }  // AI unavailable: stop quietly; opening a task tries again.
  }
}

// The timeline: task changes and linked mail, newest first. A change made from mail shows that
// mail; the latest change (not a new task, not an undo) can be undone.
function taskTimeline(d) {
  const mailAt = (s) => { const t = mailTime(s).getTime(); return Number.isNaN(t) ? 0 : t / 1000; };
  const linkedFrom = new Set(d.events.flatMap((e) => (e.mails || []).map((m) => m.mid)));
  const items = d.events.map((e) => ({ at: e.at || 0, html: eventHtml(e) }))
    .concat(d.links.filter((l) => !linkedFrom.has(l.mid)).map((l) => ({ at: mailAt(l.date) || l.at || 0, html: `<div class="tk-event tk-mailev">
      <div class="tk-ev-head"><i data-icon="mail"></i><b>${T('关联邮件')}</b><span>${esc(mailAt(l.date) ? longDate(mailTime(l.date)) : String(l.date || '').slice(0, 16))}</span><span class="spacer"></span>
      <button class="link-btn" data-open="${esc(l.mid)}">${T('打开')}</button></div><div class="tk-ev-note">${esc(l.subject || T('（无主题）'))}${l.from ? ' · ' + esc(l.from) : ''}</div></div>` })));
  items.sort((a, b) => b.at - a.at);
  return items.map((i) => i.html).join('') || `<p class="muted">${T('没有记录。')}</p>`;
}
function eventHtml(e) {
  const undoable = (TK.detail.undoable || []).includes(e.seq);
  const when = e.at ? new Date(e.at * 1000).toLocaleString('zh-CN', { hour12: false }) : '';
  const state = e.review === 'pending' ? `<span class="tk-pending">${T('待确认')}</span>` : e.review === 'rejected' ? `<span class="tk-tbd">${T('已驳回')}</span>`
    : e.review === 'accepted' ? `<span class="tk-tbd">${T('已采纳')}</span>` : '';
  const who = e.actor === 'ai' ? `<span class="tk-ai" title="${T('由 AI 生成')}">AI</span>` : e.actor === 'excel' ? '<span class="tk-ai">Excel</span>' : '';
  const basis = e.basis ? `<div class="tk-ev-note">${e.mails && e.mails.length ? T('依据') : T('指令')}${T`：「${esc(e.basis)}」`}</div>` : '';
  const mails = (e.mails || []).map((m) => `<button class="tk-mailref" data-open="${esc(m.mid)}" title="${T('打开邮件')}"><i data-icon="mail"></i>${esc(m.subject || T('（无主题）'))}<span>${esc(String(m.date || '').slice(5, 16))}</span></button>`).join('');
  const note = e.kind === 'imported' ? T`从 ${esc(e.note)} 导入` : e.note ? `${e.kind === 'canceled' ? T('原因') : e.kind === 'linked' || e.kind === 'unlinked' ? T('邮件') : T('依据')}${T('：')}${esc(e.note)}` : '';
  const actions = e.review === 'pending' ? `<div class="row-gap"><button class="btn sm" data-accept="${e.seq}">${T('采纳')}</button><button class="btn ghost sm" data-reject="${e.seq}">${T('不用')}</button></div>` : '';
  return `<div class="tk-event"><div class="tk-ev-head"><b>${TK_KIND[e.kind] || esc(e.kind)}</b>${who}<span>${esc(e.date || '')}</span>${state}<span class="spacer"></span>
    ${undoable ? `<button class="link-btn" data-undo="${e.seq}">${T('撤销这一步')}</button>` : ''}<span class="muted small">${esc(when)}</span></div>
    ${basis}${mails ? `<div class="tk-mailrefs">${mails}</div>` : ''}${note ? `<div class="tk-ev-note">${note}</div>` : ''}${changeRows(e.changes)}${actions}</div>`;
}

// The fields block is folded by default so the story comes first; the choice is remembered.
function tkFieldsOpen() { try { return localStorage.getItem('hy-tk-fields') === '1'; } catch (e) { return false; } }

function renderTaskDetail() {
  const d = TK.detail, t = d.task, open = TK_OPEN.includes(t.status);
  const relHtml = relationsHtml(d.relations);
  const field = (k, wide) => `<div class="tk-field${wide ? ' wide' : ''}"><dt>${TK_LABEL[k]}</dt><dd>${t[k] ? esc(tkText(t[k]))
    : `<span class="tk-tbd">${d.missing.includes(k) ? T('待确认') : '—'}</span>`}</dd></div>`;
  $('#tk-detail').innerHTML = `<div class="tk-detail">
    <div class="tk-head"><span class="tk-id big">#${t.id}</span><span class="tk-sys">${esc(t.system)}</span>${tkStatus(t.status)}
      ${t.priority ? `<span class="tk-pri">${T`优先级 ${esc(tkWord(t.priority))}`}</span>` : ''}${d.overdue ? `<span class="tk-overdue">${T('已逾期')}</span>` : ''}
      <span class="spacer"></span><span class="muted small">${esc(T(d.sheet))}</span></div>
    <h1 class="tk-title">${esc(t.content)}</h1>
    <div class="tk-actions">
      <button class="btn primary sm" data-act="progress"><i data-icon="pen"></i>${T('记录进展')}</button>
      <button class="btn sm" data-act="edit">${T('编辑')}</button>
      ${open ? `<button class="btn sm" data-act="complete"><i data-icon="check"></i>${T('标记完成')}</button><button class="btn sm" data-act="cancel">${T('取消任务')}</button>`
    : `<button class="btn sm" data-act="reopen"><i data-icon="undo"></i>${T('重新打开')}</button>`}
    </div>
    <div class="tk-facts"><span>${[['start', T('开始')], ['due', T('计划完成')], ['end', T('结束')], ['updated', T('更新')]].filter(([k]) => t[k]).map(([k, n]) => `${n} ${esc(tkText(t[k]))}`).join(' · ') || T('没有日期')}</span>
      ${relHtml ? '' : `<button class="link-btn" id="tk-rel-edit">${T('设置关系')}</button>`}
      <button class="link-btn" id="tk-fields-toggle">${tkFieldsOpen() ? T('收起详细信息') : T('详细信息')}</button></div>
    ${relHtml}
    <dl class="tk-fields${tkFieldsOpen() ? '' : ' hidden'}">${field('latest', true)}${field('owner', true)}${field('start')}${field('due')}${field('end')}${field('updated')}
      ${field('blockers', true)}${field('next', true)}${field('acceptance', true)}</dl>
    <div class="seg tk-dtabs"><button data-tab="story">${T('演进图')}</button><button data-tab="timeline">${T`变更记录 ${d.events.length}`}</button><button data-tab="history">${T('进展原文')}</button><button data-tab="mail">${T`关联邮件 ${d.links.length}`}</button></div>
    <div id="tk-tab" class="tk-tab"></div></div>`;
  renderIcons($('#tk-detail'));
  renderTaskTab(TK.tab);
}

function renderTaskTab(tab) {
  const prevOpen = tab === 'story' ? new Set($$('#tk-tab .tk-step.open[data-key]').map((el) => el.dataset.key)) : null;
  TK.tab = tab;
  const d = TK.detail;
  $$('#tk-detail .tk-dtabs button').forEach((b) => b.classList.toggle('on', b.dataset.tab === tab));
  let html = '';
  if (tab === 'story') {
    html = storyHtml(TK.story);
  } else if (tab === 'history') {
    const text = tkText(d.task.history);
    html = text ? `<div class="tk-history">${text.split('\n').map((line) => {
      const m = line.match(/^(\d{4}-\d{2}-\d{2})(.*)$/);
      return `<div>${m ? `<b>${esc(m[1])}</b>${esc(m[2])}` : esc(line) || '&nbsp;'}</div>`;
    }).join('')}</div>` : `<p class="muted">${T('还没有进展记录。')}</p>`;
  } else if (tab === 'mail') {
    const fresh = (d.newMails || []).map((m) => `<div class="tk-link new"><i data-icon="mail"></i><div class="tk-link-main"><b>${esc(m.subject || T('（无主题）'))}</b>
      <span class="muted small">${T`${esc(m.from || '')} · ${esc(m.date || '')} · 同一会话的新邮件，尚未关联`}</span></div>
      <button class="btn sm" data-open="${esc(m.id)}">${T('打开')}</button><button class="btn primary sm" data-use="${esc(m.id)}">${T('用这封更新')}</button></div>`).join('');
    html = (fresh ? `<h4 class="tk-sub">${T('有新邮件')}</h4>${fresh}<h4 class="tk-sub">${T('已关联')}</h4>` : '') + (d.links.length ? d.links.map((l) => `<div class="tk-link"><i data-icon="mail"></i><div class="tk-link-main"><b>${esc(l.subject || T('（无主题）'))}</b>
      <span class="muted small">${esc(l.date || '')}${l.source === 'archive' ? T(' · 本地存档') : ''}</span></div>
      <button class="btn sm" data-open="${esc(l.mid)}">${T('打开')}</button><button class="btn ghost sm" data-unlink="${esc(l.id)}">${T('取消关联')}</button></div>`).join('')
      : `<p class="muted">${T('还没有关联邮件。')}</p>`) + `<p class="muted small">${T('阅读邮件时，在「更多」菜单中选择「关联到任务…」。')}</p>`;
  } else {
    html = taskTimeline(d);
  }
  $('#tk-tab').innerHTML = html;
  if (prevOpen && prevOpen.size) $$('#tk-tab .tk-step[data-key]').forEach((el) => { if (prevOpen.has(el.dataset.key)) el.classList.add('open'); });
  renderIcons($('#tk-tab'));
}

// Field changes as label: old → new; for the history column only the added text.
function changeRows(changes) {
  const rows = Object.entries(changes || {}).map(([f, [a, b]]) => {
    a = tkText(a); b = tkText(b);
    if (f === 'history' && b.startsWith(a)) return `<div class="tk-change"><span class="tk-flabel">${TK_LABEL[f]}</span><span class="tk-new">+ ${esc(b.slice(a.length).replace(/^\n/, ''))}</span></div>`;
    if (f === 'status' || f === 'priority') { a = tkWord(a); b = tkWord(b); }
    return `<div class="tk-change"><span class="tk-flabel">${TK_LABEL[f] || esc(f)}</span>${a ? `<span class="tk-old">${esc(a)}</span><span class="tk-arrow">→</span>` : ''}<span class="tk-new">${b ? esc(b) : T('（清空）')}</span></div>`;
  });
  return rows.length ? `<div class="tk-changes">${rows.join('')}</div>` : '';
}

$('#tk-detail').addEventListener('click', async (e) => {
  const tab = e.target.closest('[data-tab]'); if (tab) { renderTaskTab(tab.dataset.tab); return; }
  const act = e.target.closest('[data-act]'); if (act) { taskAction(act.dataset.act); return; }
  const goto = e.target.closest('[data-goto]'); if (goto) { showTask(Number(goto.dataset.goto)); return; }
  if (e.target.closest('#tk-rel-edit')) { editRelations(); return; }
  if (e.target.closest('#tk-name-steps')) { nameSteps(TK.detail.task.id, true); return; }
  if (e.target.closest('#tk-fields-toggle')) {
    const open = !tkFieldsOpen();
    try { localStorage.setItem('hy-tk-fields', open ? '1' : '0'); } catch (err) { /* optional */ }
    const fields = $('#tk-detail .tk-fields'), btn = $('#tk-fields-toggle');
    MOTION.toggle(fields, open);
    if (btn) btn.textContent = open ? T('收起详细信息') : T('详细信息');
    return;
  }
  const step = e.target.closest('.tk-step-main'); if (step) { MOTION.shift(step.parentElement, () => step.closest('.tk-step').classList.toggle('open')); return; }
  const opener = e.target.closest('[data-open]'); if (opener) { api('openReader', { mid: opener.dataset.open }).catch(fail); return; }
  const use = e.target.closest('[data-use]'); if (use) { mailToTask([use.dataset.use], { target: TK.detail.task.id }); return; }
  const undo = e.target.closest('[data-undo]');
  if (undo) {
    if (!(await confirmDialog(T('撤销这一步'), T('把这一步改过的内容恢复原样（之后又被改过的字段保留新的值），并取消这一步带来的邮件关联。进展原文里保留原来的记录并注明已撤销，变更记录里记一条撤销；演进图里不再显示这一步。'), T('撤销')))) return;
    runChange(() => api('taskUndo', { seq: Number(undo.dataset.undo) }), T('已撤销'));
    return;
  }
  const unlink = e.target.closest('[data-unlink]');
  const accept = e.target.closest('[data-accept]'), reject = e.target.closest('[data-reject]');
  try {
    if (unlink) {
      const taskId = TK.detail.task.id;
      const link = (TK.detail.links || []).find((l) => String(l.id) === unlink.dataset.unlink);
      const mid = link ? link.mid : '';
      afterSave(await api('taskUnlink', { id: taskId, link: unlink.dataset.unlink }), true);
      toast(T('已取消关联'), { ms: 8000, action: mid ? { label: T('撤销'), run: async () => {
        try { await api('taskLink', { id: taskId, mid }); loadMailIndex(); if (S.local === 'tasks') loadTasks(); toast(T('已撤销')); } catch (err) { fail(err); }
      } } : null });
    } else if (accept || reject) {
      const seq = Number((accept || reject).dataset.accept || (accept || reject).dataset.reject);
      afterSave(await api('taskReview', { seq, accept: !!accept }), !!reject, accept ? T('已采纳建议') : '', seq);
    }
  } catch (err) { fail(err); if (err.code === 'TASK_CONFLICT') loadTasks(); }
});

// ---------------------------------------------------------------- 任务关系 (P1)
// 上级 / 依赖 #N live in 阻塞与依赖 (the backend reads them, tasks/plan.py): no extra column.
const REL_PARENT = /(?:上级|属于|父任务|母任务)\s*[:：]?\s*#\s*\d{1,5}/g;
const REL_DEPS = /(?:依赖|前置|等待|先完成)\s*[:：]?\s*(?:#\s*\d{1,5}\s*[、,，和及/]?\s*)+/g;
function relationsHtml(rel) {
  if (!rel) return '';
  const chip = (t) => `<a class="tk-rel-chip" data-goto="${t.id}" title="${esc(t.content)}">#${t.id}<span class="tk-rel-status s-${tkStatusClass(t.status)}">${esc(tkWord(t.status))}</span></a>`;
  const line = (label, items, extra = '') => items.length ? `<div class="tk-rel-line"><span class="tk-rel-label">${label}</span>${items.map(chip).join('')}${extra}</div>` : '';
  const roll = rel.rollup && rel.rollup.total ? `<span class="tk-rel-roll"><span style="width:${Math.round(100 * rel.rollup.done / rel.rollup.total)}%"></span></span><span class="muted small">${T`${rel.rollup.done}/${rel.rollup.total} 完成`}</span>` : '';
  const body = line(T('上级任务'), rel.parent ? [rel.parent] : []) + line(T('子任务'), rel.children, roll) +
    line(T('前置'), rel.deps, rel.waiting.length ? `<span class="muted small">${T`还有 ${rel.waiting.length} 条未完成`}</span>` : '') + line(T('后续'), rel.next) +
    (rel.missing.length ? `<div class="tk-rel-line"><span class="tk-rel-label">${T('无效')}</span><span class="muted small">${T`阻塞与依赖里写的 ${rel.missing.map((n) => '#' + n).join(T('、'))} 不存在`}</span></div>` : '');
  return body ? `<div class="tk-rel">${body}<button class="link-btn" id="tk-rel-edit">${T('设置关系')}</button></div>` : '';
}
async function editRelations() {
  const d = TK.detail, t = d.task, rel = d.relations || {};
  const v = await promptDialog({ title: T`设置关系 · #${t.id}`, okText: T('保存'),
    text: T('关系写在「阻塞与依赖」里（如「上级 #8」「依赖 #12、#13」），Excel 中同样可见。前置任务完成后，鸿雁会提示把受阻的后续任务改回进行中。'),
    body: `<div class="tk-form">${tkRow(T('上级任务'), `<input data-f="parent" type="text" value="${rel.parent ? '#' + rel.parent.id : ''}" placeholder="${T('例如 #8，没有就留空')}" spellcheck="false">`)}
      ${tkRow(T('前置任务'), `<input data-f="deps" type="text" value="${(rel.deps || []).map((x) => '#' + x.id).join('、')}" placeholder="${T('例如 #12、#13：它们完成后才能开始')}" spellcheck="false">`)}</div>`,
    collect: () => tkCollect($('#prompt')) });
  if (!v) return;
  const num = (s) => [...String(s).matchAll(/\d{1,5}/g)].map((m) => Number(m[0])).filter((n) => n !== t.id);
  const parent = num(v.parent)[0], deps = [...new Set(num(v.deps))];
  const rest = tkText(t.blockers).replace(REL_PARENT, '').replace(REL_DEPS, '').replace(/^[\s；;，,。]+|[\s；;，,]+$/g, '').replace(/([；;，,])\s*[；;，,]+/g, '$1');
  const blockers = [rest, parent ? `上级 #${parent}` : '', deps.length ? `依赖 ${deps.map((n) => '#' + n).join('、')}` : ''].filter(Boolean).join('；');
  if (blockers === tkText(t.blockers)) { toast(T('没有修改')); return; }
  runChange(() => api('taskUpdate', { id: t.id, rev: d.rev, fields: { blockers }, note: '设置任务关系' }), T`已更新 #${t.id} 的关系`);
}
function offerUnblock(items) {
  const names = items.map((u) => `#${u.id}`).join(T('、'));
  toast(T`前置任务已完成：${names} 不再受阻`, { ms: 15000, action: { label: T('改为进行中'), run: async () => {
    for (const u of items) {
      try { await api('taskUpdate', { id: u.id, rev: u.rev, fields: { status: '进行中' }, note: '前置任务已完成' }); }
      catch (err) { fail(err); }
    }
    toast(T`${names} 已改为进行中`); loadTasks();
  } } });
}

// ---------------------------------------------------------------- forms
function tkInput(k, value, opts = {}) {
  const v = tkText(value);
  if (k === 'priority') return `<select data-f="priority">${['', '高', '中', '低'].map((p) => `<option value="${p}"${p === v ? ' selected' : ''}>${tkWord(p) || T('（未定）')}</option>`).join('')}</select>`;
  if (k === 'status') {
    const list = opts.archived ? [v] : TK_OPEN;
    return `<select data-f="status"${opts.archived ? ' disabled' : ''}>${list.map((s) => `<option value="${esc(s)}"${s === v ? ' selected' : ''}>${esc(tkWord(s))}</option>`).join('')}</select>`;
  }
  if (TK_DATES.includes(k)) {
    const kept = v && !/^\d{4}-\d{2}-\d{2}$/.test(v);  // A date kept as text from Excel: shown, edited as text.
    return kept ? `<input data-f="${k}" type="text" value="${esc(v)}" title="${T('Excel 中按文字保存的日期；修改时请改成 年-月-日')}">` : `<input data-f="${k}" type="date" value="${esc(v)}">`;
  }
  if (TK_LONG.includes(k)) return `<textarea data-f="${k}" rows="${k === 'history' ? 8 : k === 'content' ? 3 : 2}" spellcheck="false">${esc(v)}</textarea>`;
  return `<input data-f="${k}" type="text" value="${esc(v)}" spellcheck="false">`;
}
const tkRow = (label, control, hint = '', req = false) => {
  const isReq = typeof req === 'object' ? !!req.req : !!req;
  const key = typeof req === 'object' ? (req.key || '') : '';
  const mark = (isReq || key) ? reqMark(isReq, key) : '';
  return `<label class="tk-frow"><span>${label}${mark}</span>${control}${hint ? `<em class="muted small">${hint}</em>` : ''}</label>`;
};
function tkValidDate(s) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(s || '').trim());
  if (!m) return false;
  const y = Number(m[1]), mo = Number(m[2]), d = Number(m[3]);
  const dt = new Date(y, mo - 1, d);
  return dt.getFullYear() === y && dt.getMonth() === mo - 1 && dt.getDate() === d;
}
function tkCheckDates(x, orig = {}) {
  for (const k of TK_DATES) {
    if (!(k in x)) continue;
    const val = String(x[k] || '').trim();
    if (val && val !== tkText(orig[k]) && !tkValidDate(val)) {
      return { message: T`「${TK_LABEL[k]}」日期格式无效，请使用 年-月-日。`, field: `[data-f="${k}"]` };
    }
  }
  if ('date' in x && String(x.date || '').trim() && !tkValidDate(x.date)) {
    return { message: T('日期格式无效，请使用 年-月-日。'), field: '[data-f="date"]' };
  }
  return '';
}
function tkBindRequired(dlg, opts = {}) {
  const statusEl = $('[data-f="status"]', dlg), blockerMark = $('[data-req-for="blockers"]', dlg);
  if (statusEl && blockerMark) {
    const syncBlocker = () => blockerMark.classList.toggle('hidden', !(statusEl.value === '受阻' && opts.wasStatus !== '受阻'));
    statusEl.addEventListener('change', syncBlocker); syncBlocker();
  }
  const histEl = $('[data-f="history"]', dlg), noteMark = $('[data-req-for="note"]', dlg);
  if (histEl && noteMark) {
    const syncNote = () => noteMark.classList.toggle('hidden', histEl.value === tkText(opts.origHistory));
    histEl.addEventListener('input', syncNote); syncNote();
  }
}
function tkCollect(dlg) {
  const out = {};
  $$('[data-f]', dlg).forEach((el) => { if (!el.disabled) out[el.dataset.f] = el.value; });
  return out;
}

// The steps this change just wrote, when all of them can be taken back; a new task cannot (its number stays).
async function undoSeqs(result, seq) {
  if (seq && result.ids && result.ids.length) {
    // An accepted change from Excel keeps its own place among the steps; an accepted AI suggestion is written as a new step.
    const d = await api('taskGet', { id: result.ids[0] }).catch(() => null), own = d && d.events.find((e) => e.seq === seq);
    if (own && own.review === 'confirmed') return (d.undoable || []).includes(seq) ? [seq] : [];
  }
  const ids = [...new Set(result.ids || [])], out = [];
  if (!ids.length || ids.length > 20 || (result.done && result.done.length !== ids.length)) return [];
  for (const id of ids) {
    const d = await api('taskGet', { id }).catch(() => null), top = d && d.events && d.events[0];
    if (!top || !(d.undoable || []).includes(top.seq)) return [];
    out.push(top.seq);
  }
  return out;
}
const undoTasks = (seqs) => runChange(async () => {
  let last;
  try {
    while (seqs.length) { last = await api('taskUndo', { seq: seqs[0] }); seqs.shift(); }
  } catch (err) { if (last) loadTasks(); throw err; }  // Some may be back already; the rest can be tried again.
  return last;
}, T('已撤销'));
async function afterSave(result, quiet, label, seq) {
  loadMailIndex();
  if (result && result.unblocked && result.unblocked.length) offerUnblock(result.unblocked);
  TK.story = null;
  const ex = result && result.export;
  const badExport = ex && ex.state && ex.state !== 'ok';
  if (!quiet && result && result.verify) {
    const seqs = label === T('已撤销') ? [] : await undoSeqs(result, seq);
    const msg = (label || T('已保存')) + (badExport ? T('；导出未完成，见任务列表上方的提示') : '');
    const el = toast(msg, { ms: 8000, error: !!badExport,
      action: seqs.length ? { label: T('撤销'), run: () => undoTasks(seqs) }
        : { label: T('核对'), run: () => showVerify(result) } });
    if (seqs.length && el) {
      const b = document.createElement('button');
      b.textContent = T('核对');
      b.onclick = () => { MOTION.leave(el); showVerify(result); };
      el.appendChild(b);
    }
  } else if (badExport) toast(T('已保存；导出未完成，见任务列表上方的提示'), { error: true });
  loadTasks();
}

function showVerify(result) {
  const v = result.verify, c = v.counts, ex = result.export || {};
  const live = TK.status && TK.status.mode === 'live';
  const exportText = ex.state === 'ok' ? (live ? T('已导出到任务文件夹：未完成任务.xlsx、已完成任务.xlsx、任务数据.json。请在任务文件夹中 git 提交。') : T('演练模式：已导出到鸿雁数据目录，任务文件夹没有改动。'))
    : ex.state === 'locked' ? T('还没有导出：Excel 正在打开任务文件。') : ex.state === 'in_use' ? T('还没有导出：任务文件被其他程序占用。')
    : ex.state === 'denied' ? T('还没有导出：没有写入任务文件夹的权限。') : ex.state === 'external' ? T('导出已暂停：任务文件在鸿雁之外被改过。') : ex.state === 'failed' ? T('导出没有成功。') : '';
  const table = v.open.length ? `<table class="tk-table"><thead><tr><th>${T('编号')}</th><th>${T('系统')}</th><th>${T('任务内容')}</th><th>${T('状态')}</th></tr></thead><tbody>${v.open.map((t) =>
    `<tr><td>#${t.id}</td><td>${esc(t.system)}</td><td>${esc(t.content)}</td><td>${tkStatus(t.status)}</td></tr>`).join('')}</tbody></table>` : `<p><b>${T('当前无未完成任务')}</b></p>`;
  const commit = live && ex.state === 'ok' && ex.message ? `<div class="tk-commit"><code>${esc(ex.message)}</code><button class="btn sm" id="tk-copy">${T('复制提交说明')}</button></div>` : '';
  promptDialog({ title: T('已保存并核验'), body: `<div class="tk-verify">
      <p>${T`重新读取任务库核对通过（${esc(v.at)}）。未完成`} <b>${c.open}</b> ${T`· 已完成 ${c.done} · 已取消 ${c.canceled} · 合计 ${c.total}`}</p>
      ${table}<p class="muted small">${exportText}</p>${commit}</div>`,
  onOpen: (dlg) => { const b = $('#tk-copy', dlg); if (b) b.onclick = () => copyText(ex.message, T('提交说明')); } });
}

// promptDialog submit: a missing required field shows in the dialog and keeps what was typed, instead of closing first.
const tkCheck = (rule) => (v) => { const err = rule(v); if (err) throw typeof err === 'string' ? { message: err } : err; };
const tkBlockerMissing = (v, was = '') => v.status === '受阻' && was !== '受阻' && !tkText(v.blockers).trim();
const TK_BLOCKER_MSG = T('改为「受阻」时请填写阻塞与依赖（必填）。');

async function runChange(call, label) {
  try { afterSave(await call(), false, label); return true; } catch (err) { fail(err); if (err.code === 'TASK_CONFLICT') loadTasks(); return false; }
}

async function taskAction(act) {
  const d = TK.detail, t = d.task, id = t.id, rev = d.rev, archived = !TK_OPEN.includes(t.status);
  if (act === 'progress') {
    const v = await promptDialog({ title: T`记录进展 · #${id}`, okText: T('保存'),
      body: `<div class="tk-form">${tkRow(T('日期'), `<input data-f="date" type="date" value="${tkToday()}">`, T('默认今天（沙特时间）'))}
        ${tkRow(T('进展'), `<textarea data-f="text" rows="4" spellcheck="false" placeholder="${T('这次确认的结果或问题（必填）')}"></textarea>`, '', true)}
        <label class="check"><input type="checkbox" id="tk-as-latest" checked> ${T('同时作为「最新进展」')}</label>
        ${archived ? '' : tkRow(T('状态'), tkInput('status', t.status)) + tkRow(T('下一步'), tkInput('next', t.next)) + tkRow(T('阻塞与依赖'), tkInput('blockers', t.blockers), '', { key: 'blockers' })}</div>`,
      onOpen: (dlg) => tkBindRequired(dlg, { wasStatus: t.status }),
      collect: () => ({ ...tkCollect($('#prompt')), latest: $('#tk-as-latest').checked }),
      submit: tkCheck((x) => (!x.text.trim() ? { message: T('请填写进展（必填）。'), field: '[data-f="text"]' }
        : tkBlockerMissing(x, t.status) ? { message: TK_BLOCKER_MSG, field: '[data-f="blockers"]' }
        : tkCheckDates(x))) });
    if (!v) return;
    const fields = {};
    for (const k of ['status', 'next', 'blockers']) if (k in v && v[k] !== tkText(t[k])) fields[k] = v[k];
    runChange(() => api('taskProgress', { id, rev, text: v.text, date: v.date, latest: v.latest, fields }), T`已记录 #${id} 的进展`);
  } else if (act === 'edit') {
    const keys = ['system', 'content', 'priority', 'status', 'latest', 'owner', 'start', 'due', 'end', 'updated', 'blockers', 'next', 'acceptance', 'history'];
    const v = await promptDialog({ title: T`编辑 · #${id}`, okText: T('保存'),
      body: `<div class="tk-form wide">${keys.map((k) => tkRow(TK_LABEL[k], tkInput(k, t[k], { archived }),
        k === 'history' ? T('只应在末尾追加；改动原有文字视为更正，需要填写依据') : '',
        k === 'content' ? true : k === 'blockers' ? { key: 'blockers' } : false)).join('')}
        ${tkRow(T('依据'), `<input data-f="note" type="text" spellcheck="false" placeholder="${T('这次修改的依据（选填；修改进展与历史记录时必填）')}">`, '', { key: 'note' })}</div>`,
      onOpen: (dlg) => tkBindRequired(dlg, { wasStatus: t.status, origHistory: t.history }),
      collect: () => tkCollect($('#prompt')),
      submit: tkCheck((x) => ('content' in x && !x.content.trim() ? { message: T('请填写任务内容（必填）。'), field: '[data-f="content"]' }
        : tkBlockerMissing(x, t.status) ? { message: TK_BLOCKER_MSG, field: '[data-f="blockers"]' }
        : 'history' in x && x.history !== tkText(t.history) && !x.note.trim() ? { message: T('修改「进展与历史记录」时请填写依据（必填）。'), field: '[data-f="note"]' }
        : tkCheckDates(x, t))) });
    if (!v) return;
    const note = v.note; delete v.note;
    const fields = Object.fromEntries(Object.entries(v).filter(([k, x]) => x !== tkText(t[k])));
    if (!Object.keys(fields).length) { toast(T('没有修改')); return; }
    runChange(() => api('taskUpdate', { id, rev, fields, note }), T`已保存 #${id}`);
  } else if (act === 'complete') {
    const v = await promptDialog({ title: T`标记完成 · #${id}`, okText: T('标记完成'), text: T('完成后归档到「已完成任务」，编号和历史保留。'),
      body: `<div class="tk-form">${tkRow(T('完成日期'), `<input data-f="date" type="date" value="${tkToday()}">`, T('没有指定时按今天（沙特时间）'))}
        ${tkRow(T('说明'), `<input data-f="note" type="text" spellcheck="false" placeholder="${T('交付结果或确认方（选填）')}">`)}</div>`,
      collect: () => tkCollect($('#prompt')),
      submit: tkCheck((x) => tkCheckDates(x)) });
    if (!v) return;
    runChange(() => api('taskComplete', { id, rev, date: v.date, note: v.note }), T`已标记 #${id} 完成`);
  } else if (act === 'cancel') {
    const v = await promptDialog({ title: T`取消任务 · #${id}`, okText: T('取消任务'), text: T('取消后归档到「已取消任务」，编号和历史保留。'),
      body: `<div class="tk-form">${tkRow(T('原因'), `<input data-f="reason" type="text" spellcheck="false" placeholder="${T('取消、移交或不再负责的原因（必填）')}">`, '', true)}
        ${tkRow(T('取消日期'), '<input data-f="date" type="date">', T('选填；不填则结束日期保持原样'))}</div>`,
      collect: () => tkCollect($('#prompt')),
      submit: tkCheck((x) => (!x.reason.trim() ? { message: T('请填写原因（必填）。'), field: '[data-f="reason"]' } : tkCheckDates(x))) });
    if (!v) return;
    runChange(() => api('taskCancel', { id, rev, reason: v.reason, date: v.date }), T`已取消 #${id}`);
  } else if (act === 'reopen') {
    const v = await promptDialog({ title: T`重新打开 · #${id}`, okText: T('重新打开'), text: T('任务回到「未完成任务」，编号和历史保留，结束日期清空。'),
      body: `<div class="tk-form">${tkRow(T('状态'), tkInput('status', '进行中'))}${tkRow(T('阻塞与依赖'), tkInput('blockers', t.blockers), '', { key: 'blockers' })}${tkRow(T('原因'), `<input data-f="reason" type="text" spellcheck="false" placeholder="${T('选填')}">`)}</div>`,
      onOpen: (dlg) => tkBindRequired(dlg, { wasStatus: t.status }),
      collect: () => tkCollect($('#prompt')),
      submit: tkCheck((x) => tkBlockerMissing(x, t.status) ? { message: TK_BLOCKER_MSG, field: '[data-f="blockers"]' } : '') });
    if (!v) return;
    runChange(() => api('taskReopen', { id, rev, status: v.status, reason: v.reason, blockers: v.blockers }), T`已重新打开 #${id}`);
  }
}

$('#tk-new').onclick = async () => {
  const keys = ['system', 'content', 'priority', 'status', 'owner', 'start', 'due', 'blockers', 'next', 'acceptance'];
  const v = await promptDialog({ title: T('新建任务'), okText: T('新建'), text: T('编号自动取最大编号加一。只填写确实知道的内容；不知道的留空，不会自动补。'),
    body: `<div class="tk-form wide">${keys.map((k) => tkRow(TK_LABEL[k], tkInput(k, k === 'owner' ? '用户本人' : k === 'status' ? '未开始' : ''), '',
      k === 'content' ? true : k === 'blockers' ? { key: 'blockers' } : false)).join('')}</div>`,
    onOpen: (dlg) => tkBindRequired(dlg, { wasStatus: '' }),
    collect: () => tkCollect($('#prompt')),
    submit: tkCheck((x) => (!x.content.trim() ? { message: T('请填写任务内容（必填）。'), field: '[data-f="content"]' }
      : tkBlockerMissing(x) ? { message: TK_BLOCKER_MSG, field: '[data-f="blockers"]' }
      : tkCheckDates(x))) });
  if (!v) return;
  try {
    const result = await api('taskCreate', { fields: v });
    const newId = result.ids && result.ids[0];
    if (newId) TK.selected = newId;
    TK.view = 'open'; afterSave(result, false, newId ? T`已新建任务 #${newId}` : T('已保存'));
  } catch (err) { fail(err); }
};

async function reviewPending() {
  try {
    const items = await api('tasksPending');
    if (!items.length) { toast(T('没有待审核的修改')); return; }
    const first = items[0];
    TK.selected = first.task; TK.tab = first.kind === 'suggested' ? 'story' : 'timeline'; TK.view = 'all'; await loadTasks();
    toast(T`共 ${items.length} 条待确认：逐条「采纳」或「不用」`);
  } catch (err) { fail(err); }
}

// ---------------------------------------------------------------- 筛选 and 问鸿雁
// Asking and changing tasks in words happens in the one 助理 sidebar (R2b), which takes the
// selected task along. Here only a keyword filter (no AI); a number alone opens that task.
const TK_OP = { progress: T('记录进展'), update: T('修改'), complete: T('标记完成'), cancel: T('取消任务'), reopen: T('重新打开'), create: T('新建任务') };

async function tkAiConsent() {
  try { if (localStorage.getItem('hy-tk-ai') === '1') return true; } catch (e) { /* optional */ }
  const ok = await confirmDialog(T('在任务中心使用 AI'), T('为了理解你的指令、为演进图起标题、从邮件生成任务，任务内容（以及你选中的邮件）会发送到「设置 → AI 助手」中配置的 AI 服务。AI 给出的修改在你确认之前不会执行。'), T('同意'));
  if (ok) try { localStorage.setItem('hy-tk-ai', '1'); } catch (e) { /* optional */ }
  return ok;
}

function clearTaskFilter() { TK.query = ''; TK.ids = null; $('#tk-filter').value = ''; }
let tkFilterTimer = 0;
$('#tk-filter').addEventListener('input', () => {
  clearTimeout(tkFilterTimer);
  tkFilterTimer = setTimeout(() => {
    const q = $('#tk-filter').value.trim();
    if (/^#?\s*\d{1,4}$/.test(q) || q === TK.query) return;  // A number waits for Enter.
    TK.query = q; TK.ids = null; loadTasks();
  }, 250);
});
$('#tk-filter').addEventListener('keydown', async (e) => {
  if (e.key === 'Escape' && e.target.value) { e.stopPropagation(); clearTaskFilter(); loadTasks(); return; }
  const number = e.key === 'Enter' && !e.isComposing && e.target.value.trim().match(/^#?\s*(\d{1,4})$/);
  if (!number) return;
  e.preventDefault(); clearTaskFilter(); TK.view = 'all'; TK.selected = Number(number[1]); TK.tab = 'story';
  await loadTasks();
  if (!TK.rows.some((r) => r.id === TK.selected)) toast(T`没有编号为 ${number[1]} 的任务`, { error: true });
});
$('#tk-ask').onclick = () => toggleChat();
$('#tk-report').onclick = () => Weekly.open();

// pick: the action's index when it gets a checkbox (each operation confirmed on its own).
function planItem(p, pick, on = true) {
  const box = pick === undefined ? '' : `<input type="checkbox" class="tk-pick" data-pick="${pick}"${on ? ' checked' : ''} title="${T('执行这一项')}">`;
  const head = `<div class="tk-ev-head">${box}<b>${TK_OP[p.op] || esc(p.op)}</b><span>${p.id ? '#' + p.id : ''}</span>
    ${p.op !== 'create' && p.content ? `<span class="tk-plan-what">${esc(p.content)}</span>` : ''}${p.status ? tkStatus(p.status) : ''}</div>`;
  const changes = p.changes && Object.keys(p.changes).length;
  const body = p.error ? `<div class="tk-bad">${T`不会执行：${esc(p.message || T('这项操作不符合任务规则。'))}`}</div>`
    : changes ? changeRows(p.changes) : `<div class="muted small">${T('没有需要修改的内容，不会执行。')}</div>`;
  return `<div class="tk-plan-item${p.error || !changes || !on ? ' off' : ''}">${head}${body}</div>`;
}

// 回复后提醒关闭任务: a reply or forward to mail linked to an open task (or of its conversation)
// went out (发后跟进, after.tasks); the toast offers 标记完成, which opens the usual dialog in 任务. Never by itself.
function tkShowClose(tasks, how) {
  for (const t of tasks) {
    toast(T`邮件已${how === 'forward' ? T('转发') : T('回复')}。任务 #${t.id}「${t.content.slice(0, 24)}」要关闭吗？`, { ms: 12000,
      action: { label: T('关闭任务'), run: () => tkCloseFromMail(t.id) } });
  }
}
async function tkCloseFromMail(id) {
  await openTask(id);
  for (let i = 0; i < 40 && !(TK.detail && TK.detail.task.id === id); i++) await new Promise((r) => setTimeout(r, 50));
  if (TK.detail && TK.detail.task.id === id && TK_OPEN.includes(TK.detail.task.status)) taskAction('complete');
}

// ---------------------------------------------------------------- 邮件 → 任务（AI）
function mailTaskItems(ids, m) {
  const one = ids.length === 1;
  return ['-', { label: one ? T('转为任务（AI）…') : T`转为任务（AI，${ids.length} 封）…`, icon: 'task-ai', run: () => mailToTask(ids) },
    ...(one ? [{ label: T('关联到任务…'), icon: 'tasks', run: () => linkMailToTask(m || { id: ids[0] }) }] : [])];
}

let mailTaskBusy = false;
function showBusyToast(text) {
  const el = toast(text, { ms: 600000 });
  el.insertAdjacentHTML('afterbegin', '<span class="tk-spin"></span>');
  return () => MOTION.leave(el);
}
async function mailToTask(ids, opts = {}) {
  if (mailTaskBusy) return;
  if (ids.length > 5) { toast(T('一次最多选择 5 封邮件转为任务'), { error: true }); return; }
  if (!(await tkAiConsent())) return;
  mailTaskBusy = true;
  let doneBusy = null;
  try {
    let target = opts.target || 'auto', text = '', history = [], allow = [];
    doneBusy = showBusyToast(T('正在阅读邮件并生成任务计划…'));
    for (const id of ids) {  // Bodies not downloaded yet come down now (without marking the mail read).
      if (!(S.message && S.message.id === id)) await api('openMessage', { mid: id, mark_read: false }).catch(() => {});
    }
    for (;;) {
      if (!doneBusy) doneBusy = showBusyToast(T('正在阅读邮件并生成任务计划…'));
      let plan;
      try {
        plan = await api('tasksFromMail', { mids: ids, target, text, history, allow });
      } catch (err) {
        doneBusy(); doneBusy = null;
        if (err.code === 'AI_ENCRYPTED_CONFIRM' && !allow.length
            && await confirmEncryptedAi(T('选中的邮件里有加密邮件。确认后，它解密后的内容会发送到 AI 服务用来生成任务计划，不会保存。'))) { allow = ids; continue; }
        if (err.code !== 'AI_ENCRYPTED_CONFIRM') fail(err);
        if (err.code === 'AI_NOT_CONFIGURED') openSettings('ai');
        return;
      }
      doneBusy(); doneBusy = null;
      history = [...history, ...(text ? [{ role: 'user', content: T('补充说明：') + text }] : []), { role: 'assistant', content: plan.raw }].slice(-8);
      let choice;
      for (;;) {
        choice = await showMailPlan(plan);
        if (!choice || !choice.draftNew) break;
        plan = { ...plan, target: 'new', actions: [mailDefaultCreate(plan)], preview: [{}] };
      }
      if (!choice) return;
      if (choice.retarget !== undefined) { target = choice.retarget; text = ''; history = []; continue; }
      if (choice.answer) { text = choice.answer; continue; }
      try {
        const result = await api('tasksCommandRun', { actions: choice.actions, text: plan.mails.map((m) => m.subject || T('（无主题）')).join(' / ') });
        if (result.failed.length) toast(T`${result.failed.length} 项没有执行`, { error: true });
        if (result.ids.length) { clearTaskFilter(); TK.selected = result.ids[result.ids.length - 1]; TK.view = 'all'; TK.tab = 'story'; }
        const label = result.ids.length === 1 ? T`已更新任务 #${result.ids[0]}` : T`已更新 ${result.ids.length} 条任务`;
        afterSave(result, false, label);
      } catch (err) { fail(err); }
      return;
    }
  } finally {
    if (doneBusy) doneBusy();
    mailTaskBusy = false;
  }
}

const TK_STRUCTURAL_ERRORS = new Set(['TASK_NOT_FOUND', 'TASK_PLAN_REF', 'TASK_STATUS_INVALID']);
const mailField = (label, control, full = false, req = false) => {
  const isReq = typeof req === 'object' ? !!req.req : !!req;
  const key = typeof req === 'object' ? (req.key || '') : '';
  const mark = (isReq || key) ? reqMark(isReq, key) : '';
  return `<label class="tk-plan-field${full ? ' full' : ''}"><span>${label}${mark}</span>${control}</label>`;
};

function mailDefaultCreate(plan) {
  const firstSubject = ((plan.mails && plan.mails[0] && plan.mails[0].subject) || '').trim();
  return {
    op: 'create',
    _fallback: true,
    fields: { system: '', content: firstSubject || '（无主题）', priority: '', status: '未开始', owner: '用户本人', start: '', due: '', blockers: '', next: '', acceptance: '' },
    mails: plan.mails || [],
  };
}

function mailActionEditor(action, prev, idx, multi) {
  const structural = !!(prev && prev.error && TK_STRUCTURAL_ERRORS.has(prev.error));
  const box = multi && !structural ? `<input type="checkbox" class="tk-pick" data-pick="${idx}" checked title="${T('执行这一项')}">` : '';
  const id = action.id || (prev && prev.id);
  const content = (prev && prev.content) || '';
  const status = (prev && prev.status) || '';
  const head = `<div class="tk-ev-head">${box}<b>${TK_OP[action.op] || esc(action.op)}</b><span>${action.op !== 'create' && id ? '#' + id : ''}</span>
    ${action.op !== 'create' && content ? `<span class="tk-plan-what">${esc(content)}</span>` : ''}${status ? tkStatus(status) : ''}</div>`;
  if (structural) {
    return `<div class="tk-plan-item off" data-idx="${idx}" data-editable="0">${head}<div class="tk-bad">${T`不会执行：${esc(prev.message || T('这项操作不符合任务规则。'))}`}</div></div>`;
  }
  const defs = (prev && prev.defaults) || [];
  const defNames = defs.map((k) => (k === 'date' ? T('进展日期') : TK_LABEL[k] || k)).join(T('、'));
  let note = '';
  let grid = '';
  if (action.op === 'create') {
    const f = action.fields || {};
    note = defNames ? T`未识别或缺失的字段已设为默认值（${esc(defNames)}），可直接修改。`
      : action._fallback ? T('已按邮件主题和默认值预填，可直接修改后创建。')
      : T('读取不到的信息已按默认值填写，不满意可直接修改。');
    const curStatus = TK_OPEN.includes(f.status) ? f.status : '未开始';
    const curPri = ['', '高', '中', '低'].includes(tkText(f.priority)) ? tkText(f.priority) : '';
    grid = [
      mailField(T('任务内容'), `<textarea data-f="content" rows="2" spellcheck="false" placeholder="${T('任务内容（必填）')}">${esc(tkText(f.content))}</textarea>`, true, true),
      mailField(T('系统'), `<input data-f="system" type="text" value="${esc(tkText(f.system))}" placeholder="${T('例如 BI、CRM（选填）')}" spellcheck="false">`),
      mailField(T('状态'), `<select data-f="status">${TK_OPEN.map((s) => `<option value="${esc(s)}"${s === curStatus ? ' selected' : ''}>${esc(tkWord(s))}</option>`).join('')}</select>`),
      mailField(T('优先级'), `<select data-f="priority">${['', '高', '中', '低'].map((p) => `<option value="${esc(p)}"${p === curPri ? ' selected' : ''}>${tkWord(p) || T('（未定）')}</option>`).join('')}</select>`),
      mailField(T('负责人／责任边界'), `<input data-f="owner" type="text" value="${esc(tkText(f.owner) || '用户本人')}" spellcheck="false">`),
      mailField(T('开始日期'), `<input data-f="start" type="date" value="${esc(tkText(f.start))}">`),
      mailField(T('计划完成日期'), `<input data-f="due" type="date" value="${esc(tkText(f.due))}">`),
      mailField(T('下一步'), `<input data-f="next" type="text" value="${esc(tkText(f.next))}" placeholder="${T('下一步计划（选填）')}" spellcheck="false">`, true),
      mailField(T('阻塞与依赖'), `<input data-f="blockers" type="text" value="${esc(tkText(f.blockers))}" placeholder="${T('阻塞与依赖（状态为受阻时必填）')}" spellcheck="false">`, true, { req: curStatus === '受阻', key: 'blockers' }),
      mailField(T('完成／验收标准'), `<input data-f="acceptance" type="text" value="${esc(tkText(f.acceptance))}" placeholder="${T('完成或验收标准（选填）')}" spellcheck="false">`, true),
      tkText(f.latest) ? mailField(T('最新进展'), `<input data-f="latest" type="text" value="${esc(tkText(f.latest))}" spellcheck="false">`, true) : '',
    ].join('');
  } else if (action.op === 'progress') {
    const f = action.fields || {};
    if (defNames) note = T`未识别的字段已按默认值处理（${esc(defNames)}），可直接修改。`;
    const curStatus = TK_OPEN.includes(f.status) ? f.status : '';
    grid = [
      mailField(T('进展日期'), `<input data-f="date" type="date" value="${esc(tkText(action.date))}">`),
      mailField(T('修改状态'), `<select data-f="status"><option value="">${T('（保持原状态）')}</option>${TK_OPEN.map((s) => `<option value="${esc(s)}"${s === curStatus ? ' selected' : ''}>${esc(tkWord(s))}</option>`).join('')}</select>`),
      mailField(T('进展内容'), `<textarea data-f="text" rows="3" spellcheck="false" placeholder="${T('进展内容（必填）')}">${esc(tkText(action.text))}</textarea>`, true, true),
      `<label class="tk-plan-check full"><input type="checkbox" data-f="latest"${action.latest !== false ? ' checked' : ''}><span>${T('同时作为「最新进展」')}</span></label>`,
      mailField(T('下一步'), `<input data-f="next" type="text" value="${esc(tkText(f.next))}" placeholder="${T('留空则不修改')}" spellcheck="false">`, true),
      mailField(T('阻塞与依赖'), `<input data-f="blockers" type="text" value="${esc(tkText(f.blockers))}" placeholder="${T('留空则不修改（改为受阻时必填）')}" spellcheck="false">`, true, { req: curStatus === '受阻' && status !== '受阻', key: 'blockers' }),
    ].join('');
  } else if (action.op === 'update') {
    const f = action.fields || {};
    const keys = Object.keys(f);
    if (prev && prev.error === 'TASK_BLOCKER_REQUIRED' && !keys.includes('blockers')) keys.push('blockers');
    if (defNames) note = T`未识别的字段已按默认值处理（${esc(defNames)}），可直接修改。`;
    grid = [
      ...keys.map((k) => mailField(TK_LABEL[k] || esc(k), tkInput(k, f[k] || ''), TK_LONG.includes(k),
        k === 'content' ? true : k === 'blockers' ? { req: f.status === '受阻' && status !== '受阻', key: 'blockers' } : false)),
      mailField(T('依据'), `<input data-f="note" type="text" value="${esc(tkText(action.note))}" placeholder="${keys.includes('history') ? T('修改历史记录时必填') : T('这次修改的依据（选填）')}" spellcheck="false">`, true, keys.includes('history')),
    ].join('');
  } else if (action.op === 'complete') {
    grid = [
      mailField(T('完成日期'), `<input data-f="date" type="date" value="${esc(tkText(action.date))}">`),
      mailField(T('说明'), `<input data-f="note" type="text" value="${esc(tkText(action.note))}" placeholder="${T('交付结果或确认方（选填）')}" spellcheck="false">`),
    ].join('');
  } else if (action.op === 'cancel') {
    grid = [
      mailField(T('原因'), `<input data-f="reason" type="text" value="${esc(tkText(action.reason))}" placeholder="${T('取消、移交或不再负责的原因（必填）')}" spellcheck="false">`, false, true),
      mailField(T('取消日期'), `<input data-f="date" type="date" value="${esc(tkText(action.date))}">`),
    ].join('');
  } else if (action.op === 'reopen') {
    const curStatus = TK_OPEN.includes(action.status) ? action.status : '进行中';
    grid = [
      mailField(T('状态'), `<select data-f="status">${TK_OPEN.map((s) => `<option value="${esc(s)}"${s === curStatus ? ' selected' : ''}>${esc(tkWord(s))}</option>`).join('')}</select>`),
      mailField(T('原因'), `<input data-f="reason" type="text" value="${esc(tkText(action.reason))}" placeholder="${T('选填')}" spellcheck="false">`),
    ].join('');
  }
  return `<div class="tk-plan-item" data-idx="${idx}" data-editable="1" data-was-status="${esc(status)}">${head}${note ? `<div class="tk-plan-note">${note}</div>` : ''}<div class="tk-plan-grid">${grid}</div></div>`;
}

function collectMailActions(dlg, items, previews) {
  const actions = [], errors = [];
  const pushErr = (message, box, sel) => errors.push({ message, field: sel ? $(sel, box) : box });
  $$('.tk-plan-item[data-idx]', dlg).forEach((box) => {
    if (box.dataset.editable !== '1') return;
    const pick = $('.tk-pick', box);
    if (pick && !pick.checked) return;
    const idx = Number(box.dataset.idx);
    const src = items[idx], prev = previews[idx] || {};
    const vals = {};
    $$('[data-f]', box).forEach((el) => { vals[el.dataset.f] = el.type === 'checkbox' ? el.checked : el.value; });
    const out = { op: src.op };
    if (src.id !== undefined) out.id = src.id;
    if (src.ref) out.ref = src.ref;
    if (src.mails) out.mails = src.mails;
    if (src.op === 'create') {
      const content = (vals.content || '').trim();
      if (!content) pushErr(T('请填写任务内容（必填）。'), box, '[data-f="content"]');
      const status = vals.status || '未开始';
      const blockers = (vals.blockers || '').trim();
      if (status === '受阻' && !blockers) pushErr(TK_BLOCKER_MSG, box, '[data-f="blockers"]');
      const fields = {};
      for (const k of ['system', 'content', 'priority', 'status', 'owner', 'start', 'due', 'blockers', 'next', 'acceptance', 'latest']) {
        if (k in vals) fields[k] = typeof vals[k] === 'string' ? vals[k].trim() : vals[k];
      }
      out.fields = fields;
      if (src.note) out.note = src.note;
    } else if (src.op === 'progress') {
      const text = (vals.text || '').trim();
      if (!text) pushErr(T('请填写进展（必填）。'), box, '[data-f="text"]');
      const fields = {};
      if (vals.status) fields.status = vals.status;
      if ((vals.next || '').trim()) fields.next = vals.next.trim();
      if ((vals.blockers || '').trim()) fields.blockers = vals.blockers.trim();
      if (fields.status === '受阻' && prev.status !== '受阻' && !fields.blockers) pushErr(TK_BLOCKER_MSG, box, '[data-f="blockers"]');
      out.text = text;
      out.date = vals.date || '';
      out.latest = !!vals.latest;
      out.fields = fields;
    } else if (src.op === 'update') {
      const fields = {};
      for (const [k, v] of Object.entries(vals)) if (k !== 'note') fields[k] = typeof v === 'string' ? v.trim() : v;
      if ('content' in fields && !fields.content) pushErr(T('请填写任务内容（必填）。'), box, '[data-f="content"]');
      if (fields.status === '受阻' && prev.status !== '受阻' && !(fields.blockers || '').trim()) pushErr(TK_BLOCKER_MSG, box, '[data-f="blockers"]');
      if ('history' in fields && !(vals.note || '').trim()) pushErr(T('修改「进展与历史记录」时请填写依据（必填）。'), box, '[data-f="note"]');
      out.fields = fields;
      out.note = (vals.note || '').trim();
    } else if (src.op === 'complete') {
      out.date = vals.date || '';
      out.note = (vals.note || '').trim();
    } else if (src.op === 'cancel') {
      const reason = (vals.reason || '').trim();
      if (!reason) pushErr(T('请填写原因（必填）。'), box, '[data-f="reason"]');
      out.reason = reason;
      out.date = vals.date || '';
    } else if (src.op === 'reopen') {
      out.status = vals.status || '进行中';
      out.reason = (vals.reason || '').trim();
    }
    actions.push(out);
  });
  if (!actions.length && !errors.length) errors.push({ message: T('请至少勾选一项要执行的操作。') });
  return { actions, errors };
}

function showMailPlan(plan) {
  const hasActions = plan.actions && plan.actions.length > 0;
  const canAutoCreate = plan.target === 'new' || (plan.target === 'auto' && !(plan.candidates && plan.candidates.length));
  const items = hasActions ? plan.actions : canAutoCreate ? [mailDefaultCreate(plan)] : [];
  const previews = hasActions ? (plan.preview || []) : items.map(() => ({}));
  const editableCount = items.filter((_, i) => !(previews[i] && previews[i].error && TK_STRUCTURAL_ERRORS.has(previews[i].error))).length;
  const multi = editableCount > 1;
  const mails = plan.mails.map((m) => `<li><b>${esc(m.subject || T('（无主题）'))}</b> <span class="muted small">${esc(m.from || '')} · ${esc(m.date || '')}</span></li>`).join('');
  const on = (t) => (String(plan.target) === String(t) ? ' on' : '');
  const targets = `<div class="tk-targets"><span class="muted small">${T('改为：')}</span><button class="btn sm${on('auto')}" data-target="auto">${T('由 AI 判断')}</button>
    <button class="btn sm${on('new')}" data-target="new">${T('新建任务')}</button>
    ${plan.candidates.map((c) => `<button class="btn sm${on(c.id)}" data-target="${c.id}" title="${esc(c.content)}">${T`更新 #${c.id}`}</button>`).join('')}
    <input type="text" id="tk-target-id" placeholder="${T('其他编号')}" inputmode="numeric"><button class="btn sm" data-target="typed">${T('更新')}</button>
    ${!items.length ? `<button class="btn sm primary" id="tk-draft-new">${T('直接按默认值填表新建')}</button>` : ''}</div>`;
  const qTitle = editableCount ? T('AI 提示确认（可直接修改下方默认值，或补充后重新生成）：') : T('需要你补充：');
  const questions = plan.questions.length ? `<div class="tk-questions"><b>${qTitle}</b><ul>${plan.questions.map((q) => `<li>${esc(q)}</li>`).join('')}</ul>
    <textarea id="tk-answer" rows="2" spellcheck="false" placeholder="${T('在这里补充信息')}"></textarea><div class="row-gap"><button class="btn sm primary" id="tk-answer-go">${T('按补充重新生成')}</button></div></div>` : '';
  const empty = !items.length && !plan.reply && !plan.questions.length
    ? `<p class="muted">${T('AI 没有给出可以执行的操作。可以在上面点「直接按默认值填表新建」，或选择目标后让 AI 重新生成。')}</p>` : '';
  return promptDialog({ title: editableCount ? T('从邮件生成任务操作') : T('还不能执行'), okText: editableCount > 1 ? T`确认执行 ${editableCount} 项` : T('确认执行'),
    body: `<div class="tk-plan"><ul class="tk-mails">${mails}</ul>${targets}${empty}${plan.reply ? `<p>${esc(plan.reply)}</p>` : ''}${questions}
      ${items.map((a, i) => mailActionEditor(a, previews[i], i, multi)).join('')}</div>`,
    collect: editableCount ? () => collectMailActions($('#prompt'), items, previews) : null,
    submit: editableCount ? (res) => { if (res.errors.length) throw res.errors[0]; return { run: true, actions: res.actions }; } : null,
    onOpen: (dlg, done) => {
      $$('.tk-plan-item[data-editable="1"]', dlg).forEach((box) => tkBindRequired(box, { wasStatus: box.dataset.wasStatus || '' }));
      $$('[data-target]', dlg).forEach((b) => (b.onclick = () => {
        let t = b.dataset.target;
        if (t === 'typed') {
          t = $('#tk-target-id', dlg).value.trim().replace(/^#/, '');
          if (!/^\d+$/.test(t)) { showFormError($('#prompt-body'), $('#prompt-error'), T('请输入有效的任务编号。'), '#tk-target-id'); return; }
        }
        done({ retarget: /^\d+$/.test(t) ? Number(t) : t });
      }));
      const tid = $('#tk-target-id', dlg);
      if (tid) tid.onkeydown = (e) => {
        if (e.key === 'Enter' && !e.isComposing) { e.preventDefault(); e.stopPropagation(); const b = $('[data-target="typed"]', dlg); if (b) b.click(); }
      };
      const draftBtn = $('#tk-draft-new', dlg);
      if (draftBtn) draftBtn.onclick = () => done({ draftNew: true });
      const go = $('#tk-answer-go', dlg);
      if (go) go.onclick = () => {
        const a = $('#tk-answer', dlg).value.trim();
        if (!a) { showFormError($('#prompt-body'), $('#prompt-error'), T('请先填写补充说明。'), '#tk-answer'); return; }
        done({ answer: a });
      };
      $$('.tk-pick', dlg).forEach((c) => (c.onchange = () => {
        const box = c.closest('.tk-plan-item');
        if (box) box.classList.toggle('off', !c.checked);
        const n = $$('.tk-pick:checked', dlg).length;
        const okBtn = $('#prompt-ok');
        if (okBtn) okBtn.textContent = n > 1 ? T`确认执行 ${n} 项` : T('确认执行');
      }));
    } });
}

// #编号 chips beside linked mail in the list and the reader; a click opens the task.
TK.mailIndex = {};
async function loadMailIndex() {
  try { TK.mailIndex = await api('tasksMailIndex'); } catch (e) { TK.mailIndex = {}; }
  decorateMailChips();
  if (S.message) decorateReaderChips(S.message);
}
const tkChips = (mid) => (TK.mailIndex[mid] || []).map((id) => `<span class="tk-chip" data-task="${id}" title="${T`已关联任务 #${id}，点击打开`}">#${id}</span>`).join('');
function decorateMailChips() {
  $$('#mail-list .row[data-id]').forEach((row) => {
    const old = $('.tk-chips', row), chips = tkChips(row.dataset.id), line = $('.line1', row);
    if (!old && !chips) return;
    if (old) old.remove();
    if (chips && line) line.insertAdjacentHTML('beforeend', `<span class="tk-chips">${chips}</span>`);
  });
}
function decorateReaderChips(m) {
  const old = $('#r-tk-chips'); if (old) old.remove();
  const chips = m && tkChips(m.id);
  if (chips) $('#r-subject').insertAdjacentHTML('beforeend', `<span id="r-tk-chips" class="tk-chips">${chips}</span>`);
}
const _tkRenderList = renderList;
renderList = function (...args) { const r = _tkRenderList(...args); decorateMailChips(); return r; };
const _tkRenderMessage = renderMessage;
renderMessage = function (m) { const r = _tkRenderMessage(m); decorateReaderChips(m); return r; };
document.addEventListener('click', async (e) => {
  const chip = e.target.closest('.tk-chip[data-task]'); if (!chip) return;
  e.stopPropagation(); e.preventDefault();
  if (POPOUT) return;
  clearTaskFilter(); TK.view = 'all'; TK.selected = Number(chip.dataset.task); TK.tab = 'story';
  await openTasks();
}, true);

// ---------------------------------------------------------------- mail links
async function linkMailToTask(m) {
  let rows;
  try { rows = (await api('tasksOverview', { view: 'open' })).rows; } catch (err) { fail(err); return; }
  if (!rows.length) { toast(T('当前没有未完成任务')); return; }
  // fuzzy: every space-separated word must hit, as a substring (score 2) or as characters in order (score 1)
  const score = (r, words) => {
    const hay = `#${r.id} ${r.system} ${r.content}`.toLowerCase();
    let s = 0;
    for (const w of words) {
      if (hay.includes(w)) { s += 2; continue; }
      let i = 0; for (const ch of hay) if (ch === w[i]) i++;
      if (i < w.length) return 0;
      s += 1;
    }
    return s || 1;
  };
  let shown = rows, at = 0;
  const list = (q) => {
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    shown = rows.map((r) => [r, score(r, words)]).filter(([, s]) => s).sort((a, b) => b[1] - a[1]).map(([r]) => r);
    at = 0;
    return shown.length ? shown.map((r, i) => `<button type="button" class="tk-pick-row${i ? '' : ' on'}" data-id="${r.id}"><b>#${r.id}</b><span class="tk-sys">${esc(r.system)}</span><span class="tk-pick-text">${esc(r.content)}</span>${tkStatus(r.status)}</button>`).join('')
      : `<p class="muted small">${T('没有匹配的任务')}</p>`;
  };
  const id = await promptDialog({ title: T('关联到任务'), text: m.subject || '', body: `<div class="tk-form"><input id="tk-pick-q" type="search" placeholder="${T('搜索：编号、系统或内容（支持模糊，↑↓ 选择，回车确认）')}" spellcheck="false" autocomplete="off"><div id="tk-pick" class="tk-pick-list">${list('')}</div></div>`,
    onOpen: (dlg, done) => {
      const q = $('#tk-pick-q', dlg), box = $('#tk-pick', dlg);
      const move = (d) => {
        const bs = box.querySelectorAll('.tk-pick-row'); if (!bs.length) return;
        bs[at].classList.remove('on'); at = (at + d + bs.length) % bs.length;
        bs[at].classList.add('on'); bs[at].scrollIntoView({ block: 'nearest' });
      };
      q.oninput = () => { box.innerHTML = list(q.value.trim()); };
      q.onkeydown = (e) => {
        if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); move(e.key === 'ArrowDown' ? 1 : -1); }
        else if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); if (shown[at]) done(shown[at].id); }
      };
      box.onclick = (e) => { const b = e.target.closest('[data-id]'); if (b) done(Number(b.dataset.id)); };
    } });
  if (!id) return;
  try { await api('taskLink', { id, mid: m.id }); toast(T`已关联到任务 #${id}`); loadMailIndex(); if (S.local === 'tasks') loadTasks(); } catch (err) { fail(err); }
}

// ---------------------------------------------------------------- settings
function taskStatusText(st) {
  const c = st.counts;
  const mode = { off: T('还没有导入。'), trial: T('演练模式：任务文件夹只读，修改导出到鸿雁数据目录。'), live: T('正式使用：鸿雁是唯一写入方，每次修改后导出到任务文件夹。') }[st.mode];
  const counts = st.mode === 'off' ? '' : T` 未完成 ${c.open} · 已完成 ${c.done} · 已取消 ${c.canceled} · 合计 ${c.total}。`;
  const imported = st.lastImport ? T` 上次导入 ${st.lastImport.at}。` : '';
  return mode + counts + imported;
}
function applyTaskStatus(st) {
  TK.status = st;
  if (!$('#tasks-folder').dataset.edited) setPath($('#tasks-folder'), st.folder);
  const hasFolder = !!(st.folder || $('#tasks-folder').dataset.path);
  $('#tasks-pick').classList.toggle('hidden', st.mode === 'live');
  $('#tasks-status').textContent = taskStatusText(st);
  $('#tasks-import').classList.toggle('hidden', st.mode === 'live' || !hasFolder);
  $('#tasks-compare').classList.toggle('hidden', st.mode !== 'trial');
  $('#tasks-stop').classList.toggle('hidden', st.mode !== 'live');
  $('#tasks-export-now').classList.toggle('hidden', st.mode === 'off');
  $('#tasks-restore').classList.toggle('hidden', !hasFolder);
  $('#tasks-export-sec').classList.toggle('hidden', st.mode === 'off' && !hasFolder);
  if (TK.counts == null && st.counts) { TK.counts = st.counts; renderTasksNav(); }
}
async function saveTaskFolder() {  // Only a folder the user picked (not a field still loading).
  const box = $('#tasks-folder');
  if (!box.dataset.edited) return;
  delete box.dataset.edited;
  applyTaskStatus(await api('tasksSetFolder', { folder: box.dataset.path || '' }));
}
function openTaskSettings() { openSettings('tasks'); }
const _tasksOpenSettings = openSettings;
openSettings = function (...args) { const r = _tasksOpenSettings(...args); api('tasksStatus').then(applyTaskStatus).catch(() => {}); return r; };
$('#tasks-pick').onclick = async () => {
  const folder = await api('pickFolder', { title: T('选择任务文件夹（其中有 未完成任务.xlsx 和 已完成任务.xlsx）') }).catch(fail);
  if (folder) { setPath($('#tasks-folder'), folder); $('#tasks-folder').dataset.edited = '1'; saveTaskFolder().catch(fail); }
};

function reportBody(p) {
  const r = p.report, s = r.sheets;
  const list = (ids) => ids.length ? ids.slice(0, 12).map((i) => `#${i}`).join(T('、')) + (ids.length > 12 ? T` 等 ${ids.length} 条` : '') : '';
  const lines = [
    `${T`未完成任务 ${s['未完成任务'].count} 条 · 已完成任务 ${s['已完成任务'].count} 条 · 已取消任务 ${s['已取消任务'].count} 条 · 合计`} <b>${r.total}</b>`,
    r.duplicates.length ? `<span class="tk-bad">${T`编号重复：${list(r.duplicates)}`}</span>` : T('编号唯一，没有重复'),
    r.mismatch.length ? `<span class="tk-bad">${T`状态与所在工作表不符：${list(r.mismatch)}`}</span>` : T('状态与所在工作表一致'),
    r.badRows.length ? `<span class="tk-bad">${T`编号无法识别的行：${esc(r.badRows.slice(0, 8).join(T('、')))}`}</span>` : '',
    p.ok ? T('往返校验通过：导出后再读回，所有任务逐格一致') : `<span class="tk-bad">${T`往返校验有 ${p.differenceCount} 处不一致：${esc(p.differences.slice(0, 8).map((d) => (d.id ? '#' + d.id + ' ' : '') + (TK_LABEL[d.field] || d.field)).join(T('、')))}`}</span>`,
  ].filter(Boolean);
  const notes = [
    r.isoDates ? T`${r.isoDates} 个日期单元格是 ISO 文本格式，导出时改为普通日期（显示不变）` : '',
    r.textDates.length ? T`按文字保存的日期：${list(r.textDates)}（原样保留）` : '',
    r.typed ? T`${r.typed} 个文字列单元格是数字等其他类型（原样保留）` : '',
    r.spaces ? T`${r.spaces} 个单元格首尾有空格（原样保留）` : '',
    r.dateOrder.length ? T`开始日期晚于计划/结束日期：${list(r.dateOrder)}（原样保留，不推算）` : '',
    r.noEnd['已完成'].length ? T`已完成但没有结束日期：${list(r.noEnd['已完成'])}（原样保留）` : '',
    r.noEnd['已取消'] ? T`${r.noEnd['已取消']} 条已取消任务没有结束日期（原样保留）` : '',
    r.placeholders.length ? T`只有编号的占位行（不导入）：${list(r.placeholders)}` : '',
    T('第 2 行说明改为「由鸿雁任务中心导出：请在鸿雁中修改，不要直接编辑本文件。」'),
  ].filter(Boolean);
  return `<div class="tk-verify"><ul class="tk-report">${lines.map((l) => `<li>${l}</li>`).join('')}</ul>
    <p class="muted small">${T('格式说明：')}</p><ul class="tk-report muted small">${notes.map((l) => `<li>${l}</li>`).join('')}</ul></div>`;
}

$('#tasks-check').onclick = async () => {
  try {
    await saveTaskFolder();
    const p = await api('tasksImportPreview');
    const go = await promptDialog({ title: T('检查任务工作簿'), text: p.ok ? T('检查通过。先导入为演练：任务文件夹不会被修改，可以在鸿雁中随意试用。') : T('检查没有通过，不能导入。'),
      body: reportBody(p), okText: T('导入为演练'), collect: p.ok ? () => true : null });
    if (!go) return;
    const res = await api('tasksImport', { mode: 'trial' });
    applyTaskStatus(res.status);
    toast(T`已导入 ${res.status.counts.total} 条任务（演练）`);
    $('#settings').classList.add('hidden'); TK.view = 'open'; openTasks();
  } catch (err) { fail(err); }
};
$('#tasks-live').onclick = async () => {
  try {
    await saveTaskFolder();
    const p = await api('tasksImportPreview');
    const go = await promptDialog({ title: T('切换为正式'), text: p.ok
      ? T('鸿雁将重新读取任务文件夹中的两份工作簿（演练中的修改会被替换），校验通过后成为唯一写入方，并立即导出 未完成任务.xlsx、已完成任务.xlsx 和 任务数据.json 到任务文件夹。切换前请先在任务文件夹中 git 提交当前状态；切换后请不要再用 Excel 或 ChatGPT 修改这两份文件。')
      : T('检查没有通过，不能切换。'), body: reportBody(p), okText: T('切换为正式'), collect: p.ok ? () => true : null });
    if (!go) return;
    const res = await api('tasksImport', { mode: 'live' });
    applyTaskStatus(res.status);
    $('#settings').classList.add('hidden'); TK.view = 'open';
    await openTasks();
    showVerify(res);
  } catch (err) { fail(err); }
};
$('#tasks-stop').onclick = async () => {
  if (!(await confirmDialog(T('停用正式模式'), T('鸿雁将不再写入任务文件夹（那里的 Excel 是最后一次导出的状态，可以继续用 Excel 维护）。鸿雁中的任务保留，之后可以重新检查并导入。'), T('停用'), true))) return;
  try { applyTaskStatus(await api('tasksStopLive')); loadTasks(); toast(T('已停用正式模式')); } catch (err) { fail(err); }
};
$('#tasks-export-now').onclick = async () => {
  try { const ex = await api('tasksExport'); toast(ex.state === 'ok' ? T('已导出') : T`未能导出：${taskExportReason(ex.state)}`, { error: ex.state !== 'ok' }); applyTaskStatus(await api('tasksStatus')); } catch (err) { fail(err); }
};
$('#tasks-compare').onclick = async () => {
  try {
    const r = await api('tasksCompare');
    const f = r.folderCounts;
    const diffs = r.differences.map((d) => `<li>#${d.id} ${d.field === 'missing' ? T('只在鸿雁中') : d.field === 'extra' ? T('只在 Excel 中') : esc(TK_LABEL[d.field] || d.field)}</li>`).join('');
    promptDialog({ title: T('对照 Excel'), text: r.count ? T`鸿雁与任务文件夹中的工作簿有 ${r.count} 处不同：` : T('鸿雁与任务文件夹中的工作簿完全一致。'),
      body: `<div class="tk-verify"><p class="muted small">${T`Excel：未完成 ${f['未完成任务']} · 已完成 ${f['已完成任务']} · 已取消 ${f['已取消任务']}；鸿雁：未完成 ${r.counts.open} · 已完成 ${r.counts.done} · 已取消 ${r.counts.canceled}`}</p>${diffs ? `<ul class="tk-report">${diffs}</ul>` : ''}</div>` });
  } catch (err) { fail(err); }
};
$('#tasks-restore').onclick = async () => {
  if (!(await confirmDialog(T('从 任务数据.json 恢复'), T('用任务文件夹中的 任务数据.json 替换鸿雁中的全部任务和时间线（例如换了电脑）。当前任务库会先备份。恢复后进入正式模式。'), T('恢复'), true))) return;
  try {
    await saveTaskFolder();
    const res = await api('tasksRestore', { mode: 'live' });
    applyTaskStatus(res.status); $('#settings').classList.add('hidden'); await openTasks(); showVerify(res);
  } catch (err) { fail(err); }
};

// ---------------------------------------------------------------- 自动更新（新邮件）
// New mail in the conversation of an unfinished task: its body is downloaded (not marked read),
// then the AI reads it. Progress it is sure belongs to the task is written at once; doubt and
// status changes wait as suggestions; mail about another matter is left alone.
// Only after the user agreed to AI in the task center; nothing runs when the AI is not set up.
let tkAutoBusy = false;
async function autoMail() {
  let agreed = false;
  try { agreed = localStorage.getItem('hy-tk-ai') === '1'; } catch (e) { /* optional */ }
  if (tkAutoBusy || !agreed || POPOUT) return;
  tkAutoBusy = true;
  const applied = [], suggested = [];
  try {
    const ai = await api('aiSettings').catch(() => null);
    if (!ai || !ai.ready) return;
    for (const item of await api('tasksNewMail')) {  // One item per task: its new mails are read together.
      for (const mid of item.mids) await api('openMessage', { mid, mark_read: false }).catch(() => {});
      try {
        const r = await api('tasksAutoMail', { task: item.task, mids: item.mids });
        applied.push(...r.applied); suggested.push(...r.suggested);
      } catch (e) { break; }  // AI unavailable: the next round tries again.
    }
  } catch (e) { /* the next round tries again */ } finally { tkAutoBusy = false; }
  if (!applied.length && !suggested.length) return;
  const ids = [...new Set([...applied, ...suggested])];
  toast(T`根据新邮件：${applied.length ? T`已更新 ${[...new Set(applied)].map((i) => '#' + i).join(T('、'))} 的进展` : ''}${applied.length && suggested.length ? T('；') : ''}${suggested.length ? T`${suggested.length} 条修改待你确认` : ''}`,
    { ms: 10000, action: { label: T('查看'), run: () => { clearTaskFilter(); TK.view = 'all'; TK.selected = ids[0]; TK.tab = 'story'; openTasks(); } } });
  loadMailIndex();
  if (S.local === 'tasks') loadTasks(); else api('tasksStatus').then((st) => { TK.status = st; TK.counts = st.counts; renderTasksNav(); }).catch(() => {});
}
setInterval(autoMail, 3 * 60 * 1000);

// On start: the open count beside 任务 in the sidebar.
const _tasksEnterApp = enterApp;
enterApp = async function (...args) {
  const r = await _tasksEnterApp(...args);
  api('tasksStatus').then((st) => {
    TK.status = st; TK.counts = st.counts; renderTasksNav();
    if (st.mode !== 'off') { loadMailIndex(); setTimeout(autoMail, 20000); }
  }).catch(() => {});
  return r;
};
