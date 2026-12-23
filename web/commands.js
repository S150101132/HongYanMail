'use strict';
/* 鸿雁 · 统一命令入口 (Ctrl+K): one box for commands, folders, settings pages, simple search
   conditions and questions. Matching is local and needs no AI; what matches nothing goes to
   问邮箱 (ai.js), and in 任务 to the task assistant (tasks.js). Loaded last.
   The first half is plain functions without the page (tests run them in node). */

const CMD_EN = LANG === 'en';
const CMD_SPACE = /[\s·、，,。.；;：:！!？?“”"'（）()【】\[\]]/g;
// English words: the query has to begin at a word ("port" does not find "Export").
function cmdWordStart(name, q) {
  const words = name.toLowerCase().split(/[^a-z0-9]+/);
  return words.some((w, i) => words.slice(i).join('').startsWith(q));
}
function cmdNorm(text) { return String(text || '').toLowerCase().replace(CMD_SPACE, ''); }

// -> 0 (no match) … 100 (the whole name). A name inside the query counts too ("打开设置").
function cmdScore(names, query) {
  const q = cmdNorm(query);
  if (!q) return 0;
  const latin = CMD_EN && /^[a-z0-9]+$/.test(q);
  let best = 0;
  for (const name of names) {
    const n = cmdNorm(name);
    if (!n) continue;
    let s = 0;
    if (n === q) s = 100;
    else if (n.startsWith(q)) s = 85 - Math.min(10, n.length - q.length);
    else if (n.includes(q)) s = latin && !cmdWordStart(name, q) ? 0 : 70 - Math.min(10, n.length - q.length);
    else if (n.length >= 2 && q.includes(n) && q.length - n.length <= 4) s = 60 - (q.length - n.length);
    else if (!latin) {  // Every character in order: "写邮" → 写邮件.
      let i = 0;
      for (const ch of n) if (ch === q[i]) i++;
      if (i === q.length && q.length >= 2) s = 30;
    }
    best = Math.max(best, s);
  }
  return best;
}

// Questions go to the AI first; anything else to the commands and the search.
const CMD_QUESTION = /[?？]|吗$|吗[，,]|什么|怎么|为什么|谁|哪|多少|是否|有没有|是不是|几时|何时|总结|帮我/;
const CMD_QUESTION_EN = /^\s*(?:what|who|whom|whose|which|when|where|why|how|is|are|was|were|do|does|did|can|could|should|has|have|any|summari[sz]e|help me)\b/i;
function cmdIsQuestion(text) { return CMD_QUESTION.test(text) || (CMD_EN && CMD_QUESTION_EN.test(text)); }

const CMD_NUM = { 一: 1, 两: 2, 二: 2, 三: 3, 四: 4, 五: 5, 六: 6, 七: 7, 八: 8, 九: 9, 十: 10, 半: 0.5 };
const CMD_NUM_EN = { a: 1, one: 1, two: 2, three: 3, four: 4, five: 5, six: 6, seven: 7, eight: 8, nine: 9, ten: 10 };
function cmdDay(d) { return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`; }
function cmdShift(today, days) { const d = new Date(today.getFullYear(), today.getMonth(), today.getDate()); d.setDate(d.getDate() - days); return d; }

// Simple search conditions in plain words: "张三 上周 带附件的报价" -> {filters: {from, since,
// until, attachment}, words: '报价', labels}. Filter names are the backend's (backend.search_filters).
function cmdParse(text, today = new Date()) {
  let rest = ` ${String(text || '')} `;
  const filters = {}, labels = [];
  const take = (re, fn) => { rest = rest.replace(re, (...m) => { fn(m); return ' '; }); };
  take(/(?:只看|只显示|显示)?未读(?:的)?/, () => { filters.unread = true; labels.push(T('未读')); });
  take(/(?:加了?|标了?)?星标(?:的)?|标星(?:的)?/, () => { filters.flagged = true; labels.push(T('星标')); });
  take(/(?:带|有|含)(?:着)?附件(?:的)?/, () => { filters.attachment = true; labels.push(T('有附件')); });
  take(/仅(?:搜|看)?主题|只(?:搜|看)主题/, () => { filters.scope = 'subject'; labels.push(T('仅主题')); });
  const range = (since, until, label) => { filters.since = cmdDay(since); if (until) filters.until = cmdDay(until); labels.push(label); };
  const monday = cmdShift(today, (today.getDay() + 6) % 7);
  take(/今天|今日/, () => range(today, null, T('今天')));
  take(/昨天|昨日/, () => { const y = cmdShift(today, 1); range(y, y, T('昨天')); });
  take(/上周|上个?星期|上个?礼拜/, () => range(cmdShift(monday, 7), cmdShift(monday, 1), T('上周')));
  take(/本周|这周|这个?星期|这个?礼拜/, () => range(monday, null, T('本周')));
  take(/上个?月/, () => range(new Date(today.getFullYear(), today.getMonth() - 1, 1), new Date(today.getFullYear(), today.getMonth(), 0), T('上个月')));
  take(/本月|这个月/, () => range(new Date(today.getFullYear(), today.getMonth(), 1), null, T('本月')));
  take(/今年/, () => range(new Date(today.getFullYear(), 0, 1), null, T('今年')));
  take(/(?:最近|近|过去)\s*(\d{1,3}|[一两二三四五六七八九十半])\s*(?:个)?\s*(天|日|周|星期|礼拜|月|年)(?:内|以来)?|(\d{1,3}|[一两二三四五六七八九十])\s*(天|日|周|个月)内/, (m) => {
    const n = m[1] || m[3], unit = m[2] || m[4];
    const count = /\d/.test(n) ? +n : CMD_NUM[n];
    const [days, name] = ({ 天: [1, T('天')], 日: [1, T('天')], 周: [7, T('周')], 星期: [7, T('周')], 礼拜: [7, T('周')], 个月: [30, T('个月')], 月: [30, T('个月')], 年: [365, T('年')] })[unit];
    range(cmdShift(today, Math.round(count * days)), null, T`近 ${count} ${name}`);
  });
  take(/(?:来自|发件人[是为]?)\s*([^\s的，,]{1,20}?)(?=\s|的|发|$)(?:的)?/, (m) => { filters.from = m[1]; labels.push(T('发件人：') + m[1]); });
  if (!filters.from) {
    take(/(?:^|\s)([^\s，,的]{1,20}?)(?:发来的|发给我的|发的|寄来的)/, (m) => { filters.from = m[1]; labels.push(T('发件人：') + m[1]); });
  }
  if (CMD_EN) {  // The same conditions in English: "unread from Ahmed Ali last week about the budget".
    take(/\bunread\b/i, () => { filters.unread = true; labels.push(T('未读')); });
    take(/\b(?:starred|flagged)\b/i, () => { filters.flagged = true; labels.push(T('星标')); });
    take(/\b(?:with|has|have|having|including)\s+(?:an?\s+|any\s+)?(?:attachments?|files?)\b/i, () => { filters.attachment = true; labels.push(T('有附件')); });
    take(/\b(?:in\s+(?:the\s+)?subject(?:\s+only)?|subject\s+only)\b/i, () => { filters.scope = 'subject'; labels.push(T('仅主题')); });
    const of = '(?:\\b(?:from|in|since|during)\\s+)?(?:\\bthe\\s+)?\\b';  // "from last week" is a time, not a sender.
    const time = (re, fn) => take(new RegExp(of + re + '\\b', 'i'), fn);
    time('today', () => range(today, null, T('今天')));
    time('yesterday', () => { const y = cmdShift(today, 1); range(y, y, T('昨天')); });
    time('last\\s+week', () => range(cmdShift(monday, 7), cmdShift(monday, 1), T('上周')));
    time('this\\s+week', () => range(monday, null, T('本周')));
    time('last\\s+month', () => range(new Date(today.getFullYear(), today.getMonth() - 1, 1), new Date(today.getFullYear(), today.getMonth(), 0), T('上个月')));
    time('this\\s+month', () => range(new Date(today.getFullYear(), today.getMonth(), 1), null, T('本月')));
    time('this\\s+year', () => range(new Date(today.getFullYear(), 0, 1), null, T('今年')));
    time('(?:last|past)\\s+(\\d{1,3}|a|one|two|three|four|five|six|seven|eight|nine|ten)\\s+(day|week|month|year)s?', (m) => {
      const count = /\d/.test(m[1]) ? +m[1] : CMD_NUM_EN[m[1].toLowerCase()];
      const [days, name] = ({ day: [1, T('天')], week: [7, T('周')], month: [30, T('个月')], year: [365, T('年')] })[m[2].toLowerCase()];
      range(cmdShift(today, count * days), null, T`近 ${count} ${name}`);
    });
    // One word, plus the capitalised words right after it: "from Ahmed Ali budget".
    if (!filters.from) take(/\b[Ff]rom\s+(?:"([^"]{1,40})"|([^\s,"]{1,40}(?: [A-Z][\w'-]*){0,3}))/, (m) => { filters.from = m[1] || m[2]; labels.push(T('发件人：') + filters.from); });
    rest = rest.replace(/^\s*(?:please\s+)?(?:find|search(?:\s+for)?|look\s+for|show(?:\s+me)?|list|open)\b/i, ' ')
      .replace(/\b(?:e-?mails?|mails?|messages?|all|about|regarding)\b/gi, ' ').replace(/(?:^|\s)(?:the|and|that|which|with|in|from)(?=\s*$)/gi, ' ').replace(/^\s*(?:the|and)\s/i, ' ');
  }
  const words = rest.replace(/(?:帮我)?(?:搜索?一下|搜索|查找|查一下|找一下|找找|找出|找|看看|显示|列出)/g, ' ')
    .replace(/(?:所有|全部|有关|关于)(?:的)?/g, ' ').replace(/(?:的)?邮件/g, ' ').replace(/(?:^|\s)的(?=\s|$)/g, ' ')
    .replace(/\s+/g, ' ').trim();
  return { filters, words, labels };
}

// The page part --------------------------------------------------------------
if (typeof document !== 'undefined') {
  const P = { items: [], index: 0 };
  const hasMail = () => !READER_MID && S.message && S.multi.size < 2 && !$('#reader-body').classList.contains('hidden') && S.selected === S.message.id;
  const visible = (el) => !!el && !el.closest('.hidden') && el.offsetParent !== null;
  // A toolbar button as a command: its label (or its title without the shortcut), the
  // shortcut from "回复 (R)", and the full title to match on. Icon buttons have no label.
  const fromButton = (group, b) => {
    const label = b.querySelector('span') && b.querySelector('span').textContent.trim();
    const m = /^(.*?)\s*[（(]([A-Za-z0-9+ ]{1,14})[)）]\s*$/.exec(b.title || '');  // Only a key: not "（正文会发送到 AI 服务）".
    const icon = b.querySelector('[data-icon]');
    return { group, icon: icon ? icon.dataset.icon : 'mail', title: label || (m ? m[1] : b.title), key: m ? m[2] : '',
             run: () => b.click(), names: [label || '', m ? m[1] : b.title || ''] };
  };

  // Other words people type for a setting (by the id of its field).
  const SETTING_WORDS = {
    'pref-lang': [T('语言'), T('英文'), T('中文'), 'english', 'language'], 'pref-notify': [T('通知'), T('提醒'), T('弹窗')], 'pref-markread': [T('已读'), T('标为已读'), T('自动已读')],
    'pref-autostart': [T('开机启动'), T('自启动')], 'pref-close': [T('关闭按钮'), T('最小化'), T('托盘')], 'pref-undo': [T('撤销发送'), T('撤回')], 'pref-zoom': [T('字号'), T('字体大小'), T('放大')],
    'ai-key': ['key', T('密钥')], 'ai-provider': ['deepseek', 'gemini'], 'mcp-on': ['mcp', 'claude'], 'pref-signature-head': [T('签名')],
  };
  const settingName = (el) => [...el.childNodes].map((n) => (n.nodeType === 3 ? n.data : n.nodeName === 'SPAN' && !n.className ? n.firstChild.data || '' : '')).join('').trim();
  const PANE_USE = { me: 'ai.about', archive: 'tools.archive', tasks: 'tasks.core' };  // Pages of a feature the user has hidden.
  const paneHidden = (name) => !!(window.HY_USAGE && PANE_USE[name] && HY_USAGE.isHidden(PANE_USE[name]));

  function commands() {
    const list = [], add = (group, icon, title, run, names = [], key = '') => list.push({ group, icon, title, run, names: [title, ...names], key });
    if (hasMail()) {
      const m = S.message;
      // The reader's own buttons as they stand, so a command does what its button does.
      // Buttons folded by 精简 (A4) count too, unless they do not apply to this mail.
      const folded = (b) => b.classList.contains('lean-hide') && !b.closest('.hidden');
      for (const b of $$('#reader-body .reader-toolbar [data-act]')) {
        if ((visible(b) || folded(b)) && !b.disabled && !actHidden(b.dataset.act) && b.dataset.act !== 'more' && b.dataset.act !== 'ask') list.push(fromButton(T('这封邮件'), b));
      }
      add(T('这封邮件'), 'clip', T('作为附件转发'), () => startCompose('forward_attach', m.id));
      add(T('这封邮件'), 'file', T('导出为 PDF'), () => exportPdf(m), ['pdf']);
      add(T('这封邮件'), 'ask', T('问问这封邮件'), () => { S.chat.attach = m.id; showAsk(); }, [T('问这封'), T('这封说了什么')]);
    }
    if (S.multi.size >= 2) {
      for (const b of $$('#reader-multi [data-batch]')) if (visible(b)) list.push(fromButton(T`已选 ${S.multi.size} 封`, b));
    }
    add(T('命令'), 'ask', T('问鸿雁'), () => showAsk(), ['ai', T('提问'), T('对话'), T('聊天'), T('AI 助手'), T('问邮箱')], 'Ctrl+J');
    add(T('命令'), 'pen', T('写邮件'), () => startCompose('new'), [T('新邮件'), T('写信'), T('新建邮件'), T('发邮件')], 'Ctrl+N');
    if (typeof showToday === 'function') {
      add(T('前往'), 'clock', T('在等别人'), () => showToday('wait'), [T('等回复'), T('等对方回复'), T('催办'), T('跟进'), T('受阻')]); // 旧叫法也能搜到
      add(T('前往'), 'spark', T('待我确认'), () => showToday('confirm'), [T('待确认'), T('AI 建议'), T('确认建议')]);
      if (ucOn() && S.prefs.memoryFacts) add(T('前往'), 'spark', T('本周概括'), () => showToday('week'), [T('本周需要知道'), T('需要知道'), T('周报'), T('本周')]);
    }
    add(T('命令'), 'refresh', T('收信'), () => $('#btn-refresh').click(), [T('刷新'), T('同步'), T('收邮件')], 'F5');
    add(T('命令'), 'filter', T('高级搜索'), () => SF.open(), [T('筛选'), T('条件搜索'), T('搜索条件')]);
    if (!S.local || S.local.startsWith('u-')) {
      add(T('命令'), 'mail', T('只看未读'), () => $('#filter-seg [data-filter="unread"]').click(), [T('未读')]);
      add(T('命令'), 'star', T('只看星标'), () => $('#filter-seg [data-filter="flagged"]').click(), [T('星标')]);
      add(T('命令'), 'inbox', T('显示全部邮件'), () => $('#filter-seg [data-filter="all"]').click(), [T('全部'), T('取消筛选')]);
      add(T('命令'), 'thread', T('按会话分组（开 / 关）'), () => $('#btn-threads').click(), [T('会话'), T('会话分组'), T('线索')]);
      const f = folderById(S.folderId), box = f && f.mailbox ? boxById(f.mailbox) : null;
      if (f && f.unread && (!box || box.rw) && typeof MG !== 'undefined' && f.role !== 'sent' && f.role !== 'drafts') add(T('命令'), 'checkall', T`「${f.name}」全部标为已读`, () => MG.markAllRead(f.id), [T('全部已读'), T('全部标为已读')]);
    }
    if (typeof MG !== 'undefined') add(T('命令'), 'folderplus', T('新建文件夹'), () => MG.createFolder(null), [T('建文件夹')]);
    if (typeof toggleSidebar === 'function') add(T('命令'), 'sidebar', T('隐藏 / 显示左侧栏'), () => toggleSidebar(), [T('侧栏'), T('左侧栏')], 'Ctrl+B');
    add(T('命令'), 'tasks', T('周报'), () => Weekly.open(), [T('本周总结'), T('下周计划'), T('上周总结'), T('本周计划')]);
    add(T('命令'), 'tasks', T('新建任务'), () => { if (S.local !== 'tasks') $('#nav-tasks').click(); setTimeout(() => $('#tk-new').click(), 50); }, [T('任务'), T('加任务')]);
    add(T('命令'), 'lock', T('解锁或添加个人证书'), () => unlockCertificate(), [T('证书'), T('解锁证书'), T('添加证书')]);
    const theme = (t, label, names) => add(T('外观'), 'settings', label, async () => {
      applyTheme(t); try { S.prefs = await api('setPrefs', { values: { theme: t } }); } catch (err) { fail(err); }
    }, names);
    theme('dark', T('深色模式'), [T('暗色'), T('夜间模式'), T('黑色主题')]);
    theme('light', T('浅色模式'), [T('亮色'), T('白色主题')]);
    theme('system', T('主题跟随系统'), [T('跟随系统')]);
    theme('color', T('多彩模式'), [T('彩色'), T('多彩主题')]);
    const density = (d, label, names) => add(T('外观'), 'settings', label, async () => {
      applyTheme(S.prefs.theme, d); try { S.prefs = await api('setPrefs', { values: { density: d } }); } catch (err) { fail(err); }
    }, names);
    density('compact', T('紧凑模式'), [T('紧凑'), T('密集')]);
    density('comfortable', T('舒适模式'), [T('舒适'), T('宽松')]);
    const bars = (t, label, names) => add(T('外观'), 'settings', label, async () => {
      try { S.prefs = await api('setPrefs', { values: { toolbar: t } }); applyTheme(S.prefs.theme, S.prefs.density); } catch (err) { fail(err); }
    }, names);
    bars('lean', T('精简工具栏'), [T('精简'), T('收起按钮')]);
    bars('full', T('完整工具栏'), [T('完整'), T('显示全部按钮')]);
    const surface = (sf, label, names) => add(T('外观'), 'settings', label, async () => {
      applyTheme(S.prefs.theme, S.prefs.density, sf);
      try { S.prefs = await api('setPrefs', { values: { surface: sf } }); } catch (err) { fail(err); }
    }, names);
    surface('glass', T('液态玻璃质感'), [T('液态玻璃'), T('玻璃'), T('毛玻璃'), 'glass']);
    surface('standard', T('标准平面质感'), [T('标准质感'), T('关闭玻璃'), T('纯平'), 'standard']);
    add(T('命令'), 'settings', T('设置'), () => openSettings(), [T('选项'), T('偏好')]);
    for (const b of $$('#st-nav [data-tab]')) add(T('设置'), 'settings', T('设置：') + b.textContent.trim(), () => openSettings(b.dataset.tab), [b.textContent.trim()]);
    // Every single setting, read from the pages themselves: a new one is found without being listed here.
    for (const pane of $$('#settings .st-page')) {
      const tab = $(`#st-nav [data-tab="${pane.dataset.pane}"]`), page = tab.textContent.trim();
      if (paneHidden(pane.dataset.pane)) continue;
      for (const el of $$('h3, .pref-row, .check', pane)) {
        if (el.closest('.side-picks, #uc-enc-folders, #uc-rules, .me-group, #mem-projects, .nt-split, #mcp-section.hidden') || (el.matches('#pref-accent-row') && S.prefs.theme !== 'color')) continue;
        const name = settingName(el), field = el.id || (el.querySelector('input[id], select[id], textarea[id]') || el.querySelector('[id]') || {}).id;
        if (name && name !== page) add(T('设置') + ' · ' + page, 'settings', name, () => openSettings(pane.dataset.pane, el), SETTING_WORDS[field] || []);
      }
    }
    for (const f of S.folders) add(T('前往'), ROLE_ICON[f.role] || 'folder', folderTitle(f), () => selectFolder(f.id), [f.name, T('打开') + f.name]);
    if ($('#nav-scheduled') && !$('#nav-scheduled').classList.contains('hidden')) add(T('前往'), 'clock', T('待发送'), showPending, [T('发件箱'), T('定时发送')]);
    for (const [key, name, sel] of LOCAL_NAV) { const el = $(sel); if (el && !el.classList.contains('hidden')) add(T('前往'), el.querySelector('[data-icon]') ? el.querySelector('[data-icon]').dataset.icon : 'folder', name, () => el.click(), [T('打开') + name, key]); }
    add(T('命令'), 'close', T('退出鸿雁'), () => quitApp(), [T('退出'), T('关闭程序')], 'Ctrl+Q');
    add(T('命令'), 'user', T('退出登录'), () => $('#btn-logout').click(), [T('注销'), T('切换账号')]);
    const hiddenCheck = (c) => {
      if (!window.HY_USAGE || !HY_USAGE.hidden || !HY_USAGE.hidden.size) return false;
      const map = {
        [T('导出为 PDF')]: 'mail.pdf', [T('问问这封邮件')]: 'ask.chat', [T('问鸿雁')]: 'ask.chat',
        [T('在等别人')]: 'today.wait', [T('待我确认')]: 'today.confirm', [T('本周概括')]: 'today.week',
        [T('高级搜索')]: 'mail.adv_search', [T('按会话分组（开 / 关）')]: 'mail.threads',
        [T('周报')]: 'weekly.plan', [T('新建任务')]: 'tasks.core',
        [T('设置：关于我')]: 'ai.about', [T('设置：本地存档')]: 'tools.archive', [T('设置：任务中心')]: 'tasks.core',
        [T('本地存档')]: 'tools.archive', [T('通讯录')]: 'tools.contacts', [T('任务')]: 'tasks.core',
      };
      if (c.title in map) return HY_USAGE.isHidden(map[c.title]);
      if (c.group === T('外观')) return HY_USAGE.isHidden('tools.appearance');
      return false;
    };
    return list.filter((c) => !hiddenCheck(c));
  }

  // The commands that match, then what is left: the task assistant (in 任务), a search
  // with the conditions read from the words, and the question for 问邮箱.
  function rank(text) {
    const q = text.trim(), all = commands();
    if (!q) return all.filter((c) => c.group !== T('前往') && c.group !== T('设置') && c.group !== T('外观')).slice(0, 9);
    const hits = all.map((c, i) => ({ c, s: cmdScore(c.names, q), i })).filter((x) => x.s >= 30)
      .sort((a, b) => b.s - a.s || a.i - b.i).slice(0, 7).map((x) => ({ ...x.c, score: x.s }));
    const tail = [];
    const number = q.match(/^#?\s*(\d{1,4})$/);
    if (number && typeof openTask === 'function') tail.push({ group: T('任务'), icon: 'tasks', title: T`打开任务 #${number[1]}`, hint: T('任务中心'), run: () => openTask(number[1]) });
    const p = cmdParse(q);
    if (p.labels.length || (!cmdIsQuestion(q) && q.length <= 30)) {
      tail.push({ group: T('搜索'), icon: 'search', title: [...p.labels, p.words ? T`「${p.words}」` : ''].filter(Boolean).join(' · '), hint: T('搜索邮件'),
        run: () => { SF.set(p.filters); $('#search').value = p.words; runSearch(p.words); } });
    }
    const ask = { group: 'AI', icon: 'ask', title: q, hint: T('问鸿雁'), run: () => showAsk(q) };
    // A clear command wins; a question goes to the AI before the search; else the search first.
    const strong = hits.length && hits[0].score >= 60;
    if (cmdIsQuestion(q) && !(strong && hits[0].score === 100)) return [ask, ...tail, ...hits];
    return strong ? [...hits, ...tail, ask] : [...tail, ask, ...hits];
  }

  function render() {
    const out = $('#cp-list');
    out.innerHTML = P.items.map((c, i) => `<div class="cp-item${i === P.index ? ' on' : ''}" data-i="${i}"><i data-icon="${esc(c.icon || 'spark')}"></i>` +
      `<span class="cp-title">${c.hint ? `<b>${esc(c.hint)}${T('：')}</b>` : ''}${esc(c.title)}</span>` +
      `<span class="cp-meta">${c.key ? `<kbd>${esc(c.key)}</kbd>` : ''}<span>${esc(c.group)}</span></span></div>`).join('') ||
      `<div class="cp-none muted small">${T('没有可用的命令')}</div>`;
    renderIcons(out);
    const on = out.querySelector('.cp-item.on'); if (on) on.scrollIntoView({ block: 'nearest' });
  }
  function update() { P.items = rank($('#cp-input').value); P.index = 0; render(); }
  function openPalette(text = '') {
    if ($('#app').classList.contains('hidden')) return;
    if (window.HY_USAGE && HY_USAGE.isHidden('tools.cmd')) return;
    if (window.HY_USAGE) HY_USAGE.track('tools.cmd');
    hideMenu();
    $('#palette').classList.remove('hidden');
    const box = $('#cp-input'); box.value = text; update(); box.focus(); box.select();
  }
  function closePalette() { $('#palette').classList.add('hidden'); }
  function runItem(i) {
    const c = P.items[i]; if (!c) return;
    closePalette();
    try { const r = c.run(); if (r && r.catch) r.catch(fail); } catch (err) { fail(err); }
  }
  $('#cp-input').addEventListener('input', update);
  $('#cp-input').addEventListener('keydown', (e) => {
    e.stopPropagation();  // The page's own keys (J/K, Delete, Esc) stay out of the box.
    if (e.isComposing) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (P.items.length) { P.index = (P.index + (e.key === 'ArrowDown' ? 1 : P.items.length - 1)) % P.items.length; render(); }
    } else if (e.key === 'Enter') { e.preventDefault(); runItem(P.index); }
    else if (e.key === 'Escape' || ((e.key === 'k' || e.key === 'K') && e.ctrlKey)) { e.preventDefault(); closePalette(); }
  });
  $('#cp-list').addEventListener('mousemove', (e) => { const el = e.target.closest('[data-i]'); if (el && +el.dataset.i !== P.index) { P.index = +el.dataset.i; render(); } });
  $('#cp-list').addEventListener('click', (e) => { const el = e.target.closest('[data-i]'); if (el) runItem(+el.dataset.i); });
  $('#palette').addEventListener('mousedown', (e) => { if (e.target === $('#palette')) closePalette(); });
  window.CP = { open: openPalette, close: closePalette, rank, commands };
}
