//! 任务中心（原系统 `tasks/center.py`）：页面调用的操作。每次修改都按规则检查，和它的时间线事件在一个事务里写入，
//! 然后导出（Excel + JSON）并从库里读回核验；回复带上全部未完成任务。
//!
//! 模式：off（没导入）、trial（演练：导出到本机的 export-trial，任务文件夹只读）、live（正式：鸿雁是唯一写入方，导出到任务文件夹）。
//! 原系统用线程局部变量传「谁在操作、是否只预览」，这里显式传 `Ctx`。

use crate::actions::source_note;
use crate::plan;
use crate::rules::{self, CANCELED, COLUMNS, DONE, OPEN_STATUSES, OWNER_DEFAULT, Task};
use crate::store::{Commit, TaskStore};
use crate::transfer;
use chrono::{DateTime, Local, Utc};
use hy_core::{AppError, AppResult, ErrorCode};
use hy_vault::Protector;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub type Clock = Box<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// 编辑能改的字段（编号不能改，历史记录只能追加或带理由更正）。
pub const EDITABLE: [&str; 13] = [
    "system",
    "content",
    "priority",
    "status",
    "latest",
    "owner",
    "start",
    "due",
    "end",
    "blockers",
    "next",
    "updated",
    "acceptance",
];
pub const BACKUPS: usize = 14;
pub const UNDOABLE: [&str; 6] = ["edited", "progress", "completed", "canceled", "reopened", "external"];

/// 谁在操作、依据和来源（原系统的线程局部变量）。
#[derive(Clone, Debug, PartialEq)]
pub struct Ctx {
    /// user / ai
    pub actor: String,
    /// 自然语言操作的原句。
    pub basis: String,
    /// 修改来自的邮件（同时关联到任务）。
    pub mails: Vec<Map<String, Value>>,
    /// 撤销的事件序号。
    pub undoes: Option<i64>,
    /// 只预览（计划预览），什么都不写。
    pub dry: bool,
}

impl Default for Ctx {
    fn default() -> Self {
        Self { actor: "user".into(), basis: String::new(), mails: Vec::new(), undoes: None, dry: false }
    }
}

pub fn sha(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// 任务各字段的值（日期保持原系统的形状），用于比较和记录变更。
fn values(task: &Task) -> Map<String, Value> {
    let all = serde_json::to_value(task).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
    COLUMNS.iter().map(|(f, _)| ((*f).to_owned(), all.get(*f).cloned().unwrap_or(Value::Null))).collect()
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::TaskInvalid)
}

fn err(code: ErrorCode) -> AppError {
    AppError::new(code)
}

/// 一批修改的批号（原系统 uuid4().hex[:12]）。
fn batch_id() -> String {
    hy_core::id::random_hex(6)
}

pub struct TaskCenter {
    pub dir: PathBuf,
    pub store: TaskStore,
    clock: Clock,
}

impl std::fmt::Debug for TaskCenter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskCenter").field("dir", &self.dir).finish_non_exhaustive()
    }
}

impl TaskCenter {
    pub fn open(dir: &Path, protector: &dyn Protector, clock: Option<Clock>) -> AppResult<Self> {
        let store = TaskStore::open(&dir.join("tasks.db"), protector)?;
        let center = Self { dir: dir.to_owned(), store, clock: clock.unwrap_or_else(|| Box::new(Utc::now)) };
        center.daily_backup();
        Ok(center)
    }

    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// 电脑所在地的今天。
    pub fn today(&self) -> String {
        self.now().with_timezone(&Local).format("%Y-%m-%d").to_string()
    }

    pub fn settings(&self) -> Map<String, Value> {
        let mut out = json!({"folder": "", "mode": "off"}).as_object().cloned().unwrap_or_default();
        if let Ok(Some(Value::Object(saved))) = self.store.get("settings") {
            out.extend(saved);
        }
        out
    }

    pub fn mode(&self) -> String {
        self.settings().get("mode").and_then(Value::as_str).unwrap_or("off").to_owned()
    }

    fn writable(&self) -> AppResult<()> {
        if self.mode() == "off" { Err(err(ErrorCode::TaskNotImported)) } else { Ok(()) }
    }

    // 视图 ----------------------------------------------------------------------

