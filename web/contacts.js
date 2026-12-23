'use strict';
/* 鸿雁 — advanced search (filter panel and chips) and the read-only contacts view. Loaded after app.js. */

// ---------------------------------------------------------------- advanced search
// Conditions use the backend's filter names (backend.search_filters). The server
// applies the ones it supports; the reply's `local` list names the rest, which only
// narrow the mail already fetched — their chips say so.
const SF = {
  f: {}, local: [], server: null,
  active() { return { ...this.f }; },
  reset() { this.f = {}; this.local = []; this.renderChips(); },
  set(values) { this.f = Object.fromEntries(Object.entries(values).filter(([, v]) => v !== '' && v != null && v !== false)); },
  open() {
    const p = $('#search-panel');
    const f = this.f;
    $$('#sp-scope button').forEach((b) => b.classList.toggle('on', b.dataset.scope === (f.scope || 'all')));
    $('#sp-subject').checked = f.scope === 'subject'; $('#sp-quick-sel').value = '';  // 精简 (A4): the same choices, folded.
    $('#sp-from').value = f.from || ''; $('#sp-to').value = f.to || '';
    $('#sp-since').value = f.since || ''; $('#sp-until').value = f.until || '';
    $('#sp-folder').innerHTML = `<option value="">${T('所有文件夹')}</option>` + S.folders.map((x) => `<option value="${esc(x.id)}">${esc(x.name)}</option>`).join('');
    $('#sp-folder').value = f.folder || '';
    for (const k of ['attachment', 'unread', 'flagged']) $('#sp-' + k).checked = !!f[k];
    this.renderNote();
    p.classList.remove('hidden');
    $('#btn-search-filters').classList.add('on');
    setTimeout(() => $('#sp-from').focus(), 30);
  },
  renderNote() {
    const unsupported = Object.keys(SF_LABELS).filter((k) => this.server && !this.server.includes(k));
    $('#sp-note').textContent = this.server == null ? '' : unsupported.length
      ? T`带 * 的条件服务器不支持，只筛选已取回的邮件：${unsupported.map((k) => SF_LABELS[k]).join(T('、'))}` : T('所有条件都由服务器筛选，结果覆盖整个邮箱。');
  },
  close() { $('#search-panel').classList.add('hidden'); $('#btn-search-filters').classList.toggle('on', Object.keys(this.f).length > 0); },
  collect() {
    return { scope: $('#sp-scope .on').dataset.scope === 'subject' ? 'subject' : '', from: $('#sp-from').value.trim(), to: $('#sp-to').value.trim(),
      since: $('#sp-since').value, until: $('#sp-until').value, folder: $('#sp-folder').value,
      attachment: $('#sp-attachment').checked, unread: $('#sp-unread').checked, flagged: $('#sp-flagged').checked, with: this.f.with || '' };
  },
  renderChips(local) {
    if (local) this.local = local;
    const box = $('#search-chips');
    const keys = Object.keys(this.f);
    $('#btn-search-filters').classList.toggle('on', keys.length > 0);
    if (!S.search || !keys.length) { MOTION.toggle(box, false); return; }
    const html = keys.map((k) => {
      const localOnly = this.local.includes(k);
      return `<span class="fchip${localOnly ? ' local' : ''}" data-key="${k}" title="${localOnly ? T('服务器不支持这个条件，只筛选了已取回的邮件') : T('由服务器筛选')}">${esc(chipText(k, this.f[k]))}${localOnly ? `<em>${T('本机')}</em>` : ''}<button title="${T('去掉这个条件')}">×</button></span>`;
    }).join('') + `<button class="link-btn" id="chips-edit">${T('修改条件')}</button><button class="link-btn" id="chips-clear">${T('清除')}</button>`;
    if (box.classList.contains('hidden')) { box.innerHTML = html; MOTION.toggle(box, true); }
    else MOTION.shift(box, () => MOTION.patch(box, html), { enter: 'pop' });
  },
};
const SF_LABELS = { from: T('发件人'), to: T('收件人'), with: T('往来'), scope: T('仅主题'), since: T('开始日期'), until: T('结束日期'), folder: T('文件夹'), attachment: T('有附件'), unread: T('未读'), flagged: T('星标') };
function chipText(key, value) {
  if (key === 'from' || key === 'to' || key === 'with') return SF_LABELS[key] + T('：') + value;
  if (key === 'since') return T`${value} 起`;
  if (key === 'until') return T`至 ${value}`;
  if (key === 'folder') return T`文件夹：${(folderById(value) || { name: value }).name}`;
  return SF_LABELS[key] || key;
}
function isoDay(d) { return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`; }

$('#btn-search-filters').onclick = (e) => {
  e.stopPropagation();
  if ($('#search-panel').classList.contains('hidden')) {
    if (SF.server == null) api('searchCapabilities').then((c) => { SF.server = c.server; if (!$('#search-panel').classList.contains('hidden')) SF.renderNote(); }).catch(() => {});
    SF.open();
  } else SF.close();
};
$$('#sp-scope button').forEach((b) => (b.onclick = () => $$('#sp-scope button').forEach((x) => x.classList.toggle('on', x === b))));
$$('#sp-quick button').forEach((b) => (b.onclick = () => {
  const d = new Date(); d.setDate(d.getDate() - Number(b.dataset.days) + 1);
  $('#sp-since').value = isoDay(d); $('#sp-until').value = '';
}));
$('#sp-subject').onchange = (e) => $(`#sp-scope [data-scope="${e.target.checked ? 'subject' : 'all'}"]`).click();
$('#sp-quick-sel').onchange = (e) => { const b = $(`#sp-quick [data-days="${e.target.value}"]`); if (b) b.click(); };
$('#sp-clear').onclick = () => { SF.set({}); SF.open(); };
function applyPanel() {
  const values = SF.collect();
  if (values.since && values.until && values.since > values.until) { toast(T('开始日期不能晚于结束日期'), { error: true }); return; }
  SF.set(values); SF.close();
  const q = $('#search').value.trim();
  if (q || Object.keys(SF.f).length) runSearch(q); else clearSearch();
}
$('#sp-run').onclick = applyPanel;
$('#search-panel').addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && e.target.tagName === 'INPUT') { e.preventDefault(); applyPanel(); }
  if (e.key === 'Escape') { e.stopPropagation(); SF.close(); $('#search').focus(); }
});
document.addEventListener('mousedown', (e) => {
  if (!$('#search-panel').classList.contains('hidden') && !e.target.closest('#search-panel, #btn-search-filters, #chips-edit')) SF.close();
});
$('#search-chips').addEventListener('click', (e) => {
  if (e.target.closest('#chips-edit')) { e.stopPropagation(); SF.open(); return; }
  if (e.target.closest('#chips-clear')) { SF.set({}); runSearch($('#search').value); return; }
  const chip = e.target.closest('.fchip');
  if (chip && e.target.tagName === 'BUTTON') { delete SF.f[chip.dataset.key]; runSearch($('#search').value); }
});

