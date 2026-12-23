'use strict';
/* 鸿雁 · 写信窗口. Every letter is written in a window of its own, so it can stand on another screen while the
   mail stays usable; one window holds one letter for as long as it is open. Any window opens one with openLetter;
   the page index.html#letter=<n> fetches it from the shell. What outlives the window (撤销发送, the outcome of a
   send, 撤销 of a discarded draft, "saved") is told to the main window, which shows it. */

// ---------------------------------------------------------------- opening one (from any window)
// opts.then: an AI draft to write into it, { method, params }; opts.title: added to its heading; opts.dirty: not saved yet.
// -> false when the letter already had a window, which comes to the front.
function openLetter(draft, opts = {}) { return api('openLetter', { job: { ...opts, draft } }); }
let composeAsked = { key: '', at: 0 };
// extra: fields to set on the draft, or a function that changes it. -> true once its window was asked for.
async function startCompose(mode, mid, extra = {}, mids = null, opts = {}) {
  const key = JSON.stringify([mode, mid, mids, typeof extra === 'function' ? '' : extra]);
  if (composeAsked.key === key && performance.now() - composeAsked.at < 800) return false;  // A double click is one letter.
  composeAsked = { key, at: performance.now() };
  try {
    const box = mode === 'new' && !mid && !mids ? currentBox() : null;
    const draft = await api('compose', box ? { mode, mid, mailbox: box.id } : mids ? { mode, mids } : { mode, mid });
    if (mid && mode !== 'new') draft.sourceMid = mid;  // 已回复 / 已转发 on its 要我做 card (understand.js) once it goes out.
    if (typeof extra === 'function') extra(draft); else Object.assign(draft, extra);
    await openLetter(draft, opts);
    return true;
  } catch (err) { fail(err); return false; }
}
async function openLocalDraft(id) {
  PENDING_DELETE.delete(id);  // Opened again during its 撤销 window: it stays.
  try { if (!(await api('frontLetter', { id }))) await openLetter(await api('restoreDraft', { local_id: id })); } catch (err) { fail(err); }
}
async function editServerDraft(mid) {
  PENDING_DELETE.delete(mid);  // Opened again during its undo window: it stays.
  try { if (!(await api('frontLetter', { id: mid }))) await openLetter(await api('editServerDraft', { mid })); } catch (err) { fail(err); }
}
async function deleteLocalDraft(id) {
  if (await api('discardLetter', { id }).catch(() => false)) return;  // Open now: the same as 丢弃 there.
  const row = $(`#mail-list .row[data-id="${CSS.escape(id)}"]`);
  if (row) MOTION.list($('#mail-list'), () => row.remove());
  const mine = pendingDelete(id);
  afterUndo(T('已丢弃草稿'), () => {
    if (mine()) api('deleteDraft', { local_id: id }).then(refreshDraftCount).catch(fail);
  }, () => { PENDING_DELETE.delete(id); renderFolders(); if (inDraftsFolder()) renderList(); });
  renderFolders();
}
const PENDING_DELETE = new Map();  // localId -> the token of the discard that may delete it
function pendingDelete(id) { const token = {}; PENDING_DELETE.set(id, token); return () => PENDING_DELETE.get(id) === token && PENDING_DELETE.delete(id); }

// ---------------------------------------------------------------- the main window's part
// Every open letter is saved and closed (signing out, another account). -> false: one could not be saved and stays.
let lettersSettled = null;
function closeLetters() {
  return new Promise((done) => { lettersSettled = done; api('closeLetters').catch(() => done(false)); });
}
on('lettersClosed', (ok) => { if (lettersSettled) lettersSettled(ok); lettersSettled = null; });
on('letterSaved', ({ localId, server, serverDraftId }) => {
  PENDING_DELETE.delete(localId);  // Saved again: a deletion still waiting out its undo must not take it.
  if (serverDraftId) PENDING_DELETE.delete(serverDraftId);
  if (server) serverDraftSaved();
  refreshDraftCount();
});
on('letterKept', ({ localId, server, serverDraftId }) => toast(server ? T('已保存到服务器草稿箱') : T('已保存到本机草稿'),
  { action: { label: T('继续写'), run: () => (server && serverDraftId ? editServerDraft(serverDraftId) : openLocalDraft(localId)) } }));
