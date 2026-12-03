"""Privacy-safe weekly feature usage tracker and two-step soft-hide registry (H3).

Stores ONLY feature IDs, ISO week strings (YYYY-Www), integer counts, and soft-hide
start dates (YYYY-MM-DD) in `<data_dir>/usage.json`. Never stores mail subjects,
bodies, addresses, account names, prompts, or replies. Designed as a single
self-contained module so it can be cleanly removed once pruning completes.
"""
from __future__ import annotations

from datetime import date, datetime, timedelta
import json
import os
from pathlib import Path
import threading

from coremail_desktop.errors import AppError

CANDIDATE_ZERO_WEEKS = 4
TRIAL_REMOVE_DAYS = 14
HIGH_THRESHOLD = 5
MAX_WEEKS = 52

EXEMPT_SUMMARY = (
    '核心收发（收信、读信、回复、转发、草稿、附件、基础搜索）与安全救急能力'
    '（证书加密与签名、30 秒发送撤销、已发撤回、断网发件箱、垃圾举报与黑名单）'
    '永久豁免，不参与淘汰。'
)

FEATURES = (
    # 收件箱与阅读
    {'id': 'mail.threads', 'group': '收件箱与阅读', 'name': '会话分组',
     'desc': '把同主题往来邮件折叠成一条会话查看', 'pauses_bg': False},
    {'id': 'mail.adv_search', 'group': '收件箱与阅读', 'name': '高级搜索',
     'desc': '多条件组合筛选（发件人 / 日期 / 附件 / 仅主题）', 'pauses_bg': False},
    {'id': 'mail.tags', 'group': '收件箱与阅读', 'name': '邮件标签',
     'desc': '新建标签、给邮件贴标签及按标签筛选', 'pauses_bg': False},
    {'id': 'mail.rules', 'group': '收件箱与阅读', 'name': '邮件规则',
     'desc': '收信规则配置与对已有邮件手动运行', 'pauses_bg': False},
    {'id': 'mail.groups', 'group': '收件箱与阅读', 'name': '收件人组',
     'desc': '本机保存常用批量收件人与抄送人组', 'pauses_bg': False},
    {'id': 'mail.shared', 'group': '收件箱与阅读', 'name': '共享邮箱',
     'desc': '部门或公共邮箱挂载展示与轮询同步', 'pauses_bg': True},
    {'id': 'mail.scheduled', 'group': '收件箱与阅读', 'name': '定时发送',
     'desc': '预约未来时间由服务器定时投递与定时列表管理', 'pauses_bg': False},
    {'id': 'mail.autoreply', 'group': '收件箱与阅读', 'name': '自动回复',
     'desc': '休假或外出期间的自动回信设置', 'pauses_bg': False},
    {'id': 'mail.popout', 'group': '收件箱与阅读', 'name': '独立阅读窗口',
     'desc': '双击在新窗口单独阅读长邮件或历史附件邮件', 'pauses_bg': False},
    {'id': 'mail.pdf', 'group': '收件箱与阅读', 'name': '导出 PDF',
     'desc': '把邮件正文与抬头导出成 PDF 文件保存', 'pauses_bg': False},
    {'id': 'mail.monitor', 'group': '收件箱与阅读', 'name': '巡检邮件看板',
     'desc': '[OT-MON] 服务器巡检邮件自动转状态看板视图', 'pauses_bg': False},

    # 写信增强
    {'id': 'compose.tables', 'group': '写信增强', 'name': '表格自动优化',
     'desc': '粘贴/插入表格自动排版、主题、结构分析与 AI 优化', 'pauses_bg': False},
    {'id': 'compose.ai_write', 'group': '写信增强', 'name': 'AI 帮写',
     'desc': '根据几条要点生成完整邮件正文', 'pauses_bg': False},
    {'id': 'compose.ai_reply', 'group': '写信增强', 'name': 'AI 回复建议',
     'desc': '阅读邮件时生成回复方向并一键起草', 'pauses_bg': False},
    {'id': 'compose.precheck', 'group': '写信增强', 'name': '发前预检',
     'desc': '发信前检查过期日期、错漏称呼与外部地址', 'pauses_bg': False},

    # AI 理解与记忆
    {'id': 'ai.understand', 'group': 'AI 理解与记忆', 'name': '理解新邮件',
     'desc': '后台分类要我做/知会/忽略并提取列表要点', 'pauses_bg': True},
    {'id': 'ai.understand_rules', 'group': 'AI 理解与记忆', 'name': '理解纠错与规则',
     'desc': '手动改判分类及添加自动忽略/归类规则', 'pauses_bg': False},
    {'id': 'ai.summary', 'group': 'AI 理解与记忆', 'name': '总结这封',
     'desc': '阅读栏单封邮件 AI 要点总结', 'pauses_bg': False},
    {'id': 'ai.thread_summary', 'group': 'AI 理解与记忆', 'name': '会话总结',
     'desc': '多轮来往邮件会话的脉络与结论提炼', 'pauses_bg': False},
    {'id': 'ai.about', 'group': 'AI 理解与记忆', 'name': '关于我',
     'desc': '长期背景记忆、待确认条目与身份约束维护', 'pauses_bg': False},
    {'id': 'ai.notes', 'group': 'AI 理解与记忆', 'name': '资料库',
     'desc': '按组织/接口人维护的长期资料与理解层自动整理', 'pauses_bg': True},

    # 问鸿雁
    {'id': 'ask.chat', 'group': '问鸿雁', 'name': '邮箱问答',
     'desc': '多轮对话检索邮件、附件与任务并引用作答', 'pauses_bg': False},
    {'id': 'ask.plans', 'group': '问鸿雁', 'name': '计划卡片执行',
     'desc': '对话生成的任务改动、邮件批量操作与起草确认卡', 'pauses_bg': False},
    {'id': 'ask.nudge', 'group': '问鸿雁', 'name': '提醒回信卡片',
     'desc': '更新任务进展后主动提醒是否给对方回一封信', 'pauses_bg': False},
    {'id': 'ask.mcp', 'group': '问鸿雁', 'name': 'MCP 本机服务',
     'desc': '开放本机只读命名管道给外部 AI 工具查邮箱', 'pauses_bg': True},

    # 今天页
    {'id': 'today.wait', 'group': '今天页', 'name': '在等别人',
     'desc': '发出询问多日未获回复的催办列表', 'pauses_bg': False},
    {'id': 'today.confirm', 'group': '今天页', 'name': '待我确认',
     'desc': '集中处理 AI 新邮件理解卡片与待确认建议', 'pauses_bg': False},
    {'id': 'today.week', 'group': '今天页', 'name': '本周概括',
     'desc': '按项目归纳本周记住的事与关键结论', 'pauses_bg': False},

    # 任务中心
    {'id': 'tasks.core', 'group': '任务中心', 'name': '任务日常查看与编辑',
     'desc': '任务中心页面、增删改查、进展与阻塞管理', 'pauses_bg': True},
    {'id': 'tasks.from_mail', 'group': '任务中心', 'name': '邮件转任务与命令框',
     'desc': '把选中邮件转为任务更新或执行自然语言指令', 'pauses_bg': False},
    {'id': 'tasks.auto_mail', 'group': '任务中心', 'name': '新邮件自动更新',
     'desc': '已关联任务的会话来新邮件时后台提取进展', 'pauses_bg': True},
    {'id': 'tasks.story', 'group': '任务中心', 'name': '演进图与故事线',
     'desc': '单条任务的时间线整理与历史回溯', 'pauses_bg': False},
    {'id': 'tasks.excel', 'group': '任务中心', 'name': 'Excel 导入导出与核对',
     'desc': '任务表导入预览、写回导出与线上台账对比', 'pauses_bg': False},

    # 周报
    {'id': 'weekly.plan', 'group': '周报', 'name': '公司周计划',
     'desc': '按本周任务与邮件生成每日总结及下周计划', 'pauses_bg': False},

    # 效率与历史
    {'id': 'tools.archive', 'group': '效率与历史', 'name': '本地存档',
     'desc': '扫描并搜索官方客户端本地存档或 Outlook PST', 'pauses_bg': True},
    {'id': 'tools.contacts', 'group': '效率与历史', 'name': '通讯录与公司归类',
     'desc': '公司通讯录、个人往来联系人及 AI 公司归类', 'pauses_bg': False},
    {'id': 'tools.cmd', 'group': '效率与历史', 'name': '统一命令框',
     'desc': 'Ctrl+K 快捷切换文件夹、命令、搜索与 AI 问答', 'pauses_bg': False},
    {'id': 'tools.appearance', 'group': '效率与历史', 'name': '外观与精简工具栏',
     'desc': '深浅/多彩主题、列表密度与工具栏精简模式切换', 'pauses_bg': False},
)