// ---------------------------------------------------------------- contacts (通讯录, read-only)
const CT = { tree: [], open: new Set(), companies: new Set(), dn: null, rows: [], total: 0, title: '', mode: 'dept', prevMode: 'dept', person: null, token: 0, personal: [], loaded: false };
function updateContactsSearch() {
  $('#ct-search').placeholder = CT.mode === 'groups' ? T('筛选收件人组（组名或成员）')
    : CT.mode === 'personal' ? T('搜索姓名或邮箱')
    : T('搜索姓名或邮箱');
}

async function openContacts() {
  S.local = 'contacts'; S.search = null; S.listToken++; S.multi.clear(); renderSelection();
  renderFolders();
  if (!CT.loaded) {
    CT.loaded = true;
    $('#ct-tree').innerHTML = '<div class="skeleton"></div>'.repeat(4);
    await loadDirectory(false);
    loadDirectory(true);  // The cached tree shows at once; a fresh copy follows quietly.
  }
  loadGroups().then(renderGroups);  // groups.js: the 收件人组 node and its list.
  setTimeout(() => $('#ct-search').focus(), 30);
}
$('#nav-contacts').onclick = openContacts;

async function loadDirectory(refresh) {
  try {
    const [dir, pab] = await Promise.all([api('directory', { refresh }), api('personalContacts', { refresh }).catch(() => ({ rows: [] }))]);
    CT.tree = dir.tree; showPersonalRows(pab);
    if (CT.tree[0] && !CT.open.size) CT.open.add(CT.tree[0].id);
    renderTree();
    if (refresh) collectPersonal(pab);
    $('#ct-tree-note').textContent = dir.at ? `${dir.cached ? T('本机缓存') : T('已更新')} · ${new Date(dir.at * 1000).toLocaleString('zh-CN', { hour12: false })}` : '';
    if (!CT.dn && CT.mode === 'dept' && !CT.rows.length) showContactsHint();
  } catch (err) {
    if (!CT.tree.length) loadFailed($('#ct-tree'), err.message, () => { CT.loaded = false; openContacts(); });
    else if (refresh) $('#ct-tree-note').textContent = T('无法连接服务器，正在显示本机缓存');
    CT.loaded = CT.tree.length > 0;
  }
}
$('#ct-tree').addEventListener('click', (e) => {
  const node = e.target.closest('.ct-node'); if (!node) return;
  const id = node.dataset.id;
  if (e.target.closest('.ct-twist')) { CT.open.has(id) ? CT.open.delete(id) : CT.open.add(id); renderTree(); return; }
  if (id === '@personal') { showPersonal(); return; }
  if (id === '@groups') { showGroups(); return; }
  if (node.dataset.kids === '1' && !CT.open.has(id)) CT.open.add(id);
  openDepartment(id, node.dataset.name);
});
$('#ct-refresh').onclick = () => { loadDirectory(true); if (CT.dn) openDepartment(CT.dn, CT.title, true); };

