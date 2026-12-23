'use strict';
/* 鸿雁 · 工作记忆 (M2) and its uses (M3). The 理解层 remembers the facts of the user's projects
   (backend memory_*); here: the reader's 「这个项目最近」 and task candidate, the project's
   timeline with corrections, 本周你需要知道的 (on 今天 → 本周概括), 在等别人 with 起草跟进,
   the person popover's extra lines and the project list in 设置 → AI 助手. Facts are plain
   text only (esc). Loaded after understand.js and contacts.js. */

const MEM = { recent: new Map(), week: 0, brief: null, weekAll: new Set(), pending: new Map() };  // recent: project -> memoryRecent result (or a promise)
// brief: the AI summary of the week shown ({key, data | loading | failed}); weekAll: projects showing every fact
const MEM_TYPE = { status: T('进展'), decision: T('决定'), owner: T('分工'), date: T('日期'), other: T('其他') };
function memReset() { MEM.recent.clear(); }
function memRecent(project) {
  if (!MEM.recent.has(project)) MEM.recent.set(project, api('memoryRecent', { project }).catch(() => ({ project: '', facts: [], pending: 0 })));
  return MEM.recent.get(project);
}

// ---------------------------------------------------------------- the reader: 这个项目最近, task candidate, 催办
const _memRenderUcStrip = renderUcStrip;
renderUcStrip = function (m) { MOTION.shift($('#r-banners').parentElement, () => drawMemStrip(m)); };
function drawMemStrip(m) {
  _memRenderUcStrip(m);
  const old = $('#mem-strip'); if (old) old.remove();
  if (!ucOn() || !m || m.imported) return;
  const box = document.createElement('div'); box.id = 'mem-strip'; box.className = 'mem-strip';
  const wait = UC.wait && UC.wait.get(m.id);
  const c = UC.cards.get(m.id);
  const lines = [];
  if (wait) {
    lines.push(`<div class="mem-line wait"><i data-icon="clock"></i><span class="uc-text">${T`已等 ${wait.waiting} 天没有回复${wait.toNames ? T`（${esc(wait.toNames)}）` : ''}`}</span>` +
      `<button class="btn ghost" data-mem="follow" title="${T('用 AI 起草一封礼貌的跟进邮件（全部回复，由你检查后发送）')}">${T('起草跟进')}</button>` +
      `<button class="btn ghost" data-mem="nofollow" title="${T('从「在等别人」中移除')}">${T('不用跟进')}</button></div>`);
  }
  // 阅读条合并 (R1b): one strip above the mail. The task candidate is a button on it; 这个项目最近
  // opens from its project name and stays open (or closed) for the next mail.
  const strip = $('#uc-strip');
  const linked = typeof TK !== 'undefined' && TK.mailIndex && (TK.mailIndex[m.id] || []).length;
  if (c && c.task && !linked) {
    const title = T`可能与任务 #${c.task} 有关${c.why ? T('：') + c.why : ''}。点击把这封邮件关联到这条任务`;
    if (strip) $('[data-uc="menu"]', strip).insertAdjacentHTML('beforebegin', `<button class="btn ghost" data-mem="link" title="${esc(title)}">${T`关联 #${c.task}`}</button>`);
    else lines.push(`<div class="mem-line"><i data-icon="tasks"></i><span class="uc-text muted">${esc(title)}</span><button class="btn ghost" data-mem="link">${T('关联')}</button></div>`);
  }
  const chip = strip && S.prefs.memoryFacts && $('.uc-project', strip);  // R3c: no facts kept, nothing to open.
  if (chip) {
    chip.classList.add('link'); chip.classList.toggle('on', memRecentOpen());
    chip.title = memRecentOpen() ? T('收起「这个项目最近」') : T('看这个项目最近的情况');
    chip.onclick = () => { memRecentOpen(!memRecentOpen()); renderUcStrip(m); };
  }
  const token = MEM.strip = (MEM.strip || 0) + 1;
  const draw = (recent) => {
    if (token !== MEM.strip || !S.message || S.message.id !== m.id) return;  // Another mail, or drawn again since.
    const extra = recent && recent.facts.length ? `<div class="mem-line recent" data-mem="timeline" title="${T`点击查看「${esc(recent.project)}」的全部记忆`}"><i data-icon="spark"></i>` +
      `<span class="uc-text"><b>${T('这个项目最近：')}</b>${recent.facts.map((f) => esc(f.text)).join(T('；'))}</span>` +
      (recent.pending ? `<span class="uc-due late">${T`${recent.pending} 条待确认`}</span>` : '') + '</div>' : '';
    MOTION.shift($('#r-banners').parentElement, () => {
      box.innerHTML = lines.join('') + extra;
      if (!box.innerHTML) box.remove();
      else if (!box.isConnected) ($('#uc-strip') || $('#r-banners')).after(box);
    });
    renderIcons(box);
    $$('[data-mem]', box).forEach((b) => (b.onclick = () => ({
      follow: () => memFollowup(m), nofollow: () => memNoFollow(m.id),
      link: () => api('taskLink', { id: c.task, mid: m.id }).then(() => { toast(T`已关联到任务 #${c.task}`); if (typeof loadMailIndex === 'function') loadMailIndex(); renderUcStrip(m); }).catch(fail),
      timeline: () => memTimeline(recent.project),
    }[b.dataset.mem])()));
  };
  draw(null);
  if (strip) $$('[data-mem="link"]', strip).forEach((b) => (b.onclick = () =>
    api('taskLink', { id: c.task, mid: m.id }).then(() => { toast(T`已关联到任务 #${c.task}`); if (typeof loadMailIndex === 'function') loadMailIndex(); renderUcStrip(m); }).catch(fail)));
  if (c && c.project && S.prefs.memoryFacts && memRecentOpen()) memRecent(c.project).then(draw);
}
function memRecentOpen(open) {
  try { if (open !== undefined) localStorage.setItem('hy-mem-recent', open ? '1' : '0'); return localStorage.getItem('hy-mem-recent') === '1'; }
  catch (e) { return MEM.recentOpen = open === undefined ? !!MEM.recentOpen : open; }
}

async function memFollowup(m) {
  const ai = await api('aiSettings').catch(() => null);  // No AI: the reply opens for the user to write.
  await startCompose('reply_all', m.id, {}, null, ai && ai.ready ? { then: { method: 'draftReply', params: { mid: m.id,
    idea: '跟进：这是我之前发出的邮件，对方几天没有回复。礼貌地询问进展或请对方回复，简短，不要重复原文内容', note: '', allow_encrypted: false } } } : {});
}
async function memNoFollow(mid) {
  const saved = UC.wait && UC.wait.get(mid);
  const set = async (undo) => {
    await api('followupDismiss', { mid, undo });
    if (undo) { if (saved) { UC.wait = UC.wait || new Map(); UC.wait.set(mid, saved); } }
    else if (UC.wait) UC.wait.delete(mid);
    if (S.local === 'u-wait') await showUnderstand('wait', true);
    else if (S.local === 'today' && typeof TD !== 'undefined' && TD.sub === 'wait') await showToday('wait', true);
    ucRefreshStatus();
    if (S.message) renderUcStrip(S.message);
  };
  try {
    await set(false);
    toast(T('已从「在等别人」中移除'), { ms: 8000, action: { label: T('撤销'), run: () => set(true).catch(fail) } });
  } catch (err) { fail(err); }
}

// ---------------------------------------------------------------- a project's memory (时间线)
async function memTimeline(project) {
  let data, only = '';
  const pending = MEM.pending;  // fact_id -> 'wrong' | 'stale' while waiting out the undo toast
  const applyPending = (d) => ({
    ...d,
    facts: d.facts.filter((f) => pending.get(f.id) !== 'wrong')
      .map((f) => pending.get(f.id) === 'stale' ? { ...f, state: 'superseded' } : f),
  });
  try { data = applyPending(await api('memoryFacts', { project })); } catch (err) { fail(err); return; }
  const tag = (f) => f.project !== data.project ? `<span class="mem-sys">${esc(f.project)}</span>` : '';
  const state = { current: '', superseded: T('已更新'), pending: T('待确认'), wrong: '' };
  const source = (f) => f.sources.slice(-2).map((s) => `<a data-mid="${esc(s.mid)}" title="${T('打开出处邮件')}">${esc(s.subject || T('（无主题）'))}</a>` +
    `${s.internal ? '' : `<span class="mem-ext">${T('外部')}</span>`}`).join(T('、'));
  const bar = () => (data.systems.length ? '<div class="mem-filter">' + ['', data.project, ...data.systems].map((n, i) =>
      `<button class="btn ghost sm${only === n ? ' on' : ''}" data-only="${esc(n)}">${i === 0 ? T('全部') : i === 1 ? T('整个项目') : esc(n)}</button>`).join('') + '</div>' : '') +
    (data.parent ? `<div class="mem-filter"><span class="muted small">${T`这是「${esc(data.parent)}」下的系统`}</span><button class="btn ghost sm" data-whole="${esc(data.parent)}">${T`看整个 ${esc(data.parent)}`}</button></div>` : '');
  const shown = () => data.facts.filter((f) => !only || f.project === only);
  const html = () => bar() + (shown().length ? '<ul class="mem-facts">' + shown().map((f) => `<li class="mem-fact ${f.state}" data-fact="${esc(f.id)}">
      <div class="mem-head">${tag(f)}<span class="mem-type">${MEM_TYPE[f.type] || f.type}</span><span class="muted small">${esc(f.date)}</span>
        ${state[f.state] ? `<span class="mem-state">${state[f.state]}</span>` : ''}${f.actor === 'user' ? `<span class="mem-state">${T('你写的')}</span>` : ''}
        <span class="spacer"></span>${f.state === 'pending' ? `<button class="btn ghost sm" data-fa="accept">${T('采纳')}</button><button class="btn ghost sm" data-fa="reject">${T('不用')}</button>`
          : f.state === 'current' ? `<button class="icon-btn sm" data-fa="menu" title="${T('纠正这条记忆')}"><i data-icon="more"></i></button>` : ''}</div>
      <div class="mem-text">${esc(f.text)}</div>${f.was ? `<div class="muted small">${T`之前：${esc(f.was)}`}</div>` : ''}
      ${f.sources.length ? `<div class="muted small mem-src">${T`出处：${source(f)}`}</div>` : ''}</li>`).join('') + '</ul>'
    : `<p class="muted">${T('这里还没有记下事实。鸿雁理解新邮件时会自动记下。')}</p>`);
  const dlg = promptDialog({ title: T`工作记忆 · ${data.project}`, body: `<div id="mem-timeline">${html()}</div>` });
  const root = $('#mem-timeline');  // This timeline's own: another project's may be open when an undo comes.
  const redraw = () => {
    const list = $('.mem-facts', root), top = list ? list.scrollTop : 0;
    root.innerHTML = html(); wire();
    const next = $('.mem-facts', root); if (next) next.scrollTop = top;
  };
  const wire = () => {
    renderIcons(root);
    $$('[data-mid]', root).forEach((a) => (a.onclick = () => { $('#prompt [data-close]').click(); memOpenMail(a.dataset.mid); }));
    $$('[data-only]', root).forEach((b) => (b.onclick = () => { only = b.dataset.only; redraw(); }));
    $$('[data-whole]', root).forEach((b) => (b.onclick = async () => {
      try { data = applyPending(await api('memoryFacts', { project: b.dataset.whole })); only = ''; $('#prompt-title').textContent = T`工作记忆 · ${data.project}`; redraw(); }
      catch (err) { fail(err); }
    }));
    $$('[data-fa]', root).forEach((b) => (b.onclick = async (e) => {
      const id = b.closest('[data-fact]').dataset.fact;
      const run = async (action, text = '') => {
        if (action === 'wrong' || action === 'stale') {
          const idx = data.facts.findIndex((f) => f.id === id); if (idx < 0) return;
          const orig = { ...data.facts[idx] };
          pending.set(id, action);
          if (action === 'wrong') data.facts.splice(idx, 1); else data.facts[idx] = { ...orig, state: 'superseded' };
          redraw();
          const restore = () => {
            pending.delete(id);
            if (action === 'wrong') data.facts.splice(Math.min(idx, data.facts.length), 0, orig);
            else { const cur = data.facts.findIndex((f) => f.id === id); if (cur >= 0) data.facts[cur] = orig; }
            if (root.isConnected) redraw(); else MEM.refresh();
          };
          afterUndo(action === 'wrong' ? T('已标为不对') : T('已标为已过时'), async () => {
            if (pending.get(id) !== action) return;
            try {
              await api('memoryCorrect', { fact_id: id, action, text: '' });
              pending.delete(id); memReset(); if (S.message) renderUcStrip(S.message);
            } catch (err) { restore(); fail(err); }
          }, () => { if (pending.get(id) === action) restore(); });
          return;
        }
        try {
          await api('memoryCorrect', { fact_id: id, action, text });
          data = applyPending(await api('memoryFacts', { project: data.project }));
          memReset(); redraw(); if (S.message) renderUcStrip(S.message);
        }
        catch (err) { fail(err); }
      };
      if (b.dataset.fa !== 'menu') { run(b.dataset.fa); return; }
      const r = b.getBoundingClientRect();
      showMenu(r.left, r.bottom + 4, [
        { label: T('这条不对'), icon: 'close', run: () => run('wrong') },
        { label: T('已过时'), icon: 'clock', run: () => run('stale') },
        { label: T('改成…'), icon: 'pen', run: () => {
          const li = b.closest('[data-fact]'), text = $('.mem-text', li).textContent;
          $('.mem-text', li).innerHTML = `<input class="mem-edit" maxlength="80" value="${esc(text)}"><button class="btn ghost sm">${T('保存')}</button>`;
          const input = $('.mem-edit', li); input.focus(); input.select();
          const save = () => input.value.trim() && input.value.trim() !== text ? run('edit', input.value.trim()) : redraw();
          $('button', $('.mem-text', li)).onclick = save;
          input.onkeydown = (k) => {
            if (k.key === 'Enter' && !k.isComposing) { k.preventDefault(); k.stopPropagation(); save(); }
            else if (k.key === 'Escape') { k.preventDefault(); k.stopPropagation(); redraw(); }
          };
        } }]);
      void e;
    }));
  };
  // An undo from an earlier opening shows in the timeline open now, whichever it is.
  MEM.refresh = async () => {
    if (!root.isConnected) return;
    try { data = applyPending(await api('memoryFacts', { project: data.project })); redraw(); } catch (err) { fail(err); }
  };
  wire();
  await dlg;
}
function memOpenMail(mid) {
  const row = rowOf(mid);
  if (row) { selectMessage(mid); return; }
  api('openReader', { mid }).catch(fail);
}

// ---------------------------------------------------------------- 本周你需要知道的 (今天 → 本周概括)
async function memWeek() {
  let week;
  try { week = await api('memoryWeek', { offset: MEM.week }); } catch (err) { return; }
  if (!memWeekHere()) return;
  const host = $('#td-week');
  if (!host) return;
  const count = week.groups.reduce((n, g) => n + g.facts.length, 0);
  const label = MEM.week ? T('上周') : T('本周');
  const key = `${MEM.week}|${week.from}|${count}`, brief = MEM.brief && MEM.brief.key === key ? MEM.brief : null;
  const fact = (f, g) => `<li>${f.project !== g.project ? `<span class="mem-sys">${esc(f.project)}</span>` : ''}<span class="mem-type">${MEM_TYPE[f.type] || f.type}</span>${esc(f.text)}${f.was ? `<span class="muted small">${T`（之前：${esc(f.was)}）`}</span>` : ''}` +
    `${f.state === 'superseded' ? `<span class="muted small">${T('（后来又更新了）')}</span>` : ''}</li>`;
  const group = (g) => {
    const sum = brief && brief.data && brief.data.projects[g.project], all = MEM.weekAll.has(g.project);
    const head = sum ? `${sum.brief ? `<p class="mem-week-brief">${esc(sum.brief)}</p>` : ''}${sum.points.length ? `<ul class="mem-week-points">${sum.points.map((p) => `<li>${esc(p)}</li>`).join('')}</ul>` : ''}`
      : (brief && brief.loading ? `<p class="muted small">${T('正在概括…')}</p>` : '') + (all ? '' : `<ul>${g.key.map((id) => g.facts.find((f) => f.id === id)).filter(Boolean).map((f) => fact(f, g)).join('')}</ul>`);
    const more = g.facts.length > (sum ? 0 : g.key.length) ? `<a class="mem-week-more" data-mw="all" data-project="${esc(g.project)}">${all ? T('收起明细') : T`看全部 ${g.facts.length} 条`}</a>` : '';
    return `<div class="mem-week-group"><a class="mem-week-project" data-mw="project" data-project="${esc(g.project)}">${esc(g.project)}</a>${head}` +
      (all ? `<ul class="mem-week-all">${g.facts.map((f) => fact(f, g)).join('')}</ul>` : '') + more + '</div>';
  };
  host.innerHTML = `<div class="mem-week-head"><b>${T`${label}你需要知道的`}</b>` +
    `<span class="muted small">${count ? T`${week.groups.length} 个项目 · ${count} 条` : T('没有新的事实')}${week.from ? T`（${esc(week.from.slice(5))} – ${esc(week.to.slice(5))}）` : ''}</span><span class="spacer"></span>` +
    `<button class="btn ghost sm" data-mw="other">${MEM.week ? T('本周') : T('上周')}</button></div>` +
    `<div class="mem-week">` + week.groups.map(group).join('') +
      (brief && brief.data ? `<p class="muted small mem-week-foot">${T`AI 概括 · ${esc(brief.data.at || '')}`}<a data-mw="refresh">${T('重新概括')}</a></p>` : '') + '</div>';
  renderIcons(host);
  $$('[data-mw]', host).forEach((b) => (b.onclick = (e) => {
    e.stopPropagation();
    if (b.dataset.mw === 'other') MEM.week = MEM.week ? 0 : 1;
    else if (b.dataset.mw === 'all') { MEM.weekAll.has(b.dataset.project) ? MEM.weekAll.delete(b.dataset.project) : MEM.weekAll.add(b.dataset.project); }
    else if (b.dataset.mw === 'refresh') { memBrief(key, true); return; }
    else { memTimeline(b.dataset.project); return; }
    memWeek();
  }));
  tdUpdateEmpty();
  if (count && !brief) memBrief(key, false);
}
// The AI summary of the week: asked once per week and set of facts (the backend keeps it too);
// without AI, or when it fails, each project shows its few key facts instead.
function memBrief(key, refresh) {
  MEM.brief = { key, loading: true };
  memWeek();
  api('memoryWeekBrief', { offset: MEM.week, refresh }).then((data) => ({ key, data }), () => ({ key, failed: true })).then((done) => {
    if (MEM.brief && MEM.brief.key === key) { MEM.brief = done; if (memWeekHere()) memWeek(); }
  });
}
// 本周概括 (R2a): shown on 今天 → 本周概括, no longer above the inbox's 知会.
function memWeekHere() { return S.local === 'today' && typeof TD !== 'undefined' && TD.sub === 'week'; }

// ---------------------------------------------------------------- 人物卡片 (the person popover)
window.personExtra = async function (pop, person) {
  if (!ucOn() || !person.email) return;
  let card;
  try { card = await api('memoryPerson', { email: person.email, name: person.name || '' }); } catch (err) { return; }
  if (!card.on || !pop.isConnected) return;
  const list = (title, rows, text) => rows.length ? `<div class="pp-mem"><b class="small">${title}</b><ul>${rows.map((r) => `<li${r.id ? ` data-mid="${esc(r.id)}"` : ''}>${text(r)}</li>`).join('')}</ul></div>` : '';
  const html = list(T('关于我'), (card.about || []).map((text) => ({ text })), (r) => esc(r.text)) +
    list(T('负责'), card.owner, (f) => `${esc(f.text)}<span class="muted small"> · ${esc(f.project)}</span>`) +
    list(T('等我处理'), card.waiting, (r) => esc(r.ask || r.subject)) +
    list(T('等他回复'), card.chase, (r) => `${esc(r.subject)}<span class="muted small"> ${T`· 已等 ${r.waiting} 天`}</span>`) +
    list(T('最近往来'), card.recent, (r) => `${esc(r.subject || T('（无主题）'))}<span class="muted small"> · ${esc(String(r.date).slice(5, 10))}</span>`);
  if (!html) return;
  const old = $('.pp-mem-box', pop); if (old) old.remove();
  const box = document.createElement('div'); box.className = 'pp-mem-box'; box.innerHTML = html;
  $('.pp-actions', pop).before(box);
  $$('[data-mid]', box).forEach((li) => (li.onclick = () => { closePersonPop(); memOpenMail(li.dataset.mid); }));
};

// ---------------------------------------------------------------- 设置 → 工作记忆 (the project list)
$('#mem-facts').onchange = async () => {
  try { S.prefs = await api('setPrefs', { values: { memoryFacts: $('#mem-facts').checked } }); settingsSaved(); memReset(); if (S.message) renderUcStrip(S.message); } catch (err) { fail(err); }
};
async function renderMemProjects(on) {
  const box = $('#mem-projects');
  const factsRow = $('#mem-facts').closest('label');
  if (factsRow) factsRow.classList.toggle('hidden', !on);
  const addRow = $('#mem-add').closest('.mem-add');
  if (addRow) addRow.classList.toggle('hidden', !on);
  $('#mem-facts').disabled = $('#mem-add').disabled = $('#mem-new').disabled = !on;
  if (!on) {
    const canEnable = !UC.status || UC.status.available;
    box.innerHTML = `<p class="muted small row-gap"><span>${T('开启「理解新邮件」后可用。')}</span>` +
      (canEnable ? `<button class="btn sm" id="mem-enable-uc">${T('开启理解新邮件')}</button>` : '') + '</p>';
    const btn = $('#mem-enable-uc', box);
    if (btn) btn.onclick = async () => {
      try {
        UC.status = await api('setUnderstand', { state: 'on' });
        S.prefs.understand = UC.status.state;
        settingsSaved(); renderFolders(); renderList(); renderUcSettings();
        if (ucOn()) ucRound();
      } catch (err) { fail(err); }
    };
    return;
  }
  let projects;
  try { projects = await api('memoryProjects'); } catch (err) { box.innerHTML = ''; return; }
  const tops = projects.filter((p) => !p.parent);
  box.innerHTML = projects.length ? '<ul class="uc-rule-list">' + projects.map((p) => `<li data-project="${esc(p.name)}" class="${p.parent ? 'mem-system' : ''}">
      <span>${p.parent ? '<span class="muted">└ </span>' : ''}<b>${esc(p.name)}</b>${p.aliases.length ? `<span class="muted small">${T`（也叫 ${p.aliases.map(esc).join(T('、'))}）`}</span>` : ''}
        <span class="muted small"> ${T`· ${p.parent ? T('系统 · ') : p.systems ? T`${p.systems} 个系统 · ` : ''}${p.source === 'task' ? T('来自任务 · ') : ''}${p.facts} 条记忆${p.pending ? T`，${p.pending} 条待确认` : ''}`}</span></span>
      ${p.parent ? '' : `<select data-mp="role" title="${T('我负责的项目里，进展默认要你知道；我关注的项目只记事实')}"><option value="own"${p.role === 'own' ? ' selected' : ''}>${T('我负责')}</option><option value="watch"${p.role === 'watch' ? ' selected' : ''}>${T('我关注')}</option></select>`}
      <button class="btn ghost sm" data-mp="view">${T('查看')}</button><button class="btn ghost sm" data-mp="rename" title="${T('改名；旧名字自动作为别名，邮件和任务里写旧名字照样归到这里')}">${T('改名')}</button>
      <button class="btn ghost sm" data-mp="alias" title="${T('把别的叫法合并到这里')}">${T('别名')}</button>
      ${p.systems || (!p.parent && tops.length < 2) ? '' : `<button class="btn ghost sm" data-mp="parent" title="${p.parent ? T('换到别的项目，或作为独立项目') : T('作为某个项目下的系统')}">${p.parent ? T('移到…') : T('归到项目…')}</button>`}
      ${p.source === 'manual' ? `<button class="btn ghost sm" data-mp="remove" title="${T('从名单中移除（已记下的事实保留）')}">${T('移除')}</button>` : ''}</li>`).join('') + '</ul>'
    : `<p class="muted small">${T('名单是空的：任务中心还没有未完成的任务，也没有手动添加的项目。')}</p>`;
  $$('[data-mp]', box).forEach((el) => {
    const name = el.closest('[data-project]').dataset.project, p = projects.find((x) => x.name === name);
    const save = (args) => api('memoryProject', { name, ...args }).then(() => { memReset(); renderMemProjects(true); }).catch(fail);
    if (el.dataset.mp === 'role') { el.onchange = () => save({ role: el.value }); return; }
    el.onclick = async () => {
      if (el.dataset.mp === 'view') { memTimeline(name); return; }
      if (el.dataset.mp === 'remove') {
        const systems = projects.filter((x) => x.parent === name).map((x) => x.name);  // Removing lets them go; undo ties them back.
        api('memoryProject', { name, remove: true }).then(() => {
          memReset(); renderMemProjects(true);
          toast(T`已移除项目「${name}」`, { ms: 8000, action: { label: T('撤销'), run: () => {
            const restore = { name, role: p.role };
            if (p.parent) restore.parent = p.parent;
            if (p.aliases && p.aliases.length) restore.aliases = p.aliases;
            api('memoryProject', restore).then(async () => { for (const x of systems) await api('memoryProject', { name: x, parent: name }).catch(fail); memReset(); renderMemProjects(true); toast(T('已撤销')); }).catch(fail);
          } } });
        }).catch(fail);
        return;
      }
      if (el.dataset.mp === 'parent') {
        const r = el.getBoundingClientRect();
        showMenu(r.left, r.bottom + 4, [...tops.filter((t) => t.name !== name && t.name !== p.parent).map((t) => ({ label: T`归到「${t.name}」`, icon: 'folder', run: () => save({ parent: t.name }) })),
          ...(p.parent ? [{ label: T('作为独立项目'), icon: 'undo', run: () => save({ parent: '' }) }] : [])]);
        return;
      }
      if (el.dataset.mp === 'rename') {
        const value = await promptDialog({ title: T`给「${name}」改名`, okText: T('改名'),
          body: `<p class="muted small">${T`「${esc(name)}」会作为别名保留：邮件里、任务的「系统」里写旧名字，照样归到这里；已记下的事实一起改过来。任务中心里的「系统」字段不会被修改。`}</p>` +
            `<label class="field-label" for="mem-rename">${T`新项目名${reqMark()}`}</label>` +
            `<input id="mem-rename" type="text" maxlength="30" spellcheck="false" placeholder="${T('项目名（必填）')}" value="${esc(name)}">`,
          collect: () => $('#mem-rename').value.trim(),
          submit: async (v) => {
            if (!v) throw { message: T('请填写新项目名（必填）。'), field: '#mem-rename' };
            if (v === name) return false;
            await api('memoryProject', { name, rename: v });
            return true;
          } });
        if (value) { memReset(); renderMemProjects(true); }
        return;
      }
      const value = await promptDialog({ title: T`「${name}」的别名`, okText: T('保存'),
        body: `<p class="muted small">${T('邮件里对同一个项目或系统的其他叫法，一行一个；名单里同名的会合并进来，它的记忆也一起移过来。')}</p>` +
          `<textarea id="mem-aliases" rows="4" spellcheck="false">${esc(p.aliases.join('\n'))}</textarea>`,
        collect: () => $('#mem-aliases').value.split(/\n|[,，、]/).map((a) => a.trim()).filter(Boolean) });
      if (value) save({ aliases: value });
    };
  });
}
$('#mem-add').onclick = async () => {
  const input = $('#mem-new'), name = input.value.trim();
  if (!name) { markFieldInvalid(input.closest('.me-plist') || document, input); toast(T('请填写项目名（必填）'), { error: true }); return; }
  clearFieldInvalid(input.closest('.me-plist'));
  try { await api('memoryProject', { name }); input.value = ''; memReset(); renderMemProjects(true); } catch (err) { fail(err); }
};
$('#mem-new').addEventListener('input', () => clearFieldInvalid($('#mem-new').closest('.me-plist')));
$('#mem-new').addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); $('#mem-add').click(); } });