FEATURE_BY_ID = {f['id']: f for f in FEATURES}

# Active RPC / native calls -> feature ID. Polling / background / login / core send-receive
# methods are intentionally omitted so passive activity never inflates usage counts.
METHOD_TO_FEATURE = {
    'tags': 'mail.tags',
    'saveTag': 'mail.tags',
    'deleteTag': 'mail.tags',
    'tagMessages': 'mail.tags',
    'tagView': 'mail.tags',
    'rules': 'mail.rules',
    'saveRule': 'mail.rules',
    'setRuleEnabled': 'mail.rules',
    'deleteRule': 'mail.rules',
    'moveRule': 'mail.rules',
    'ruleMatches': 'mail.rules',
    'applyRule': 'mail.rules',
    'undoRuleApply': 'mail.rules',
    'recipientGroups': 'mail.groups',
    'saveRecipientGroup': 'mail.groups',
    'deleteRecipientGroup': 'mail.groups',
    'applyRecipientGroups': 'mail.groups',
    'scheduled': 'mail.scheduled',
    'unschedule': 'mail.scheduled',
    'editScheduled': 'mail.scheduled',
    'reschedule': 'mail.scheduled',
    'autoReply': 'mail.autoreply',
    'setAutoReply': 'mail.autoreply',
    'openReader': 'mail.popout',
    'native_openReader': 'mail.popout',
    'openAttachedMail': 'mail.popout',
    'native_openAttachedMail': 'mail.popout',
    'exportPdf': 'mail.pdf',
    'native_exportPdf': 'mail.pdf',

    'styleTables': 'compose.tables',
    'writeFromNote': 'compose.ai_write',
    'replyIdeas': 'compose.ai_reply',
    'draftReply': 'compose.ai_reply',
    'precheck': 'compose.precheck',

    'understandView': 'ai.understand',
    'understandCorrect': 'ai.understand_rules',
    'understandRules': 'ai.understand_rules',
    'understandAddRule': 'ai.understand_rules',
    'understandDeleteRule': 'ai.understand_rules',
    'understandClear': 'ai.understand',
    'summarize': 'ai.summary',
    'summarizeThread': 'ai.thread_summary',
    'threadAiStatus': 'ai.thread_summary',
    'aboutMe': 'ai.about',
    'aboutEntry': 'ai.about',
    'aboutAdd': 'ai.about',
    'aboutPrepare': 'ai.about',
    'aboutDraft': 'ai.about',
    'aboutRestore': 'ai.about',
    'aboutRemove': 'ai.about',
    'assistantRememberRun': 'ai.about',
    'notesList': 'ai.notes',
    'noteSave': 'ai.notes',
    'noteRemove': 'ai.notes',
    'noteState': 'ai.notes',
    'noteUndo': 'ai.notes',
    'noteStale': 'ai.notes',
    'notesBackfill': 'ai.notes',
    'notesBackfillPlan': 'ai.notes',
    'aboutToNote': 'ai.notes',
    'noteImport': 'ai.notes',
    'native_noteImport': 'ai.notes',
    'noteExport': 'ai.notes',
    'native_noteExport': 'ai.notes',

    'askMailbox': 'ask.chat',
    'assistantPlanRun': 'ask.plans',
    'assistantMailRun': 'ask.plans',
    'assistantMailUndo': 'ask.plans',
    'assistantLinkRun': 'ask.plans',
    'assistantDraftCompose': 'ask.plans',
    'assistantDraftWrite': 'ask.plans',
    'assistantNudge': 'ask.nudge',
    'assistantNudgeDismiss': 'ask.nudge',
    'setMcp': 'ask.mcp',

    'todayWaiting': 'today.wait',
    'followups': 'today.wait',
    'followupDismiss': 'today.wait',
    'memoryWeek': 'today.week',
    'memoryWeekBrief': 'today.week',
    'memoryProjects': 'today.confirm',
    'memoryProject': 'today.confirm',
    'memoryFacts': 'today.confirm',
    'memoryRecent': 'today.confirm',
    'memoryCorrect': 'today.confirm',
    'memoryPerson': 'tools.contacts',

    'tasksOverview': 'tasks.core',
    'taskGet': 'tasks.core',
    'taskCreate': 'tasks.core',
    'taskUpdate': 'tasks.core',
    'taskProgress': 'tasks.core',
    'taskComplete': 'tasks.core',
    'taskCancel': 'tasks.core',
    'taskReopen': 'tasks.core',
    'taskReview': 'tasks.core',
    'tasksPending': 'tasks.core',
    'taskLink': 'tasks.core',
    'taskUnlink': 'tasks.core',
    'taskUndo': 'tasks.core',
    'tasksFromMail': 'tasks.from_mail',
    'tasksCommand': 'tasks.from_mail',
    'tasksCommandRun': 'tasks.from_mail',
    'taskStory': 'tasks.story',
    'taskStoryTitles': 'tasks.story',
    'tasksVerify': 'tasks.excel',
    'tasksImportPreview': 'tasks.excel',
    'tasksImport': 'tasks.excel',
    'tasksExport': 'tasks.excel',
    'tasksCompare': 'tasks.excel',
    'tasksResolve': 'tasks.excel',
    'tasksSetFolder': 'tasks.excel',
    'tasksRestore': 'tasks.excel',

    'weeklyOpen': 'weekly.plan',
    'weeklyGenerate': 'weekly.plan',
    'weeklySave': 'weekly.plan',

    'setArchiveFolder': 'tools.archive',
    'archiveScan': 'tools.archive',
    'archiveView': 'tools.archive',
    'searchArchive': 'tools.archive',
    'pickPst': 'tools.archive',
    'native_pickPst': 'tools.archive',
    'directory': 'tools.contacts',
    'members': 'tools.contacts',
    'personalContacts': 'tools.contacts',
    'findPeople': 'tools.contacts',
    'person': 'tools.contacts',
    'contactsScan': 'tools.contacts',
    'contactCompanies': 'tools.contacts',
    'renameContactCompany': 'tools.contacts',
    'setContactHidden': 'tools.contacts',
}


