//! 功能使用周报与两步试隐藏（原系统 `app/usage.py`，H3）。
//!
//! `<data_dir>/usage.json` 只存功能 id、ISO 周（YYYY-Www）、整数次数和试隐藏开始日（YYYY-MM-DD）；
//! 从不存邮件主题、正文、地址、账号、提示或回答。

use chrono::{Datelike, Local, NaiveDate};
use hy_core::error::{AppError, AppResult, ErrorCode};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

const CANDIDATE_ZERO_WEEKS: usize = 4;
const TRIAL_REMOVE_DAYS: i64 = 14;
const HIGH_THRESHOLD: i64 = 5;
const MAX_WEEKS: usize = 52;
const EXEMPT_SUMMARY: &str = "核心收发（收信、读信、回复、转发、草稿、附件、基础搜索）与安全救急能力（证书加密与签名、30 秒发送撤销、已发撤回、断网发件箱、垃圾举报与黑名单）永久豁免，不参与淘汰。";

/// （id，所属域，名称，说明，隐藏时停后台任务）。
pub const FEATURES: [(&str, &str, &str, &str, bool); 38] = [
    ("mail.threads", "收件箱与阅读", "会话分组", "把同主题往来邮件折叠成一条会话查看", false),
    ("mail.adv_search", "收件箱与阅读", "高级搜索", "多条件组合筛选（发件人 / 日期 / 附件 / 仅主题）", false),
    ("mail.tags", "收件箱与阅读", "邮件标签", "新建标签、给邮件贴标签及按标签筛选", false),
    ("mail.rules", "收件箱与阅读", "邮件规则", "收信规则配置与对已有邮件手动运行", false),
    ("mail.groups", "收件箱与阅读", "收件人组", "本机保存常用批量收件人与抄送人组", false),
    ("mail.shared", "收件箱与阅读", "共享邮箱", "部门或公共邮箱挂载展示与轮询同步", true),
    ("mail.scheduled", "收件箱与阅读", "定时发送", "预约未来时间由服务器定时投递与定时列表管理", false),
    ("mail.autoreply", "收件箱与阅读", "自动回复", "休假或外出期间的自动回信设置", false),
    ("mail.popout", "收件箱与阅读", "独立阅读窗口", "双击在新窗口单独阅读长邮件或历史附件邮件", false),
    ("mail.pdf", "收件箱与阅读", "导出 PDF", "把邮件正文与抬头导出成 PDF 文件保存", false),
    ("mail.monitor", "收件箱与阅读", "巡检邮件看板", "[OT-MON] 服务器巡检邮件自动转状态看板视图", false),
    ("compose.tables", "写信增强", "表格自动优化", "粘贴/插入表格自动排版、主题、结构分析与 AI 优化", false),
    ("compose.ai_write", "写信增强", "AI 帮写", "根据几条要点生成完整邮件正文", false),
    ("compose.ai_reply", "写信增强", "AI 回复建议", "阅读邮件时生成回复方向并一键起草", false),
    ("compose.precheck", "写信增强", "发前预检", "发信前检查过期日期、错漏称呼与外部地址", false),
    ("ai.understand", "AI 理解与记忆", "理解新邮件", "后台分类要我做/知会/忽略并提取列表要点", true),
    ("ai.understand_rules", "AI 理解与记忆", "理解纠错与规则", "手动改判分类及添加自动忽略/归类规则", false),
    ("ai.summary", "AI 理解与记忆", "总结这封", "阅读栏单封邮件 AI 要点总结", false),
    ("ai.thread_summary", "AI 理解与记忆", "会话总结", "多轮来往邮件会话的脉络与结论提炼", false),
    ("ai.about", "AI 理解与记忆", "关于我", "长期背景记忆、待确认条目与身份约束维护", false),
    ("ai.notes", "AI 理解与记忆", "资料库", "按组织/接口人维护的长期资料与理解层自动整理", true),
    ("ask.chat", "问鸿雁", "邮箱问答", "多轮对话检索邮件、附件与任务并引用作答", false),
    ("ask.plans", "问鸿雁", "计划卡片执行", "对话生成的任务改动、邮件批量操作与起草确认卡", false),
    ("ask.nudge", "问鸿雁", "提醒回信卡片", "更新任务进展后主动提醒是否给对方回一封信", false),
    ("ask.mcp", "问鸿雁", "MCP 本机服务", "开放本机只读命名管道给外部 AI 工具查邮箱", true),
    ("today.wait", "今天页", "在等别人", "发出询问多日未获回复的催办列表", false),
    ("today.confirm", "今天页", "待我确认", "集中处理 AI 新邮件理解卡片与待确认建议", false),
    ("today.week", "今天页", "本周概括", "按项目归纳本周记住的事与关键结论", false),
    ("tasks.core", "任务中心", "任务日常查看与编辑", "任务中心页面、增删改查、进展与阻塞管理", true),
    ("tasks.from_mail", "任务中心", "邮件转任务与命令框", "把选中邮件转为任务更新或执行自然语言指令", false),
    ("tasks.auto_mail", "任务中心", "新邮件自动更新", "已关联任务的会话来新邮件时后台提取进展", true),
    ("tasks.story", "任务中心", "演进图与故事线", "单条任务的时间线整理与历史回溯", false),
    ("tasks.excel", "任务中心", "Excel 导入导出与核对", "任务表导入预览、写回导出与线上台账对比", false),
    ("weekly.plan", "周报", "公司周计划", "按本周任务与邮件生成每日总结及下周计划", false),
    ("tools.archive", "效率与历史", "本地存档", "扫描并搜索官方客户端本地存档或 Outlook PST", true),
    ("tools.contacts", "效率与历史", "通讯录与公司归类", "公司通讯录、个人往来联系人及 AI 公司归类", false),
    ("tools.cmd", "效率与历史", "统一命令框", "Ctrl+K 快捷切换文件夹、命令、搜索与 AI 问答", false),
    ("tools.appearance", "效率与历史", "外观与精简工具栏", "深浅/多彩主题、列表密度与工具栏精简模式切换", false),
];

