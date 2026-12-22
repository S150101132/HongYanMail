//! 任务助手（AI）：一句话操作、邮件转为任务、新邮件自动更新、故事线步骤标题。计划先预览，用户确认才写。

use crate::App;
use crate::memory::About;
use hy_ai::planner::{self, History, Plan, Target, Tasks};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::say;
use hy_tasks::actions::{self, Action};
use hy_tasks::center::TaskCenter;
use hy_tasks::rules::{CANCELED, DONE, OPEN_STATUSES};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const TASK_AI_METHODS: [&str; 6] =
    ["tasksCommand", "tasksCommandRun", "tasksFromMail", "tasksAutoMail", "tasksNewMail", "taskStoryTitles"];
const MAX_MAILS: usize = 5;
const MAIL_KEYS: [&str; 6] = ["mid", "messageId", "subject", "from", "date", "source"];
const CHECK_AGAIN: &str =
    "该邮件明确属于当前任务会话；请再核对 fit，若有明确进展或下一步则给出 progress，否则保持 actions=[]。";

fn command_error() -> AppError {
    AppError::new(ErrorCode::InvalidTaskCommand)
}

/// 给模型的任务：未完成的，和按归档顺序排好的已归档的。
fn planner_tasks(center: &TaskCenter) -> Tasks {
    let all: Vec<Value> = center.store.tasks().values().filter_map(|t| serde_json::to_value(t).ok()).collect();
    let done = |t: &Value| [DONE, CANCELED].contains(&t["status"].as_str().unwrap_or_default());
    let mut archived: Vec<Value> = all.iter().filter(|t| done(t)).cloned().collect();
    archived.sort_by_key(|t| t["order"].as_i64().unwrap_or(0));
    Tasks { open: all.into_iter().filter(|t| !done(t)).collect(), archived }
}

fn plan_json(plan: &Plan, actions: &[Action]) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("reply".into(), json!(plan.reply));
    out.insert("questions".into(), json!(plan.questions));
    out.insert("actions".into(), json!(actions));
    out.insert("candidates".into(), json!(plan.candidates));
    out.insert("show".into(), plan.show.clone().unwrap_or(Value::Null));
    out.insert("fit".into(), json!(plan.fit));
    out
}

fn history_of(params: &Map<String, Value>) -> AppResult<History> {
    match params.get("history") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(h) => planner::check_history(h),
    }
}

impl App {
    fn imported(&self) -> AppResult<std::sync::Arc<TaskCenter>> {
        let center = self.tasks()?;
        if center.mode() == "off" {
            return Err(AppError::new(ErrorCode::TaskNotImported));
        }
        Ok(center)
    }

    /// 自然语言操作：这句话（和助手追问时之前的轮次）→ 每项都预览过的计划。这里不写。
    fn tasks_command(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let text = params.get("text").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
        if text.is_empty() || text.chars().count() > actions::MAX_TEXT {
            return Err(command_error());
        }
        let history = history_of(params)?;
        let center = self.imported()?;
        let messages = planner::build_messages(&text, &history, &planner_tasks(&center), &center.today());
        let about =
            About { projects: true, seen: Some((Vec::new(), text.clone())), attach_bodies: true, ..About::default() };
        let messages = self.with_about(messages, &about);
        let content = self.ai_call(&messages, planner::PLAN_TOKENS, true)?;
        let plan = planner::parse_plan(&content)?;
        let actions = actions::actions(&plan.listed);
        let mut out = plan_json(&plan, &actions);
        out.insert("preview".into(), json!(center.preview(&actions)?));
        out.insert("raw".into(), json!(content));
        Ok(Value::Object(out))
    }