def iso_week(day: date | None = None) -> str:
    d = day or date.today()
    year, week, _ = d.isocalendar()
    return f'{year}-W{week:02d}'


def recent_weeks(today: date | None = None, count: int = CANDIDATE_ZERO_WEEKS) -> list[str]:
    d = today or date.today()
    out = [iso_week(d - timedelta(days=7 * i)) for i in range(max(1, count))]
    return list(reversed(out))


def _coerce_day(now: date | datetime | None) -> date:
    if isinstance(now, datetime):
        return now.date()
    return now or date.today()


def resolve_feature(method: str, params=None) -> str | None:
    """Resolve an active RPC call (name + params) to its H3 feature ID, or None if exempt/polling."""
    params = params if isinstance(params, dict) else {}
    if method == 'setPrefs':
        vals = params.get('values') if isinstance(params.get('values'), dict) else {}
        if 'threads' in vals:
            return 'mail.threads'
        if any(k in vals for k in ('theme', 'density', 'toolbar', 'colorAccent')):
            return 'tools.appearance'
        if 'understand' in vals or 'listGist' in vals:
            return 'ai.understand'
        if 'notesFromMail' in vals:
            return 'ai.notes'
        if 'tables' in vals:
            return 'compose.tables'
        return None
    if method in ('searchServer', 'searchLocal'):
        filters = params.get('filters')
        return 'mail.adv_search' if isinstance(filters, dict) and any(v for v in filters.values()) else None
    if method == 'send' and params.get('scheduleAt'):
        return 'mail.scheduled'
    if method == 'respondInvitation':
        return None
    return METHOD_TO_FEATURE.get(method)