function renderTree() {
  const treeEl = $('#ct-tree'), top = treeEl.scrollTop;
  const draw = (nodes, depth) => nodes.map((n) => {
    const kids = n.children && n.children.length;
    const open = CT.open.has(n.id);
    return `<div class="ct-node${CT.mode === 'dept' && CT.dn === n.id ? ' on' : ''}" data-id="${esc(n.id)}" data-name="${esc(n.name)}" data-kids="${kids ? 1 : 0}" role="treeitem" style="padding-left:${8 + depth * 14}px">
      <span class="ct-twist${kids ? '' : ' none'}${open ? ' open' : ''}"><i data-icon="chevron"></i></span><i data-icon="${depth ? 'folder' : 'building'}"></i><span class="ct-name" title="${esc(n.name)}">${esc(n.name || T('（未命名）'))}</span></div>`
      + (kids && open ? draw(n.children, depth + 1) : '');
  }).join('');
  const mine = (id, mode, icon, name, n) => `<div class="ct-node${CT.mode === mode ? ' on' : ''}" data-id="${id}" style="padding-left:8px"><span class="ct-twist none"></span><i data-icon="${icon}"></i><span class="ct-name">${name}</span><span class="count">${n}</span></div>`;
  const personal = (CT.personal.length ? mine('@personal', 'personal', 'user', T('个人通讯录'), CT.personal.length) : '')
    + mine('@groups', 'groups', 'contacts', T('收件人组'), S.groups.length) + '<div class="ct-sep"></div>';
  MOTION.list(treeEl, () => { MOTION.patch(treeEl, personal + (CT.tree.length ? draw(CT.tree, 0) : `<div class="list-foot">${T('服务器没有返回组织架构')}</div>`)); treeEl.scrollTop = top; });
}

function showContactsHint() {
  updateContactsSearch();
  MOTION.text($('#ct-title'), T('通讯录')); MOTION.text($('#ct-sub'), '');
  $('#ct-list').innerHTML = `<div class="list-foot">${T('选择左侧部门查看成员，或在上方输入姓名或邮箱搜索全公司。')}</div>`;
  renderCard(null);
}