on('letterSent', ({ res, meta }) => {
  if (res.state === 'Held') { showHold(res, meta); return; }  // 撤销发送: the bar counts down and can bring it back.
  sendOutcome(res, meta); showAfter(res.after);
});
// Discard: gone at once, no question. Undo brings the letter back as it was; its local copy
// (and server draft, moved to Deleted so it stays recoverable) is deleted only when the toast expires.
on('letterDiscarded', (snap) => {
  const id = snap.localId, serverId = snap.serverDraftId || '', mine = pendingDelete(id);
  const mineServer = serverId ? pendingDelete(serverId) : null;
  if (serverId) {
    if (S.selected === serverId) removeRow(serverId);
    else if (rowOf(serverId)) S.rows = S.rows.filter((r) => r.id !== serverId);
  }
  renderFolders(); if (inDraftsFolder() || S.search) renderList();
  afterUndo(T('已丢弃草稿'), () => {
    if (mine()) api('deleteDraft', { local_id: id }).then(refreshDraftCount).catch(() => {});
    if (mineServer && mineServer()) api('delete', { mid: serverId }).then(() => {
      api('folders').then((f) => { S.folders = f; renderFolders(); }).catch(() => {});
      if (inDraftsFolder()) loadList(true);
    }).catch((err) => { fail(err); if (inDraftsFolder()) loadList(true); });
  }, () => {
    PENDING_DELETE.delete(id);
    if (serverId) PENDING_DELETE.delete(serverId);
    if (serverId && inDraftsFolder()) loadList(true);
    openLetter(snap, { dirty: true }).catch(fail);
  });
});
on('openSettings', (page) => openSettings(page));

