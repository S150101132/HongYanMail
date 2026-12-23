// 演示模式用的本机假 AI 服务（OpenAI 兼容，不联网，无外部依赖）。
//   node scripts/demo-ai.mjs <port>      配套环境变量 HONGYAN_DEMO_AI=<port>
import { createServer } from 'node:http';

const port = Number(process.argv[2]);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  console.error('用法：node scripts/demo-ai.mjs <port>');
  process.exit(1);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const str = (v) => (typeof v === 'string' ? v : '');
const clip = (s, n) => { const c = [...String(s || '').replace(/\s+/g, ' ').trim()]; return c.length > n ? c.slice(0, n).join('') : c.join(''); };
const isEn = (sys) => sys.includes('用户的界面语言是英文');
const wantEnWrite = (sys, text) => isEn(sys) || /译成英文|用英文|写英文|\bin english\b/i.test(text);
const todayIso = () => new Date().toISOString().slice(0, 10);
const addDays = (iso, n) => {
  const d = new Date(`${iso || todayIso()}T12:00:00Z`);
  d.setUTCDate(d.getUTCDate() + n);
  return d.toISOString().slice(0, 10);
};
const usage = (inText, outText) => {
  const prompt_tokens = Math.max(24, Math.ceil(inText.length / 3));
  const completion_tokens = Math.max(8, Math.ceil(outText.length / 3));
  return { prompt_tokens, completion_tokens, total_tokens: prompt_tokens + completion_tokens };
};