async function openDepartment(dn, name, refresh = false) {
  const token = ++CT.token;
  CT.searching = false;
  CT.mode = 'dept'; CT.dn = dn; CT.title = name; CT.person = null; CT.page = null;
  updateContactsSearch();
  renderTree();
  MOTION.text($('#ct-title'), name || T('部门')); MOTION.text($('#ct-sub'), T('正在读取…'));
  if (!refresh) $('#ct-list').innerHTML = '<div class="skeleton"></div>'.repeat(5);
  try {
    let page = await api('members', { dn, refresh });
    if (token !== CT.token) return;
    showMembers(page);
    if (page.cached && !refresh) {  // Instant from the cache, then refreshed in the background.
      page = await api('members', { dn, refresh: true });
      if (token === CT.token) showMembers(page);
    }
  } catch (err) {
    if (token !== CT.token) return;
    if (!CT.rows.length || refresh) loadFailed($('#ct-list'), err.message, () => openDepartment(dn, name, true));
    MOTION.text($('#ct-sub'), '');
  }
}
function showMembers(page) {
  CT.rows = page.rows; CT.total = page.total; CT.page = page;
  drawMembers();
}
function showPersonal() {
  CT.token++; CT.searching = false; CT.mode = 'personal'; CT.dn = null; CT.title = T('个人通讯录'); CT.rows = CT.personal; CT.total = CT.personal.length; CT.person = null;
  updateContactsSearch(); renderTree(); MOTION.text($('#ct-title'), T('个人通讯录')); drawMembers();
}
function showPersonalRows(pab) {
  CT.personal = pab.rows || [];
  if (CT.mode !== 'personal') return;
  const list = $('#ct-list'), top = list.scrollTop;
  CT.rows = CT.personal; CT.total = CT.personal.length;
  drawMembers(); list.scrollTop = top;
}
// Reads the rest of the mail list once (a page at a time, so other work goes on), then asks
// the AI about domains it has not seen. Failures only leave the list as it is: without AI a
// group keeps its domain name.
async function collectPersonal(pab) {
  if (CT.collecting) return;
  try {
    CT.collecting = T('正在整理往来邮件…');
    for (let r = { done: pab.scanDone }; !r.done;) {
      r = await api('contactsScan');
      pab = await api('personalContacts'); showPersonalRows(pab); renderTree();
    }
    CT.collecting = T('正在查询所属公司…');
    while (pab.unknown && pab.unknown.length && (await api('contactCompanies')).found) {
      pab = await api('personalContacts'); showPersonalRows(pab);
    }
  } catch (err) { /* Tried again the next time 通讯录 opens. */ }
  CT.collecting = ''; showPersonalRows(pab); renderTree();
}
async function renameCompany(company) {
  const domains = [...new Set(CT.personal.filter((p) => p.company === company).map((p) => p.domain))].filter(Boolean);
  const res = await promptDialog({ title: T('修改公司名称'), okText: T('保存'),
    body: `<label class="field-label" for="ct-company-name">${T`公司名称${reqMark()}`}</label><input type="text" id="ct-company-name" maxlength="60" spellcheck="false" placeholder="${T('公司名称（必填）')}" value="${esc(company)}">`,
    collect: () => $('#ct-company-name').value.trim(),
    submit: async (name) => {
      if (!name) throw { message: T('请填写公司名称（必填）。'), field: '#ct-company-name' };
      if (name === company) return { name, pab: null };
      const pab = await api('renameContactCompany', { domains, company: name });
      return { name, pab };
    } });
  if (!res || !res.pab) return;
  if (CT.companies.delete(company)) CT.companies.add(res.name);
  showPersonalRows(res.pab);
}
async function hideMailContact(p) {
  try {
    CT.person = null; showPersonalRows(await api('setContactHidden', { email: p.email })); renderTree();
    toast(T('已从个人通讯录移除'), { ms: 8000, action: { label: T('撤销'), run: async () => {
      try { showPersonalRows(await api('setContactHidden', { email: p.email, hidden: false })); renderTree(); } catch (err) { fail(err); } } } });
  } catch (err) { fail(err); }
}