/// 主动的调用 → 功能；轮询、后台、登录和核心收发不在里面，被动活动从不计数。
const METHOD_TO_FEATURE: [(&str, &str); 129] = [
    ("tags", "mail.tags"),
    ("saveTag", "mail.tags"),
    ("deleteTag", "mail.tags"),
    ("tagMessages", "mail.tags"),
    ("tagView", "mail.tags"),
    ("rules", "mail.rules"),
    ("saveRule", "mail.rules"),
    ("setRuleEnabled", "mail.rules"),
    ("deleteRule", "mail.rules"),
    ("moveRule", "mail.rules"),
    ("ruleMatches", "mail.rules"),
    ("applyRule", "mail.rules"),
    ("undoRuleApply", "mail.rules"),
    ("recipientGroups", "mail.groups"),
    ("saveRecipientGroup", "mail.groups"),
    ("deleteRecipientGroup", "mail.groups"),
    ("applyRecipientGroups", "mail.groups"),
    ("scheduled", "mail.scheduled"),
    ("unschedule", "mail.scheduled"),
    ("editScheduled", "mail.scheduled"),
    ("reschedule", "mail.scheduled"),
    ("autoReply", "mail.autoreply"),
    ("setAutoReply", "mail.autoreply"),
    ("openReader", "mail.popout"),
    ("native_openReader", "mail.popout"),
    ("openAttachedMail", "mail.popout"),
    ("native_openAttachedMail", "mail.popout"),
    ("exportPdf", "mail.pdf"),
    ("native_exportPdf", "mail.pdf"),
    ("styleTables", "compose.tables"),
    ("writeFromNote", "compose.ai_write"),
    ("replyIdeas", "compose.ai_reply"),
    ("draftReply", "compose.ai_reply"),
    ("precheck", "compose.precheck"),
    ("understandView", "ai.understand"),
    ("understandCorrect", "ai.understand_rules"),
    ("understandRules", "ai.understand_rules"),
    ("understandAddRule", "ai.understand_rules"),
    ("understandDeleteRule", "ai.understand_rules"),
    ("understandClear", "ai.understand"),
    ("summarize", "ai.summary"),
    ("summarizeThread", "ai.thread_summary"),
    ("threadAiStatus", "ai.thread_summary"),
    ("aboutMe", "ai.about"),
    ("aboutEntry", "ai.about"),
    ("aboutAdd", "ai.about"),
    ("aboutPrepare", "ai.about"),
    ("aboutDraft", "ai.about"),
    ("aboutRestore", "ai.about"),
    ("aboutRemove", "ai.about"),
    ("assistantRememberRun", "ai.about"),
    ("notesList", "ai.notes"),
    ("noteSave", "ai.notes"),
    ("noteRemove", "ai.notes"),
    ("noteState", "ai.notes"),
    ("noteUndo", "ai.notes"),
    ("noteStale", "ai.notes"),
    ("notesBackfill", "ai.notes"),
    ("notesBackfillPlan", "ai.notes"),
    ("aboutToNote", "ai.notes"),
    ("noteImport", "ai.notes"),
    ("native_noteImport", "ai.notes"),
    ("noteExport", "ai.notes"),
    ("native_noteExport", "ai.notes"),
    ("askMailbox", "ask.chat"),
    ("assistantPlanRun", "ask.plans"),
    ("assistantMailRun", "ask.plans"),
    ("assistantMailUndo", "ask.plans"),
    ("assistantLinkRun", "ask.plans"),
    ("assistantDraftCompose", "ask.plans"),
    ("assistantDraftWrite", "ask.plans"),
    ("assistantNudge", "ask.nudge"),
    ("assistantNudgeDismiss", "ask.nudge"),
    ("setMcp", "ask.mcp"),
    ("todayWaiting", "today.wait"),
    ("followups", "today.wait"),
    ("followupDismiss", "today.wait"),
    ("memoryWeek", "today.week"),
    ("memoryWeekBrief", "today.week"),
    ("memoryProjects", "today.confirm"),
    ("memoryProject", "today.confirm"),
    ("memoryFacts", "today.confirm"),
    ("memoryRecent", "today.confirm"),
    ("memoryCorrect", "today.confirm"),
    ("memoryPerson", "tools.contacts"),
    ("tasksOverview", "tasks.core"),
    ("taskGet", "tasks.core"),
    ("taskCreate", "tasks.core"),
    ("taskUpdate", "tasks.core"),
    ("taskProgress", "tasks.core"),
    ("taskComplete", "tasks.core"),
    ("taskCancel", "tasks.core"),
    ("taskReopen", "tasks.core"),
    ("taskReview", "tasks.core"),
    ("tasksPending", "tasks.core"),
    ("taskLink", "tasks.core"),
    ("taskUnlink", "tasks.core"),
    ("taskUndo", "tasks.core"),
    ("tasksFromMail", "tasks.from_mail"),
    ("tasksCommand", "tasks.from_mail"),
    ("tasksCommandRun", "tasks.from_mail"),
    ("taskStory", "tasks.story"),
    ("taskStoryTitles", "tasks.story"),
    ("tasksVerify", "tasks.excel"),
    ("tasksImportPreview", "tasks.excel"),
    ("tasksImport", "tasks.excel"),
    ("tasksExport", "tasks.excel"),
    ("tasksCompare", "tasks.excel"),
    ("tasksResolve", "tasks.excel"),
    ("tasksSetFolder", "tasks.excel"),
    ("tasksRestore", "tasks.excel"),
    ("weeklyOpen", "weekly.plan"),
    ("weeklyGenerate", "weekly.plan"),
    ("weeklySave", "weekly.plan"),
    ("setArchiveFolder", "tools.archive"),
    ("archiveScan", "tools.archive"),
    ("archiveView", "tools.archive"),
    ("searchArchive", "tools.archive"),
    ("pickPst", "tools.archive"),
    ("native_pickPst", "tools.archive"),
    ("directory", "tools.contacts"),
    ("members", "tools.contacts"),
    ("personalContacts", "tools.contacts"),
    ("findPeople", "tools.contacts"),
    ("person", "tools.contacts"),
    ("contactsScan", "tools.contacts"),
    ("contactCompanies", "tools.contacts"),
    ("renameContactCompany", "tools.contacts"),
    ("setContactHidden", "tools.contacts"),
];