// 从用户消息里抽出常见邮件字段。
const mailField = (text, label, fallback = '') => text.match(new RegExp(`^${label}：([^\\n]*)`, 'm'))?.[1]?.trim() || fallback;
const mailSender = (text) => mailField(text, '发件人', '产品协作组').split(/[（(]/)[0].trim() || '产品协作组';
const mailSubject = (text) => mailField(text, '主题', '项目进展与本周计划（演示）');
const mailDay = (text) => text.match(/^日期：(\d{4}-\d{2}-\d{2})/m)?.[1] || '';

// 提取 <<<MAIL-...>>> 与 <<<END-...>>> 之间的正文。
const betweenMarks = (text) => {
  const m = text.match(/<<<MAIL-[0-9a-f]+>>>\r?\n?([\s\S]*?)\r?\n?<<<END-[0-9a-f]+>>>/i);
  return m ? m[1] : text;
};

// 解析任务助手注入的「任务数据（JSON）」。
function parseTaskData(messages) {
  const m = messages.find((x) => x.role === 'system' && str(x.content).startsWith('任务数据（JSON）：'));
  if (!m) return { open: [], archived: [] };
  try {
    const raw = str(m.content);
    const d = JSON.parse(raw.slice(raw.indexOf('{')));
    return { open: d['未完成任务'] || [], archived: [...(d['提到的已归档任务'] || []), ...(d['最近归档的任务'] || [])] };
  } catch { return { open: [], archived: [] }; }
}

const mentionedId = (text, ids) => {
  for (const re of [/#\s*(\d{1,4})/g, /(\d{1,4})\s*号/g, /任务\s*(\d{1,4})/g, /(?<![\d.:/-])(\d{1,4})(?![\d.:/-])/g]) {
    for (const m of text.matchAll(re)) {
      const id = Number(m[1]);
      if (ids.includes(id)) return id;
    }
  }
  return null;
};

// ------------------------------------------------------------ 各类提示的合成回答

function replySummary(sys, user) {
  const subject = mailSubject(user), sender = mailSender(user);
  if (isEn(sys)) {
    return JSON.stringify({
      conclusion: `${sender} shared “${clip(subject, 45)}” with this week's review schedule and Friday demo`,
      points: ['Zhang Xiaoming owns mailbox UI polish (Thu); Li Hua owns draft and reader checks (Fri)', 'Group demo is scheduled for Friday at 3:00 PM'],
      actions: ['Review the schedule and confirm attendance for Friday at 3:00 PM'],
      for_me: true,
      who: 'Me',
    });
  }
  return JSON.stringify({
    conclusion: clip(`${sender}发来《${subject.replace(/（演示）$/, '')}》，同步评审分工并提醒周五演示`, 40),
    points: ['张晓明负责邮箱工作台交互优化（周四截止），李华负责草稿与阅读流程验证（周五截止）', '周五下午 3 点进行集中演示'],
    actions: ['确认本周安排并按时参加周五下午 3 点集中演示'],
    for_me: true,
    who: '我',
  });
}

function replyThread(sys, user) {
  const nums = [...user.matchAll(/^邮件\s+(\d+)$/gm)].map((m) => Number(m[1]));
  const count = nums.length ? Math.max(...nums) : 1;
  if (isEn(sys)) {
    const timeline = [{ n: 1, text: 'Product group shared the weekly design review plan and task owners.' }];
    if (count > 1) timeline.push({ n: count, text: 'Team followed up on verification progress ahead of Friday at 3:00 PM.' });
    return JSON.stringify({
      conclusion: 'Design review tasks are assigned and the team is preparing for Friday afternoon demo.',
      timeline,
      open: ['Final verification results for draft and reader flows are pending Friday.'],
      actions: ['Confirm readiness for Friday 3:00 PM group demo.'],
    });
  }
  const timeline = [{ n: 1, text: '产品协作组同步本周设计评审结果，明确张晓明与李华的分工和截止时间。' }];
  if (count > 1) timeline.push({ n: count, text: '团队跟进最新进度，提醒周五下午 3 点进行集中演示。' });
  return JSON.stringify({
    conclusion: '本周设计评审与分工已明确，团队正按计划推进周五下午的集中演示。',
    timeline,
    open: ['草稿与阅读流程验证的最终结果待周五确认'],
    actions: ['核对各自事项并参加周五下午 3 点集中演示'],
  });
}

function replyIdeas(sys) {
  if (isEn(sys)) {
    return JSON.stringify({
      ideas: [
        { label: 'Confirm attendance', hint: 'Acknowledge the schedule and confirm joining Friday 3:00 PM demo.' },
        { label: 'Check milestones', hint: 'Ask if UI polish and flow checks need an earlier sync.' },
        { label: 'Suggest new time', hint: 'Note a Friday afternoon conflict and propose rescheduling.' },
      ],
    });
  }
  return JSON.stringify({
    ideas: [
      { label: '收到并确认参加', hint: '确认已阅安排，周五下午 3 点准时参加集中演示' },
      { label: '询问联调与进度', hint: '确认周四交互优化与周五流程验证是否需要提前配合' },
      { label: '沟通调整演示时间', hint: '说明周五下午有冲突，提议改期并征求大家意见' },
    ],
  });
}

function replyDraft(sys, user) {
  const sender = mailSender(user);
  const idea = mailField(user, '回复方向'), note = mailField(user, '用户的补充说明');
  const points = [...user.matchAll(/^- (.+)$/gm)].map((m) => m[1].trim());
  const detail = [idea, note, ...points].filter(Boolean).join('；');
  if (wantEnWrite(sys, `${idea} ${note} ${points.join(' ')}`) || (/[A-Za-z]{4,}/.test(detail) && !/[\u4e00-\u9fff]/.test(detail))) {
    return `Hi ${sender},\n\nThanks for the update. I have reviewed the schedule and noted the key items${detail ? `: ${detail}` : ''}.\n\nI will follow up as planned and join the Friday 3:00 PM demo. Please let me know if anything else is needed.`;
  }
  return `${sender}，您好：\n\n感谢同步相关安排。${detail ? `关于「${detail}」，我这边已经了解并确认。` : '我已查看本周分工与时间节点。'}\n\n后续我会按计划配合推进，并于周五下午 3 点准时参加集中演示。如有需要补充的内容，请随时告知。`;
}

function replyNewMail(sys, user) {
  const to = mailField(user, '收件人', '各位同事');
  const purpose = mailField(user, '目的', '同步本周进展');
  const points = [...user.matchAll(/^- (.+)$/gm)].map((m) => m[1].trim());
  const zh = !isEn(sys) && /[\u4e00-\u9fff]/.test(`${to} ${purpose} ${points.join('')}`);
  if (!zh) {
    const body = points.length ? points.map((p, i) => `${i + 1}. ${p}`).join('\n') : '1. Current review items are on track.\n2. Please confirm your availability for the demo.';
    return `Dear ${to || 'Team'},\n\nI am writing to ${purpose || 'share an update on the current task'}.\n\n${body}\n\nPlease let me know if you have any questions or feedback.`;
  }
  const body = points.length ? points.map((p, i) => `${i + 1}. ${p}`).join('\n') : '1. 当前评审事项正按计划推进。\n2. 请确认周五下午集中演示安排。';
  return `${to}，您好：\n\n写信旨在${purpose}，具体情况如下：\n\n${body}\n\n如有疑问或需要进一步沟通，请随时回复，谢谢！`;
}

function replyNote(sys, messages) {
  const lastUser = str(messages[messages.length - 1]?.content);
  const firstUser = str(messages.find((m) => m.role === 'user')?.content);
  const en = wantEnWrite(sys, `${firstUser}\n${lastUser}`);
  // 多轮修改（写信助手改写）
  if (lastUser.startsWith('用户对上面这一版的修改意见：')) {
    const want = lastUser.split('\n')[0].replace('用户对上面这一版的修改意见：', '').trim();
    const prev = str([...messages].reverse().find((m) => m.role === 'assistant')?.content);
    if (en) {
      return `Hi Team,\n\nFollowing up with the updated note (${want || 'refined version'}): the design review is complete, UI optimization and flow verification are on schedule, and we will hold the group demo this Friday at 3:00 PM.\n\nPlease let me know if any adjustment is needed.`;
    }
    if (/简短|精简|短一点/.test(want)) {
      return `各位同事，您好：\n\n同步一下进展：本周设计评审已完成，相关事项按期推进，周五下午 3 点集中演示，请届时参加。谢谢！`;
    }
    if (/正式|委婉|客气/.test(want)) {
      return `尊敬的各位同事：\n\n您好！现将本周工作安排同步如下：设计评审已顺利完成，各项优化与验证任务正按节点推进，兹定于周五下午 3 点开展集中演示。烦请各位提前安排时间出席，如有宝贵建议欢迎随时指正。感谢支持！`;
    }
    return prev
      ? `${prev.replace(/\n+$/, '')}\n\n补充说明：${want}。如有任何问题，欢迎随时沟通。`
      : `各位同事，您好：\n\n已按您的要求（${want}）调整邮件内容：本周评审分工已明确，相关事项按计划推进，周五下午 3 点准时集中演示。谢谢！`;
  }
  // 首轮口述成信（新邮件 / 回复 / 转发 / 另写）
  const kind = firstUser.match(/^这封邮件是([^\n。]+)/m)?.[1] || '新邮件';
  const to = mailField(firstUser, '主送', '各位同事').split('、')[0].split(/[（(]/)[0].trim() || '各位同事';
  const spoken = betweenMarks(firstUser).match(/用户的口述：\n([\s\S]*?)(?:\n\n(?:要回复的原邮件|要转发的原邮件|收到的邮件|用户以前写的邮件)|$)/)?.[1]?.trim() || '同步本周安排';
  if (en) {
    const lead = kind.includes('转发') ? 'Please see the forwarded message below for context.' : kind.includes('回复') ? 'Thank you for your message.' : 'Hope you are doing well.';
    return `Hi ${to === '（无）' ? 'Team' : to},\n\n${lead} ${spoken}\n\nPlease let me know if you need any further details.`;
  }
  const greet = `${to === '（无）' ? '各位同事' : to}，您好：`;
  if (kind.includes('转发')) {
    return `${greet}\n\n现将以下邮件转发给您参考。${spoken}\n\n具体细节请查看下方原邮件，如有需要配合的地方请随时联系，谢谢！`;
  }
  if (kind.includes('另外写')) {
    return `${greet}\n\n根据前期沟通安排，特此致信同步相关事项：${spoken}\n\n烦请查收并确认后续时间节点，感谢配合！`;
  }
  if (kind.includes('回复')) {
    return `${greet}\n\n感谢来信，针对上述事项回复如下：${spoken}\n\n后续有新进展会及时同步，如有疑问请随时沟通，谢谢！`;
  }
  return `${greet}\n\n现就相关事项向您同步如下：${spoken}\n\n请查收确认，如有任何问题欢迎随时反馈，谢谢！`;
}

function replyUnderstand(sys, user) {
  const today = user.match(/今天是\s*(\d{4}-\d{2}-\d{2})/)?.[1] || todayIso();
  const due = addDays(today, 2);
  const subject = mailSubject(user).replace(/（演示）$/, '');
  const sender = mailSender(user);
  const projMatch = user.match(/我(?:负责|关注)的项目：([^\n]+)/)?.[1]?.trim();
  const firstProj = projMatch && projMatch !== '（无）' ? projMatch.split(/[、，]/)[0].replace(/（系统：.*/, '').trim() : '邮箱工作台';
  const taskId = Number(user.match(/未完成任务：\n#(\d+)/)?.[1] || 0);
  const en = isEn(sys);
  const card = {
    kind: 'act',
    sure: true,
    gist: en ? clip(`${sender}: ${subject} — confirm Friday demo`, 90) : clip(`${sender}：${subject}，需确认周五演示`, 36),
    tag: en ? clip(subject, 32) : clip(subject, 12),
    ask: en ? `Confirm weekly tasks and Friday 3:00 PM demo for “${clip(subject, 30)}”` : clip(`确认《${subject}》分工并按期参加周五下午集中演示`, 48),
    due,
    project: firstProj,
    facts: [{ project: firstProj, type: 'status', text: clip(`${subject}已完成评审，张晓明与李华按计划推进，周五 15:00 演示`, 75), replaces: '' }],
    task: taskId ? { id: taskId, why: en ? 'Matches ongoing review task' : '与当前评审及演示安排直接相关' } : { id: 0, why: '' },
    me: [],
  };
  if (sys.includes('另外整理「资料」')) {
    card.notes = sys.includes('研发与产品协作分工') ? [] : [{
      note: '',
      title: '研发与产品协作分工',
      folder: '系统',
      about: '演示项目中交互优化与流程验证的对接人分工',
      domains: ['example.invalid'],
      add: ['邮箱工作台交互优化：张晓明（前端组）', '草稿与阅读流程验证：李华（后端组）'],
      replace: [],
      remove: [],
    }];
  }
  return JSON.stringify(card);
}

function replyNotesOnly(sys) {
  const existing = sys.match(/^- (N\d+)\s+/m)?.[1] || '';
  return JSON.stringify({
    notes: [existing ? {
      note: existing, title: '', folder: '', about: '', domains: [],
      add: ['集中演示组织方：产品协作组（product@example.invalid）'], replace: [], remove: [],
    } : {
      note: '',
      title: '研发与产品协作分工',
      folder: '系统',
      about: '演示邮件中涉及的模块负责人与协作对接人',
      domains: ['example.invalid'],
      add: ['邮箱工作台交互优化：张晓明', '草稿与阅读流程验证：李华', '评审组织：产品协作组'],
      replace: [],
      remove: [],
    }],
  });
}

function replyTaskPlanner(sysAll, messages) {
  const today = sysAll.match(/今天（沙特时间 Asia\/Riyadh）是\s*(\d{4}-\d{2}-\d{2})/)?.[1] || todayIso();
  const due = addDays(today, 3);
  const { open, archived } = parseTaskData(messages);
  const openIds = open.map((t) => Number(t.id)).filter(Boolean);
  const allIds = [...openIds, ...archived.map((t) => Number(t.id)).filter(Boolean)];
  const lastUser = str([...messages].reverse().find((m) => m.role === 'user')?.content);
  const firstUser = str(messages.find((m) => m.role === 'user')?.content);

  // 1) 自动更新检查（task_check.txt）
  const checkId = Number(sysAll.match(/与任务 #(\d+) 的已关联邮件/)?.[1] || 0);
  if (sysAll.includes('输出 "fit"') && checkId) {
    const subject = mailSubject(firstUser).replace(/（演示）$/, '');
    const day = mailDay(firstUser) || today;
    return JSON.stringify({
      fit: 'yes',
      reply: `该邮件明确涉及任务 #${checkId}，已提取最新进展。`,
      questions: [],
      actions: [{
        op: 'progress',
        id: checkId,
        date: day,
        latest: true,
        text: `邮件《${subject}》同步：设计评审已完成，张晓明与李华按计划推进并于周五下午演示。`,
        fields: { next: '周五下午 3 点参加集中演示并确认验证结果' },
      }],
      candidates: [checkId],
    });
  }

  // 2) 从邮件转为任务（新建 / 更新指定任务 / 自动判断）
  if (sysAll.includes('这次的依据是用户选中的邮件')) {
    const subject = mailSubject(firstUser).replace(/（演示）$/, '');
    const day = mailDay(firstUser) || today;
    const targetId = Number(sysAll.match(/用这些邮件更新任务 #(\d+)/)?.[1] || 0);
    if (sysAll.includes('根据这些邮件新建一条任务') || (!targetId && !openIds.length)) {
      return JSON.stringify({
        reply: `已根据邮件《${subject}》拟定新建任务计划，请确认。`,
        questions: [],
        actions: [{
          op: 'create',
          fields: {
            system: '邮箱工作台',
            content: `跟进《${subject}》评审分工与周五集中演示`,
            priority: '中',
            status: '进行中',
            start: day,
            due,
            next: '周四确认交互优化，周五下午 3 点演示',
          },
        }],
        candidates: openIds.slice(0, 3),
      });
    }
    const id = targetId || openIds[0];
    return JSON.stringify({
      reply: `已根据邮件《${subject}》为任务 #${id} 生成进展更新计划。`,
      questions: [],
      actions: [{
        op: 'progress',
        id,
        date: day,
        latest: true,
        text: `收到《${subject}》，设计评审已完成，团队按期推进并于周五下午集中演示。`,
        fields: { next: '周五下午 3 点参加集中演示' },
      }],
      candidates: [id, ...openIds.filter((x) => x !== id)].slice(0, 3),
    });
  }

  // 3) 自然语言任务计划（tasksCommand）
  const q = lastUser.trim();
  const hitId = mentionedId(q, allIds);
  const openId = (hitId && openIds.includes(hitId) ? hitId : openIds[0]) || null;
  if (/周报/.test(q)) {
    return JSON.stringify({ reply: '可在任务页顶部或按 Ctrl+K 打开「周报」生成本周总结和下周计划。', questions: [], actions: [], show: null });
  }
  if (/哪些|查看|列出|查一下|到期|受阻|多少/.test(q) && !/改|更新|完成|取消|新建|创建|添加|记|标/.test(q)) {
    return JSON.stringify({
      reply: openIds.length ? `当前共有 ${openIds.length} 条未完成任务，已在列表中筛选展示。` : '当前暂无未完成任务。',
      questions: [],
      actions: [],
      show: { view: 'open', query: '', ids: openIds.slice(0, 20) },
    });
  }
  if (/重新打开|重启|reopen/i.test(q)) {
    const arcId = hitId || archived[0]?.id;
    if (arcId) {
      return JSON.stringify({
        reply: `拟重新打开任务 #${arcId} 并设为进行中。`,
        questions: [],
        actions: [{ op: 'reopen', id: Number(arcId), status: '进行中', reason: '需要继续跟进验证' }],
        show: null,
      });
    }
  }
  if (/前提|子任务|支线|依赖/.test(q) && openId) {
    const base = open.find((t) => Number(t.id) === openId);
    return JSON.stringify({
      reply: `拟新建前提任务并在任务 #${openId} 中登记依赖关系。`,
      questions: [],
      actions: [
        { op: 'create', ref: 'N1', fields: { system: base?.system || '邮箱工作台', content: `完成前置环境与接口联调准备（#${openId} 的前提）`, status: '未开始' } },
        { op: 'progress', id: openId, date: today, latest: true, text: '新增前提任务 #N1，待前置联调完成后继续推进。', fields: { status: '受阻', blockers: '依赖 #N1：前置环境与接口联调准备' } },
      ],
      show: null,
    });
  }
  if (/完成|搞定|关闭|done|complete/i.test(q) && openId) {
    return JSON.stringify({
      reply: `拟将任务 #${openId} 标记为已完成并归档。`,
      questions: [],
      actions: [{ op: 'complete', id: openId, date: today, note: '已完成验证并确认结果' }],
      show: null,
    });
  }
  if (/取消|不做|移交|cancel/i.test(q) && openId) {
    return JSON.stringify({
      reply: `拟取消任务 #${openId} 并归档。`,
      questions: [],
      actions: [{ op: 'cancel', id: openId, reason: clip(q, 80) || '需求调整取消', date: today }],
      show: null,
    });
  }
  if (/新建|创建|新增|加一条|加一个/.test(q) || !openId) {
    return JSON.stringify({
      reply: '已根据你的说明拟定新建任务计划，请确认。',
      questions: [],
      actions: [{
        op: 'create',
        fields: { system: '邮箱工作台', content: clip(q.replace(/^(请|帮我)?(新建|创建|新增)(一条|一个)?任务[:：]?\s*/, '') || '跟进本周设计评审与演示', 80), priority: '中', status: '未开始', start: today, due },
      }],
      show: null,
    });
  }
  return JSON.stringify({
    reply: `已为任务 #${openId} 拟定进展更新计划，请确认后执行。`,
    questions: [],
    actions: [{
      op: 'progress',
      id: openId,
      date: today,
      latest: true,
      text: clip(`跟进说明：${q}`, 120),
      fields: { status: '进行中', next: '按计划推进并于周五演示确认' },
    }],
    show: null,
  });
}

function replyWeeklyBrief(sys, user) {
  const names = [...user.matchAll(/^项目：([^（\n]+)/gm)].map((m) => m[1].trim());
  const list = names.length ? names : ['邮箱工作台'];
  const en = isEn(sys);
  return JSON.stringify({
    projects: list.map((project) => ({
      project,
      brief: en ? `${project}: design review completed and verification is on track for Friday demo.` : `${project}本周已完成设计评审与分工，正推进优化及周五集中演示准备。`,
      points: en
        ? ['UI polish assigned to Zhang Xiaoming (Thu)', 'Draft and reader checks assigned to Li Hua (Fri)', 'Group demo set for Friday 3:00 PM']
        : ['张晓明负责交互优化，周四前完成', '李华负责草稿与阅读流程验证，周五前完成', '周五下午 3 点进行集中演示'],
    })),
  });
}

function replyWeekReport(sys) {
  if (sys.includes('7 天的计划')) {
    const day = (m, a, e) => ({ morning: m, afternoon: a, evening: e });
    return JSON.stringify({
      days: [
        day(['邮箱工作台：与前端组张晓明对接交互优化细项，目的：确认本周改造范围与交付顺序', '协作流程：梳理本周待跟进邮件与任务清单，目的：对齐优先级并识别卡点'], ['邮箱工作台：与后端组李华联调草稿保存与阅读流程，目的：验证核心链路稳定性', '接口联调：核对外部合作方接口文档变更项，目的：提前暴露兼容风险'], ['研发协同：与团队同步当日联调进展并整理问题记录，目的：为次日验证做好准备']),
        day(['邮箱工作台：推进搜索筛选与列表交互优化自测，目的：确保界面响应流畅'], ['协作流程：跟进产品协作组评审意见落地情况，目的：完成主要问题闭环'], ['研发协同：整理当日测试日志并同步次日验证清单，目的：保持进度透明']),
        day(['接口联调：与研发团队复核数据同步与异常处理细节，目的：保障接口稳定'], ['邮箱工作台：配合完成草稿箱与定时发送场景回归验证，目的：确认边界场景正常'], ['研发协同：汇总本周阶段性测试结论并准备演示材料，目的：提前演练演示步骤']),
        day(['邮箱工作台：与张晓明验收交互优化项并收尾遗留问题，目的：按节点达成周四目标'], ['协作流程：与李华预演草稿与阅读全流程演示环境，目的：确保演示环境就绪'], ['研发协同：整理演示提纲与风险备忘，目的：为周五演示做好兜底准备']),
        day(['邮箱工作台：远程查看测试环境运行状态与日志，目的：确认无异常告警'], ['协作流程：轻量复盘本周评审与联调文档，目的：沉淀常见问题处理记录'], ['研发协同：与团队简短同步周末前收尾事项，目的：明确下周启动重点']),
        day(['邮箱工作台：远程抽查重点功能记录与待办提醒，目的：保持问题台账清晰'], ['协作流程：整理本周学习笔记与流程改进想法，目的：提升下周协作效率'], ['研发协同：梳理下周一早会同步要点，目的：确保下周工作顺畅衔接']),
        day(['邮箱工作台：核对下周迭代目标与分工排期，目的：明确各模块交付节点'], ['协作流程：更新本周项目进展与未完成事项计划，目的：对齐下周重点工作'], ['研发协同：与项目团队确认周一联调议程，目的：确保各项工作按计划启动']),
      ],
    });
  }
  return JSON.stringify({
    days: [
      '邮箱工作台：与产品协作组及前端组张晓明完成本周设计评审要点梳理，明确交互优化范围与周四交付节点；协作流程：同步本周重点任务优先级与联调节奏。',
      '邮箱工作台：跟进交互优化初版实现，针对列表切换与阅读窗格布局完成首轮自测；接口联调：与后端组李华核对草稿保存与状态同步逻辑，定位两处边界问题。',
      '邮箱工作台：推进阅读体验与草稿恢复流程验证，与研发团队复核异常处理表现；协作流程：汇总会议纪要与预算反馈要点，提醒相关同事按时补充确认。',
      '邮箱工作台：与张晓明确认交互优化收尾并完成回归验证，核心页面表现稳定；协作流程：与李华联调验证演示环境，提前排查定时发送与附件预览场景。',
      '邮箱工作台：开展集中演示前环境巡检，远程确认运行日志平稳无异常；协作流程：整理本周评审与验证记录，按计划准备下午集中演示材料。',
      '邮箱工作台：轻量复盘本周演示反馈，归纳后续可继续打磨的交互细节；协作流程：整理文档归档与工作备忘，与研发团队异步同步下周跟进项。',
      '本周阶段性总结：围绕邮箱工作台交互优化、草稿与阅读流程验证及评审演示三项主线稳步推进，前后端分工配合顺畅，核心功能按期完成验证，下周重点转入反馈闭环与持续联调。',
    ],
  });
}

function replyProfile(user) {
  const emails = [...user.matchAll(/<([^>\s]+@[^>\s]+)>/g)].map((m) => m[1].toLowerCase());
  const pickEmail = (addr) => (emails.includes(addr) ? addr : '');
  const existing = user.includes('【已有的「关于我」');
  return JSON.stringify({
    entries: existing ? [
      { group: 'ways', text: '重要评审和跨组联调前习惯先汇总时间节点并在周五集中演示确认。', email: '', src: 'mail' },
    ] : [
      { group: 'role', text: '在研发与产品协作团队负责邮箱工作台相关需求协调、进度跟踪及评审对接。', email: '', src: 'dir' },
      { group: 'projects', text: '邮箱工作台：负责推进交互优化与流程验证排期，不直接承担底层基础设施运维。', email: '', src: 'task' },
      { group: 'people', text: '张晓明：研发中心前端组对接人，负责邮箱工作台交互优化。', email: pickEmail('zhangxm@example.invalid'), src: 'mail' },
      { group: 'people', text: '李华：研发中心后端组架构师，负责草稿与阅读流程验证及接口联调。', email: pickEmail('lihua@example.invalid'), src: 'mail' },
      { group: 'people', text: '合作伙伴 · 外部：外部合作方接口对接联系人，沟通需注意信息边界。', email: pickEmail('partner@external.example'), src: 'mail' },
      { group: 'ways', text: '对内同事以简体中文简洁沟通，先结论后分工；涉及外部合作方时按对方习惯确认节点。', email: '', src: 'mail' },
    ],
  });
}

function replyStory(sys, user) {
  let steps = [];
  try { steps = JSON.parse(user)['环节'] || []; } catch { /* 下面兜底 */ }
  const en = isEn(sys);
  return JSON.stringify({
    items: steps.map((s, idx) => {
      const txt = str(s.text);
      let kind = 'progress';
      if (idx === steps.length - 1) kind = 'start';
      else if (/完成|关闭|验收通过/.test(txt)) kind = 'done';
      else if (/取消/.test(txt)) kind = 'cancel';
      else if (/受阻|阻塞|卡/.test(txt)) kind = 'blocked';
      else if (/等待|待对方|待客户/.test(txt)) kind = 'wait';
      else if (/邮件|回复|来信/.test(txt)) kind = 'mail';
      else if (/沟通|联系|会议|评审/.test(txt)) kind = 'contact';
      else if (/排查|分析|调试/.test(txt)) kind = 'analysis';
      const title = en
        ? ({ start: 'Task created', done: 'Completed', cancel: 'Cancelled', blocked: 'Blocked', wait: 'Waiting', mail: 'Mail update', contact: 'Team review', analysis: 'Investigation', progress: 'Progress update' }[kind])
        : ({ start: '启动并立项', done: '完成并归档', cancel: '取消任务', blocked: '受阻待解决', wait: '等待对方反馈', mail: '邮件同步进展', contact: '评审与沟通', analysis: '排查与分析', progress: '推进阶段进展' }[kind]);
      const cleaned = txt.replace(/^(用户确认|用户反馈|补充)[：:\s]*/, '').trim();
      const summary = en
        ? clip(`${title}: ${txt || 'recorded latest milestone'}`, 55)
        : clip(cleaned || '按计划推进并记录当前阶段结果', 28);
      return { id: s.id, title, summary, kind };
    }),
  });
}

function replyCompanies(user) {
  const domains = betweenMarks(user).split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
  const map = { 'example.invalid': '演示公司', 'external.example': '外部合作伙伴（演示）', 'demo.invalid': '演示机构' };
  return JSON.stringify({ items: domains.map((domain) => ({ domain, company: map[domain.toLowerCase()] ?? '' })) });
}

function replyTables(user) {
  let tables = [];
  try { tables = JSON.parse(betweenMarks(user)).tables || []; } catch { /* 兜底 */ }
  if (!tables.length) tables = [{ rows: 2, cols: 2, columns: [] }];
  return JSON.stringify({
    tables: tables.map((t) => {
      const rows = Number(t.rows) || 1, cols = Number(t.cols) || 1;
      const columns = Array.isArray(t.columns) ? t.columns : [];
      const heads = columns.map((c) => str(c.head)).join(' ');
      const purpose = /金额|预算|费用|单价/.test(heads) ? 'expense' : /事项|负责人|截止|状态/.test(heads) ? 'tracking' : 'list';
      const colPlans = [], emphasis = [];
      for (const c of columns) {
        const i = Number(c.i), h = str(c.head);
        if (!Number.isInteger(i) || i < 0 || i >= cols) continue;
        if (/金额|预算|费用/.test(h)) { colPlans.push({ i, type: 'money', conf: 0.92 }); if (!emphasis.length) emphasis.push(i); }
        else if (/截止|日期|时间/.test(h)) colPlans.push({ i, type: 'date', conf: 0.9 });
        else if (/状态/.test(h)) colPlans.push({ i, type: 'status', conf: 0.9 });
      }
      const rowPlans = [{ i: 0, role: 'head', conf: 0.95 }];
      const lastSample = Array.isArray(t.sample) ? t.sample[t.sample.length - 1] : null;
      if (lastSample && Number(lastSample.i) > 0 && Number(lastSample.i) < rows &&
        (lastSample.cells || []).some((c) => /合计|总计/.test(str(c.t)))) {
        rowPlans.push({ i: Number(lastSample.i), role: 'total', conf: 0.92 });
      }
      return { purpose, theme: 'business', rows: rowPlans, cols: colPlans, emphasis };
    }),
  });
}

// ------------------------------------------------------------ 问鸿雁（带工具调用）

let callSeq = 0;
const makeToolCall = (name, args) => ({
  tool_calls: [{ id: `call_${++callSeq}`, type: 'function', function: { name, arguments: JSON.stringify(args) } }],
});

function pickSearchArgs(q) {
  if (/张晓明/.test(q)) return { sender: '张晓明' };
  if (/李华/.test(q)) return { sender: '李华' };
  for (const [re, kw] of [
    [/预算|报价|费用/, '预算'], [/周报/, '周报'], [/评审|会议/, '评审'], [/迁移|服务器/, '迁移'],
    [/接口|联调/, '接口'], [/网络|维护/, '网络'], [/培训|入职/, '培训'], [/项目|计划|进展/, '项目'],
  ]) {
    if (re.test(q)) return { keywords: kw };
  }
  return { keywords: '演示' };
}

function replyAgent(sysAll, messages, tools) {
  const en = isEn(sysAll);
  const names = new Set((tools || []).map((t) => t?.function?.name).filter(Boolean));
  // 找到本轮真正的问题（跳过 WRAP_UP）和这轮里已经返回的 tool 结果。
  let qIdx = -1;
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i].role === 'user' && !str(messages[i].content).includes('搜索和阅读的次数已用完')) { qIdx = i; break; }
  }
  const question = qIdx >= 0 ? str(messages[qIdx].content) : '';
  const turnMsgs = qIdx >= 0 ? messages.slice(qIdx + 1) : [];
  const toolMsgs = turnMsgs.filter((m) => m.role === 'tool');
  const called = new Set(turnMsgs.filter((m) => m.role === 'assistant').flatMap((m) => (m.tool_calls || []).map((c) => c.function?.name)));
  const canCall = names.size > 0 && !str(messages[messages.length - 1]?.content).includes('搜索和阅读的次数已用完');
  const asksTask = /任务|\btask/i.test(question);

  // 第一轮：先调用一个合适的查询工具。
  if (canCall && toolMsgs.length === 0) {
    if (asksTask && names.has('list_tasks')) return makeToolCall('list_tasks', { view: 'open' });
    if (/要我做|待办|待处理/.test(question) && names.has('pending_mail')) return makeToolCall('pending_mail', {});
    if (/在等|等别人|未回复|催/.test(question) && names.has('followups')) return makeToolCall('followups', {});
    if (/联系人|通讯录|邮箱地址|找人/.test(question) && names.has('find_contact')) {
      const who = /李华/.test(question) ? '李华' : /王芳/.test(question) ? '王芳' : '张晓明';
      return makeToolCall('find_contact', { name: who });
    }
    if (/这封|这件事/.test(question) && names.has('read_mail')) {
      const cur = sysAll.match(/用户正在看的邮件是\s*(M\d+)/)?.[1];
      if (cur) return makeToolCall('read_mail', { ref: cur });
    }
    if (names.has('search_mail')) return makeToolCall('search_mail', pickSearchArgs(question));
    if (names.has('list_tasks')) return makeToolCall('list_tasks', { view: 'open' });
  }

  // 解析已返回的工具结果，收集可引用的编号。
  const mails = [], tasks = [], people = [];
  let planResult = null;
  for (const tm of toolMsgs) {
    let data;
    try { data = JSON.parse(str(tm.content)); } catch { continue; }
    if (data.plan && !data.error) planResult = data;
    if (Array.isArray(data.rows)) {
      for (const r of data.rows) {
        if (str(r.ref).startsWith('M')) mails.push(r);
        else if (str(r.ref).startsWith('T')) tasks.push(r);
      }
    }
    if (str(data.ref).startsWith('M')) mails.push(data);
    if (str(data.ref).startsWith('T')) tasks.push(data);
    if (Array.isArray(data.people)) people.push(...data.people);
  }

  // 问题包含「任务」且有 plan_tasks 工具时，再提议一张任务修改/新建预览卡。
  if (canCall && asksTask && names.has('plan_tasks') && !called.has('plan_tasks')) {
    const createWanted = /新建|创建|新增|加一条|加一个|\bcreate\b|\badd\b/i.test(question);
    if (!createWanted && tasks.length > 0) {
      const t = tasks[0];
      return makeToolCall('plan_tasks', {
        summary: en ? `Record progress on ${t.ref}` : `为 ${t.ref} 记录最新进展`,
        actions: [{
          op: 'progress',
          task: t.ref,
          text: '已核对本周设计评审与分工安排，按计划准备周五下午演示',
          fields: { next: '周五下午 3 点参加集中演示' },
        }],
      });
    }
    return makeToolCall('plan_tasks', {
      summary: en ? 'Create follow-up task' : '新建演示跟进任务',
      actions: [{
        op: 'create',
        fields: { system: '邮箱工作台', content: '跟进本周设计评审分工与周五下午集中演示', priority: '中', status: '未开始' },
      }],
    });
  }

  // 最终回答：纯文本、带方括号引用，不把未执行的预览说成已执行。
  const lines = [];
  if (tasks.length > 0) {
    const top = tasks.slice(0, 3);
    lines.push(en
      ? `Found ${tasks.length} open task(s): ${top.map((t) => `${clip(t.content, 40)} (${t.status}) [${t.ref}]`).join('; ')}.`
      : `共查到 ${tasks.length} 条未完成任务：${top.map((t) => `「${clip(t.content, 30)}」（${t.status || '进行中'}）[${t.ref}]`).join('；')}。`);
  }
  if (mails.length > 0) {
    const top = mails.slice(0, 3);
    lines.push(en
      ? `Found ${mails.length} relevant message(s): ${top.map((m) => `“${clip(m.subject, 36)}” from ${m.from || 'colleague'} (${m.date || ''}) [${m.ref}]`).join('; ')}.`
      : `共查到 ${mails.length} 封相关邮件，较近的包括：${top.map((m) => `${m.from || '同事'}发送的《${clip(m.subject, 28)}》（${m.date || ''}）[${m.ref}]`).join('；')}。`);
  }
  if (people.length > 0) {
    lines.push(en
      ? `Matched contacts: ${people.map((p) => `${p.name} (${p.domain})`).join(', ')}.`
      : `通讯录匹配到：${people.map((p) => `${p.name}（${p.domain}）`).join('、')}。`);
  }
  if (planResult) {
    lines.push(en
      ? 'A task plan preview card has been prepared below for your confirmation. Click Run to apply it.'
      : '已为你生成任务操作预览卡片（尚未写入），请核对后点击「执行」确认。');
  }
  if (!lines.length) {
    lines.push(en
      ? 'No matching messages or tasks were found for that query in the current demo mailbox.'
      : '在当前演示邮箱中暂未检索到直接匹配的邮件或任务，可以换个关键词再查。');
  }
  return { content: lines.join('\n') };
}

// 护栏格式校正器（guard.rs::repair_messages）
function replyRepair(sys, user) {
  const orig = user.match(/原回答：\n([\s\S]*?)\n\n问题：/)?.[1]?.trim() || '';
  const refs = [...user.matchAll(/\b([MT]\d{1,5})\b/g)].map((m) => `[${m[1]}]`);
  const tail = refs.length && !/\[[MT]\d+\]/.test(orig) ? ` ${refs[0]}` : '';
  const clean = orig.replace(/已经(?:帮你)?(?:修改|更新|完成|取消|删除|发送|发出|记住)/g, '已生成预览待确认');
  if (clean) return `${clean}${tail}`;
  return isEn(sys) ? `Checked the results and prepared a preview for your confirmation.${tail}` : `已核对结果并整理好预览，请确认后执行。${tail}`;
}

// 根据系统提示词中的特征句路由到对应功能。
function dispatch(body) {
  const messages = Array.isArray(body.messages) ? body.messages : [];
  const sysList = messages.filter((m) => m.role === 'system').map((m) => str(m.content));
  const sys = sysList[0] || '';
  const sysAll = sysList.join('\n');
  const lastUser = str([...messages].reverse().find((m) => m.role === 'user')?.content);
  const wantJson = body.response_format?.type === 'json_object';

  if (!sys && lastUser.includes('只回复一个字')) return { content: '好' };
  if (sys.includes('你是用户工作邮箱的检索与事务助手')) return replyAgent(sysAll, messages, body.tools);
  if (sys.includes('你是输出格式校正器')) return { content: replyRepair(sys, lastUser) };
  if (sys.includes('你是邮件阅读助手，替用户')) return { content: replySummary(sys, lastUser) };
  if (sys.includes('为用户总结一个工作邮件会话')) return { content: replyThread(sys, lastUser) };
  if (sys.includes('帮用户回复一封工作邮件')) return { content: replyIdeas(sys) };
  if (sys.includes('替用户起草一封工作邮件的回复正文')) return { content: replyDraft(sys, lastUser) };
  if (sys.includes('替用户就一项工作任务起草一封新邮件的正文')) return { content: replyNewMail(sys, lastUser) };
  if (sys.includes('用户口述了这封邮件要说什么')) return { content: replyNote(sys, messages) };
  if (sys.includes('你是鸿雁的邮件理解助手')) return { content: replyUnderstand(sysAll, lastUser) };
  if (sys.includes('你是鸿雁的资料整理助手')) return { content: replyNotesOnly(sysAll) };
  if (sysAll.includes('鸿雁任务助手')) return { content: replyTaskPlanner(sysAll, messages) };
  if (sys.includes('你是鸿雁每周概要助手')) return { content: replyWeeklyBrief(sys, lastUser) };
  if (sys.includes('你是鸿雁周报助手')) return { content: replyWeekReport(sys) };
  if (sys.includes('起草一份「关于我」资料')) return { content: replyProfile(lastUser) };
  if (sys.includes('你为工作任务的演进图命名每个环节')) return { content: replyStory(sys, lastUser) };
  if (sys.includes('你负责判断邮箱域名属于哪家公司或机构')) return { content: replyCompanies(lastUser) };
  if (sys.includes('你是鸿雁的表格结构助手')) return { content: replyTables(lastUser) };

  console.error(`demo-ai: unknown prompt: ${sys.replace(/\s+/g, ' ').slice(0, 80)}`);
  return { content: wantJson ? JSON.stringify({ reply: '好的' }) : (isEn(sys) ? 'Okay, understood.' : '好的，已收到你的请求。') };
}

// ------------------------------------------------------------ HTTP 服务

const readJson = (req) => new Promise((resolve, reject) => {
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => { try { resolve(JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}')); } catch (e) { reject(e); } });
  req.on('error', reject);
});

async function sendStream(res, text, inText) {
  res.on('error', () => {});
  res.writeHead(200, { 'Content-Type': 'text/event-stream; charset=utf-8', 'Cache-Control': 'no-cache', Connection: 'keep-alive' });
  const chars = [...text];
  for (let i = 0; i < chars.length; i += 12) {
    if (res.writableEnded || res.destroyed) return;
    const content = chars.slice(i, i + 12).join('');
    res.write(`data: ${JSON.stringify({ choices: [{ delta: { content } }] })}\n\n`);
    if (i + 12 < chars.length) await sleep(60);
  }
  if (res.writableEnded || res.destroyed) return;
  res.write(`data: ${JSON.stringify({ choices: [], usage: usage(inText, text) })}\n\n`);
  res.write('data: [DONE]\n\n');
  res.end();
}

const server = createServer(async (req, res) => {
  try {
    const seg = (req.url || '').split('?')[0].replace(/\/+$/, '').split('/').pop();
    if (req.method === 'GET' && seg === 'models') {
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
      res.end(JSON.stringify({ data: [{ id: 'deepseek-chat' }, { id: 'demo-model' }] }));
      return;
    }
    if (req.method === 'POST' && seg === 'completions') {
      let body;
      try { body = await readJson(req); } catch {
        res.writeHead(400, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: 'invalid json' }));
        return;
      }
      const result = dispatch(body);
      const inText = JSON.stringify(body.messages || []);
      if (body.stream) {
        await sendStream(res, result.content || '好的。', inText);
        return;
      }
      const message = result.tool_calls
        ? { role: 'assistant', content: '', tool_calls: result.tool_calls }
        : { role: 'assistant', content: result.content };
      const outText = result.tool_calls ? JSON.stringify(result.tool_calls) : (result.content || '');
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
      res.end(JSON.stringify({ choices: [{ message }], usage: usage(inText, outText) }));
      return;
    }
    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ error: 'not found' }));
  } catch (e) {
    console.error('demo-ai: error:', e);
    if (!res.headersSent) res.writeHead(500, { 'Content-Type': 'application/json' });
    if (!res.writableEnded) res.end(JSON.stringify({ error: 'internal error' }));
  }
});

server.listen(port, '127.0.0.1', () => {
  console.log(`demo-ai listening on http://127.0.0.1:${port}`);
});