function memberFilter() { return CT.mode === 'search' ? '' : $('#ct-search').value.trim().toLowerCase(); }
// A department with sub-departments lists everyone beneath it (backend.members gathers
// them); each such row names its unit. Many departments have nobody registered.
function drawMembers() {
  const q = memberFilter();
  const page = CT.mode === 'dept' ? CT.page || {} : {};
  const index = new Map(CT.rows.map((p, i) => [p, i]));
  const rows = q ? CT.rows.filter((p) => [p.name, p.email, p.title, p.dept, p.unit, p.company].some((v) => String(v || '').toLowerCase().includes(q))) : CT.rows;
  const more = CT.mode === 'dept' && CT.total > CT.rows.length;
  const scope = page.departments ? T` · 含 ${page.departments} 个子部门${page.direct ? T`，直属 ${page.direct} 人` : ''}` : '';
  $('#ct-sub').textContent = CT.mode === 'search' ? T`${rows.length} 人` : q ? T`${rows.length} / ${CT.rows.length} 人`
    : T`${CT.total} 人${scope}` + (more ? T` · 显示前 ${CT.rows.length} 人` : '') + (CT.mode === 'personal' && CT.collecting ? ` · ${CT.collecting}` : '');
  const empty = q ? (CT.mode === 'search' ? T('全公司没有找到匹配的人') : CT.mode === 'personal' ? T('个人通讯录没有匹配的人') : T('本部门没有匹配的人'))
    : page.departments ? `${T('这个部门及其子部门在组织通讯录中都没有登记成员。')}<br>${T('可在上方输入姓名搜索全公司。')}`
    : CT.mode === 'dept' && CT.tree.some((n) => n.id === CT.dn) ? T('请选择下级部门查看成员，或在上方输入姓名搜索全公司。')
    : CT.mode === 'dept' ? `${T('组织通讯录中这个部门没有登记成员。')}<br>${T('同事可能登记在上级部门或其他部门，可在上方输入姓名搜索全公司。')}` : T('没有联系人');
  const list = $('#ct-list');
  const sizes = {};
  if (CT.mode === 'personal') rows.forEach((p) => { sizes[p.company] = (sizes[p.company] || 0) + 1; });
  // Companies start folded; a search opens the ones it matched.
  const shown = (p) => CT.mode !== 'personal' || !!q || CT.companies.has(p.company);
  const heading = (p, i) => CT.mode !== 'personal' || (i && rows[i - 1].company === p.company) ? ''  // The backend keeps each company's people together.
    : `<div class="ct-company"><button class="ct-company-toggle" data-company="${esc(p.company)}" aria-expanded="${shown(p)}"><span class="ct-twist${shown(p) ? ' open' : ''}"><i data-icon="chevron"></i></span><span class="ct-company-name" title="${esc(T(p.company))}">${esc(T(p.company))}</span><span class="count">${sizes[p.company]}</span></button>${p.company === '个人邮箱' || !p.domain ? ''
      : `<button class="icon-btn ct-company-edit" data-company="${esc(p.company)}" title="${T('修改公司名称')}" aria-label="${T('修改公司名称')}"><i data-icon="pen"></i></button>`}</div>`;
  list.innerHTML = rows.length ? rows.map((p, i) => `${heading(p, i)}${!shown(p) ? '' : `<div class="row ct-row${CT.person && CT.person.email === p.email ? ' sel' : ''}" data-i="${index.get(p)}" role="option">
      ${avatarHtml(p.name, p.email)}
      <div class="main"><div class="line1"><span class="who">${esc(p.name || p.email)}</span>${p.title ? `<span class="tag">${esc(p.title)}</span>` : ''}</div>
      <div class="prev">${esc(p.email)}${p.unit ? `<span class="ct-unit"> · ${esc(p.unit)}</span>` : ''}</div></div></div>`}`).join('')
    + (more && !q ? `<div class="list-foot">${T('人数较多，只显示一部分。请在上方输入姓名搜索。')}</div>` : '')
    + (page.partial && !more && !q ? `<div class="list-foot">${T('部分子部门没能读取，名单可能不完整。')} <button class="btn ghost sm" id="ct-partial-retry">${T('重试')}</button></div>` : '')
    : `<div class="list-foot">${empty}</div>`;
  renderIcons(list);
  if (!CT.person) renderCard(null);  // A new list starts without a selection.
}
$('#ct-list').addEventListener('click', (e) => {
  if (e.target.closest('#ct-partial-retry')) { if (CT.dn) openDepartment(CT.dn, CT.title, true); return; }
  if (e.target.closest('#ct-grp-new')) { editGroup(null); return; }
  const edit = e.target.closest('.ct-company-edit'); if (edit) { renameCompany(edit.dataset.company); return; }
  const fold = e.target.closest('.ct-company-toggle');
  if (fold) { const c = fold.dataset.company; CT.companies.has(c) ? CT.companies.delete(c) : CT.companies.add(c); drawMembers(); return; }
  const grp = e.target.closest('.ct-grp'); if (grp) { showGroup(grp.dataset.gid); return; }
  const row = e.target.closest('.ct-row'); if (!row) return;
  CT.person = CT.rows[+row.dataset.i];
  $$('#ct-list .ct-row').forEach((r) => r.classList.toggle('sel', r === row));
  renderCard(CT.person);
});
$('#ct-list').addEventListener('dblclick', (e) => {
  const grp = e.target.closest('.ct-grp'); if (grp) { writeToGroup(S.groups.find((g) => g.id === grp.dataset.gid)); return; }
  const row = e.target.closest('.ct-row'); if (row) writeTo(CT.rows[+row.dataset.i]); });