fn known(feature: &str) -> bool {
    FEATURES.iter().any(|f| f.0 == feature)
}

pub fn iso_week(day: NaiveDate) -> String {
    let week = day.iso_week();
    format!("{}-W{:02}", week.year(), week.week())
}

/// 截至 today 的最近 count 周，早的在前。
fn recent_weeks(today: NaiveDate, count: usize) -> Vec<String> {
    (0..count.max(1)).rev().map(|i| iso_week(today - chrono::Duration::days(7 * i as i64))).collect()
}

/// 一次主动的调用（名字和参数）→ 功能 id；豁免的、轮询的为 None。
pub fn resolve_feature(method: &str, params: &Map<String, Value>) -> Option<&'static str> {
    match method {
        "setPrefs" => {
            let values = params.get("values").and_then(Value::as_object)?;
            let has = |keys: &[&str]| keys.iter().any(|k| values.contains_key(*k));
            if has(&["threads"]) {
                Some("mail.threads")
            } else if has(&["theme", "density", "toolbar", "colorAccent"]) {
                Some("tools.appearance")
            } else if has(&["understand", "listGist"]) {
                Some("ai.understand")
            } else if has(&["notesFromMail"]) {
                Some("ai.notes")
            } else if has(&["tables"]) {
                Some("compose.tables")
            } else {
                None
            }
        }
        "searchServer" | "searchLocal" => {
            let filters = params.get("filters").and_then(Value::as_object)?;
            filters.values().any(truthy).then_some("mail.adv_search")
        }
        "send" if params.get("scheduleAt").is_some_and(truthy) => Some("mail.scheduled"),
        _ => METHOD_TO_FEATURE.iter().find(|(m, _)| *m == method).map(|(_, f)| *f),
    }
}

