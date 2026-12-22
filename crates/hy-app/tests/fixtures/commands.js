// Run by tests/commands.rs: node commands.js <web folder> -> "ok" or the mismatches.
const fs = require('fs'), path = require('path'), vm = require('vm');
const web = process.argv[2], today = new Date(2026, 11, 22);  // A Tuesday.
const bad = [];
function load(lang) {
  const box = { document: undefined, documentElement: null };
  const source = lang === 'en' ? fs.readFileSync(path.join(web, 'i18n/en.js'), 'utf8') : 'const HY_EN = {};';
  const i18n = fs.readFileSync(path.join(web, 'i18n.js'), 'utf8').split("if (LANG === 'en') {\n  document")[0].replace(/document\.documentElement\.dataset\.lang/, `'${lang}'`);
  vm.runInNewContext([source, i18n, fs.readFileSync(path.join(web, 'commands.js'), 'utf8'), 'this.f = { cmdParse, cmdScore, cmdIsQuestion };'].join('\n'), box);
  return box.f;
}
const eq = (name, got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) bad.push(`${name}\n  got  ${JSON.stringify(got)}\n  want ${JSON.stringify(want)}`); };
const zh = load('zh'), en = load('en');
const parse = (f, text, filters, words) => { const p = f.cmdParse(text, today); eq(text, [p.filters, p.words], [filters, words]); };
const week = { since: '2026-12-14', until: '2026-12-20' };
parse(zh, '张三 上周 带附件的报价', { attachment: true, ...week }, '张三 报价');
parse(zh, '最近两周未读', { unread: true, since: '2026-12-08' }, '');
parse(zh, 'unread last week', {}, 'unread last week');  // The Chinese UI keeps English words as they are.
parse(en, 'unread last week', { unread: true, ...week }, '');
parse(en, 'unread mail from last week', { unread: true, ...week }, '');
parse(en, 'find emails from Ahmed Ali with attachments last week about outage report', { attachment: true, ...week, from: 'Ahmed Ali' }, 'outage report');
parse(en, 'from "li hua" quotation', { from: 'li hua' }, 'quotation');
parse(en, 'from ahmed@example.invalid in the last 3 days', { since: '2026-12-19', from: 'ahmed@example.invalid' }, '');
parse(en, 'starred this month', { flagged: true, since: '2026-12-01' }, '');
parse(en, 'past two weeks IPAM subject only', { scope: 'subject', since: '2026-12-08' }, 'IPAM');
parse(en, 'yesterday', { since: '2026-12-21', until: '2026-12-21' }, '');
parse(en, 'mail in the subject line', { scope: 'subject' }, 'line');
parse(en, 'plan for the network', {}, 'plan for the network');
parse(en, '上周未读', { unread: true, ...week }, '');  // Chinese still works in the English UI.
eq('question', ['who sent the quotation', 'Which mail needs my reply', 'is it done?', 'unread last week', 'report'].map((t) => en.cmdIsQuestion(t)), [true, true, true, false, false]);
eq('question zh', [zh.cmdIsQuestion('谁发的报价'), zh.cmdIsQuestion('is budget')], [true, false]);
eq('score', [en.cmdScore(['New message'], 'new mes') >= 60, en.cmdScore(['Export as PDF'], 'pdf') >= 60, en.cmdScore(['Export as PDF'], 'port'), en.cmdScore(['Mark all as read'], 'mad'), zh.cmdScore(['写邮件'], '写邮') >= 60], [true, true, 0, 0, true]);
console.log(bad.length ? bad.join('\n') : 'ok');
process.exit(bad.length ? 1 : 0);