    pub fn counts(&self) -> Value {
        let tasks = self.store.tasks();
        let n = |s: &str| tasks.values().filter(|t| t.status == s).count();
        let (done, canceled) = (n(DONE), n(CANCELED));
        json!({"open": tasks.len() - done - canceled, "done": done, "canceled": canceled, "total": tasks.len()})
    }

    pub fn export_view(&self) -> Value {
        let state = self.store.get("export").ok().flatten().unwrap_or_else(|| json!({}));
        let pick: Map<String, Value> = ["state", "at", "external", "message", "folder", "code"]
            .iter()
            .map(|k| ((*k).to_owned(), state.get(*k).cloned().unwrap_or(Value::Null)))
            .collect();
        Value::Object(pick)
    }

    pub fn task(&self, id: i64) -> AppResult<Task> {
        self.store.task(id).ok_or_else(|| err(ErrorCode::TaskNotFound))
    }

    /// 从库文件逐条读回，与应存的比较；然后是全部未完成任务和计数（每次修改后的规则）。
    pub fn verify(&self) -> AppResult<Value> {
        let disk = self.store.on_disk()?;
        let memory = self.store.tasks();
        let same = disk.len() == memory.len()
            && disk.iter().all(|(id, (rev, t))| memory.get(id) == Some(t) && self.store.rev(*id) == Some(*rev));
        if !same || memory.values().any(|t| !rules::is_status(&t.status)) {
            return Err(err(ErrorCode::TaskVerifyFailed));
        }
        let open: Vec<Value> = memory
            .values()
            .filter(|t| t.is_open())
            .map(|t| json!({"id": t.id, "system": t.system, "content": t.content, "status": t.status}))
            .collect();
        Ok(
            json!({"open": open, "counts": self.counts(), "at": self.now().with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string()}),
        )
    }

    // 修改 ----------------------------------------------------------------------

    fn next_order(&self) -> i64 {
        self.store.tasks().values().map(transfer::order).max().unwrap_or(-1) + 1
    }

    fn open_task(&self, id: i64, rev: Option<i64>) -> AppResult<(Task, Task)> {
        let task = self.task(id)?;
        if self.store.rev(id) != rev {
            return Err(err(ErrorCode::TaskConflict));
        }
        Ok((task.clone(), task))
    }

    /// changed：新的任务（一个；新任务自己的事件也算）。记事件、导出、核验，返回每次修改都给的回复。
    #[allow(clippy::too_many_arguments)]
    fn write(
        &self,
        ctx: &Ctx,
        kind: &str,
        changed: Vec<Task>,
        rev: Option<i64>,
        note: &str,
        on_day: &str,
        extra_events: Vec<(i64, String, Value)>,
        unlink: Vec<String>,
    ) -> AppResult<Value> {
        let batch = batch_id();
        let (mut events, mut tasks, mut expect) = (Vec::new(), Vec::<Task>::new(), BTreeMap::new());
        let current = self.store.tasks();
        for mut new in changed {
            let old = current.get(&new.id);
            let before = values(&old.cloned().unwrap_or_else(|| Task::blank(new.id)));
            let after = values(&new);
            let changes: Map<String, Value> = after
                .iter()
                .filter(|(f, v)| before.get(*f) != Some(*v))
                .map(|(f, v)| (f.clone(), json!([before[f], v])))
                .collect();
            if changes.is_empty() {
                continue;
            }
            if changes.contains_key("blockers") {
                // 上级 / 依赖 #N（P1）不能绕回自己。
                let mut all = current.clone();
                all.extend(tasks.iter().map(|t| (t.id, t.clone())));
                plan::check(&all, new.id, &new.blockers)?;
            }
            let cells: Map<String, Value> =
                transfer::marks(&new).into_iter().filter(|(f, _)| !changes.contains_key(f)).collect();
            new.extra.insert("cells".into(), Value::Object(cells));
            let mut event = json!({"kind": kind, "date": if on_day.is_empty() { self.today() } else { on_day.to_owned() }, "actor": ctx.actor, "batch": batch, "changes": changes, "note": note});
            if !ctx.basis.is_empty() {
                event["basis"] = json!(ctx.basis); // 自然语言操作的原句。
            }
            if !ctx.mails.is_empty() {
                event["mails"] = json!(ctx.mails);
            }
            if let Some(seq) = ctx.undoes {
                event["undoes"] = json!(seq);
            }
            events.push((new.id, "confirmed".to_owned(), event));
            if old.is_some() {
                expect.insert(new.id, rev.unwrap_or(-1));
            }
            tasks.push(new);
        }
        if ctx.dry {
            // 计划预览：会改什么，什么都不写。
            let changes = events.first().map_or(json!({}), |e| e.2["changes"].clone());
            return Ok(json!({"id": tasks.first().map(|t| t.id), "kind": kind, "changes": changes}));
        }
        let extra_ids: Vec<i64> = extra_events.iter().map(|e| e.0).collect();
        events.extend(extra_events.into_iter().map(|(id, review, mut e)| {
            e["batch"] = json!(batch);
            (id, review, e)
        }));
        if tasks.is_empty() && extra_ids.is_empty() {
            return self.reply(None, "", &[]);
        }
        let mut links = Vec::new();
        for task in &tasks {
            // 从邮件来的修改，同时把那封邮件关联到任务。
            let known: Vec<String> = self
                .store
                .links(Some(task.id))?
                .iter()
                .filter_map(|l| l.get("mid").and_then(Value::as_str).map(str::to_owned))
                .collect();
            for m in ctx
                .mails
                .iter()
                .filter(|m| !known.iter().any(|k| Some(k.as_str()) == m.get("mid").and_then(Value::as_str)))
            {
                let mut link = m.clone();
                link.insert("task".into(), json!(task.id));
                link.insert("at".into(), json!(hy_core::id::unix_now()));
                links.push(Value::Object(link));
            }
        }
        let ids: Vec<i64> = if tasks.is_empty() { extra_ids } else { tasks.iter().map(|t| t.id).collect() };
        self.store.commit(Commit { tasks, events, expect, links, unlink, ..Commit::default() })?;
        self.reply(Some(&batch), kind, &ids)
    }

