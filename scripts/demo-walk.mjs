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
const pages = () => fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json()).then((l) => l.filter((t) => t.type === 'page')).catch(() => []);
// 连上一个窗口的页面：主窗口，或一个写信窗口。
async function attach(target) {
  const ws = new WebSocket(target.webSocketDebuggerUrl); await new Promise((r) => { ws.onopen = r; });
  const waiting = new Map(); let n = 0;
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.id) { waiting.get(m.id)(m.result ?? {}); waiting.delete(m.id); }
    if (m.method === 'Runtime.exceptionThrown') errors.push(m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text);
  };
  ws.onclose = () => { for (const f of waiting.values()) f({}); waiting.clear(); };
  const cmd = (method, params = {}) => new Promise((r) => { if (ws.readyState !== 1) { r({}); return; } waiting.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  const js = async (expression) => { const out = await cmd('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }); return out.exceptionDetails ? `出错：${out.exceptionDetails.exception?.description}` : out.result?.value; };
  const shot = async (name) => { const { data: png } = await cmd('Page.captureScreenshot'); if (png) writeFileSync(join(shots, `${name}.png`), Buffer.from(png, 'base64')); };
  const step = async (name, code, wait = 900) => {
    const out = await cmd('Runtime.evaluate', { expression: code, returnByValue: true });
    if (out.exceptionDetails || out.result?.value === 'missing') errors.push(`${name}：找不到要点的东西`);
    await sleep(wait); await shot(name);
  };
  const check = async (name, code) => { const v = await js(code); if (v !== true) errors.push(`${name}：${v}`); };
  await cmd('Runtime.enable'); await cmd('Page.enable');
  return { id: target.id, cmd, js, step, check, shot, close: () => ws.close() };
}
const until = async (what, test, ms = 8000) => { for (let t = 0; t < ms; t += 100) { const v = await test(); if (v) return v; await sleep(100); } errors.push(`等不到：${what}`); return null; };
const seen = new Set();
const letterPages = async () => (await pages()).filter((t) => t.url.includes('#letter='));
// 刚打开的那个写信窗口。
async function letter(what) {
  const t = await until(`${what}的写信窗口`, async () => (await letterPages()).find((x) => !seen.has(x.id)));
  if (!t) throw new Error(`${what}：写信窗口没有打开`);
  seen.add(t.id);
  const w = await attach(t);
  await until(`${what}的写信窗口里的信`, () => w.js(`typeof C !== 'undefined' && !!C.draft`));
  await w.js(`window.real = api; window.pause = (ms) => new Promise((r) => setTimeout(r, ms));
    window.type = (t) => { const ed = $('#cmp-editor'); ed.focus(); getSelection().selectAllChildren(ed); getSelection().collapseToStart(); document.execCommand('insertText', false, t); };
    window.body = () => $('#cmp-editor').innerText; localStorage.setItem('hy-ai-write', '1'); 1`);
  return w;
}
const closed = (what, w) => until(`${what}：写信窗口没有关上`, async () => !(await letterPages()).some((t) => t.id === w.id));
const stuck = setTimeout(() => { console.error('demo-walk: 五分钟没走完，程序可能卡死了'); app.kill(); process.exit(1); }, 300000); stuck.unref();
try {
  let first;
  for (let i = 0; i < 40 && !first; i++) { await sleep(500); first = (await pages())[0]; }
  if (!first) throw new Error('程序的页面没有打开（调试端口连不上）');
  const main = await attach(first);
  const { cmd, step, check } = main;
  const click = (sel) => `(()=>{const e=document.querySelector(${JSON.stringify(sel)}); if(!e) return 'missing'; e.click(); return 'ok'})()`;
  await cmd('Emulation.setDeviceMetricsOverride', { width: 1500, height: 900, deviceScaleFactor: 1, mobile: false });
  await sleep(1500);
  // 快速连着切换：迟到的计时器不能碰已经移走的正文。
  for (const i of [1, 2, 3, 4, 5, 6]) await step(`mail-${i}`, click(`#mail-list .row[data-id="demo${i}"]`), 300);
  await sleep(3000);
  // 行上的样子手动改过以后（打开就标为已读），再变回去也要看得见。
  await check('标回未读，列表里没有变', `(() => { const row = () => $('#mail-list .row[data-id="demo6"]'), r = rowOf('demo6'), was = r.flags.read;
    r.flags.read = false; renderList(); row().classList.remove('unread'); renderList(); const ok = row().classList.contains('unread'); r.flags.read = was; renderList(); return ok; })()`);
  for (const id of ['nav-scheduled', 'nav-tasks', 'nav-contacts']) await step(id, click(`#${id}`));
  await step('settings', click('#btn-account'));
  for (const tab of ['compose', 'security', 'account', 'ai', 'me', 'archive', 'tasks', 'general']) await step(`settings-${tab}`, click(`#settings [data-tab="${tab}"]`));
  await main.js(`document.querySelector('#settings [data-close]').click(); document.querySelector('#folder-list .folder').click()`); await sleep(1200);
  const drafts = (id) => `api('restoreDraft', { local_id: ${JSON.stringify(id)} }).then((d) => d.html, () => '')`;
  const clear = (sel) => `(()=>{const r=document.querySelector('${sel}').getBoundingClientRect(); return r.width > 200 && [0.1,0.5,0.9].every((x)=>{const e=document.elementFromPoint(r.left+r.width*x, r.top+r.height/2); return e && !!e.closest('${sel}')})})()`;
  // 系统设了“减少动态效果”：照样能用（选中条曾经反复触发自己，页面卡死）。
  const motion = (value) => cmd('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value }] });
  await motion('reduce'); await sleep(300);
  const alive = await Promise.race([main.js(`(async () => { $('#filter-seg button:nth-child(2)').click(); await new Promise((r) => setTimeout(r, 200)); $('#filter-seg button').click(); await new Promise((r) => setTimeout(r, 200)); return MOTION.reduced() && $$('#mail-list .row').length > 0; })()`), sleep(5000).then(() => '页面没有回应')]);
  if (alive !== true) { errors.push(`减少动态效果：${alive}`); throw new Error('减少动态效果时页面卡住'); }
  await motion('no-preference');
  // 1080p 屏幕放大到 150% 时只有这么宽：问鸿雁时列表和正文都要看得见。
  await cmd('Emulation.setDeviceMetricsOverride', { width: 1280, height: 640, deviceScaleFactor: 1, mobile: false });
  await step('mail', click('#mail-list .row[data-id="demo1"]'), 1200);
  await step('ask', click('#btn-ask'));
  await check('问鸿雁时列表被挡住', clear('.list-pane')); await check('问鸿雁时正文被挡住', clear('#reader'));
  await main.js(`hideAsk()`); await sleep(500);

  // 每封信一个窗口；主窗口照常能用。
  await main.js(`$('#reader-body [data-act="reply"]').click()`);
  const a = await letter('回复');
  // 刚删掉的收件人还在淡出，也不能再算收件人。
  await a.check('删掉的收件人还算在内', `(() => { const box = $('.chips[data-field="to"]'); addChip(box, $('input', box), { name: '', email: 'gone@example.com' }); const had = chipsValue('to').length;
    $$('.chip', box).at(-1).querySelector('button').click(); return had >= 1 && !!box.querySelector('.mo-ghost') && !chipsValue('to').some((v) => v.includes('gone@')) && !allRecipients().includes('gone@example.com'); })()`);
  await a.check('回复没有写在自己的窗口里', `!$('#composer').classList.contains('hidden') && getComputedStyle($('#app')).display === 'none' && chipsValue('to').length === 1 && !!$('#cmp-subject').value`);
  await a.js(`type('第一封')`); await a.shot('letter-reply');
  await step('beside-other', click('#mail-list .row[data-id="demo3"]'), 1200);
  await check('写信时主窗口的列表或正文被挡住', `${clear('.list-pane')} && ${clear('#reader')} && $('#composer').classList.contains('hidden')`);
  await main.js(`$('#btn-compose').click(); $('#btn-compose').click()`);  // 连点两次只开一封。
  const b = await letter('新邮件'); await sleep(1500);
  if ((await letterPages()).length !== 2) errors.push('连点两次“写邮件”开了两封');
  await b.js(`type('第二封')`);
  await a.check('两封信串了', `body().includes('第一封') && !body().includes('第二封')`); await b.check('两封信串了', `body().includes('第二封') && !body().includes('第一封')`);
  await b.shot('letter-new');
  // 开着的草稿再打开一次：还是那个窗口。
  const idA = await a.js(`saveDraft(true).then(() => C.draft.localId)`), idB = await b.js(`C.draft.localId`);
  await main.js(`openLocalDraft(${JSON.stringify(idA)})`); await sleep(1200);
  if ((await letterPages()).length !== 2) errors.push('同一封草稿开了两个窗口');
  await step('drafts', `document.querySelectorAll('#folder-list .folder')[1].click()`, 1500);
  await check('本机草稿没有出现在草稿箱里', `!!document.querySelector('#mail-list .row[data-local="draft"]')`);
  await step('draft-menu', `document.querySelector('#mail-list .row[data-local="draft"]').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 200, clientY: 200 }))`, 400);
  await check('本机草稿的右键菜单混进了服务器邮件的操作', `(()=>{const n=document.querySelectorAll('#menu button').length; hideMenu(); return n === 2 || n + ' 项'})()`);

  // 信不能丢：保存慢、保存失败、边写边关。
  await a.check('保存期间又写的话没有算作未保存', `(async()=>{ api=async(m,...x)=>{ const r=await real(m,...x); if(m==='saveDraft') await pause(400); return r}; const p=saveDraft(true); await pause(50); type('保存时写的'); await p; api=real; return C.dirty })()`);
  await a.js(`api=(m,...x)=>m==='saveDraft'?Promise.reject({message:'x'}):real(m,...x); closeLetter(false)`); await sleep(600);
  await a.check('保存失败时窗口还是关了，或没有提示', `!$('#prompt').classList.contains('hidden') && body().includes('保存时写的') && C.dirty`); await a.shot('letter-unsaved');
  const told = await main.js(`closeLetters()`);
  if (told !== false) errors.push(`有一封没存下，却说都关好了：${told}`);
  if (!(await letterPages()).some((t) => t.id === a.id)) errors.push('没存下的信，窗口被关掉了');
  await closed('都存好关掉', b);
  await check('关全部写信窗口时，写着的话丢了', `${drafts(idB)}.then((h) => h.includes('第二封'))`);
  await a.js(`$('#prompt [data-close]').click(); api=real; 1`); await sleep(300);
  a.js(`api=async(m,...x)=>{ if(m==='saveDraft') await pause(500); return real(m,...x)}; type('最后一句'); closeLetter(false)`);
  await closed('关窗', a);
  await check('关窗时写着的话丢了', `${drafts(idA)}.then((h) => h.includes('最后一句') && h.includes('保存时写的'))`);
  await main.js(`openLocalDraft(${JSON.stringify(idA)})`);
  const c = await letter('重开草稿');
  await c.check('重开草稿，内容不对', `body().includes('最后一句')`);

  // AI 起草：写进自己那封；写到一半关窗，写出来的留下；要点也留下。
  await c.js(`api=(m,p)=>{ if(m==='slow'){ setTimeout(()=>{ const f=S.streams.get(p.req); if(f) f('AI 写了一半'); },50); return pause(3000).then(()=>({text:'AI 写了一半，写完了'})) } return real(m,p)}; window.run=streamIntoComposer('slow',{}); 1`); await sleep(400);
  c.js(`closeLetter(false)`); await closed('AI 起草到一半关窗', c);
  await check('AI 起草到一半关窗，已写的没有留下', `${drafts(idA)}.then((h) => h.includes('AI 写了一半') && !h.includes('ai-draft') && h.includes('最后一句'))`);
  await main.js(`document.querySelector('#folder-list .folder').click()`); await sleep(1200);
  await main.js(`document.querySelector('#mail-list .row[data-id="demo1"]').click()`); await sleep(1200);
  await main.js(`writeReply(S.message, { label: '同意', hint: '' })`);
  const d = await letter('AI 起草回复'); await sleep(1500); await d.shot('letter-ai');
  await d.check('AI 连不上时，回复没有留下可以自己写', `!$('.ai-draft') && !!$('#cmp-editor .hy-quote') && !!$('.toast.err')`);
  const idD = await d.js(`C.draft.localId`);
  await d.js(`C.dirty=false; writeFromNote(); pause(300).then(()=>{ $('#ai-note').value='周四上线'; })`); await sleep(500);
  d.js(`closeLetter(false)`); await closed('要点没用就关窗', d);
  await check('AI 写信的要点在关窗时丢了', `${drafts(idD)}.then((h) => h.includes('周四上线'))`);

  // 发送：窗口关掉，主窗口倒数，撤销回到新窗口；只发一次；没问完就关窗的不发。
  await main.js(`startCompose('new', null, { to: ['demo@example.invalid'], subject: '撤销试验' })`);
  const e = await letter('要发送的信'); const idE = await e.js(`C.encrypt=false; C.sign=false; type('要发出去的话'); C.draft.localId`);
  e.js(`Promise.all([sendMail(), sendMail()])`); await closed('发送后', e);
  await until('撤销发送的倒数', () => main.js(`document.querySelectorAll('.toast.hold').length === 1`)); await main.shot('held');
  await main.js(`document.querySelector('.toast.hold button').click()`);
  const f = await letter('撤销发送');
  await f.check('撤销发送回来的信不对', `body().includes('要发出去的话') && C.draft.localId === ${JSON.stringify(idE)}`);
  await f.js(`C.encrypt=false; C.sign=false; $('#cmp-subject').value=''; sendMail(); 1`); await sleep(500);
  await f.check('没有主题时没有问', `!$('#prompt').classList.contains('hidden')`);
  f.js(`closeLetter(false)`); await closed('问题没答就关窗', f);
  await check('问题没答就关窗，信发出去了或草稿没了', `Promise.all([api('heldSends'), ${drafts(idE)}]).then(([h, t]) => h.length === 0 && t.includes('要发出去的话'))`);
  // 邮件的附件拖进写信窗口。
  await main.js(`openLocalDraft(${JSON.stringify(idE)})`); const at = await letter('拖附件');
  const drag = await main.js(`(()=>{const el=document.querySelector('.att[data-part]'), d=new DataTransfer(); el.dispatchEvent(new DragEvent('dragstart',{dataTransfer:d,bubbles:true})); return d.getData('text/x-hongyan-attachment')})()`);
  await at.js(`(()=>{const d=new DataTransfer(); d.setData('text/x-hongyan-attachment', ${JSON.stringify(drag)}); $('#cmp-editor').dispatchEvent(new DragEvent('drop',{dataTransfer:d,bubbles:true,cancelable:true}))})()`); await sleep(800);
  await at.check('附件没有拖进写信窗口', `C.draft.attachments.length === 1 && C.draft.attachments[0].size > 0 && !!$('#cmp-atts .cmp-att')`);
  at.js(`closeLetter(false)`); await closed('拖附件后关窗', at);
  // 丢弃：撤销能原样回来；从列表里删开着的草稿也一样。
  await main.js(`openLocalDraft(${JSON.stringify(idE)})`);
  const g = await letter('再开草稿'); await g.js(`type('还没存的'); 1`);
  await main.js(`deleteLocalDraft(${JSON.stringify(idE)})`); await closed('丢弃', g); await sleep(300);
  await main.js(`[...document.querySelectorAll('.toast button')].at(-1).click()`);
  const h = await letter('撤销丢弃'); await h.check('撤销丢弃，信不完整', `body().includes('还没存的') && C.dirty`);
  // 窗口还在载入就要全部关掉：没存过的话先存下，不等到超时。
  const early = await main.js(`(async()=>{ const d=await api('compose', { mode: 'new' }); d.html='<p>刚打开就要关</p>'; await openLetter(d, { dirty: true });
    const t=performance.now(), ok=await closeLetters(); return { ok, id: d.localId, ms: performance.now() - t } })()`);
  if (!early.ok || early.ms > 8000) errors.push(`窗口还在载入时关全部，没有关好：${JSON.stringify(early)}`);
  await check('窗口还在载入时关全部，没存过的话丢了', `${drafts(early.id)}.then((t) => t.includes('刚打开就要关'))`);
  await check('关全部写信窗口时，开着的那封丢了', `${drafts(idE)}.then((t) => t.includes('还没存的'))`);
  // 换服务器也是换账号：先关写信窗口。
  await main.js(`openLocalDraft(${JSON.stringify(idE)})`); const sv = await letter('换服务器前');
  await main.js(`$('#login-server').value='https://other.example.invalid/'; $('#login-user').value=S.profile.account; $('#login-pass').value='x';
    window.keep=api; window.asked=[]; api=(m,...x)=>{ asked.push(m); if(m==='login') window.sentTo=x[0].server; if(m==='closeLetters') showLogin('x'); return m==='login'?Promise.reject({message:'x'}):keep(m,...x) }; $('#login-form').requestSubmit(); 1`);
  await closed('换服务器登录前', sv);
  await until('换服务器时关完窗口再登录', () => main.js(`asked.includes('login') && asked.indexOf('closeLetters') < asked.indexOf('login')`));
  await check('登录信息发给了别的服务器', `sentTo === 'https://other.example.invalid/'`);
  await main.js(`api=keep; $('#login').classList.add('hidden'); $('#app').classList.remove('hidden'); 1`);
  // 信已经取走、还没显示出来时要关：等显示出来就存好关掉。
  await main.js(`openLocalDraft(${JSON.stringify(idE)})`); const slow = await letter('载入中关窗');
  await slow.js(`entered=false; type('载入时的'); closeLetter(true).then(()=>{ entered=true; if (closeAsked) closeLetter(closeAsked.all); }); 1`);
  await closed('载入中关窗', slow);
  await main.js(`openLocalDraft(${JSON.stringify(idE)})`); const h2 = await letter('再开草稿');
  // 页面崩溃：从最后一次保存接着写。
  await h2.js(`saveDraft(true)`); h2.cmd('Page.crash'); await sleep(3500); h2.close();
  const back = await until('崩溃后重新载入', async () => (await letterPages())[0]);
  const i = await attach(back); await until('崩溃后的信', () => i.js(`typeof C !== 'undefined' && !!C.draft`));
  await i.check('页面崩溃后，存过的话丢了', `document.querySelector('#cmp-editor').innerText.includes('还没存的')`);
  await i.js(`C.dirty=true; 1`);
  // Ctrl+K 找得到具体的设置，点了就跳到那一项。
  for (const [word, id] of [['通知', 'pref-notify'], ['开机启动', 'pref-autostart'], ['撤销发送', 'pref-undo'], ['语言', 'pref-lang'], ['标为已读', 'pref-markread'], ['API Key', 'ai-key'], ['签名', 'pref-signature-head'], ['正文大小', 'pref-zoom']]) {
    await step(`find-${id}`, `(()=>{CP.open('${word}'); const i=[...document.querySelectorAll('#cp-list .cp-item')].find((x)=>/设置 ·/.test(x.textContent)); if(!i) return 'missing'; i.click()})()`, 500);
    await check(`Ctrl+K「${word}」没有跳到这一项设置`, `(()=>{const e=document.querySelector('.st-found'), f=document.querySelector('#${id}'); const r=f.getBoundingClientRect(); return !!e && r.top>0 && r.bottom<innerHeight})()`);
    await cmd('Runtime.evaluate', { expression: `document.querySelectorAll('.st-found').forEach((e)=>e.classList.remove('st-found')); document.querySelector('#settings [data-close]').click()` });
  }
  await cmd('Runtime.evaluate', { expression: `document.querySelector('.reader-scroll').dispatchEvent(new WheelEvent('wheel', { deltaY: -1, ctrlKey: true, cancelable: true }))` });
  await step('zoom', '1', 900);
  await check('Ctrl+滚轮没有放大正文并记住', `api('prefs').then((p)=>p.bodyZoom === 110 && getComputedStyle(document.querySelector('#r-frame')).zoom === '1.1')`);
  await main.js(`api('quit'); 1`);  // 还有没存的信：存好、关窗，然后退出。
  if (await Promise.race([gone.then(() => false), sleep(12000).then(() => true)])) errors.push('写着信退出，没有退出');
  main.close();
} catch (e) { errors.push(e.message); }
if (app.exitCode === null) { try { execFileSync('taskkill', ['/PID', String(app.pid)]); } catch { /* 已经退出 */ } } // 相当于点 ✕
if (await Promise.race([gone.then(() => false), sleep(25000).then(() => true)])) { app.kill(); errors.push('关窗后没有退出'); }
await sleep(1500); rmSync(data, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
for (const e of new Set(errors)) console.error(' -', e);
console.log(errors.length ? 'demo-walk: failed' : 'demo-walk: ok'); process.exit(errors.length ? 1 : 0);