    /// 选中的一封邮件给「转为任务」：信封、电脑所在地的时间、附件名和正文。加密邮件只在用户同意时（allow）。
    fn task_mail(&self, mid: &str, allowed: bool) -> AppResult<Map<String, Value>> {
        let (document, _) = self.ai_document(mid, allowed)?;
        let doc = &document.doc;
        let header = |k: &str| doc.headers.get(k).map(|v| v.join(", ")).unwrap_or_default();
        let summary = self.account().ok().and_then(|a| a.mail.summary(mid));
        let when = chrono::DateTime::parse_from_rfc2822(header("date").trim())
            .map(|d| d.with_timezone(&chrono::Local))
            .ok()
            .or_else(|| {
                let ts = summary.as_ref().map_or(0.0, |s| s.ts);
                (ts > 0.0)
                    .then(|| chrono::DateTime::from_timestamp(ts as i64, 0))
                    .flatten()
                    .map(|d| d.with_timezone(&chrono::Local))
            })
            .unwrap_or_else(chrono::Local::now); // 没有能用的日期：现在。
        let sender = hy_core::address::parse_list(&header("from")).into_iter().next();
        let from = sender.map(|m| if m.name.is_empty() { m.address } else { m.name }).unwrap_or_default();
        let subject = Some(header("subject"))
            .filter(|s| !s.is_empty())
            .or_else(|| summary.map(|s| s.subject))
            .unwrap_or_default();
        let source = if mid.starts_with("arc:") {
            "archive"
        } else if mid.starts_with("eml:") {
            "eml"
        } else {
            "server"
        };
        let names: Vec<&str> = doc.attachments.iter().take(20).map(|a| a.name.as_str()).collect();
        let mut out = Map::new();
        for (k, v) in [
            ("mid", json!(mid)),
            ("messageId", json!(header("message-id").trim_matches(['<', '>', ' ']))),
            ("subject", json!(subject)),
            ("from", json!(from)),
            ("fromText", json!(hy_ai::material::who(&header("from"), 1))),
            ("toText", json!(hy_ai::material::who(&header("to"), 10))),
            ("date", json!(when.format("%Y-%m-%d %H:%M").to_string())),
            ("day", json!(when.format("%Y-%m-%d").to_string())),
            ("time", json!(when.format("%H:%M").to_string())),
            ("source", json!(source)),
            ("attachments", json!(names)),
            ("text", json!(hy_ai::material::mail_text(doc).0)),
        ] {
            out.insert(k.into(), v);
        }
        Ok(out)
    }

    /// 转为任务（AI）：一到五封选中的邮件 → 计划，像一句话那样预览。
    /// target：auto（AI 判断）、new，或要更新的任务编号；check（只在自动更新）：先问邮件是否属于那条任务。
    pub(crate) fn tasks_from_mail(&self, params: &Map<String, Value>, check: bool) -> AppResult<Value> {
        let mids = params.get("mids").and_then(Value::as_array).filter(|m| (1..=MAX_MAILS).contains(&m.len()));
        let mids: Vec<String> = mids
            .and_then(|m| {
                m.iter().map(|x| x.as_str().filter(|s| !s.is_empty()).map(str::to_owned)).collect::<Option<_>>()
            })
            .ok_or_else(|| AppError::new(ErrorCode::TaskMailLimit))?;
        let target = match params.get("target") {
            None | Some(Value::Null) => Target::Auto,
            Some(Value::String(s)) if s == "auto" => Target::Auto,
            Some(Value::String(s)) if s == "new" => Target::New,
            Some(v) => Target::Task(
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                    .ok_or_else(|| AppError::new(ErrorCode::TaskInvalid))?,
            ),
        };
        let text = params.get("text").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
        let allow: HashSet<String> = match params.get("allow") {
            None | Some(Value::Null) => HashSet::new(),
            Some(Value::Array(a)) => {
                a.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect()
            }
            Some(_) => return Err(command_error()),
        };
        if text.chars().count() > actions::MAX_TEXT {
            return Err(command_error());
        }
        let history = history_of(params)?;
        let center = self.imported()?;
        if let Target::Task(id) = target {
            center.get(id)?; // 没有这条任务：发邮件前就说。
        }
        self.ai_client()?; // 没设置：读邮件前就说。
        let mut unique: Vec<String> = Vec::new();
        for m in mids {
            if !unique.contains(&m) {
                unique.push(m);
            }
        }
        let mails: Vec<Map<String, Value>> =
            unique.iter().map(|m| self.task_mail(m, allow.contains(m))).collect::<AppResult<_>>()?;
        let check = check && matches!(target, Target::Task(_));
        let messages = planner::build_mail_messages(
            &mails,
            target,
            &text,
            &history,
            &planner_tasks(&center),
            &center.today(),
            check,
        );
        let account = self.account()?;
        let docs: Vec<std::sync::Arc<hy_mail::read::Document>> =
            unique.iter().filter_map(|m| account.mail.cached_document(m)).collect();
        let doc_refs: Vec<&hy_mime::MessageDocument> = docs.iter().map(|d| &d.doc).collect();
        let seen = self.seen(&doc_refs, &[], &text);
        let about = About { projects: true, seen: Some(seen), attach_bodies: true, ..About::default() };
        let messages = self.with_about(messages, &about);
        let (mut plan, mut content) = (Plan::default(), String::new());
        for attempt in 0..2 {
            // 空计划（没事做、没话说、没问题问）常常只是一次：再问一次。
            content = self.ai_call(&messages, planner::PLAN_TOKENS, true)?;
            plan = planner::parse_plan(&content)?;
            if !actions::actions(&plan.listed).is_empty()
                || !plan.reply.is_empty()
                || !plan.questions.is_empty()
                || (check && plan.fit == "no")
            {
                break;
            }
            self.plan_log(target, attempt, &planner::plan_shape(&content));
        }
        let (mut list, adjusted) = actions::sanitize_mail_actions(&actions::actions(&plan.listed), &mails);
        let refs: Vec<Map<String, Value>> = mails
            .iter()
            .map(|m| MAIL_KEYS.iter().map(|k| ((*k).to_owned(), m.get(*k).cloned().unwrap_or(Value::Null))).collect())
            .collect();
        let newest = mails.iter().filter_map(|m| m["day"].as_str()).max().unwrap_or_default().to_owned();
        for action in &mut list {
            action.mails = Some(refs.clone());
            if action.op == "progress" && action.date().is_empty() {
                action.date = Some(newest.clone()); // 邮件（最新那封）的日期就是这件事的日期。
            }
        }
        let mut preview = center.preview(&list)?;
        for (item, adj) in preview.iter_mut().zip(&adjusted) {
            if !adj.is_empty() {
                item["defaults"] = json!(adj);
            }
        }
        let known = center.store.tasks();
        let candidates: Vec<Value> = plan
            .candidates
            .iter()
            .filter_map(|c| known.get(c))
            .map(|t| json!({"id": t.id, "system": t.system, "content": t.content, "status": t.status}))
            .collect();
        let mut out = plan_json(&plan, &list);
        out.insert("candidates".into(), json!(candidates));
        out.insert("preview".into(), json!(preview));
        out.insert("raw".into(), json!(content));
        out.insert(
            "target".into(),
            match target {
                Target::Auto => json!("auto"),
                Target::New => json!("new"),
                Target::Task(id) => json!(id),
            },
        );
        out.insert("mails".into(), json!(refs));
        Ok(Value::Object(out))
    }