/// Python 的真值：null、false、0、空串、空列表、空对象为假。
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python 的 int()：整数、小数（截断）、布尔、数字字符串；别的不算。
fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|x| x.is_finite()).map(|x| x.trunc() as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn rate(part: i64, whole: i64) -> Value {
    if whole == 0 { Value::Null } else { json!((part as f64 / whole as f64 * 10000.0).round() / 10000.0) }
}

/// AI 质量与反馈计数（只有数字）。
fn ai_feedback(raw: &Map<String, Value>) -> Value {
    let n = |k: &str| raw.get(k).and_then(Value::as_i64).unwrap_or(0);
    let (proposals, accepted, prompt, cached) =
        (n("proposals"), n("plansAccepted"), n("promptTokens"), n("cachedTokens"));
    json!({
        "proposals": proposals, "plansAccepted": accepted, "acceptRate": rate(accepted, proposals),
        "plansUndone": n("plansUndone"), "notesUndone": n("notesUndone"), "corrected": n("corrected"),
        "repaired": n("understandRepaired") + n("askRepaired") + n("autoMailRepaired"),
        "promptTokens": prompt, "cachedTokens": cached, "cacheHitRate": rate(cached, prompt),
    })
}

#[derive(Clone, Debug, Serialize)]
struct Data {
    v: u8,
    started: String,
    weeks: BTreeMap<String, BTreeMap<String, i64>>,
    hidden: BTreeMap<String, String>,
}

impl Data {
    fn empty(today: NaiveDate) -> Self {
        Self { v: 1, started: today.to_string(), weeks: BTreeMap::new(), hidden: BTreeMap::new() }
    }

    /// 存着的文件：不认识的功能丢掉；次数不是数字时整个文件当作没有（与原系统同）。
    fn parse(raw: &Value, today: NaiveDate) -> Option<Self> {
        let raw = raw.as_object()?;
        let object = |k: &str| raw.get(k).and_then(Value::as_object).cloned().unwrap_or_default();
        let started = match raw.get("started") {
            Some(v) if truthy(v) => v.as_str().map_or_else(|| v.to_string(), str::to_owned),
            _ => today.to_string(),
        };
        let mut weeks = BTreeMap::new();
        let all = object("weeks");
        let skip = all.len().saturating_sub(MAX_WEEKS);
        let mut sorted: Vec<(&String, &Value)> = all.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (week, row) in sorted.into_iter().skip(skip) {
            let Some(row) = row.as_object() else { continue };
            let mut counts = BTreeMap::new();
            for (feature, count) in row.iter().filter(|(f, _)| known(f)) {
                let n = int_of(count)?;
                if n > 0 {
                    counts.insert(feature.clone(), n);
                }
            }
            weeks.insert(week.clone(), counts);
        }
        let hidden = object("hidden")
            .into_iter()
            .filter(|(f, _)| known(f))
            .map(|(f, d)| (f, d.as_str().map_or_else(|| d.to_string(), str::to_owned)))
            .collect();
        Some(Self { v: 1, started, weeks, hidden })
    }
}

/// 线程安全的本机计数与可撤回的试隐藏登记。
#[derive(Debug)]
pub struct UsageTracker {
    path: PathBuf,
    data: Mutex<Option<Data>>,
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

impl UsageTracker {
    pub fn new(path: PathBuf) -> Self {
        Self { path, data: Mutex::new(None) }
    }

    fn with<T>(&self, day: NaiveDate, f: impl FnOnce(&mut Data) -> T) -> T {
        let mut slot = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        let data = slot.get_or_insert_with(|| {
            std::fs::read(&self.path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|v| Data::parse(&v, day))
                .unwrap_or_else(|| Data::empty(day))
        });
        f(data)
    }

    fn save(&self, data: &Data) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(data).map_err(std::io::Error::other)?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, text)?;
        std::fs::rename(&temporary, &self.path)
    }

    pub fn record(&self, feature: &str, day: NaiveDate) -> bool {
        if !known(feature) {
            return false;
        }
        self.with(day, |data| {
            *data.weeks.entry(iso_week(day)).or_default().entry(feature.to_owned()).or_insert(0) += 1;
            while data.weeks.len() > MAX_WEEKS {
                data.weeks.pop_first();
            }
            let _ = self.save(data); // 写不进去不挡住调用。
        });
        true
    }

    pub fn record_method(&self, method: &str, params: &Map<String, Value>) -> Option<&'static str> {
        let feature = resolve_feature(method, params)?;
        self.record(feature, today());
        Some(feature)
    }

    pub fn is_hidden(&self, feature: &str) -> bool {
        known(feature) && self.with(today(), |d| d.hidden.contains_key(feature))
    }

    pub fn set_hidden(&self, feature: &str, hidden: bool, day: NaiveDate) -> AppResult<()> {
        if !known(feature) {
            return Err(AppError::new(ErrorCode::InvalidRequest));
        }
        self.with(day, |data| {
            if hidden {
                data.hidden.entry(feature.to_owned()).or_insert_with(|| day.to_string());
            } else {
                data.hidden.remove(feature);
            }
            self.save(data).map_err(|_| AppError::new(ErrorCode::WriteDenied))
        })
    }

    pub fn report(&self, ai_stats: &Map<String, Value>, day: NaiveDate) -> Value {
        let window = recent_weeks(day, CANDIDATE_ZERO_WEEKS);
        let data = self.with(day, |d| d.clone());
        let parse = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
        let days_observed = parse(&data.started).map_or(1, |s| ((day - s).num_days() + 1).max(1));
        let weeks_observed = data.weeks.len();
        let mature = days_observed >= 28 || weeks_observed >= CANDIDATE_ZERO_WEEKS;
        let (mut high, mut low, mut unused, mut candidates, mut hidden_n) = (0, 0, 0, 0, 0);
        let mut items = Vec::new();
        for &(id, group, name, desc, pauses) in &FEATURES {
            let count = |w: &str| data.weeks.get(w).and_then(|r| r.get(id)).copied().unwrap_or(0);
            let weekly: Vec<i64> = window.iter().map(|w| count(w)).collect();
            let total: i64 = data.weeks.values().map(|r| r.get(id).copied().unwrap_or(0)).sum();
            let recent4: i64 = weekly.iter().sum();
            let zero_weeks = weekly.iter().rev().take_while(|c| **c == 0).count();
            let since = data.hidden.get(id).cloned().unwrap_or_default();
            let hidden_days =
                if since.is_empty() { 0 } else { parse(&since).map_or(0, |s| (day - s).num_days().max(0)) };
            let candidate = mature && since.is_empty() && recent4 == 0 && zero_weeks >= CANDIDATE_ZERO_WEEKS;
            let tier = if !since.is_empty() {
                hidden_n += 1;
                "hidden"
            } else if recent4 >= HIGH_THRESHOLD {
                high += 1;
                "high"
            } else if recent4 > 0 {
                low += 1;
                "low"
            } else {
                unused += 1;
                "unused"
            };
            candidates += usize::from(candidate);
            items.push(json!({
                "id": id, "group": group, "name": name, "desc": desc, "pausesBg": pauses,
                "recent4": recent4, "total": total, "weekly": weekly, "zeroWeeks": zero_weeks, "tier": tier,
                "candidate": candidate, "hiddenSince": since, "hiddenDays": hidden_days,
                "readyToRemove": !since.is_empty() && hidden_days >= TRIAL_REMOVE_DAYS,
            }));
        }
        json!({
            "started": data.started, "today": day.to_string(), "daysObserved": days_observed,
            "weeksObserved": weeks_observed, "mature": mature, "weeks": window, "exempt": EXEMPT_SUMMARY,
            "hidden": data.hidden,
            "counts": {"total": FEATURES.len(), "high": high, "low": low, "unused": unused, "candidates": candidates, "hidden": hidden_n},
            "items": items, "aiFeedback": ai_feedback(ai_stats),
        })
    }

    /// 导出周报 → （文件名，Markdown）。
    pub fn export_markdown(&self, ai_stats: &Map<String, Value>, day: NaiveDate) -> (String, String) {
        let rep = self.report(ai_stats, day);
        let ai = &rep["aiFeedback"];
        let percent =
            |v: &Value, none: &str| v.as_f64().map_or_else(|| none.to_owned(), |x| format!("{:.1}%", x * 100.0));
        let accept = percent(&ai["acceptRate"], "暂无提议");
        let cache = percent(&ai["cacheHitRate"], "暂无统计");
        let s = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        let weeks: Vec<String> = rep["weeks"].as_array().map(|w| w.iter().map(s).collect()).unwrap_or_default();
        let c = &rep["counts"];
        let mut lines = vec![
            format!("# 鸿雁功能使用周报（{} 至 {}）", s(&rep["started"]), s(&rep["today"])),
            String::new(),
            format!("- 观察天数：**{} 天**（近 4 周：`{}`）", rep["daysObserved"], weeks.join(" / ")),
            format!(
                "- 功能分档（共 {} 项）：高频 **{}** · 低频 **{}** · 近 4 周零使用 **{}** · 建议试隐藏候选 **{}** · 试隐藏中 **{}**",
                c["total"], c["high"], c["low"], c["unused"], c["candidates"], c["hidden"]
            ),
            format!("- 永久豁免：{EXEMPT_SUMMARY}"),
            String::new(),
            "## H2 AI 质量与反馈指标（脱敏本地计数）".into(),
            String::new(),
            "| 指标 | 数值 |".into(),
            "| --- | --- |".into(),
            format!("| 计划采纳率 | {}/{} ({accept}) |", ai["plansAccepted"], ai["proposals"]),
            format!("| 撤销次数（邮件/资料） | {} / {} |", ai["plansUndone"], ai["notesUndone"]),
            format!("| 理解分类纠错 / 后台自纠救回 | {} / {} |", ai["corrected"], ai["repaired"]),
            format!("| API 缓存命中率 | {}/{} ({cache}) |", ai["cachedTokens"], ai["promptTokens"]),
            String::new(),
        ];
        let items = rep["items"].as_array().cloned().unwrap_or_default();
        let hidden: Vec<&Value> =
            items.iter().filter(|i| i["hiddenSince"].as_str().is_some_and(|x| !x.is_empty())).collect();
        if !hidden.is_empty() {
            lines.extend(
                [
                    "## 当前「试隐藏」验证中",
                    "",
                    "| 功能 | 所属域 | 隐藏日期 | 已试隐天数 | 建议 |",
                    "| --- | --- | --- | ---: | --- |",
                ]
                .map(String::from),
            );
            for i in hidden {
                let advice = if i["readyToRemove"] == true {
                    "试隐已满 14 天，若无不便可删代码"
                } else {
                    "继续试隐观察"
                };
                lines.push(format!(
                    "| {} (`{}`) | {} | {} | {} | {advice} |",
                    s(&i["name"]),
                    s(&i["id"]),
                    s(&i["group"]),
                    s(&i["hiddenSince"]),
                    i["hiddenDays"]
                ));
            }
            lines.push(String::new());
        }
        let candidates: Vec<&Value> = items.iter().filter(|i| i["candidate"] == true).collect();
        if !candidates.is_empty() {
            lines.extend(
                [
                    "## 建议「试隐藏」候选（连续 4 周零使用）",
                    "",
                    "| 功能 | 所属域 | 说明 | 停后台任务 |",
                    "| --- | --- | --- | --- |",
                ]
                .map(String::from),
            );
            for i in candidates {
                let pauses = if i["pausesBg"] == true { "是" } else { "否" };
                lines.push(format!(
                    "| {} (`{}`) | {} | {} | {pauses} |",
                    s(&i["name"]),
                    s(&i["id"]),
                    s(&i["group"]),
                    s(&i["desc"])
                ));
            }
            lines.push(String::new());
        }
        lines.extend([
            "## 全量两级功能使用明细".to_owned(),
            String::new(),
            format!("| 功能域 | 子功能 | 状态 | 近4周合计 | {} | 累计 |", weeks.join(" | ")),
            "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |".to_owned(),
        ]);
        for i in &items {
            let tier = match i["tier"].as_str() {
                Some("hidden") => "试隐藏中",
                Some("high") => "高频",
                Some("low") => "低频",
                _ => "零使用",
            };
            let w: Vec<String> =
                i["weekly"].as_array().map(|w| w.iter().map(Value::to_string).collect()).unwrap_or_default();
            lines.push(format!(
                "| {} | {} (`{}`) | {tier} | {} | {} | {} |",
                s(&i["group"]),
                s(&i["name"]),
                s(&i["id"]),
                i["recent4"],
                w.join(" | "),
                i["total"]
            ));
        }
        (format!("hongyan-usage-{}.md", s(&rep["today"])), lines.join("\n") + "\n")
    }
}

