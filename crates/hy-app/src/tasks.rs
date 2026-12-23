//! 任务中心的分派（原 backend 的 task_* / tasks_*）。任务库第一次用到时才打开（不会自己建任务目录以外的东西）。
//! 邮件与任务的交叉（新邮件提示、关联邮件）在这一层组合：hy-tasks 与 hy-mail 同层互不依赖。

use crate::{App, Args, guard, invalid, to_value};
use hy_core::conversation::conversation_key;
use hy_core::error::AppResult;
use hy_mail::cache::date_ts;
use hy_tasks::center::{Ctx, TaskCenter};
use hy_tasks::plan;
use hy_tasks::rules::DONE;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

const TASK_METHODS: [&str; 25] = [
    "tasksStatus",
    "tasksSetFolder",
    "tasksOverview",
    "taskGet",
    "taskCreate",
    "taskUpdate",
    "taskProgress",
    "taskComplete",
    "taskCancel",
    "taskReopen",
    "taskReview",
    "tasksPending",
    "tasksVerify",
    "tasksImportPreview",
    "tasksImport",
    "tasksExport",
    "tasksResolve",
    "tasksStopLive",
    "tasksRestore",
    "tasksCompare",
    "taskLink",
    "taskUnlink",
    "taskUndo",
    "taskStory",
    "tasksMailIndex",
];

fn rev(params: &Map<String, Value>) -> Option<i64> {
    params.get("rev").and_then(Value::as_i64)
}

impl App {
    pub(crate) fn tasks(&self) -> AppResult<Arc<TaskCenter>> {
        let mut slot = guard(&self.tasks);
        if let Some(center) = slot.as_ref() {
            return Ok(center.clone());
        }
        let center = Arc::new(TaskCenter::open(&self.data_dir.join("tasks"), &*self.protector, None)?);
        *slot = Some(center.clone());
        Ok(center)
    }

    /// {任务: [邮件]}：任务关联邮件所在会话里更新、还没关联的邮件（主题去掉 Re:/Fwd: 后相同）。只是提示。
    pub(crate) fn task_new_mail(&self, center: &TaskCenter) -> HashMap<i64, Vec<Value>> {
        let Ok(account) = self.account() else { return HashMap::new() };
        struct Thread {
            keys: HashSet<String>,
            mids: HashSet<String>,
            after: f64,
        }
        let mut threads: BTreeMap<i64, Thread> = BTreeMap::new();
        for link in center.store.links(None).unwrap_or_default() {
            let key = conversation_key(link.get("subject").and_then(Value::as_str).unwrap_or_default());
            if key.is_empty() {
                continue; // 很短的主题会配上不相干的邮件。
            }
            let Some(task) = link.get("task").and_then(Value::as_i64) else { continue };
            let entry = threads.entry(task).or_insert_with(|| Thread {
                keys: HashSet::new(),
                mids: HashSet::new(),
                after: 0.0,
            });
            entry.keys.insert(key);
            entry.mids.insert(link.get("mid").and_then(Value::as_str).unwrap_or_default().to_owned());
            entry.after = entry.after.max(date_ts(link.get("date").and_then(Value::as_str).unwrap_or_default()));
        }
        if threads.is_empty() {
            return HashMap::new();
        }
        let keys: HashSet<String> = threads.values().flat_map(|t| t.keys.iter().cloned()).collect();
        let skip = account.mail.skipped_folders();
        let rows = account.cache.matching(|r| {
            r.mailbox.is_none() && !skip.contains(&r.fid) && keys.contains(&conversation_key(&r.subject))
        });
        let mut found = HashMap::new();
        for (task, entry) in threads {
            let mut new: Vec<&hy_mail::Row> = rows
                .iter()
                .filter(|r| {
                    entry.keys.contains(&conversation_key(&r.subject))
                        && !entry.mids.contains(&r.id)
                        && r.ts > entry.after
                })
                .collect();
            if new.is_empty() {
                continue;
            }
            new.sort_by(|a, b| a.ts.total_cmp(&b.ts));
            let start = new.len().saturating_sub(10);
            let items = new[start..]
                .iter()
                .map(|r| {
                    let from = if r.from_name.is_empty() { &r.from } else { &r.from_name };
                    json!({"id": r.id, "subject": r.subject, "from": from, "date": r.date})
                })
                .collect();
            found.insert(task, items);
        }
        found
    }

    /// 前置任务完成后可以继续的受阻任务（页面提示）。
    pub(crate) fn unblocked(center: &TaskCenter, mut result: Value, ids: &[i64]) -> Value {
        let tasks = center.store.tasks();
        let finished: Vec<i64> =
            ids.iter().copied().filter(|i| tasks.get(i).is_some_and(|t| t.status == DONE)).collect();
        let list: Vec<Value> = if finished.is_empty() {
            Vec::new()
        } else {
            plan::unblocked(&tasks, &finished)
                .into_iter()
                .map(|(id, content)| json!({"id": id, "content": content, "rev": center.store.rev(id)}))
                .collect()
        };
        result["unblocked"] = json!(list);
        result
    }

