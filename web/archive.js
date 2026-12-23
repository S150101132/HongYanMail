'use strict';
/* 鸿雁 · 本地存档: the official client's archived mail and an Outlook .pst (read-only), its settings and
   scanning. Rows come from the backend's encrypted catalog and open like other mail
   (as read-only messages). Uses app.js globals. */

S.archive = { folder: '', pst: '', messages: 0, scanning: null };
const archiveOn = (a) => !!(a.folder || a.pst);

function renderArchiveNav() {
  const a = S.archive;
  $('#nav-archive').classList.toggle('hidden', !archiveOn(a));
  $('#nav-archive').classList.toggle('on', S.local === 'archive');
  $('#archive-count').textContent = a.scanning ? '…' : '';
}
const _archiveRenderFolders = renderFolders;
renderFolders = function () { _archiveRenderFolders(); renderArchiveNav(); };

function archiveStatusText(a) {
  if (!archiveOn(a)) return '';
  if (a.scanning) return a.scanning.total ? T`正在扫描：${Math.floor(100 * a.scanning.done / a.scanning.total)}%…` : T('正在扫描…');
  const last = a.lastScan;
  if (!last) return T('还没有扫描。');
  return T`已收录 ${a.messages} 封邮件，上次扫描 ${last.at}` +
    (last.failedCount ? T`；${last.failedCount} 处无法读取，已跳过` : '') + T('。');
}
function applyArchiveStatus(a) {
  S.archive = { ...S.archive, ...a };
  if (!$('#settings').classList.contains('hidden') || a.folder !== undefined) {
    setPath($('#archive-folder'), S.archive.folder); setPath($('#archive-pst'), S.archive.pst);
    $('#archive-status').textContent = archiveStatusText(S.archive);
    $('#archive-rescan').classList.toggle('hidden', !archiveOn(S.archive));
    $('#archive-rescan').disabled = !!S.archive.scanning;
    $('#archive-off').classList.toggle('hidden', !archiveOn(S.archive));
    if ((a.folder !== undefined || a.pst !== undefined) && !$('#settings').classList.contains('hidden') && typeof renderSidePicks === 'function') renderSidePicks();
  }
  renderArchiveNav();
}

async function scanArchive(quiet) {
  if (S.archive.scanning) return;
  applyArchiveStatus({ scanning: { done: 0, total: 0 } });
  try {
    const result = await api('archiveScan');
    applyArchiveStatus({ ...result, scanning: null });
    if (!quiet) toast(T`本地存档扫描完成：共 ${result.messages} 封` + (result.failed.length ? T`，${result.lastScan.failedCount} 处无法读取` : ''));
    if (S.local === 'archive') showArchive();
  } catch (err) {
    applyArchiveStatus({ scanning: null });
    if (!quiet || err.code !== 'ARCHIVE_SCANNING') fail(err);
  }
}
on('archiveProgress', (p) => { if (p) applyArchiveStatus({ scanning: p }); });

async function showArchive() {
  S.local = 'archive'; S.search = null; S.listToken++; S.multi.clear(); resetFilter(); renderSelection();
  const token = S.listToken;
  S.rows = []; S.more = false; S.total = null; $('#search').value = '';
  renderFolders();
  MOTION.text($('#list-title'), T('本地存档'));
  MOTION.text($('#list-sub'), S.archive.scanning ? T('正在扫描…') : T('只读 · 只在这台电脑上'));
  $('#mail-list').innerHTML = '<div class="skeleton"></div>'.repeat(4);
  try {
    const view = await api('archiveView');
    if (token !== S.listToken) return;
    S.rows = view.rows; S.total = view.total;
    renderList();
    MOTION.text($('#list-sub'), view.total ? T`${view.total} 封 · 只读，只在这台电脑上` : '');
    if (!view.total) {
      $('#mail-list').innerHTML = S.archive.scanning
        ? `<div class="list-foot">${T('正在扫描本地存档，完成后显示在这里')}</div>`
        : `<div class="list-foot">${T('本地存档里还没有邮件。')}<br><br><button class="btn primary sm" id="archive-scan-now">${T('立即扫描')}</button></div>`;
      const scanBtn = $('#archive-scan-now');
      if (scanBtn) scanBtn.onclick = () => scanArchive(false);
    }
  } catch (err) { if (token === S.listToken) loadFailed($('#mail-list'), err.message, () => showArchive()); }
}
$('#nav-archive').onclick = showArchive;

// ---------------------------------------------------------------- settings
function renderArchiveSettings() { api('archiveStatus').then(applyArchiveStatus).catch(() => {}); }
const _archiveOpenSettings = openSettings;
openSettings = function (...args) { const r = _archiveOpenSettings(...args); renderArchiveSettings(); return r; };
$('#archive-pick').onclick = async () => {
  const folder = await api('pickFolder', { title: T('选择官方客户端的邮箱文件夹（其中有 archmails）') }).catch(fail);
  if (folder) saveArchive({ folder });
};
$('#archive-pick-pst').onclick = async () => {
  const path = await api('pickPst').catch(fail);
  if (path) saveArchive({ pst: path });
};
let archiveQueue = Promise.resolve();
function saveArchive(pick = {}) {
  archiveQueue = archiveQueue.then(async () => {
    try {
      const now = { folder: $('#archive-folder').dataset.path || '', pst: $('#archive-pst').dataset.path || '', ...pick };
      applyArchiveStatus(await api('setArchiveFolder', now));
      if (archiveOn(S.archive)) scanArchive(false); else toast(T('已停用本地存档'));
    } catch (err) { fail(err); }
  });
  return archiveQueue;
}
$('#archive-rescan').onclick = () => scanArchive(false);
$('#archive-off').onclick = async () => {
  if (!(await confirmDialog(T('停用本地存档'), T('左侧将不再显示「本地存档」，搜索和问鸿雁也不再包含这些邮件。官方客户端的文件和 .pst 文件不受影响，以后可以重新选择。'), T('停用'), true))) return;
  try {
    applyArchiveStatus(await api('setArchiveFolder', { folder: '', pst: '' }));
    if (S.local === 'archive') selectFolder(S.folderId);
  } catch (err) { fail(err); }
};

// On start: show the entry, and pick up newly archived mail (unchanged packs are skipped).
const _archiveEnterApp = enterApp;
enterApp = async function (...args) {
  const r = await _archiveEnterApp(...args);
  try {
    const status = await api('archiveStatus');
    applyArchiveStatus(status);
    if (archiveOn(status) && status.lastScan) setTimeout(() => scanArchive(true), 8000);
  } catch (e) { /* The archive is optional. */ }
  return r;
};