let ctTimer = null;
$('#ct-search').addEventListener('input', (e) => {
  clearTimeout(ctTimer);
  if ((CT.mode === 'search' || CT.searching) && !$('#ct-search').value.trim()) {
    const back = CT.prevMode || 'dept';
    if (back === 'personal') showPersonal();
    else if (back === 'groups') showGroups();
    else if (CT.dn) openDepartment(CT.dn, CT.title);
    else { CT.token++; CT.searching = false; CT.mode = 'dept'; showContactsHint(); }
    return;
  }
  if (e.isComposing) return;  // Half-typed pinyin is not a name yet; compositionend comes next.
  // Nobody here by that name: the whole company is searched by itself, unless another list was opened meanwhile.
  const token = CT.token;
  ctTimer = setTimeout(() => {
    if (token !== CT.token && !CT.searching) return;
    if (CT.mode === 'groups') { drawGroups(); return; }
    if (CT.mode !== 'search') { drawMembers(); if ($('#ct-list .ct-row')) return; }
    const q = $('#ct-search').value.trim();
    if (q.length > 1) ctTimer = setTimeout(() => { if (token === CT.token || CT.searching) searchCompany(q); }, 380);
  }, 120);
});
$('#ct-search').addEventListener('compositionend', (e) => e.target.dispatchEvent(new Event('input')));
$('#ct-search').addEventListener('keydown', (e) => {
  if (e.key === 'Escape') { e.target.value = ''; e.target.dispatchEvent(new Event('input')); return; }
  if (e.key !== 'Enter') return;
  if (CT.mode === 'groups') { e.preventDefault(); drawGroups(); return; }
  clearTimeout(ctTimer);
  const q = e.target.value.trim(); if (q) searchCompany(q);
});
async function searchCompany(q) {
  if (CT.mode !== 'search') CT.prevMode = CT.mode;
  const token = ++CT.token;
  CT.searching = true;
  MOTION.text($('#ct-title'), T('全公司搜索')); MOTION.text($('#ct-sub'), T('正在搜索…'));
  try {
    const rows = await api('findPeople', { query: q });
    if (token !== CT.token) return;
    CT.mode = 'search'; CT.rows = rows; CT.total = rows.length; CT.person = null; renderTree();
    drawMembers();  // Every server match is shown (the directory also matches pinyin).
    MOTION.text($('#ct-sub'), T`${rows.length} 人` + (rows.length >= 20 ? T(' · 最多显示 20 人') : ''));
  } catch (err) { if (token === CT.token) { MOTION.text($('#ct-title'), CT.mode === 'search' ? T('全公司搜索') : CT.title || T('通讯录')); MOTION.text($('#ct-sub'), ''); fail(err); } }
  finally { if (token === CT.token) CT.searching = false; }
}

// A colleague's details come from the directory (backend.person: encrypted cache,
// refreshed daily). Fields the directory leaves empty are not shown (this server
// exposes no 工号/办公地点/上级 today). Every field copies on click; the head image replaces the
// coloured initials when the directory has one.
const PERSON_FIELDS = [['name', T('姓名')], ['email', T('邮箱')], ['company', T('公司')], ['dept', T('部门')], ['unit', T('子部门')], ['title', T('职位')], ['mobile', T('手机')], ['phone', T('办公电话')],
  ['fax', T('传真')], ['address', T('地址')], ['employeeNo', T('工号')], ['office', T('办公地点')], ['manager', T('上级')]];
const PERSON = new Map();  // email (lower case) -> details promise, for this run only.
function personDetails(email, refresh = false) {
  const key = String(email || '').toLowerCase();
  if (!key) return Promise.resolve(null);
  if (!refresh && PERSON.has(key)) return PERSON.get(key);
  const p = api('person', { email, refresh }).catch(() => null);
  PERSON.set(key, p);
  return p;
}
function mergePerson(p, d) {
  if (!d || !d.found) return { ...p };
  const out = { ...p };
  for (const [k] of PERSON_FIELDS) if (d[k]) out[k] = d[k];
  out.avatar = d.avatar || ''; out.found = true;
  return out;
}
function personAvatar(p, cls) {
  return p.avatar ? `<img class="avatar ${cls} photo" src="${esc(p.avatar)}" alt="">` : avatarHtml(p.name, p.email, cls);
}
function factsHtml(p) {
  return PERSON_FIELDS.filter(([k]) => p[k]).map(([k, label]) =>
    `<dt>${label}</dt><dd class="copyable" data-copy="${esc(p[k])}" title="${T`点击复制${label}`}">${esc(p[k])}<i data-icon="copy"></i></dd>`).join('');
}
async function copyText(text, label) {
  const ok = await api('copyText', { text }).catch(() => false);
  toast(ok ? T`已复制${label || ''}` : T('无法访问剪贴板'), { error: !ok });
  return ok;
}
document.addEventListener('click', (e) => {
  const dd = e.target.closest('.copyable'); if (!dd) return;
  const dt = dd.previousElementSibling;
  copyText(dd.dataset.copy, dt ? dt.textContent : '');
});