// ---------------------------------------------------------------- 设置 → 关于我 (Me1)
// What Hongyan knows about the user, sent along with the AI calls. The AI drafts it once
// (生成初版, optionally from the user's own notes); only the lines the user keeps are saved.
const ME = { ref: '', data: null, busy: false, picked: new Set() };
const ME_SRC = { ref: T('参考资料'), mail: T('邮件'), dir: T('通讯录'), task: T('任务'), fix: T('纠正'), chat: T('问鸿雁') };
const ME_EMPTY = {
  role: T('还没有。例如「浪潮集团，常驻利雅得 NG 项目现场；具体职级未确认」。'),
  projects: T('还没有。每个系统写一句你做什么、不归你什么，例如「NG BI：报表口径和开发归我；源系统故障不归我修」。'),
  people: T('还没有。例如「沙特分公司领导：直接领导（姓名未确认）」「TNOC：BI 报表问题的来源之一」。'),
  ways: T('还没有。例如「客户邮件用英文，同事用中文」「DBA、网络、AD 的专业操作我只协调」。'),
};
const meSource = (e) => e.by === 'user' ? (e.src === 'fix' ? T('你纠正时写的') : e.src === 'chat' ? T('你在问鸿雁里说的') : e.src ? T('你改过') : T('你写的')) : T`AI 整理自${ME_SRC[e.src] || T('资料')}`;
// The run shows on the page itself — step and seconds, then the outcome — not only in a toast.
const meStatus = (text, kind = '') => {
  const el = $('#me-status');
  el.className = 'me-status small' + (kind ? ' ' + kind : '');
  el.innerHTML = (kind === 'busy' ? '<span class="tk-spin"></span>' : '') + esc(text);
};