// ---------------------------------------------------------------- the letter's own window
function tellMain(name, value) { return api('notifyMain', { name, value }).catch(() => {}); }
async function enterLetter() {
  document.documentElement.classList.add('letter-only');
  const [profile, job] = await Promise.all([api('profile').catch(() => null), api('letterJob', { token: LETTER }).catch(() => null)]);
  $('#boot').classList.add('hidden');
  if (!profile || !profile.account || !job) { api('closeWindow'); return; }
  S.profile = profile; S.prefs = profile.prefs;
  applyTheme(S.prefs.theme, S.prefs.density);
  if (window.HY_USAGE) HY_USAGE.load();
  let draft = job.draft;
  if (job.again) draft = await lastSaved(draft);  // The page was loaded again after a crash: go on from what was saved.
  openComposer(draft, job.title);
  C.dirty = !!job.dirty; entered = true;
  if (job.close || closeAsked) { closeLetter(!!job.close || closeAsked.all); return; }  // Quitting, or another account, was asked for while this page was loading.
  if (job.then && !job.again) writeInto(job.then);
}
async function lastSaved(draft) {
  try { return await api('restoreDraft', { local_id: draft.localId }); } catch (e) { /* never saved here, or kept on the server */ }
  if (draft.serverDraftId) try {
    const again = await api('editServerDraft', { mid: draft.serverDraftId });
    await api('letterIds', { token: LETTER, local: again.localId, server: again.serverDraftId || draft.serverDraftId });  // It has a new id here.
    return again;
  } catch (e) { /* the first version, then */ }
  return draft;
}
// The AI draft a letter was opened for. An encrypted original is sent along only when the user agrees, this once.
async function writeInto({ method, params }) {
  try { await streamIntoComposer(method, params); } catch (err) {
    if (err.code === 'AI_ENCRYPTED_CONFIRM' && !params.allow_encrypted) {
      if (await confirmEncryptedAi(T('要回复的邮件是加密的。起草需要把解密后的正文发送到外部 AI 服务，邮件将不再只在你和收件人之间保密。仅这一次、仅这一封。'))) {
        await writeInto({ method, params: { ...params, allow_encrypted: true } });
      }
    } else if (err.code !== 'AI_CANCELLED') fail(err);
  }
}
function letterTitle() { if (LETTER) document.title = ($('#cmp-subject').value.trim() || T('（无主题）')) + ' · ' + $('#cmp-title').textContent; }
// ✕, Escape, Ctrl+W, and quitting (all: true): kept as a draft first. A send on its way is waited for; one that
// still asks something is dropped, the letter stays a draft.
let entered = false, closeAsked = null;  // The letter is on the screen (or was, and went out); closing asked for before that.
async function closeLetter(all) {
  if (!entered) { closeAsked = { all: all || !!(closeAsked && closeAsked.all) }; return; }  // Still loading: enterLetter does it.
  if (C.closing) return;
  if (C.posting && !all) { api('keepLetter').catch(() => {}); toast(T('正在发送这封邮件，请稍等'), { error: true }); return; }
  C.closing = true; clearInterval(C.timer);
  while (C.posting) await C.posting;
  if (!C.draft) { api('closeWindow'); return; }  // Sent meanwhile.
  if (S.streams.size) stopStreams().catch(() => {});
  keepPoints();
  let res = null;
  while (C.dirty || C.saving) {
    if (C.saving) { await C.saving; continue; }
    res = await saveDraft(true) || (C.draft.serverDraftId ? await saveDraft(true, false) : null);  // The server cannot take it now: this computer keeps it.
    if (!res) { C.closing = false; startAutosave(); unsavedLetter(); return; }
  }
  if (res && !all) await tellMain('letterKept', { localId: C.draft.localId, server: !!res.serverDraftId && !res.serverError, serverDraftId: res.serverDraftId || '' });
  api('closeWindow');
}
async function unsavedLetter() {  // Quitting stops here too: the window stays until the user decides.
  api('keepLetter').catch(() => {});
  if (!$('#prompt').classList.contains('hidden')) { toast(T('草稿没有保存成功'), { error: true }); return; }
  if (await confirmDialog(T('草稿没有保存成功'), T('现在关闭，没有保存的内容会丢失。可以留在这里再试一次，或者先把内容复制出来。'), T('不保存，直接关闭'), true)) api('closeWindow');
}
async function discardLetter() {
  if (!C.draft || C.posting || C.closing) return;
  C.closing = true; clearInterval(C.timer); keepPoints();
  while (C.saving) await C.saving;
  await tellMain('letterDiscarded', { ...collectDraft(), html: settledHtml(), attachments: C.draft.attachments || [], encrypt: C.encrypt, sign: C.sign });
  api('closeWindow');
}
on('letterClose', ({ all }) => closeLetter(all));
on('letterDiscard', discardLetter);
if (LETTER) document.addEventListener('keydown', (e) => {
  const k = e.key.toLowerCase();
  if (k === 'f5' || (e.ctrlKey && k === 'r')) { e.preventDefault(); e.stopPropagation(); return; }  // Loading the page again would drop what is not saved yet.
  if (e.ctrlKey && !e.shiftKey && !e.altKey && (k === 'w' || k === 'n')) { e.preventDefault(); e.stopPropagation(); if (k === 'w') closeLetter(false); else startCompose('new'); }
}, true);
// An attachment dragged out of a mail in another window (app.js sets it).
const ATT_DRAG = 'text/x-hongyan-attachment';
async function dropAttachment(data) {
  try { const { mid, part } = JSON.parse(data); addAttachments([await api('attachmentFile', { mid, part })]); } catch (err) { fail(err); }
}