    /// 关联到任务：这封邮件现在的 id、主题和日期。
    fn task_link(&self, center: &TaskCenter, id: i64, mid: &str) -> AppResult<Value> {
        let summary = self.account().ok().and_then(|a| a.mail.summary(mid));
        let doc = self.account().ok().and_then(|a| a.mail.cached_document(mid));
        let header =
            |k: &str| doc.as_ref().and_then(|d| d.doc.headers.get(k).map(|v| v.join(", "))).unwrap_or_default();
        let source = if mid.starts_with("arc:") {
            "archive"
        } else if mid.starts_with("eml:") {
            "eml"
        } else {
            "server"
        };
        let pick = |a: Option<String>, k: &str| a.filter(|s| !s.is_empty()).unwrap_or_else(|| header(k));
        let mail = json!({"mid": mid, "messageId": header("message-id").trim_matches(['<', '>', ' ']), "source": source,
            "subject": pick(summary.as_ref().map(|s| s.subject.clone()), "subject"),
            "date": pick(summary.as_ref().map(|s| s.date.clone()), "date")});
        center.link(id, mail.as_object().ok_or_else(invalid)?)
    }

    pub(crate) fn task_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !TASK_METHODS.contains(&method) {
            return Ok(None);
        }
        let a = Args(params);
        let center = self.tasks()?;
        let ctx = Ctx::default();
        let id = || a.int_or("id", 0);
        let text = |k: &str| a.str_or(k, "");
        let empty = Map::new();
        let fields = |k: &str| params.get(k).and_then(Value::as_object).unwrap_or(&empty);
        let value = match method {
            "tasksStatus" => center.status(),
            "tasksSetFolder" => center.set_folder(&text("folder")?)?,
            "tasksOverview" => {
                let mut result = center.overview(&a.str_or("view", "open")?, &text("query")?)?;
                let fresh = self.task_new_mail(&center);
                for row in result["rows"].as_array_mut().into_iter().flatten() {
                    let n = row["id"].as_i64().and_then(|i| fresh.get(&i)).map_or(0, Vec::len);
                    row["newMail"] = json!(n);
                }
                result
            }
            "taskGet" => {
                let mut result = center.get(id()?)?;
                let task_id = result["task"]["id"].as_i64().unwrap_or_default();
                result["newMails"] = json!(self.task_new_mail(&center).remove(&task_id).unwrap_or_default());
                result["relations"] = to_value(plan::view(&center.store.tasks(), task_id))?;
                result
            }
            "taskCreate" => center.create(&ctx, fields("fields"), &text("date")?)?,
            "taskUpdate" => {
                center.update(&ctx, id()?, rev(params), fields("fields"), &text("note")?, &text("date")?)?
            }
            "taskProgress" => center.progress(
                &ctx,
                id()?,
                rev(params),
                &text("text")?,
                &text("date")?,
                a.bool_or("latest", true)?,
                fields("fields"),
            )?,
            "taskComplete" => {
                let id = id()?;
                let done = center.complete(&ctx, id, rev(params), &text("date")?, &text("note")?)?;
                Self::unblocked(&center, done, &[id])
            }
            "taskCancel" => center.cancel(&ctx, id()?, rev(params), &text("reason")?, &text("date")?)?,
            "taskReopen" => center.reopen(
                &ctx,
                id()?,
                rev(params),
                &a.str_or("status", "进行中")?,
                &text("reason")?,
                params.get("blockers").and_then(Value::as_str),
            )?,
            "taskReview" => center.review(a.int_or("seq", 0)?, a.bool_or("accept", false)?)?,
            "tasksPending" => json!(center.pending()?),
            "tasksVerify" => center.verify()?,
            "tasksImportPreview" => center.import_preview()?,
            "tasksImport" => center.import_books(&a.str_or("mode", "trial")?)?,
            "tasksExport" => center.export("重新导出任务清单（鸿雁）"),
            "tasksResolve" => center.resolve_external(&text("action")?)?,
            "tasksStopLive" => center.stop_live()?,
            "tasksRestore" => center.restore(&a.str_or("mode", "live")?)?,
            "tasksCompare" => center.compare()?,
            "taskLink" => self.task_link(&center, id()?, &text("mid")?)?,
            "taskUnlink" => center.unlink(id()?, &text("link")?)?,
            "taskUndo" => center.undo(a.int_or("seq", 0)?)?,
            "taskStory" => center.story(id()?, hy_ai::story::TITLE_VERSION)?,
            "tasksMailIndex" => {
                let mut index: BTreeMap<String, Vec<Value>> = BTreeMap::new();
                for link in center.store.links(None)? {
                    let mid = link.get("mid").and_then(Value::as_str).unwrap_or_default().to_owned();
                    index.entry(mid).or_default().push(link.get("task").cloned().unwrap_or(Value::Null));
                }
                json!(index)
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}