async function renderMe() {
  try { ME.data = await api('aboutMe'); } catch (err) { ME.data = null; meStatus((err && err.message) || ''); }
  const d = ME.data;
  $('#me-draft').disabled = $('#me-ref').disabled = !d || !!ME.busy;
  if (!d) { ['pending', 'role', 'projects', 'people', 'ways'].forEach((k) => { $('#me-' + k).innerHTML = ''; }); return; }
  for (const g of d.groups) g.title = T(g.title);
  const titles = Object.fromEntries(d.groups.map((g) => [g.key, g.title]));
  const waiting = d.entries.filter((e) => e.state === 'pending');
  $('#me-pending').innerHTML = waiting.length ? `<div class="me-head"><b>${T`鸿雁想记住 ${waiting.length} 条`}</b><span class="muted small">${T('从最近的邮件里读到的、关于你的新情况；点「采纳」才会生效')}</span></div>` +
    '<ul class="uc-rule-list me-list">' + waiting.map((e) => `<li data-me="${esc(e.id)}"><span><span class="muted small">${esc(titles[e.group])} · </span>${esc(e.text)}` +
      `${e.replaces ? `<span class="muted small">${T`（取代：${esc(e.replaces)}）`}</span>` : ''}` +
      `${e.mid ? ` <a href="#" class="small" data-me-mail="${esc(e.mid)}">${T('来源邮件')}</a>` : ''}</span>` +
      `<button class="btn ghost sm" data-me-act="no">${T('不用')}</button><button class="btn sm" data-me-act="keep">${T('采纳')}</button></li>`).join('') + '</ul>' : '';
  if (!ME.busy) $('#me-draft').textContent = d.entries.length ? T('重新生成') : T('生成初版');
  $('#me-draft').title = d.entries.length ? T('再起草一次：只列出还没有的条目，已有的不会被改动') : T('AI 根据参考资料、通讯录、最近 3 个月的已发邮件和任务起草，你确认后才保存');
  for (const g of d.groups) {
    const items = d.entries.filter((e) => e.group === g.key && e.state === 'current');
    const past = d.entries.filter((e) => e.group === g.key && e.state === 'past');
    $('#me-' + g.key).innerHTML = `<div class="me-head"><b>${esc(g.title)}</b><span class="muted small">${items.length ? T`${items.length} 条` : ''}` +
      `${g.left ? T`，太长，AI 只看到前 ${items.length - g.left} 条${g.key === 'people' ? T('；客户名单这类可以勾选后「移到资料」') : ''}` : ''}</span><span class="spacer"></span>` +
      (items.length > 1 ? `<button class="btn ghost sm" data-me-all="${g.key}" title="${T('选中这一组的全部条目，再在上面点「删除所选」')}">${T('全选')}</button>` : '') +
      `<button class="btn ghost sm" data-me-add="${g.key}">${T('添加')}</button></div>` +
      (items.length ? '<ul class="uc-rule-list me-list">' + items.map((e) => `<li data-me="${esc(e.id)}">` +
        `<input type="checkbox" class="me-tick" data-me-tick="${esc(e.id)}"${ME.picked.has(e.id) ? ' checked' : ''} title="${T('选中，可批量删除')}"><span>${esc(e.text)}` +
        `${e.email ? ` <span class="muted small">${esc(e.email)}</span>` : ''}<span class="muted small"> · ${esc(meSource(e))}</span></span>` +
        `<button class="btn ghost sm" data-me-act="edit">${T('编辑')}</button><button class="btn ghost sm" data-me-act="del">${T('删除')}</button></li>`).join('') + '</ul>'
        : `<p class="muted small">${esc(ME_EMPTY[g.key])}</p>`) +
      (past.length ? `<details class="me-past"><summary class="muted small">${T`以前的 ${past.length} 条`}</summary><ul class="uc-rule-list me-list">` +
        past.map((e) => `<li data-me="${esc(e.id)}"><span class="muted">${esc(e.text)}<span class="small"> ${T`· ${esc(e.until)} 被取代`}</span></span>` +
          `<button class="btn ghost sm" data-me-act="restore">${T('恢复')}</button></li>`).join('') + '</ul></details>' : '');
  }
  $$('[data-me-mail]').forEach((a) => (a.onclick = (ev) => { ev.preventDefault(); $('#settings').classList.add('hidden'); memOpenMail(a.dataset.meMail); }));
  const live = new Set(d.entries.filter((e) => e.state === 'current').map((e) => e.id));
  ME.picked.forEach((id) => { if (!live.has(id)) ME.picked.delete(id); });
  $$('[data-me-tick]').forEach((c) => (c.onchange = () => { c.checked ? ME.picked.add(c.dataset.meTick) : ME.picked.delete(c.dataset.meTick); meBulk(); }));
  $$('[data-me-all]').forEach((b) => (b.onclick = () => {
    const ids = d.entries.filter((e) => e.group === b.dataset.meAll && e.state === 'current').map((e) => e.id);
    const all = ids.every((id) => ME.picked.has(id));
    ids.forEach((id) => (all ? ME.picked.delete(id) : ME.picked.add(id)));
    $$('[data-me-tick]').forEach((c) => { c.checked = ME.picked.has(c.dataset.meTick); });
    meBulk();
  }));
  meBulk();
  $$('[data-me-add]').forEach((b) => (b.onclick = () => meEdit(b.dataset.meAdd)));
  $$('[data-me-act]').forEach((b) => (b.onclick = () => {
    const e = d.entries.find((x) => x.id === b.closest('[data-me]').dataset.me);
    if (b.dataset.meAct === 'edit') { meEdit(e.group, e); return; }
    if (b.dataset.meAct === 'keep' || b.dataset.meAct === 'no') { api('aboutPending', { id: e.id, keep: b.dataset.meAct === 'keep' }).then(() => renderMe()).catch(fail); return; }
    if (b.dataset.meAct === 'restore') { api('aboutRestore', { id: e.id }).then(() => renderMe()).catch(fail); return; }
    api('aboutEntry', { id: e.id, remove: true }).then(() => { renderMe(); toast(T('已删除这一条'), { action: { label: T('撤销'), run: () => api('aboutEntry', { id: '', group: e.group, text: e.text, email: e.email || '' }).then(() => renderMe()).catch(fail) } }); }).catch(fail);
  }));
}

