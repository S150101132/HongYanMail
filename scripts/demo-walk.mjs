// 用演示模式打开真程序，逐页点一遍；页面有未处理的错误就失败。不联网、不碰真实数据。
//   node scripts/demo-walk.mjs [hongyan.exe]      截图写到 target/demo-walk/
import { spawn, execFileSync } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const exe = resolve(process.argv[2] ?? join(root, 'target/debug/hongyan.exe'));
const [data, shots, port] = [join(root, `target/demo-walk-${process.pid}`), join(root, 'target/demo-walk'), 9377];
mkdirSync(data, { recursive: true }); mkdirSync(shots, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const app = spawn(exe, ['--demo'], { env: { ...process.env, HONGYAN_DATA_DIR: data, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` } });
const gone = new Promise((r) => app.on('exit', r));
const errors = [];
try {
  let page;
  for (let i = 0; i < 40 && !page; i++) {
    await sleep(500);
    page = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json()).then((l) => l.find((t) => t.type === 'page')).catch(() => null);
  }
  if (!page) throw new Error('程序的页面没有打开（调试端口连不上）');
  const ws = new WebSocket(page.webSocketDebuggerUrl); await new Promise((r) => { ws.onopen = r; });
  const waiting = new Map(); let n = 0;
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.id) { waiting.get(m.id)(m.result); waiting.delete(m.id); }
    if (m.method === 'Runtime.exceptionThrown') errors.push(m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text);
  };
  const cmd = (method, params = {}) => new Promise((r) => { waiting.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  const step = async (name, js, wait = 900) => {
    const out = await cmd('Runtime.evaluate', { expression: js, returnByValue: true });
    if (out.exceptionDetails || out.result.value === 'missing') errors.push(`${name}：找不到要点的东西`);
    await sleep(wait);
    writeFileSync(join(shots, `${name}.png`), Buffer.from((await cmd('Page.captureScreenshot')).data, 'base64'));
  };
  const click = (sel) => `(()=>{const e=document.querySelector(${JSON.stringify(sel)}); if(!e) return 'missing'; e.click(); return 'ok'})()`;
  await cmd('Runtime.enable'); await cmd('Page.enable');
  await cmd('Emulation.setDeviceMetricsOverride', { width: 1500, height: 900, deviceScaleFactor: 1, mobile: false });
  await sleep(1500);
  // 快速连着切换：迟到的计时器不能碰已经移走的正文。
  for (const i of [1, 2, 3, 4, 5, 6]) await step(`mail-${i}`, click(`#mail-list .row[data-id="demo${i}"]`), 300);
  await sleep(3000);
  for (const id of ['nav-scheduled', 'nav-tasks', 'nav-contacts']) await step(id, click(`#${id}`));
  await step('settings', click('#btn-account'));
  for (const tab of ['compose', 'security', 'account', 'ai', 'me', 'archive', 'tasks', 'general']) await step(`settings-${tab}`, click(`#settings [data-tab="${tab}"]`));
  await step('compose', click('#btn-compose'), 1500);
  // 1080p 屏幕放大到 150% 时只有这么宽：写信、问鸿雁时列表和正文都要看得见，写了一半的话不能丢。
  await cmd('Emulation.setDeviceMetricsOverride', { width: 1280, height: 640, deviceScaleFactor: 1, mobile: false });
  const check = async (name, js) => { const out = await cmd('Runtime.evaluate', { expression: js, returnByValue: true, awaitPromise: true }); if (out.result.value !== true) errors.push(`${name}：${out.exceptionDetails?.exception?.description ?? out.result.value}`); };
  const clear = (sel) => `(()=>{const r=document.querySelector('${sel}').getBoundingClientRect(); return r.width > 200 && [0.1,0.5,0.9].every((x)=>{const e=document.elementFromPoint(r.left+r.width*x, r.top+r.height/2); return e && !!e.closest('${sel}')})})()`;
  await step('beside-close', `(()=>{document.querySelector('#settings [data-close]').click(); document.querySelector('#cmp-close').click(); document.querySelector('#folder-list .folder').click()})()`, 1500);
  await step('beside-open', click('#mail-list .row[data-id="demo1"]'), 1200);
  await step('beside-reply', click('#reader-body [data-act="reply"]'), 1500);
  await step('beside-type', `document.querySelector('#cmp-editor').focus(); document.execCommand('insertText', false, '写到一半的话')`, 300);
  await step('beside-other', click('#mail-list .row[data-id="demo3"]'), 1200);
  await check('写信时列表被挡住', clear('.list-pane')); await check('写信时正文被挡住', clear('#reader'));
  await check('换一封看以后，写了一半的话丢了', `document.querySelector('#cmp-editor').innerText.includes('写到一半的话')`);
  await step('beside-save', click('#cmp-save'));
  await step('drafts', `document.querySelectorAll('#folder-list .folder')[1].click()`, 1500);
  await check('本机草稿没有出现在草稿箱里', `!!document.querySelector('#mail-list .row[data-local="draft"]')`);
  await step('draft-menu', `document.querySelector('#mail-list .row[data-local="draft"]').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 200, clientY: 200 }))`, 400);
  await check('本机草稿的右键菜单混进了服务器邮件的操作', `(()=>{const n=document.querySelectorAll('#menu button').length; hideMenu(); return n === 2 || n + ' 项'})()`);
  await step('beside-fold', click('#cmp-min')); await check('收起后正文被挡住', clear('#reader'));
  await step('beside-unfold', click('#composer .cmp-head'));
  await check('展开后，写了一半的话丢了', `document.querySelector('#cmp-editor').innerText.includes('写到一半的话') && document.activeElement.id === 'cmp-editor'`);
  await step('beside-ask', click('#btn-ask'));
  await check('问鸿雁时列表被挡住', clear('.list-pane')); await check('问鸿雁时正文被挡住', clear('#reader'));
  // 信不能丢、不能写错地方：保存慢、保存失败、边写边换、边写边删。
  const letters = (name, js) => check(name, `(async()=>{const real=api, wait=(ms)=>new Promise((r)=>setTimeout(r,ms)), ed=$('#cmp-editor');
    const type=(t)=>{ed.focus(); getSelection().selectAllChildren(ed); getSelection().collapseToStart(); document.execCommand('insertText',false,t)};
    localStorage.setItem('hy-ai-write','1');
    try { return await (async()=>{${js}})() } finally { api=real; await wait(300) }})()`);
  await letters('保存失败时，AI 的回复写进了另一封信', `await startCompose('new'); type('甲'); const mine=C.draft;
    api=(m,...a)=>m==='saveDraft'?Promise.reject({message:'x'}):m==='draftReply'?Promise.resolve({text:'AI 写的'}):real(m,...a);
    await writeReply(S.message,{label:'同意',hint:''}); return C.draft===mine && C.dirty && !ed.innerText.includes('AI 写的')`);
  await letters('关闭时保存失败，信没有回来', `api=(m,...a)=>m==='saveDraft'?Promise.reject({message:'x'}):real(m,...a);
    closeComposer(false); await wait(200); return !$('#composer').classList.contains('hidden') && C.dirty && ed.innerText.includes('甲')`);
  await letters('前一封保存得慢，把后一封当成已保存', `api=async(m,...a)=>{ if(m==='saveDraft') await wait(600); return real(m,...a)};
    const old=C.draft; closeComposer(false); await startCompose('new'); type('乙'); await wait(900); const now=C.draft;
    return now!==old && now.localId!==old.localId && C.dirty && ed.innerText.includes('乙') && !ed.innerText.includes('甲')`);
  await letters('保存期间又写的话没有算作未保存', `api=async(m,...a)=>{ const r=await real(m,...a); if(m==='saveDraft') await wait(400); return r};
    const p=saveDraft(true); await wait(50); type('丙'); await p; return C.dirty`);
  await letters('AI 写信的要点在换信时丢了', `await startCompose('new'); const id=C.draft.localId; C.dirty=false; writeFromNote(); await wait(200); $('#ai-note').value='周四上线';
    await startCompose('new'); const kept=await real('restoreDraft',{local_id:id}); return kept.html.includes('周四上线') && !C.ai && !ed.innerText.includes('周四上线')`);
  await letters('AI 起草到一半换信，已写的没有留下，或写进了新的信', `await startCompose('new'); const id=C.draft.localId; api=(m,p)=>{ if(m==='slow'){ S.streams.get(p.req)('写了一半'); return wait(700).then(()=>({text:'写了一半，写完了'})) } return real(m,p)};
    const run=streamIntoComposer('slow',{}); await wait(100); await startCompose('new'); await run; const kept=await real('restoreDraft',{local_id:id});
    return kept.html.includes('写了一半') && !kept.html.includes('ai-draft') && !ed.innerText.includes('写了一半')`);
  await letters('连点两次写邮件卡住，或没存下正在写的', `await startCompose('new'); type('戊'); const id=C.draft.localId; let n=0; api=async(m,...a)=>{ if(m==='saveDraft'){ n++; await wait(150) } return real(m,...a)};
    const both=await Promise.race([Promise.all([startCompose('new'),startCompose('new')]),wait(4000)]); const kept=await real('restoreDraft',{local_id:id}); return !!both && n===1 && !C.saving && kept.html.includes('戊')`);
  await letters('存着的时候点发送，信被换掉了', `type('己'); const mine=C.draft; api=async(m,...a)=>{ if(m==='saveDraft') await wait(200); if(m==='precheck'||m==='send'){ await wait(400); return Promise.reject({message:'x'}) } return real(m,...a)};
    setChips('to',['demo@example.invalid']); $('#cmp-subject').value='x'; const other=startCompose('new'); await wait(50); const sent=sendMail(); const got=await other; const same=C.draft===mine; await sent; return got===null && same`);
  await letters('关窗后马上重开同一封，拿到了旧内容', `type('庚'); const id=C.draft.localId; await saveDraft(true); type('辛'); api=async(m,...a)=>{ if(m==='saveDraft') await wait(300); return real(m,...a)};
    closeComposer(false); await openLocalDraft(id); return ed.innerText.includes('辛') && C.draft.localId===id`);
  await letters('关窗后 AI 的字还写进关掉的信', `await startCompose('new'); api=(m,p)=>m==='slow'?wait(300).then(()=>({text:'迟到'})):real(m,p); const run=streamIntoComposer('slow',{}); closeComposer(false); await run; return C.draft===null && !C.dirty`);
  await letters('打开写信窗口失败', `return !!(await startCompose('new'))`);
  await letters('发送途中能换成另一封信', `C.sending=true; const mine=C.draft; const got=await startCompose('new'); C.sending=false; return got===null && C.draft===mine`);
  await letters('删掉正开着的草稿以后，信还开着', `type('丁'); await saveDraft(true); await deleteLocalDraft(C.draft.localId); await wait(100); return $('#composer').classList.contains('hidden') && C.draft===null`);
  // Ctrl+K 找得到具体的设置，点了就跳到那一项。
  for (const [word, id] of [['通知', 'pref-notify'], ['开机启动', 'pref-autostart'], ['撤销发送', 'pref-undo'], ['语言', 'pref-lang'], ['标为已读', 'pref-markread'], ['API Key', 'ai-key'], ['签名', 'pref-signature-head'], ['正文大小', 'pref-zoom']]) {
    await step(`find-${id}`, `(()=>{CP.open('${word}'); const i=[...document.querySelectorAll('#cp-list .cp-item')].find((x)=>/设置 ·/.test(x.textContent)); if(!i) return 'missing'; i.click()})()`, 500);
    await check(`Ctrl+K「${word}」没有跳到这一项设置`, `(()=>{const e=document.querySelector('.st-found'), f=document.querySelector('#${id}'); const r=f.getBoundingClientRect(); return !!e && r.top>0 && r.bottom<innerHeight})()`);
    await cmd('Runtime.evaluate', { expression: `document.querySelectorAll('.st-found').forEach((e)=>e.classList.remove('st-found')); document.querySelector('#settings [data-close]').click()` });
  }
  await cmd('Runtime.evaluate', { expression: `document.querySelector('.reader-scroll').dispatchEvent(new WheelEvent('wheel', { deltaY: -1, ctrlKey: true, cancelable: true }))` });
  await step('zoom', '1', 900);
  await check('Ctrl+滚轮没有放大正文并记住', `api('prefs').then((p)=>p.bodyZoom === 110 && getComputedStyle(document.querySelector('#r-frame')).zoom === '1.1')`);
  ws.close();
} catch (e) { errors.push(e.message); }
if (app.exitCode === null) { try { execFileSync('taskkill', ['/PID', String(app.pid)]); } catch { /* 已经退出 */ } } // 相当于点 ✕
if (await Promise.race([gone.then(() => false), sleep(25000).then(() => true)])) { app.kill(); errors.push('关窗后没有退出'); }
await sleep(1500); rmSync(data, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
for (const e of new Set(errors)) console.error(' -', e);
console.log(errors.length ? 'demo-walk: failed' : 'demo-walk: ok'); process.exit(errors.length ? 1 : 0);
