'use strict';
/* 界面语言（ADR-0006）。代码里照常写中文：T('保存')、T`共 ${n} 封`；英文在 i18n/en.js，键就是中文原句
   （内插处是 {0} {1}…）。没有译文的显示中文。语言由宿主写在 <html data-lang>，切换后重新载入页面。
   译文可用 {0|message|messages}（按数选单复数）和 {0:month}（月份名）。
   index.html 里的静态文字由下面一次译好；translate="no" 的不动。邮件内容从不经过这里。 */
const LANG = document.documentElement.dataset.lang === 'en' ? 'en' : 'zh';
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
function T(text, ...values) {
  const key = Array.isArray(text) ? text.reduce((out, part, i) => out + '{' + (i - 1) + '}' + part) : String(text);
  const found = LANG === 'en' && Object.hasOwn(HY_EN, key) ? HY_EN[key] : key;
  return !values.length ? found : found.replace(/\{(\d+)(?:(:month)|\|([^|{}]*)\|([^|{}]*))?\}/g, (all, i, month, one, many) => {
    const v = values[i];
    return month ? MONTHS[v - 1] || v : many !== undefined ? (Number(v) === 1 ? one : many) : String(v);
  });
}
function weekday(d) { return LANG === 'en' ? ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'][d.getDay()] : '周' + '日一二三四五六'[d.getDay()]; }
if (LANG === 'en') {
  document.documentElement.lang = 'en';
  const has = /[\u4e00-\u9fff]/;
  const walk = (el) => {
    if (el.getAttribute('translate') === 'no' || el.tagName === 'SCRIPT') return;
    for (const a of ['title', 'placeholder', 'aria-label', 'data-label', 'data-empty']) if (has.test(el.getAttribute(a) || '')) el.setAttribute(a, T(el.getAttribute(a).trim()));
    for (const n of el.childNodes) {
      if (n.nodeType === 1) walk(n);
      else if (n.nodeType === 3 && has.test(n.data)) n.data = n.data.replace(/^(\s*)([^]*?)(\s*)$/, (all, a, body, b) => a + T(body.replace(/\s+/g, ' ')) + b);
    }
  };
  document.title = T(document.title);
  walk(document.body);
}