async function meEdit(group, e) {
  const title = ME.data.groups.find((g) => g.key === group).title;
  const saved = await promptDialog({ title: `${e ? T('编辑') : T('添加')} · ${title}`, okText: T('保存'),
    body: `<label class="field-label" for="me-text">${T`内容${reqMark()}`}</label>` +
      `<textarea id="me-text" rows="3" maxlength="120" spellcheck="false" placeholder="${esc(ME_EMPTY[group].replace(/^(还没有。|None yet\. )/, ''))}">${esc(e ? e.text : '')}</textarea>` +
      (group === 'people' ? `<label class="field-label" for="me-email">${T('邮箱（选填）')}</label><input id="me-email" type="text" maxlength="200" spellcheck="false" placeholder="${T('邮箱（可不填）')}" value="${esc(e ? e.email : '')}">` : ''),
    collect: () => ({ text: $('#me-text').value.trim(), email: $('#me-email') ? $('#me-email').value.trim() : '' }),
    submit: async (v) => {
      if (!v.text) throw { message: T('请填写内容（必填）。'), field: '#me-text' };
      if (v.email && !EMAIL_RE.test(v.email)) throw { message: T('请输入有效的邮箱地址。'), field: '#me-email' };
      await api('aboutEntry', { id: e ? e.id : '', group, text: v.text, email: v.email });
      return true;
    } });
  if (saved) renderMe();
}