function renderCard(p, details) {
  const card = $('#ct-card');
  if (!p) {
    const [main, sub] = CT.mode === 'groups' ? [T('选择一个收件人组查看成员'), T('双击收件人组直接写邮件')]
      : CT.mode === 'personal' ? [T('选择一位联系人查看详情'), T('双击联系人直接写邮件')]
      : [T('选择一位同事查看详情'), T('双击联系人直接写邮件')];
    card.innerHTML = `<div class="empty"><div class="empty-art">${iconHtml('contacts')}</div><p>${main}</p><p class="muted small">${sub}</p></div>`;
    return;
  }
  const shown = mergePerson({ ...p, dept: p.dept || (CT.mode === 'dept' ? CT.title : '') }, details);
  card.innerHTML = `<div class="ct-card">
    ${personAvatar(shown, 'xl')}
    <h1>${esc(shown.name || shown.email)}</h1>
    ${shown.title ? `<p class="muted">${esc(shown.title)}</p>` : ''}
    <dl class="ct-facts">${factsHtml(shown)}
      ${CT.mode === 'personal' ? `<dt>${T('来源')}</dt><dd>${p.fromMail ? T('往来邮件（只在本机）') : T('个人通讯录')}</dd>` : ''}
    </dl>
    <p class="muted small ct-detail-note">${details === undefined ? T('正在读取详细信息…') : details && details.found ? T('点击任一项即可复制') : CT.mode === 'personal' ? '' : T('组织通讯录中没有更多信息')}</p>
    <div class="ct-actions">
      <button class="btn primary" id="ct-write"><i data-icon="pen"></i>${T('写邮件')}</button>
      <button class="btn ghost" id="ct-mails"><i data-icon="search"></i>${T('查看往来邮件')}</button>
      ${CT.mode === 'personal' && p.fromMail ? `<button class="btn ghost" id="ct-hide">${T('移除')}</button>` : ''}
    </div></div>`;
  renderIcons(card);
  if ($('#ct-hide')) $('#ct-hide').onclick = () => hideMailContact(p);
  $('#ct-write').onclick = () => writeTo(shown);
  $('#ct-mails').onclick = () => mailsWith(shown);
  if (details === undefined) personDetails(p.email).then((d) => { if (CT.person === p) renderCard(p, d); });
}