    fn reply(&self, batch: Option<&str>, kind: &str, ids: &[i64]) -> AppResult<Value> {
        let export = if batch.is_some() { self.export(&commit_message(kind, ids)) } else { self.export_view() };
        Ok(json!({"verify": self.verify()?, "export": export, "ids": ids}))
    }

    fn apply(task: &mut Task, clean: Vec<(String, String)>) {
        for (f, v) in clean {
            task.set(&f, v);
        }
    }

    fn day_or_today(&self, date: &str) -> AppResult<String> {
        let d = rules::day(date, false)?;
        Ok(if d.is_empty() { self.today() } else { d })
    }

    pub fn create(&self, ctx: &Ctx, fields: &Map<String, Value>, date: &str) -> AppResult<Value> {
        self.writable()?;
        let mut fields = fields.clone();
        fields.entry("owner").or_insert_with(|| json!(OWNER_DEFAULT));
        fields.entry("status").or_insert_with(|| json!("未开始"));
        let clean = rules::check_fields(&fields, &EDITABLE)?;
        let on_day = self.day_or_today(date)?;
        let id = self.store.tasks().keys().max().copied().unwrap_or(0) + 1;
        let mut task = Task::blank(id);
        Self::apply(&mut task, clean);
        task.extra.insert("order".into(), json!(self.next_order()));
        task.extra.insert("cells".into(), json!({}));
        if task.content.trim().is_empty() {
            return Err(invalid());
        }
        if !fields.contains_key("updated") {
            task.set("updated", on_day.clone());
        }
        rules::check_blocked(&task)?;
        self.write(ctx, "created", vec![task], None, "", &on_day, Vec::new(), Vec::new())
    }