$('#me-ref').onclick = async () => {
  const path = await api('pickReference').catch(fail);
  if (!path) return;
  ME.ref = path;
  $('#me-ref-name').innerHTML = `${esc(path.split(/[\\/]/).pop())} <a href="#" id="me-ref-clear">${T('不用')}</a>`;
  $('#me-ref-clear').onclick = (ev) => { ev.preventDefault(); ME.ref = ''; $('#me-ref-name').textContent = ''; };
};

$('#me-draft').onclick = async () => {
  if (ME.busy) return;
  const button = $('#me-draft'), started = Date.now();
  let step = T('第 1 步，共 2 步：读取最近 3 个月的已发邮件和通讯录（只读）');
  const tick = () => meStatus(T`${step}… 已用 ${Math.round((Date.now() - started) / 1000)} 秒`, 'busy');
  ME.busy = true; button.disabled = true; button.textContent = T('正在生成…');
  tick();
  const timer = setInterval(tick, 1000);
  try {
    const read = await api('aboutPrepare');
    step = T`第 2 步，共 2 步：AI 正在起草（读取了 ${read.sent} 封已发邮件${read.failed ? T`，${read.failed} 封没能下载` : ''}），通常要一分钟左右`;
    tick();
    const draft = await api('aboutDraft', { reference: ME.ref });
    clearInterval(timer);
    if (!draft.entries.length) {
      meStatus(draft.ai ? T('起草完成，但没有新的条目：已有的都写过了。') : T('还没有设置 AI（设置 → AI 助手），通讯录里也没有你的部门和职务，没有可起草的内容。'), 'warn');
      return;
    }
    meStatus(T`起草了 ${draft.entries.length} 条，请在弹出的窗口里检查。`, 'ok');
    const picked = await meReview(draft);
    if (!picked || !picked.length) { meStatus(T`起草了 ${draft.entries.length} 条，这次没有保存；可以再点「生成初版」。`, 'warn'); return; }
    const saved = await api('aboutAdd', { entries: picked });
    meStatus(T`已保存 ${saved.added} 条。`, 'ok');
  } catch (err) {
    meStatus(T`没有完成：${(err && err.message) || T('操作未完成，请稍后重试。')}`, 'error');
  } finally { clearInterval(timer); ME.busy = false; renderMe(); }
};