const USAGE_METHODS: [&str; 3] = ["usageReport", "usageTrack", "setFeatureHidden"];

impl crate::App {
    /// AI 反馈计数（工作记忆库里的 aiFeedback；没登录时为空）。
    fn feedback_stats(&self) -> Map<String, Value> {
        let stored: Option<Value> = self.memory().ok().and_then(|m| m.get("aiFeedback"));
        hy_ai::guard::feedback_stats(stored.as_ref())
    }

    /// 加 AI 反馈计数；没登录或写不进去时不记，从不挡住调用。
    pub(crate) fn bump_feedback(&self, deltas: &[(&str, i64)]) {
        if let Ok(memory) = self.memory() {
            let next = hy_ai::guard::bump_feedback(memory.get("aiFeedback"), deltas, hy_core::id::unix_now() as i64);
            let _ = memory.set("aiFeedback", &next);
        }
    }

    /// 宿主的系统方法也计数（名字前加 native_）。
    pub fn track_native(&self, method: &str, params: &Map<String, Value>) {
        self.usage.record_method(&format!("native_{method}"), params);
    }

    /// 导出功能使用周报 → （文件名，Markdown）；宿主问存到哪里。
    pub fn usage_export(&self) -> (String, String) {
        self.usage.export_markdown(&self.feedback_stats(), today())
    }