    /// 改字段（状态只在未完成的之间改）。历史记录只追加：改写它是更正，要写理由（连同旧文字留下）。
    pub fn update(
        &self,
        ctx: &Ctx,
        id: i64,
        rev: Option<i64>,
        fields: &Map<String, Value>,
        note: &str,
        date: &str,
    ) -> AppResult<Value> {
        self.writable()?;
        let (old, mut task) = self.open_task(id, rev)?;
        // 只看用户改了的：没动的值（如保持为文字的日期）不重新检查。
        let mut fields: Map<String, Value> = fields
            .iter()
            .filter(|(k, v)| {
                !(COLUMNS.iter().any(|(f, _)| f == k) && old.get(k).is_some_and(|o| v.as_str() == Some(o)))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let note = rules::text(note, false)?.trim().to_owned();
        if let Some(history) = fields.remove("history") {
            if note.is_empty() {
                return Err(err(ErrorCode::TaskReasonRequired));
            }
            task.history = rules::text(history.as_str().ok_or_else(invalid)?, false)?;
        }
        if !old.is_open() && fields.get("status").is_some_and(|s| s.as_str() != Some(old.status.as_str())) {
            return Err(err(ErrorCode::TaskStatusInvalid)); // 已归档的任务只能「重新打开」。
        }
        let clean = rules::check_fields(&fields, &EDITABLE)?;
        Self::apply(&mut task, clean);
        let on_day = self.day_or_today(date)?;
        if !fields.contains_key("updated") && values(&task) != values(&old) {
            task.set("updated", on_day.clone());
        }
        if task.status == "受阻" && old.status != "受阻" {
            rules::check_blocked(&task)?;
        }
        self.write(ctx, "edited", vec![task], rev, &note, &on_day, Vec::new(), Vec::new())
    }

    /// 记录进展：历史记录后加一行带日期的；可同时作为最新进展，并改状态 / 下一步 / 阻塞与依赖。
    #[allow(clippy::too_many_arguments)]
    pub fn progress(
        &self,
        ctx: &Ctx,
        id: i64,
        rev: Option<i64>,
        text: &str,
        date: &str,
        latest: bool,
        fields: &Map<String, Value>,
    ) -> AppResult<Value> {
        self.writable()?;
        let (old, mut task) = self.open_task(id, rev)?;
        let line = rules::text(text, true)?.trim().to_owned();
        let on_day = self.day_or_today(date)?;
        if old.is_open() {
            Self::apply(&mut task, rules::check_fields(fields, &["status", "next", "blockers"])?);
        } else if !fields.is_empty() {
            return Err(err(ErrorCode::TaskStatusInvalid));
        }
        task.history = rules::append_history(&old.history, &on_day, &format!("{line}{}", source_note(&ctx.mails)));
        if latest {
            task.latest = format!("{on_day}：{line}");
        }
        task.set("updated", on_day.clone());
        if task.status == "受阻" && old.status != "受阻" {
            rules::check_blocked(&task)?;
        }
        self.write(ctx, "progress", vec![task], rev, "", &on_day, Vec::new(), Vec::new())
    }

    /// 标记完成：结束日期是给的日期，否则今天（2026-10-15 确认）。
    pub fn complete(&self, ctx: &Ctx, id: i64, rev: Option<i64>, date: &str, note: &str) -> AppResult<Value> {
        self.writable()?;
        let (old, mut task) = self.open_task(id, rev)?;
        if !old.is_open() {
            return Err(err(ErrorCode::TaskStatusInvalid));
        }
        let end = self.day_or_today(date)?;
        let note = rules::text(note, false)?.trim().to_owned();
        let line = format!(
            "已完成{}{}",
            if note.is_empty() { "。".to_owned() } else { format!("：{note}") },
            source_note(&ctx.mails)
        );
        task.status = DONE.into();
        task.set("end", end.clone());
        task.set("updated", end.clone());
        task.extra.insert("order".into(), json!(self.next_order()));
        task.history = rules::append_history(&old.history, &end, &line);
        self.write(ctx, "completed", vec![task], rev, &note, &end, Vec::new(), Vec::new())
    }

    /// 取消任务：要写理由；只有给了日期才设结束日期（原有的结束日期保留）。
    pub fn cancel(&self, ctx: &Ctx, id: i64, rev: Option<i64>, reason: &str, date: &str) -> AppResult<Value> {
        self.writable()?;
        let (old, mut task) = self.open_task(id, rev)?;
        if !old.is_open() {
            return Err(err(ErrorCode::TaskStatusInvalid));
        }
        let reason = rules::text(reason, false)?.trim().to_owned();
        if reason.is_empty() {
            return Err(err(ErrorCode::TaskReasonRequired));
        }
        let on_day = self.day_or_today(date)?;
        task.status = CANCELED.into();
        task.set("updated", on_day.clone());
        task.extra.insert("order".into(), json!(self.next_order()));
        task.history =
            rules::append_history(&old.history, &on_day, &format!("已取消：{reason}{}", source_note(&ctx.mails)));
        if !date.trim().is_empty() {
            task.set("end", on_day.clone());
        }
        self.write(ctx, "canceled", vec![task], rev, &reason, &on_day, Vec::new(), Vec::new())
    }

    pub fn reopen(&self, ctx: &Ctx, id: i64, rev: Option<i64>, status: &str, reason: &str) -> AppResult<Value> {
        self.writable()?;
        let (old, mut task) = self.open_task(id, rev)?;
        if old.is_open() || !OPEN_STATUSES.contains(&status) {
            return Err(err(ErrorCode::TaskStatusInvalid));
        }
        let reason = rules::text(reason, false)?.trim().to_owned();
        let on_day = self.today();
        task.status = status.into();
        task.set("end", String::new());
        task.set("updated", on_day.clone());
        task.extra.insert("order".into(), json!(self.next_order()));
        task.history = rules::append_history(
            &old.history,
            &on_day,
            &format!("重新打开{}", if reason.is_empty() { "。".to_owned() } else { format!("：{reason}") }),
        );
        rules::check_blocked(&task)?;
        self.write(ctx, "reopened", vec![task], rev, &reason, &on_day, Vec::new(), Vec::new())
    }

    /// 手动关联邮件：邮件的编号、Message-ID、主题和日期（当时的样子）。
    pub fn link(&self, id: i64, mail: &Map<String, Value>) -> AppResult<Value> {
        self.writable()?;
        let task = self.task(id)?;
        let field = |k: &str| match mail.get(k) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.chars().take(500).collect(),
            Some(other) => other.to_string().chars().take(500).collect(),
        };
        let kept: Map<String, Value> = ["mid", "messageId", "subject", "date", "source"]
            .iter()
            .map(|k| ((*k).to_owned(), json!(field(k))))
            .collect();
        let mid = field("mid");
        if mid.is_empty() {
            return Err(invalid());
        }
        if self.store.links(Some(task.id))?.iter().any(|l| l.get("mid").and_then(Value::as_str) == Some(mid.as_str())) {
            return self.reply(None, "", &[]);
        }
        let batch = batch_id();
        let mut link = kept;
        link.insert("task".into(), json!(task.id));
        link.insert("at".into(), json!(hy_core::id::unix_now()));
        let note: String = field("subject").chars().take(200).collect();
        let event = json!({"kind": "linked", "date": self.today(), "actor": "user", "batch": batch, "changes": {}, "note": note});
        self.store.commit(Commit {
            links: vec![Value::Object(link)],
            events: vec![(task.id, "confirmed".into(), event)],
            ..Commit::default()
        })?;
        self.reply(Some(&batch), "linked", &[task.id])
    }

    pub fn unlink(&self, id: i64, link_id: &str) -> AppResult<Value> {
        self.writable()?;
        let task = self.task(id)?;
        let links = self.store.links(Some(task.id))?;
        let found = links
            .iter()
            .find(|l| l.get("id").and_then(Value::as_str) == Some(link_id))
            .ok_or_else(|| err(ErrorCode::TaskNotFound))?;
        let batch = batch_id();
        let note: String = found.get("subject").and_then(Value::as_str).unwrap_or_default().chars().take(200).collect();
        let event = json!({"kind": "unlinked", "date": self.today(), "actor": "user", "batch": batch, "changes": {}, "note": note});
        self.store.commit(Commit {
            unlink: vec![link_id.to_owned()],
            events: vec![(task.id, "confirmed".into(), event)],
            ..Commit::default()
        })?;
        self.reply(Some(&batch), "unlinked", &[task.id])
    }

    // 导入 ----------------------------------------------------------------------

    pub fn status(&self) -> Value {
        let mut out = self.settings();
        let summary =
            self.store.get("import").ok().flatten().and_then(|i| i.get("summary").cloned()).unwrap_or(Value::Null);
        out.insert("counts".into(), self.counts());
        out.insert("pending".into(), json!(self.store.pending_count().unwrap_or(0)));
        out.insert("today".into(), json!(self.today()));
        out.insert("export".into(), self.export_view());
        out.insert("lastImport".into(), summary);
        out.insert("trialFolder".into(), json!(self.dir.join("export-trial").to_string_lossy()));
        Value::Object(out)
    }

    fn set_settings(&self, key: &str, value: Value) -> AppResult<()> {
        let mut settings = self.settings();
        settings.insert(key.into(), value);
        self.store.set("settings", Value::Object(settings))
    }

    pub fn set_folder(&self, folder: &str) -> AppResult<Value> {
        let folder = folder.trim();
        let current = self.settings().get("folder").and_then(Value::as_str).unwrap_or_default().to_owned();
        if self.mode() == "live" && folder != current {
            return Err(err(ErrorCode::TaskFolderLive));
        }
        if !folder.is_empty() && (folder.chars().count() > 500 || !Path::new(folder).is_dir()) {
            return Err(err(ErrorCode::TaskFolderInvalid));
        }
        self.set_settings("folder", json!(folder))?;
        Ok(self.status())
    }

    /// 任务文件夹和其中的两个工作簿。
    pub fn books(&self) -> AppResult<(PathBuf, transfer::Books)> {
        let folder = PathBuf::from(self.settings().get("folder").and_then(Value::as_str).unwrap_or_default());
        if folder.as_os_str().is_empty() || !folder.is_dir() {
            return Err(err(ErrorCode::TaskFolderInvalid));
        }
        let mut books = transfer::Books::new();
        for name in [transfer::OPEN_FILE, transfer::DONE_FILE] {
            let data = std::fs::read(folder.join(name)).map_err(|_| err(ErrorCode::TaskFolderInvalid))?;
            books.insert(name.into(), data);
        }
        Ok((folder, books))
    }

    /// 文件夹里工作簿的报告和往返核对；什么都不存。
    pub fn import_preview(&self) -> AppResult<Value> {
        let (_, books) = self.books()?;
        let parsed = transfer::parse_books(&books)?;
        let (_, diffs) = transfer::roundtrip(&parsed.tasks, &parsed.template, Some(transfer::NOTE))?;
        let files: Map<String, Value> = books.iter().map(|(n, d)| (n.clone(), json!(d.len()))).collect();
        Ok(
            json!({"report": parsed.report, "differences": diffs.iter().take(50).collect::<Vec<_>>(), "differenceCount": diffs.len(),
            "ok": parsed.report.blocking.is_empty() && diffs.is_empty(), "mode": self.mode(), "files": files}),
        )
    }

    /// 演练或正式导入文件夹里的工作簿；替换库里原有的（先留一份副本）。切到正式会立即导出到文件夹。
    pub fn import_books(&self, mode: &str) -> AppResult<Value> {
        if !matches!(mode, "trial" | "live") {
            return Err(invalid());
        }
        let (folder, books) = self.books()?;
        let parsed = transfer::parse_books(&books)?;
        let report = &parsed.report;
        if !report.duplicates.is_empty() {
            return Err(err(ErrorCode::TaskImportDuplicate));
        }
        if !report.blocking.is_empty() {
            return Err(err(ErrorCode::TaskImportInvalid));
        }
        let (_, diffs) = transfer::roundtrip(&parsed.tasks, &parsed.template, Some(transfer::NOTE))?;
        if !diffs.is_empty() {
            return Err(err(ErrorCode::TaskRoundtripFailed));
        }
        if !self.store.tasks().is_empty() {
            self.backup("import")?;
        }
        let today = self.today();
        let mut hashes: Map<String, Value> = books.iter().map(|(n, d)| (n.clone(), json!(sha(d)))).collect();
        if let Ok(existing) = std::fs::read(folder.join(transfer::JSON_FILE)) {
            hashes.insert(transfer::JSON_FILE.into(), json!(sha(&existing)));
        }
        let events = parsed
            .tasks
            .iter()
            .map(|t| {
                let file = if t.is_open() { transfer::OPEN_FILE } else { transfer::DONE_FILE };
                (
                    t.id,
                    "confirmed".to_owned(),
                    json!({"kind": "imported", "date": today, "actor": "import", "changes": {}, "note": file}),
                )
            })
            .collect();
        let counts: Map<String, Value> = report.sheets.iter().map(|(s, v)| (s.clone(), json!(v.count))).collect();
        let summary = json!({"at": Local::now().format("%Y-%m-%d %H:%M").to_string(), "mode": mode, "counts": counts, "total": report.total});
        let mut settings = self.settings();
        settings.insert("mode".into(), json!(mode));
        let files = if mode == "live" { Value::Object(hashes.clone()) } else { json!({}) };
        let kv = vec![
            ("template".to_owned(), serde_json::to_value(&parsed.template).map_err(|_| invalid())?),
            ("settings".to_owned(), Value::Object(settings)),
            ("import".to_owned(), json!({"summary": summary, "report": report, "hashes": hashes})),
            ("export".to_owned(), json!({"files": files, "state": "ok"})),
        ];
        self.store.commit(Commit { tasks: parsed.tasks.clone(), events, replace: true, kv, ..Commit::default() })?;
        let export = self.export(if mode == "live" { "切换到鸿雁任务中心" } else { "" });
        Ok(json!({"status": self.status(), "export": export, "verify": self.verify()?, "report": report}))
    }

    /// 回滚：不再写任务文件夹（库保留；那里的 Excel 是最新的）。
    pub fn stop_live(&self) -> AppResult<Value> {
        if self.mode() == "live" {
            self.set_settings("mode", json!("trial"))?;
        }
        Ok(self.status())
    }

    /// 写工作簿和任务数据.json：正式时写到任务文件夹，否则写到演练文件夹。不覆盖在鸿雁外改过的文件，Excel 开着时也不写。
    pub fn export(&self, message: &str) -> Value {
        let settings = self.settings();
        let mut state =
            self.store.get("export").ok().flatten().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let mode = self.mode();
        if mode == "off" {
            return self.export_view();
        }
        let live = mode == "live";
        let folder = if live {
            PathBuf::from(settings.get("folder").and_then(Value::as_str).unwrap_or_default())
        } else {
            self.dir.join("export-trial")
        };
        match self.export_files(&mut state, &folder, live) {
            Ok(Outcome::Done(written)) => {
                let message = if written.is_empty() { "" } else { message };
                self.save_export(state, "ok", &folder, message, Vec::new(), written, None)
            }
            Ok(Outcome::Locked) => self.save_export(state, "locked", &folder, message, Vec::new(), Vec::new(), None),
            Ok(Outcome::External(changed)) => {
                self.save_export(state, "external", &folder, message, changed, Vec::new(), None)
            }
            Err(error) => {
                self.log_export(&error);
                let outcome = match error.code {
                    ErrorCode::TaskExportLocked => "locked",
                    ErrorCode::TaskExportInUse => "in_use",
                    ErrorCode::TaskExportDenied => "denied",
                    _ => "failed",
                };
                self.save_export(state, outcome, &folder, message, Vec::new(), Vec::new(), Some(error.code))
            }
        }
    }

    fn export_files(&self, state: &mut Map<String, Value>, folder: &Path, live: bool) -> AppResult<Outcome> {
        let tasks: Vec<Task> = self.store.tasks().into_values().collect();
        let template: transfer::Template = self
            .store
            .get("template")?
            .and_then(|t| serde_json::from_value(t).ok())
            .ok_or_else(|| err(ErrorCode::TaskRoundtripFailed))?;
        let (books, diffs) = transfer::roundtrip(&tasks, &template, Some(transfer::NOTE))?;
        let data = transfer::build_json(&tasks, &self.store.events(None, None)?, &self.store.links(None)?)?;
        let (again, _, _) = transfer::parse_json(&data)?;
        if !diffs.is_empty() || !transfer::diff_tasks(&tasks, &again).is_empty() {
            return Err(err(ErrorCode::TaskRoundtripFailed));
        }
        let mut files = books;
        files.insert(transfer::JSON_FILE.into(), data);
        let failed =
            |e: std::io::Error| AppError::with_category(ErrorCode::TaskExportFailed, format!("mkdir:{:?}", e.kind()));
        std::fs::create_dir_all(folder).map_err(failed)?;
        let on_disk = |name: &str| std::fs::read(folder.join(name)).ok().map(|b| sha(&b));
        if live {
            let names: Vec<&str> = files.keys().map(String::as_str).collect();
            if transfer::locked(folder, &names) {
                return Ok(Outcome::Locked);
            }
            let known = state.get("files").and_then(Value::as_object).cloned().unwrap_or_default();
            let changed: Vec<String> = files
                .iter()
                .filter(|(name, data)| {
                    on_disk(name)
                        .is_some_and(|h| known.get(*name).and_then(Value::as_str) != Some(h.as_str()) && h != sha(data))
                })
                .map(|(name, _)| name.clone())
                .collect();
            if !changed.is_empty() {
                return Ok(Outcome::External(changed));
            }
        }
        let todo: BTreeMap<String, Vec<u8>> = files
            .iter()
            .filter(|(name, data)| on_disk(name) != Some(sha(data)))
            .map(|(n, d)| (n.clone(), d.clone()))
            .collect();
        if !todo.is_empty() {
            transfer::write_files(folder, &todo)?;
        }
        let hashes: Map<String, Value> =
            if live { files.iter().map(|(n, d)| (n.clone(), json!(sha(d)))).collect() } else { Map::new() };
        state.insert("files".into(), Value::Object(hashes));
        if live && !todo.is_empty() {
            // 文件夹现在的内容：区分外部修改与我们自己的写入的基准。
            let base: Map<String, Value> = tasks.iter().map(|t| (t.id.to_string(), Value::Object(values(t)))).collect();
            self.store.set("base", Value::Object(base))?;
        }
        Ok(Outcome::Done(todo.into_keys().collect()))
    }

    /// 每次导出失败记一行：时间、错误码和哪一步（不含任务内容）。
    fn log_export(&self, error: &AppError) {
        use std::io::Write;
        let line = format!("{} {} {}\n", Local::now().format("%Y-%m-%d %H:%M:%S"), error.code.as_str(), error.category);
        if let Ok(mut f) =
            std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("export-errors.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn save_export(
        &self,
        mut state: Map<String, Value>,
        outcome: &str,
        folder: &Path,
        message: &str,
        external: Vec<String>,
        written: Vec<String>,
        code: Option<ErrorCode>,
    ) -> Value {
        let kept_message = if !message.is_empty() {
            message.to_owned()
        } else if outcome == "ok" {
            String::new()
        } else {
            state.get("message").and_then(Value::as_str).unwrap_or_default().to_owned()
        };
        let code = code.map(|c| c.as_str().to_owned());
        state.insert("state".into(), json!(outcome));
        state.insert("folder".into(), json!(folder.to_string_lossy()));
        state.insert("external".into(), json!(external));
        state.insert("message".into(), json!(kept_message));
        state.insert("code".into(), json!(code));
        if outcome == "ok" {
            state.insert("at".into(), json!(Local::now().format("%Y-%m-%d %H:%M:%S").to_string()));
        }
        let _ = self.store.set("export", Value::Object(state));
        let mut view = self.export_view();
        view["written"] = json!(written);
        view["code"] = json!(code);
        view
    }

    // 备份 ----------------------------------------------------------------------

    pub fn backup(&self, why: &str) -> AppResult<()> {
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        self.store.backup(&self.dir.join("backup").join(format!("tasks-{why}-{stamp}.db")))
    }

    /// 每天第一次打开时留一份，保留最近 BACKUPS 份。失败不影响打开任务。
    fn daily_backup(&self) {
        if self.store.tasks().is_empty() {
            return;
        }
        let folder = self.dir.join("backup");
        let today = Local::now().format("%Y%m%d").to_string();
        let daily = |f: &Path| -> Vec<PathBuf> {
            let mut found: Vec<PathBuf> = std::fs::read_dir(f)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("tasks-daily-") && n.ends_with(".db"))
                })
                .collect();
            found.sort();
            found
        };
        if daily(&folder).iter().any(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&format!("tasks-daily-{today}-")))
        }) {
            return;
        }
        if self.backup("daily").is_err() {
            return;
        }
        let all = daily(&folder);
        for old in all.iter().take(all.len().saturating_sub(BACKUPS)) {
            let _ = std::fs::remove_file(old);
            let _ = std::fs::remove_file(old.with_extension("key"));
        }
    }
}

enum Outcome {
    Done(Vec<String>),
    Locked,
    External(Vec<String>),
}

/// 这批修改建议的 git 提交说明（用户自己提交）。
pub fn commit_message(kind: &str, ids: &[i64]) -> String {
    if ids.is_empty() {
        return String::new();
    }
    let verb = match kind {
        "created" => "新增",
        "completed" => "归档",
        "canceled" => "取消",
        "reopened" => "重新打开",
        "linked" => "关联邮件到",
        "unlinked" => "取消关联邮件",
        "external" => "采纳外部修改",
        "imported" => "导入",
        _ => "更新",
    };
    let suffix = match kind {
        "progress" => "进展",
        "completed" => "完成",
        "created" => "任务",
        _ => "",
    };
    let ids: Vec<String> = ids.iter().take(5).map(i64::to_string).collect();
    format!("{verb}{}{suffix}并核验任务清单（鸿雁）", ids.join("和"))
}