function meReview(draft) {
  const u = draft.used || {};
  const from = [u.reference && T('参考资料'), u.directory && T('通讯录'), u.sent && T`${u.sent} 封已发邮件`, u.people && T`${u.people} 位常联系的人`, u.tasks && T`${u.tasks} 条任务`].filter(Boolean);
  const titles = Object.fromEntries(ME.data.groups.map((g) => [g.key, g.title]));
  const rows = ME.data.groups.map((g) => {
    const items = draft.entries.map((e, i) => [e, i]).filter(([e]) => e.group === g.key);
    return items.length ? `<b class="small">${esc(titles[g.key])}</b>` + items.map(([e, i]) => `<label class="me-pick"><input type="checkbox" data-mi="${i}" checked>` +
      `<input type="text" data-mt="${i}" maxlength="120" spellcheck="false" value="${esc(e.text)}">${e.email ? `<span class="muted small">${esc(e.email)}</span>` : ''}</label>`).join('') : '';
  }).join('');
  const note = (from.length ? T`参考了${from.join(T('、'))}` : T('没有可参考的材料')) + (u.skipped ? T`；${u.skipped} 封加密邮件没有读取（可在「AI 助手」里允许）` : '') +
    T('。逐条检查：不对的改掉或取消勾选，只有勾选的会保存。') + (draft.ai ? '' : T('还没有设置 AI，只取了通讯录。'));
  return promptDialog({ title: T('「关于我」初版'), okText: T('保存勾选的'), body: `<p class="muted small">${esc(note)}</p><div class="me-review">${rows}</div>`,
    collect: () => draft.entries.map((e, i) => {
      if (!$(`[data-mi="${i}"]`).checked) return null;
      const text = $(`[data-mt="${i}"]`).value.trim();
      return text ? { group: e.group, text, email: e.email, src: e.src, edited: text !== e.text } : null;
    }).filter(Boolean) });
}