    pub(crate) fn usage_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !USAGE_METHODS.contains(&method) {
            return Ok(None);
        }
        let feature = params.get("feature_id").and_then(Value::as_str).unwrap_or_default();
        match method {
            "usageTrack" => return Ok(Some(json!(self.usage.record(feature, today())))),
            "setFeatureHidden" => {
                let hidden = params.get("hidden").is_some_and(truthy);
                self.usage.set_hidden(feature, hidden, today())?;
            }
            _ => {}
        }
        Ok(Some(self.usage.report(&self.feedback_stats(), today())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn weeks_are_iso() {
        assert_eq!(iso_week(day("2026-01-01")), "2026-W01");
        assert_eq!(iso_week(day("2027-01-01")), "2026-W53");
        assert_eq!(recent_weeks(day("2026-12-20"), 4), ["2026-W48", "2026-W49", "2026-W50", "2026-W51"]);
    }

    #[test]
    fn only_active_calls_count() {
        let p = |v: Value| v.as_object().cloned().unwrap_or_default();
        assert_eq!(resolve_feature("setPrefs", &p(json!({"values": {"theme": "dark"}}))), Some("tools.appearance"));
        assert_eq!(resolve_feature("searchLocal", &p(json!({"filters": {"from": ""}}))), None);
        assert_eq!(resolve_feature("send", &p(json!({"scheduleAt": 5}))), Some("mail.scheduled"));
        assert_eq!(resolve_feature("send", &p(json!({}))), None);
        assert_eq!(resolve_feature("folders", &p(json!({}))), None);
    }
}

#[cfg(test)]
mod parity {
    use super::*;

    /// 同样的 usage.json 和计数，周报与原系统逐字相同。
    #[test]
    fn export_matches_the_original() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/usage_sample.json");
        let stats =
            json!({"proposals": 4, "plansAccepted": 3, "promptTokens": 1000, "cachedTokens": 333, "notesUndone": 1});
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap_or_default();
        let (name, text) = UsageTracker::new(path).export_markdown(stats.as_object().unwrap_or(&Map::new()), day);
        assert_eq!(name, "hongyan-usage-2026-12-20.md");
        assert_eq!(text, include_str!("../tests/fixtures/usage_sample.md"));
    }
}