    /// 空计划记在数据目录：目标、第几次、回答的形状，从不记文字。
    fn plan_log(&self, target: Target, attempt: usize, reason: &str) {
        use std::io::Write;
        let target = match target {
            Target::Auto => "auto".to_owned(),
            Target::New => "new".to_owned(),
            Target::Task(id) => id.to_string(),
        };
        let line =
            format!("{} {target} #{}: {reason}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), attempt + 1);
        if let Ok(mut f) =
            std::fs::OpenOptions::new().create(true).append(true).open(self.data_dir.join("task-plan-errors.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    /// 未完成任务的会话里自动更新还没看过的新邮件，一条任务一项：[{task, mids, subject}]，最多 10 项。
    fn tasks_new_mail(&self) -> AppResult<Value> {
        if self.usage.is_hidden("tasks.auto_mail") || self.usage.is_hidden("tasks.core") {
            return Ok(json!([]));
        }
        let center = self.tasks()?;
        if center.mode() == "off" {
            return Ok(json!([]));
        }
        let seen: Map<String, Value> =
            center.store.get("autoMail")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let tasks = center.store.tasks();
        let open = |id: i64| tasks.get(&id).is_some_and(|t| OPEN_STATUSES.contains(&t.status.as_str()));
        let mut found: Vec<(i64, String, String)> = Vec::new();
        let mut fresh: Vec<(i64, Vec<Value>)> = self.task_new_mail(&center).into_iter().collect();
        fresh.sort_by_key(|(id, _)| *id);
        for (task, mails) in fresh {
            if !open(task) {
                continue;
            }
            for m in mails {
                let mid = m["id"].as_str().unwrap_or_default().to_owned();
                if !mid.is_empty() && !seen.contains_key(&mid) {
                    found.push((task, mid, m["subject"].as_str().unwrap_or_default().to_owned()));
                }
            }
        }
        if let Some(memory) = self.understand_on() {
            // 理解层的任务候选：同一个队列，每封一次。
            let linked: HashSet<String> =
                center.store.links(None)?.iter().filter_map(|l| l["mid"].as_str().map(str::to_owned)).collect();
            let account = self.account()?;
            for mid in memory.card_ids() {
                let Some(card) = memory.card(&mid) else { continue };
                let Some(task) = card["task"]["id"].as_i64() else { continue };
                let queued = found.iter().any(|f| f.1 == mid);
                if let Some(row) = account.cache.summary(&mid)
                    && !seen.contains_key(&mid)
                    && !linked.contains(&mid)
                    && !queued
                    && open(task)
                    && card["done"] != true
                {
                    found.push((task, mid, row.subject));
                }
            }
        }
        let mut grouped: Vec<Value> = Vec::new();
        for (task, mid, subject) in found {
            match grouped.iter_mut().find(|g| g["task"] == task) {
                Some(g) => {
                    if let Some(list) = g["mids"].as_array_mut() {
                        list.push(json!(mid));
                    }
                }
                None => grouped.push(json!({"task": task, "mids": [mid], "subject": subject})),
            }
        }
        grouped.truncate(10);
        Ok(json!(grouped))
    }

    /// 自动更新：一条任务会话里的新邮件一起读，回复多的会话也只成一条进展。
    /// AI 先说邮件属不属于这条任务：只有有把握（yes）且每封都在任务自己的会话里时，不改状态的进展才直接写（标 AI，可撤销）；
    /// 拿不准、有问题、改状态、完成或取消留作建议；别的事（no）、加密邮件、没新内容只留提示。多于 5 封时读最新 5 封。
    fn tasks_auto_mail(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let center = self.tasks()?;
        let task = params
            .get("task")
            .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .ok_or_else(|| AppError::new(ErrorCode::TaskInvalid))?;
        let mut seen: Map<String, Value> =
            center.store.get("autoMail")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let mids: Vec<String> = match params.get("mids") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        let mut new: Vec<String> = Vec::new();
        for m in mids {
            if !m.is_empty() && !seen.contains_key(&m) && !new.contains(&m) {
                new.push(m);
            }
        }
        if new.is_empty() {
            return Ok(json!({"applied": [], "suggested": [], "skipped": "seen"}));
        }
        let (mut applied, mut suggested, mut skipped) = (Vec::<i64>::new(), Vec::<i64>::new(), String::new());
        let read: Vec<String> = new[new.len().saturating_sub(MAX_MAILS)..].to_vec();
        let thread: HashSet<String> = self
            .task_new_mail(&center)
            .remove(&task)
            .unwrap_or_default()
            .iter()
            .filter_map(|m| m["id"].as_str().map(str::to_owned))
            .collect();
        let in_thread = read.iter().all(|m| thread.contains(m));
        let ask = |text: &str| {
            let mut p = Map::new();
            p.insert("mids".into(), json!(read));
            p.insert("target".into(), json!(task));
            p.insert("text".into(), json!(text));
            self.tasks_from_mail(&p, true)
        };
        let mut plan = match ask("") {
            Ok(p) => Some(p),
            Err(e)
                if matches!(
                    e.code,
                    ErrorCode::AiEncryptedConfirm
                        | ErrorCode::CertLocked
                        | ErrorCode::AiMailUnavailable
                        | ErrorCode::TaskNotFound
                ) =>
            {
                skipped = e.code.as_str().to_owned();
                None
            }
            Err(e) => return Err(e), // AI 不可用：等下一封新邮件再试。
        };
        let empty = |p: &Value| p["actions"].as_array().is_none_or(Vec::is_empty);
        if plan.as_ref().is_some_and(|p| p["fit"] == "unsure" && empty(p) && in_thread)
            && let Ok(again) = ask(CHECK_AGAIN)
            && (!empty(&again) || again["fit"] == "yes")
        {
            plan = Some(again);
            self.bump_feedback(&[("autoMailRepaired", 1)]);
        }
        match plan {
            Some(p) if p["fit"] == "no" => skipped = "unrelated".into(),
            Some(p) => {
                let subject = p["mails"][0]["subject"].as_str().unwrap_or_default();
                let basis = say!("自动更新：新邮件「{subject}」", "Automatic update: new mail “{subject}”");
                let listed: Vec<Action> = serde_json::from_value(p["actions"].clone()).unwrap_or_default();
                let preview = p["preview"].as_array().cloned().unwrap_or_default();
                let ready: Vec<(Action, Value)> = listed
                    .into_iter()
                    .zip(preview)
                    .filter(|(a, v)| {
                        v.get("error").is_none_or(Value::is_null)
                            && v["changes"].as_object().is_some_and(|c| !c.is_empty())
                            && a.id == Some(task)
                    })
                    .collect();
                let questions = p["questions"].as_array().is_some_and(|q| !q.is_empty());
                let sure = p["fit"] == "yes" && !questions && in_thread;
                if ready.is_empty() {
                    skipped = if questions || !empty(&p) { "unsure".into() } else { "nothing".into() };
                } else if !sure {
                    skipped = "unsure".into();
                }
                let auto: Vec<Action> = ready
                    .iter()
                    .filter(|(a, _)| sure && a.op == "progress" && !a.fields().contains_key("status"))
                    .map(|(a, _)| a.clone())
                    .collect();
                if !auto.is_empty() {
                    let result = center.run_plan(&auto, &basis)?;
                    applied =
                        result["done"].as_array().into_iter().flatten().filter_map(|d| d["id"].as_i64()).collect();
                }
                let reply = p["reply"].as_str().unwrap_or_default();
                let note = if sure {
                    reply.to_owned()
                } else {
                    say!(
                        "拿不准这封邮件是否属于这条任务，请确认。{reply}",
                        "Not sure this message belongs to this task; please check. {reply}"
                    )
                };
                for (action, item) in &ready {
                    if !auto.contains(action) {
                        center.suggest(action, item, &basis, &note)?;
                        suggested.push(task);
                    }
                }
            }
            None => {}
        }
        for mid in new {
            seen.shift_remove(&mid);
            seen.insert(mid, json!(task));
        }
        let skip = seen.len().saturating_sub(3000);
        let kept: Map<String, Value> = seen.into_iter().skip(skip).collect();
        center.store.set("autoMail", Value::Object(kept))?;
        Ok(json!({"applied": applied, "suggested": suggested, "skipped": skipped}))
    }

    /// 给任务故事线里还没有 AI 标题的步骤起标题；返回故事线。
    fn task_story_titles(&self, id: i64) -> AppResult<Value> {
        let center = self.tasks()?;
        let version = hy_ai::story::TITLE_VERSION;
        let result = center.story(id, version)?;
        let missing: HashSet<String> =
            result["missing"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(str::to_owned)).collect();
        let steps: Vec<(String, String, String)> = result["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["key"].as_str().is_some_and(|k| missing.contains(k)))
            .map(|s| {
                let t = |k: &str| s[k].as_str().unwrap_or_default().to_owned();
                (t("key"), t("day"), t("text"))
            })
            .collect();
        if steps.is_empty() {
            return Ok(result);
        }
        let real = result["id"].as_i64().unwrap_or(id);
        let task = center.store.task(real).ok_or_else(|| AppError::new(ErrorCode::TaskNotFound))?;
        for batch in steps.chunks(hy_ai::story::BATCH).take(3) {
            let content = self.ai_call(
                &hy_ai::language::for_reader(
                    hy_ai::story::title_messages((&task.content, &task.system, &task.status), batch),
                    "title 和 summary ",
                ),
                hy_ai::story::TITLE_TOKENS,
                true,
            )?;
            let keys: Vec<String> = batch.iter().map(|s| s.0.clone()).collect();
            center.keep_titles(&hy_ai::story::parse_titles(&content, &keys)?)?;
        }
        center.story(id, version)
    }

    pub(crate) fn task_ai_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !TASK_AI_METHODS.contains(&method) {
            return Ok(None);
        }
        let value = match method {
            "tasksCommand" => self.tasks_command(params)?,
            "tasksCommandRun" => {
                let list = actions::check_actions(params.get("actions").unwrap_or(&Value::Null))?;
                let text = params.get("text").and_then(Value::as_str).unwrap_or_default();
                let center = self.tasks()?;
                let result = center.run_plan(&list, text)?;
                let ids: Vec<i64> =
                    result["done"].as_array().into_iter().flatten().filter_map(|d| d["id"].as_i64()).collect();
                Self::unblocked(&center, result, &ids)
            }
            "tasksFromMail" => self.tasks_from_mail(params, false)?,
            "tasksAutoMail" => self.tasks_auto_mail(params)?,
            "tasksNewMail" => self.tasks_new_mail()?,
            _ => {
                let id =
                    params.get("id").and_then(Value::as_i64).ok_or_else(|| AppError::new(ErrorCode::TaskInvalid))?;
                self.task_story_titles(id)?
            }
        };
        Ok(Some(value))
    }
}