const _meRenderAiSettings = renderAiSettings;
renderAiSettings = function () { _meRenderAiSettings(); renderMe(); };

// 纠正时说为什么 (Me2): from the reading strip's menu; kept in 关于我 at once, as the user's own.
async function meWhy(mid, c) {
  const guess = c.kind === 'act' ? 'ways' : c.project ? 'projects' : 'ways';
  const saved = await promptDialog({ title: T('告诉鸿雁为什么'), okText: T('记住'),
    body: `<p class="muted small">${T('写一句为什么这封判断错了，鸿雁会记进「关于我」，以后理解邮件、回答和写信都参考它。例如「MAXIMO 宕机不归我修，我只协调」。')}</p>` +
      `<label class="field-label" for="me-why">${T`原因说明${reqMark()}`}</label>` +
      `<textarea id="me-why" rows="3" maxlength="120" spellcheck="false" placeholder="${T('请说明原因（必填）')}"></textarea>` +
      `<label class="pref-row">${T('记在')}<select id="me-why-group">${[['ways', T('工作方式')], ['projects', T('项目和系统')], ['people', T('人')], ['role', T('我的岗位')]]
        .map(([k, t]) => `<option value="${k}"${k === guess ? ' selected' : ''}>${t}</option>`).join('')}</select></label>`,
    collect: () => ({ text: $('#me-why').value.trim(), group: $('#me-why-group').value }),
    submit: async (v) => {
      if (!v.text) throw { message: T('请填写原因说明（必填）。'), field: '#me-why' };
      await api('aboutEntry', { group: v.group, text: v.text, src: 'fix', mid });
      return true;
    } });
  if (saved) toast(T('已记进「关于我」'));
}