def _format_ai_feedback(raw: dict | None) -> dict:
    s = dict(raw or {})
    proposals = int(s.get('proposals') or 0)
    accepted = int(s.get('plansAccepted') or 0)
    prompt_t = int(s.get('promptTokens') or 0)
    cached_t = int(s.get('cachedTokens') or 0)
    return {
        'proposals': proposals,
        'plansAccepted': accepted,
        'acceptRate': round(accepted / proposals, 4) if proposals else None,
        'plansUndone': int(s.get('plansUndone') or 0),
        'notesUndone': int(s.get('notesUndone') or 0),
        'corrected': int(s.get('corrected') or 0),
        'repaired': int(s.get('understandRepaired') or 0) + int(s.get('askRepaired') or 0) + int(s.get('autoMailRepaired') or 0),
        'promptTokens': prompt_t,
        'cachedTokens': cached_t,
        'cacheHitRate': round(cached_t / prompt_t, 4) if prompt_t else None,
    }


class UsageTracker:
    """Thread-safe local usage counter and reversible soft-hide registry."""

    def __init__(self, path: Path | str):
        self.path = Path(path)
        self._lock = threading.RLock()
        self._data: dict | None = None

    def _empty(self, today: date | None = None) -> dict:
        return {
            'v': 1,
            'started': (today or date.today()).isoformat(),
            'weeks': {},   # 'YYYY-Www' -> {feature_id: int}
            'hidden': {},  # feature_id -> 'YYYY-MM-DD'
        }

    def _load(self, today: date | None = None) -> dict:
        if self._data is not None:
            return self._data
        if self.path.is_file():
            try:
                raw = json.loads(self.path.read_text(encoding='utf-8'))
                if isinstance(raw, dict):
                    weeks = raw.get('weeks') if isinstance(raw.get('weeks'), dict) else {}
                    hidden = raw.get('hidden') if isinstance(raw.get('hidden'), dict) else {}
                    started = str(raw.get('started') or (today or date.today()).isoformat())
                    self._data = {
                        'v': 1,
                        'started': started,
                        'weeks': {
                            str(w): {fid: int(cnt) for fid, cnt in row.items() if fid in FEATURE_BY_ID and int(cnt) > 0}
                            for w, row in sorted(weeks.items())[-MAX_WEEKS:]
                            if isinstance(row, dict)
                        },
                        'hidden': {fid: str(dt) for fid, dt in hidden.items() if fid in FEATURE_BY_ID},
                    }
                    return self._data
            except (OSError, ValueError, TypeError):
                pass
        self._data = self._empty(today)
        return self._data

    def _save(self):
        data = self._load()
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_suffix('.json.tmp')
        tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding='utf-8')
        os.replace(tmp, self.path)

    def record(self, feature_id: str, now: date | datetime | None = None) -> bool:
        if feature_id not in FEATURE_BY_ID:
            return False
        day = _coerce_day(now)
        week = iso_week(day)
        with self._lock:
            data = self._load(day)
            bucket = data['weeks'].setdefault(week, {})
            bucket[feature_id] = int(bucket.get(feature_id) or 0) + 1
            if len(data['weeks']) > MAX_WEEKS:
                for old in sorted(data['weeks'])[:-MAX_WEEKS]:
                    data['weeks'].pop(old, None)
            try:
                self._save()
            except OSError:
                pass
        return True

    def record_method(self, method: str, params=None, now: date | datetime | None = None) -> str | None:
        fid = resolve_feature(method, params)
        if fid:
            self.record(fid, now=now)
        return fid

    def is_hidden(self, feature_id: str) -> bool:
        if feature_id not in FEATURE_BY_ID:
            return False
        with self._lock:
            return feature_id in self._load()['hidden']

    def hidden_map(self) -> dict[str, str]:
        with self._lock:
            return dict(self._load()['hidden'])

    def set_hidden(self, feature_id: str, hidden: bool, now: date | datetime | None = None) -> dict[str, str]:
        if feature_id not in FEATURE_BY_ID or not isinstance(hidden, bool):
            raise AppError('INVALID_REQUEST')
        day = _coerce_day(now)
        with self._lock:
            data = self._load(day)
            if hidden:
                data['hidden'].setdefault(feature_id, day.isoformat())
            else:
                data['hidden'].pop(feature_id, None)
            self._save()
            return dict(data['hidden'])

    def report(self, ai_stats: dict | None = None, now: date | datetime | None = None) -> dict:
        day = _coerce_day(now)
        win = recent_weeks(day, CANDIDATE_ZERO_WEEKS)
        with self._lock:
            data = self._load(day)
            started_str = data['started']
            try:
                days_observed = max(1, (day - date.fromisoformat(started_str)).days + 1)
            except ValueError:
                days_observed = 1
            weeks_observed = len(data['weeks'])
            mature = days_observed >= 28 or weeks_observed >= CANDIDATE_ZERO_WEEKS
            items = []
            counts = {'total': len(FEATURES), 'high': 0, 'low': 0, 'unused': 0, 'candidates': 0, 'hidden': 0}
            for f in FEATURES:
                fid = f['id']
                weekly = [int((data['weeks'].get(w) or {}).get(fid) or 0) for w in win]
                total = sum(int(row.get(fid) or 0) for row in data['weeks'].values())
                recent4 = sum(weekly)
                zero_weeks = 0
                for cnt in reversed(weekly):
                    if cnt == 0:
                        zero_weeks += 1
                    else:
                        break
                hidden_since = data['hidden'].get(fid, '')
                hidden_days = 0
                if hidden_since:
                    try:
                        hidden_days = max(0, (day - date.fromisoformat(hidden_since)).days)
                    except ValueError:
                        hidden_days = 0
                candidate = bool(mature and not hidden_since and recent4 == 0 and zero_weeks >= CANDIDATE_ZERO_WEEKS)
                if hidden_since:
                    tier = 'hidden'
                    counts['hidden'] += 1
                elif recent4 >= HIGH_THRESHOLD:
                    tier = 'high'
                    counts['high'] += 1
                elif recent4 > 0:
                    tier = 'low'
                    counts['low'] += 1
                else:
                    tier = 'unused'
                    counts['unused'] += 1
                if candidate:
                    counts['candidates'] += 1
                items.append({
                    'id': fid,
                    'group': f['group'],
                    'name': f['name'],
                    'desc': f['desc'],
                    'pausesBg': bool(f['pauses_bg']),
                    'recent4': recent4,
                    'total': total,
                    'weekly': weekly,
                    'zeroWeeks': zero_weeks,
                    'tier': tier,
                    'candidate': candidate,
                    'hiddenSince': hidden_since,
                    'hiddenDays': hidden_days,
                    'readyToRemove': bool(hidden_since and hidden_days >= TRIAL_REMOVE_DAYS),
                })
            return {
                'started': started_str,
                'today': day.isoformat(),
                'daysObserved': days_observed,
                'weeksObserved': weeks_observed,
                'mature': mature,
                'weeks': win,
                'exempt': EXEMPT_SUMMARY,
                'hidden': dict(data['hidden']),
                'counts': counts,
                'items': items,
                'aiFeedback': _format_ai_feedback(ai_stats),
            }

    def export_markdown(self, ai_stats: dict | None = None, now: date | datetime | None = None) -> tuple[str, str]:
        rep = self.report(ai_stats=ai_stats, now=now)
        ai = rep['aiFeedback']
        accept = f"{ai['acceptRate']:.1%}" if ai['acceptRate'] is not None else '暂无提议'
        cache = f"{ai['cacheHitRate']:.1%}" if ai['cacheHitRate'] is not None else '暂无统计'
        wlabels = ' / '.join(rep['weeks'])
        lines = [
            f"# 鸿雁功能使用周报（{rep['started']} 至 {rep['today']}）",
            '',
            f"- 观察天数：**{rep['daysObserved']} 天**（近 4 周：`{wlabels}`）",
            f"- 功能分档（共 {rep['counts']['total']} 项）：高频 **{rep['counts']['high']}** · 低频 **{rep['counts']['low']}** · 近 4 周零使用 **{rep['counts']['unused']}** · 建议试隐藏候选 **{rep['counts']['candidates']}** · 试隐藏中 **{rep['counts']['hidden']}**",
            f"- 永久豁免：{rep['exempt']}",
            '',
            '## H2 AI 质量与反馈指标（脱敏本地计数）',
            '',
            '| 指标 | 数值 |',
            '| --- | --- |',
            f"| 计划采纳率 | {ai['plansAccepted']}/{ai['proposals']} ({accept}) |",
            f"| 撤销次数（邮件/资料） | {ai['plansUndone']} / {ai['notesUndone']} |",
            f"| 理解分类纠错 / 后台自纠救回 | {ai['corrected']} / {ai['repaired']} |",
            f"| API 缓存命中率 | {ai['cachedTokens']}/{ai['promptTokens']} ({cache}) |",
            '',
        ]
        hidden_items = [i for i in rep['items'] if i['hiddenSince']]
        if hidden_items:
            lines += ['## 当前「试隐藏」验证中', '', '| 功能 | 所属域 | 隐藏日期 | 已试隐天数 | 建议 |', '| --- | --- | --- | ---: | --- |']
            for i in hidden_items:
                advice = '试隐已满 14 天，若无不便可删代码' if i['readyToRemove'] else '继续试隐观察'
                lines.append(f"| {i['name']} (`{i['id']}`) | {i['group']} | {i['hiddenSince']} | {i['hiddenDays']} | {advice} |")
            lines.append('')
        candidates = [i for i in rep['items'] if i['candidate']]
        if candidates:
            lines += ['## 建议「试隐藏」候选（连续 4 周零使用）', '', '| 功能 | 所属域 | 说明 | 停后台任务 |', '| --- | --- | --- | --- |']
            for i in candidates:
                lines.append(f"| {i['name']} (`{i['id']}`) | {i['group']} | {i['desc']} | {'是' if i['pausesBg'] else '否'} |")
            lines.append('')
        lines += [
            '## 全量两级功能使用明细',
            '',
            f"| 功能域 | 子功能 | 状态 | 近4周合计 | {rep['weeks'][0]} | {rep['weeks'][1]} | {rep['weeks'][2]} | {rep['weeks'][3]} | 累计 |",
            '| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |',
        ]
        tier_zh = {'hidden': '试隐藏中', 'high': '高频', 'low': '低频', 'unused': '零使用'}
        for i in rep['items']:
            w = i['weekly']
            lines.append(
                f"| {i['group']} | {i['name']} (`{i['id']}`) | {tier_zh[i['tier']]} | {i['recent4']} | {w[0]} | {w[1]} | {w[2]} | {w[3]} | {i['total']} |"
            )
        return f"hongyan-usage-{rep['today']}.md", '\n'.join(lines) + '\n'
