// 动效检查：用演示模式打开真程序，逐个触发“状态变化”，逐帧量：什么是突然出现、消失、跳到别处的，掉了几帧。
//   node scripts/motion-audit.mjs [hongyan.exe] [--only 名字] [--width 1500] [--theme dark] [--reduced] [--strict]
import { spawn, execFileSync } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..'), args = process.argv.slice(2);
const opt = (n, d) => { const i = args.indexOf('--' + n); return i < 0 ? d : args[i + 1]; }, has = (n) => args.includes('--' + n);
const exe = resolve(args[0] && !args[0].startsWith('--') ? args[0] : join(root, 'target/release/hongyan.exe'));
const data = join(root, `target/motion-${process.pid}`), port = +opt('port', 9377), sleep = (ms) => new Promise((r) => setTimeout(r, ms));
mkdirSync(data, { recursive: true });
const app = spawn(exe, ['--demo'], { env: { ...process.env, HONGYAN_DATA_DIR: data, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` } });
const gone = new Promise((r) => app.on('exit', r));
const pages = () => fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json()).then((l) => l.filter((t) => t.type === 'page')).catch(() => []);

// 在页面里跑：触发一次变化，之后每一帧量一遍看得见的东西。
const PROBE = `window.__probe = async (act, ms = 700) => {
  const look = () => {
    const out = new Map(), seen = new Map(), busy = new Set();
    const walk = (el, op, clip) => {
      if (el.nodeType !== 1 || el.tagName === 'svg' || el.dataset.ghost || el.tagName === 'I' || el.id === 'toasts' && !el.children.length) return;
      const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden') return;
      const r = el.getBoundingClientRect(); const o = op * +cs.opacity; if (el.getAnimations().length) busy.add(el);
      let c = clip; if (cs.overflowX !== 'visible' || cs.overflowY !== 'visible') c = { l: Math.max(clip.l, r.left), t: Math.max(clip.t, r.top), r: Math.min(clip.r, r.right), b: Math.min(clip.b, r.bottom) };
      const w = Math.min(r.right, clip.r) - Math.max(r.left, clip.l), h = Math.min(r.bottom, clip.b) - Math.max(r.top, clip.t);
      if (w > 3 && h > 3) {
        const up = el.parentElement && keys.get(el.parentElement) || '', cls = [...el.classList].find((x) => x !== 'on') || '', own = el.dataset.flip || el.dataset.id || el.dataset.part || el.dataset.key || '';
        let k = el.id ? '#' + el.id : (own ? up.split('>')[0] : up) + '>' + el.tagName.toLowerCase() + (cls ? '.' + cls : '') + (own ? '|' + own : '');  // Its place, not its words.
        const n = (seen.get(k) || 0) + 1; seen.set(k, n); if (n > 1) k += '~' + n;
        let m = el; while (m && !busy.has(m)) m = m.parentElement;
        out.set(k, { m: !!m, x: r.left, y: r.top, w, h, o, p: up });
        keys.set(el, k);
      }
      for (const ch of el.children) walk(ch, o, c);
    };
    const keys = new Map(); walk(document.body, 1, { l: 0, t: 0, r: innerWidth, b: innerHeight });
    return out;
  };
  const frame = () => new Promise((r) => requestAnimationFrame(r));
  await frame(); const frames = [look()], times = [performance.now()];
  let vt = false;
  const ret = act(); if (ret && ret.catch) ret.catch(() => {});
  const t0 = performance.now();
  let ghosted = false;
  while (performance.now() - t0 < ms) { await frame(); ghosted = ghosted || !!document.querySelector('[data-ghost]'); times.push(performance.now()); vt = vt || document.documentElement.className.includes('vt'); frames.push(look()); }
  const first = frames[0], last = frames.at(-1), bad = [], keys = new Set(frames.flatMap((f) => [...f.keys()]));
  const carried = (p, i) => [i, i + 1].some((j) => frames[j] && ((frames[j].get(p) || {}).m || [...frames[j].values()].some((x) => x.m && x.p === p)));  // Its box changes as a whole.
  for (const k of keys) {
    let prev = null, travel = 0, big = 0, kind = '', from = first.get(k), to = last.get(k);
    for (let i = 0; i < frames.length; i++) {
      const c = frames[i].get(k);
      if (i && c && !prev && !from && !c.m && !carried(c.p, i) && c.o > .85 && c.w * c.h > 150 && !kind) kind = 'appear';
      if (i && !c && prev && !to && !prev.m && prev.o > .5 && !ghosted && !carried(prev.p, i) && prev.w * prev.h > 150 && prev.h > 6 && prev.w > 6) kind = 'vanish';
      if (c && prev) { const d = Math.hypot(c.x - prev.x, c.y - prev.y); travel += d; big = Math.max(big, d); }
      prev = c;
    }
    if (!kind && from && to && !frames.some((f) => (f.get(k) || {}).m) && big > 6 && big > travel * .85) kind = 'jump ' + Math.round(big);
    if (kind) bad.push({ k, kind, p: (to || from || frames.map((f) => f.get(k)).find(Boolean)).p });
  }
  const named = new Set(bad.map((b) => b.k));
  const top = bad.filter((b) => !named.has(b.p));
  return { vt, frames: frames.length, bad: vt ? [] : top.map((b) => b.kind + ' ' + b.k) };
};
window.__fps = async (act, ms = 600) => { const t = []; let on = true; const f = (n) => { t.push(n); if (on) requestAnimationFrame(f); }; requestAnimationFrame(f);
  await new Promise((r) => setTimeout(r, 120)); const at = performance.now(); act(); await new Promise((r) => setTimeout(r, ms)); on = false;
  const gaps = t.slice(1).map((x, i) => [x, x - t[i]]).filter(([x]) => x > at).map(([, g]) => g); return { n: gaps.length, long: gaps.filter((g) => g > 25).length, worst: Math.round(Math.max(0, ...gaps)) }; }; 1`;

// 帧率（--fps）：800 封的长列表上反复做最费劲的几件事，量主线程用时和掉帧。
const FPS = `(async () => {
  const base = S.rows, big = Array.from({ length: 800 }, (_, i) => ({ ...base[i % base.length], id: 'f' + i, flags: { ...base[i % base.length].flags, read: i % 3 > 0 } }));
  const wait = (ms) => new Promise((r) => setTimeout(r, ms)), out = {};
  S.rows = big; S.prefs.threads = false; S.local = 'fps'; renderList(); await wait(500);
  const go = async (name, act) => { let cost = 0; const all = []; for (let i = 0; i < 5; i++) { const r = await __fps(() => { const a = performance.now(); act(i); cost = Math.max(cost, performance.now() - a); }, 450); all.push(r); await wait(60); }
    out[name] = '脚本最多 ' + cost.toFixed(1) + ' ms，' + all.reduce((a, r) => a + r.n, 0) + ' 帧里慢帧 ' + all.reduce((a, r) => a + r.long, 0) + '，最长间隔 ' + Math.max(...all.map((r) => r.worst)) + ' ms'; };
  await go('什么也不做', () => {});
  await go('加星标', (i) => { big[2].flags.flagged = i % 2 === 0; renderList(); });
  await go('去掉一行', () => { S.rows = S.rows.filter((_, i) => i !== 3); renderList(); });
  await go('筛选', (i) => { S.filter = i % 2 ? 'all' : 'unread'; renderList(); });
  await go('提示条', (i) => MOTION.toggle($('#sync-bar'), i % 2 === 0));
  await go('左侧栏', () => MOTION.layout(() => $('#app').classList.toggle('side-hidden')));
  await go('拖宽', () => { let n = 0; const t = setInterval(() => { $('#app').style.setProperty('--list-w', 380 + (n++ % 40) * 4 + 'px'); if (n > 25) clearInterval(t); }, 16); });
  const html = $('#mail-list').innerHTML; let a = performance.now(); $('#mail-list').innerHTML = html; $('#mail-list').offsetHeight; out['整表重建（旧做法）'] = (performance.now() - a).toFixed(1) + ' ms';
  a = performance.now(); MOTION.patch($('#mail-list'), html); $('#mail-list').offsetHeight; out['只改变化（新做法）'] = (performance.now() - a).toFixed(1) + ' ms';
  return Object.entries(out).map(([k, v]) => k + '：' + v).join('\\n');
})()`;

const click = (s) => `document.querySelector(${JSON.stringify(s)}).click()`;
const key = (k, m = '') => `document.dispatchEvent(new KeyboardEvent('keydown', { key: '${k}', bubbles: true, cancelable: true ${m} }))`;
const esc = `closeTopLayer()`;
const STEPS = [
  ['打开一封邮件', click('#mail-list .row[data-id="demo1"]')], ['换一封邮件', click('#mail-list .row[data-id="demo3"]')], ['再换一封', click('#mail-list .row[data-id="demo2"]')],
  ['加星标', `setFlags('demo2', { flagged: !rowOf('demo2').flags.flagged })`], ['取消星标', `setFlags('demo2', { flagged: !rowOf('demo2').flags.flagged })`],
  ['标为未读', `setFlags('demo2', { read: false })`], ['标为已读', `setFlags('demo2', { read: true })`],
  ['筛选未读', click('#filter-seg [data-filter="unread"]')], ['筛选星标', click('#filter-seg [data-filter="flagged"]')], ['筛选全部', click('#filter-seg [data-filter="all"]')],
  ['会话模式', click('#btn-threads')], ['展开会话', `document.querySelector('#mail-list .twisty:not(.none)').click()`], ['收起会话', `document.querySelector('#mail-list .twisty:not(.none)').click()`], ['会话模式还原', click('#btn-threads')],
  ['多选一', `toggleItem('demo1')`], ['多选二', `toggleItem('demo3')`], ['多选三', `toggleItem('demo4')`], ['取消多选', `clearSelection()`],
  ['右键菜单', `document.querySelector('#mail-list .row').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 420, clientY: 200 }))`], ['关菜单', `hideMenu()`],
  ['删除邮件', `deleteMessage('demo5')`, 900], ['撤销删除', `[...document.querySelectorAll('.toast button')].at(-1)?.click()`, 900],
  ['提示', `toast('第一条')`], ['第二条提示', `toast('第二条', { action: { label: '撤销', run() {} } })`], ['提示消失', `document.querySelectorAll('.toast').forEach((t) => t._dismiss && t._dismiss())`],
  ['问鸿雁', click('#btn-ask'), 900], ['关问鸿雁', `hideAsk()`, 900],
  ['藏左侧栏', `toggleSidebar()`, 900], ['显左侧栏', `toggleSidebar()`, 900],
  ['高级搜索', `SF.open()`], ['关高级搜索', `SF.close()`], ['搜索', `(()=>{ $('#search').value='演示'; runSearch('演示'); })()`, 1000], ['清除搜索', `clearSearch()`, 900],
  ['断网条', `showListError('试验')`], ['断网条消失', `hideOffline()`],
  ['命令面板', `CP.open('')`], ['命令面板输入', `(()=>{ const i=$('#cp-input')||$('#palette input'); i.value='设置'; i.dispatchEvent(new Event('input', { bubbles: true })); })()`], ['关命令面板', `CP.close()`],
  ['确认框', `void confirmDialog('标题','说明')`], ['叠一层确认框', `void confirmDialog('第二个','更长一些的说明文字，换一行看看')`], ['退回一层', click('#prompt .modal-foot [data-close]')], ['关确认框', click('#prompt .modal-foot [data-close]')],
  ['表单报错', `void promptDialog({ title: 'x', body: '<input id="zz">', collect: () => 1, submit: () => Promise.reject({ message: '名字不能为空', field: '#zz' }) })`], ['提交失败', click('#prompt-ok')], ['改字后错误消失', `(()=>{ const z=$('#zz'); z.value='1'; z.dispatchEvent(new Event('input',{bubbles:true})); })()`], ['关表单', click('#prompt .modal-foot [data-close]')],
  ['打开设置', click('#btn-account')], ...['compose', 'security', 'account', 'ai', 'me', 'archive', 'tasks', 'general'].map((t) => ['设置页 ' + t, `document.querySelector('#settings [data-tab="${t}"]').click()`]),
  ['换深色', `(document.querySelector('#settings [data-theme="dark"]')).click()`], ['换浅色', `(document.querySelector('#settings [data-theme="light"]')).click()`], ['换密度', `document.querySelector('#settings [data-density="compact"]').click()`], ['换回密度', `document.querySelector('#settings [data-density]:not([data-density="compact"])').click()`], ['关设置', click('#settings [data-close]')],
  ['草稿箱', `document.querySelectorAll('#folder-list .folder')[1].click()`, 900], ['收件箱', `document.querySelector('#folder-list .folder').click()`, 900],
  ['共享邮箱展开', `document.querySelector('#shared-list [data-box]')?.click()`], ['共享邮箱收起', `document.querySelector('#shared-list [data-box]')?.click()`],
  ['定时发送', click('#nav-scheduled'), 900], ['任务', click('#nav-tasks'), 900], ['选任务', `document.querySelectorAll('#tk-list .tk-row')[1]?.click()`], ['换任务', `document.querySelectorAll('#tk-list .tk-row')[2]?.click()`],
  ['任务标签', `document.querySelectorAll('#tk-tabs button')[1]?.click()`], ['任务标签回', `document.querySelectorAll('#tk-tabs button')[0]?.click()`],
  ['周报', `Weekly.open()`, 900], ['关周报', `document.querySelector('#weekly [data-close], #weekly-close')?.click()`],
  ['通讯录', click('#nav-contacts'), 900], ['通讯录选人', `document.querySelectorAll('.ct-list-pane .ct-row, #ct-list > *')[1]?.click()`], ['回收件箱', `document.querySelector('#folder-list .folder').click()`, 900],
  ['查找条', `openFind()`], ['关查找条', `closeFind()`], ['放大正文', `stepBodyZoom(1)`], ['还原正文', `stepBodyZoom(0)`],
  ['读信里附件展开', `(()=>{ const m={...S.message, attachments:[1,2,3,4,5,6].map((i)=>({name:'附件'+i+'.pdf',size:1000*i,part:String(i)}))}; renderMessage(m); setTimeout(()=>document.querySelector('#att-more').click(),200); })()`, 800],
];
const LETTER = [
  ['抄送行', `document.querySelector('.cmp-toggles a[data-show="cc"]').click()`], ['密送行', `document.querySelector('.cmp-toggles a[data-show="bcc"]').click()`],
  ['加收件人', `(()=>{ const b=$('.chips[data-field="to"]'); addChip(b, $('input', b), { name: '试验', email: 'a@example.invalid' }); })()`], ['删收件人', `document.querySelector('#composer .chip button').click()`],
  ['加附件', `(()=>{ (C.draft.attachments = C.draft.attachments || []).push({ name: '报告.pdf', size: 12345, id: 'x1' }); renderAtts(); })()`], ['删附件', `(()=>{ C.draft.attachments.pop(); renderAtts(); })()`],
  ['定时', `(()=>{ C.draft.scheduleAt = Date.now()+864e5; renderSchedule(); })()`], ['取消定时', `(()=>{ C.draft.scheduleAt = null; renderSchedule(); })()`], ['加密开关', click('.enc-toggle')], ['拖文件进来', `$('#cmp-drop').classList.remove('hidden')`], ['拖走', `$('#cmp-drop').classList.add('hidden')`],
];
let failed = 0; const report = [];
async function attach(t) {
  const ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise((r) => { ws.onopen = r; }); const w = new Map(); let n = 0;
  ws.onmessage = (e) => { const m = JSON.parse(e.data); if (m.id) { w.get(m.id)(m.result ?? {}); w.delete(m.id); } };
  const cmd = (method, params = {}) => new Promise((r) => { w.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  const js = async (expression) => { const o = await cmd('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }); return o.exceptionDetails ? { error: o.exceptionDetails.exception?.description?.split('\n')[0] } : o.result?.value; };
  await cmd('Page.enable'); return { cmd, js, close: () => ws.close() };
}
async function run(p, steps) {
  for (const [name, code, ms] of steps) {
    if (opt('only') && !name.includes(opt('only'))) { await p.js(`void (${code})`); await sleep(500); continue; }
    const r = await p.js(`__probe(() => { ${code.startsWith('(') || !/^(const|let) /.test(code) ? 'return ' : ''}${code} }, ${ms ? 600 : 380})`);
    const line = r.error ? `错误 ${r.error}` : r.bad.length ? r.bad.slice(0, 9).join('\n      ') + (r.bad.length > 9 ? `\n      …共 ${r.bad.length} 处` : '') : 'ok' + (r.vt ? '（整体过渡）' : '');
    if (r.error || r.bad.length) failed++;
    report.push(`${r.error ? '!' : r.bad.length ? '✗' : '✓'} ${name}  ${line}`); await sleep(120);
  }
}
const guard = setTimeout(() => { console.error('motion-audit: 三分钟没走完'); app.kill(); process.exit(1); }, 180000); guard.unref();
try {
  let t; for (let i = 0; i < 80 && !t; i++) { await sleep(250); t = (await pages())[0]; }
  const main = await attach(t);
  await main.cmd('Emulation.setDeviceMetricsOverride', { width: +opt('width', 1500), height: 900, deviceScaleFactor: 1, mobile: false });
  await main.cmd('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: has('reduced') ? 'reduce' : 'no-preference' }] });
  await sleep(1500); await main.js(PROBE); if (opt('theme')) await main.js(`applyTheme('${opt('theme')}')`);
  if (has('fps')) { console.log(await main.js(FPS)); await main.js(`api('quit')`); await Promise.race([gone, sleep(5000)]); app.kill(); await sleep(500); rmSync(data, { recursive: true, force: true, maxRetries: 5, retryDelay: 400 }); process.exit(0); }
  await run(main, STEPS);
  await main.js(`$('#btn-compose').click()`); let l; for (let i = 0; i < 40 && !l; i++) { await sleep(200); l = (await pages()).find((x) => x.url.includes('#letter=')); }
  const letter = await attach(l); await sleep(1500); await letter.js(PROBE); await run(letter, LETTER);
  await main.js(`api('quit')`); await Promise.race([gone, sleep(8000)]);
} catch (e) { report.push('! ' + e.stack); failed++; }
if (app.exitCode === null) app.kill();
await Promise.race([gone, sleep(3000)]); await sleep(800); rmSync(data, { recursive: true, force: true, maxRetries: 5, retryDelay: 400 });
console.log(report.join('\n')); console.log(`motion-audit: ${failed} 处要看`); process.exit(has('strict') && failed ? 1 : 0);