// 批量删除: tick entries (or 全选 a group), then 删除所选 once.
function meBulk() {
  const bar = $('#me-bulk'), n = ME.picked.size;
  if (!n) { MOTION.toggle(bar, false); return; }
  bar.innerHTML = `<span>${T`已选 ${n} 条`}</span><span class="spacer"></span><button class="btn ghost sm" id="me-bulk-none">${T('取消选择')}</button>` +
    `<button class="btn ghost sm" id="me-bulk-note" title="${T('名单类内容（某个客户的组织、各模块负责人）放进资料：处理相关邮件时才带给 AI')}">${T('移到资料…')}</button>` +
    `<button class="btn sm danger" id="me-bulk-del">${T('删除所选')}</button>`;
  MOTION.toggle(bar, true);
  $('#me-bulk-note').onclick = () => meToNote([...ME.picked]);
  $('#me-bulk-none').onclick = () => { ME.picked.clear(); $$('[data-me-tick]').forEach((c) => { c.checked = false; }); meBulk(); };
  $('#me-bulk-del').onclick = async () => {
    if (!await confirmDialog(T`删除 ${n} 条？`, T('删除后 AI 就不再参考这些条目；不能撤销，需要时可以重新添加。'), T('删除'), true)) return;
    try { await api('aboutRemove', { ids: [...ME.picked] }); toast(T`已删除 ${n} 条`); ME.picked.clear(); renderMe(); } catch (err) { fail(err); }
  };
}