// ---------------------------------------------------------------- person popover (reader names)
// Clicking a sender or recipient in the reader shows who it is; 写邮件 stays one click away.
function closePersonPop() { const pop = $('#person-pop'); if (pop) pop.remove(); }
// hover: the compose chips' card — no buttons (writing to them is already under way).
function personPopover(anchor, person, hover = false) {
  const cur = $('#person-pop');
  if (!hover && cur && !cur.classList.contains('hover') && cur._anchor === anchor) { closePersonPop(); return; }
  closePersonPop();
  const pop = document.createElement('div');
  pop.id = 'person-pop'; pop.className = 'person-pop' + (hover ? ' hover' : ''); pop.setAttribute('role', 'dialog');
  pop._anchor = anchor;
  document.body.appendChild(pop);
  const draw = (details) => {
    const p = mergePerson(person, details);
    pop.innerHTML = `<div class="pp-head">${personAvatar(p, '')}<div class="pp-who"><b>${esc(p.name || p.email)}</b>
        ${p.title ? `<div class="muted small">${esc(p.title)}</div>` : ''}</div></div>
      <dl class="ct-facts pp-facts">${factsHtml({ ...p, name: '' })}</dl>
      ${details === undefined ? `<p class="muted small pp-note">${T('正在读取…')}</p>` : ''}
      <div class="pp-actions"><button class="btn primary" data-pp="write"><i data-icon="pen"></i>${T('写邮件')}</button>
        <button class="btn ghost" data-pp="mails"><i data-icon="search"></i>${T('查看往来邮件')}</button></div>`;
    renderIcons(pop);
    if (hover) $$('.pp-actions > *', pop).forEach((b) => b.remove());
    else $('[data-pp="write"]', pop).onclick = () => { closePersonPop(); writeTo(p); };
    if (!hover) $('[data-pp="mails"]', pop).onclick = () => { closePersonPop(); mailsWith(p); };
    place();
    if (details !== undefined && window.personExtra) window.personExtra(pop, p).then(() => pop.isConnected && place());  // 人物卡片 (memory.js)
  };
  const place = () => {
    const r = anchor.getBoundingClientRect(), w = pop.offsetWidth, h = pop.offsetHeight;
    pop.style.left = Math.max(8, Math.min(r.left, innerWidth - w - 8)) + 'px';
    pop.style.top = (r.bottom + 6 + h > innerHeight - 8 ? Math.max(8, r.top - h - 6) : r.bottom + 6) + 'px';
  };
  draw(undefined);
  personDetails(person.email).then((d) => { if (pop.isConnected) draw(d); });
}
document.addEventListener('mousedown', (e) => {
  const pop = $('#person-pop');
  if (!pop || e.target.closest('#person-pop') || (pop._anchor && pop._anchor.contains(e.target))) return;
  closePersonPop();
});
document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && $('#person-pop')) { e.stopPropagation(); closePersonPop(); } }, true);
$('.reader-scroll').addEventListener('scroll', closePersonPop);
$('#r-from-name').addEventListener('click', (e) => {
  const email = ($('#r-from-mail').textContent || '').replace(/^<|>$/g, '');
  if (email) personPopover(e.currentTarget, { name: e.currentTarget.textContent === email ? '' : e.currentTarget.textContent, email });
});
// Resting the pointer on a compose recipient shows the same card; it stays while the pointer
// is on the chip or the card (so a field can be copied) and goes when it leaves both.
const CHIP_HOVER = { timer: 0, chip: null };
function chipHoverEnd() {
  clearTimeout(CHIP_HOVER.timer);
  CHIP_HOVER.timer = setTimeout(() => { const pop = $('#person-pop.hover'); if (pop && pop.matches(':hover')) return; if (pop) closePersonPop(); CHIP_HOVER.chip = null; }, 200);
}
$('.composer').addEventListener('mouseover', (e) => {
  const chip = e.target.closest('.chips .chip');
  if (!chip || dragChip || !EMAIL_RE.test(chip.dataset.email)) return;
  clearTimeout(CHIP_HOVER.timer);
  if (chip === CHIP_HOVER.chip && $('#person-pop.hover')) return;  // Back on the chip whose card is open.
  CHIP_HOVER.chip = chip;
  CHIP_HOVER.timer = setTimeout(() => { if (chip.isConnected && chip.matches(':hover')) personPopover(chip, { name: chip.dataset.name, email: chip.dataset.email }, true); }, 450);
});
$('.composer').addEventListener('mouseout', (e) => { const chip = e.target.closest('.chips .chip'); if (chip && !chip.contains(e.relatedTarget)) chipHoverEnd(); });
$('.composer').addEventListener('dragstart', () => { clearTimeout(CHIP_HOVER.timer); if ($('#person-pop.hover')) closePersonPop(); });
document.addEventListener('mouseout', (e) => { const pop = e.target.closest('#person-pop.hover'); if (pop && !pop.contains(e.relatedTarget)) chipHoverEnd(); });
function writeTo(p) {
  const name = String(p.name || '').replace(/["<>]/g, '');
  startCompose('new', null, { to: [name ? `"${name}" <${p.email}>` : p.email] });
}
function mailsWith(p) {
  // 往来邮件: every message between this person and me (webmail's 'dealings').
  SF.set({ with: p.email }); $('#search').value = '';  // The chip names the person.
  runSearch('');
  MOTION.text($('#list-title'), T('往来邮件'));
}
// Ctrl+F in the contacts view searches people, not mail.
document.addEventListener('keydown', (e) => {
  if (S.local === 'contacts' && e.ctrlKey && (e.key === 'f' || e.key === 'F')) { e.preventDefault(); e.stopImmediatePropagation(); $('#ct-search').focus(); $('#ct-search').select(); }
}, true);
renderCard(null);
