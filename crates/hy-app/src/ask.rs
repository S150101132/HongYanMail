//! 问鸿雁（助理）：对话、工具的数据来源和计划卡片（原 backend 的 ask_mailbox … assistant_draft_write）。
//!
//! 一段对话的编号留在 [`Conversation`] 里；模型提出的计划存在这里，页面把计划 id 送回来（执行、关联、记住、起草）才动。
//! 同一段对话里同一条任务的新计划替换旧的；计划 30 分钟后过期。

use crate::memory::About;
use crate::{Account, App, Args, guard, invalid, to_value};
use chrono::NaiveDateTime;
use hy_ai::agent::{Ask, Call, Message};
use hy_ai::tools::{AssistantTools, Backend, Conversation, Features, MAIL_PLAN_LIMIT};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::i18n::pick;
use hy_core::say;
use hy_mime::MessageDocument;
use hy_tasks::center::TaskCenter;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const METHODS: [&str; 11] = [
    "askMailbox",
    "cancelAsk",
    "assistantPlanRun",
    "assistantMailRun",
    "assistantMailUndo",
    "assistantNudge",
    "assistantNudgeDismiss",
    "assistantRememberRun",
    "assistantLinkRun",
    "assistantDraftCompose",
    "assistantDraftWrite",
];
const CHATS: usize = 10;
const PLAN_TTL: Duration = Duration::from_secs(30 * 60);
const PLANS: usize = 20;
/// 对话记住的已显示编号。
const SHOWN: usize = 60;

#[derive(Debug, Default)]
struct Chat {
    conversation: Arc<Conversation>,
    turns: Vec<(String, String)>,
    shown: Vec<String>,
}

/// 存着的计划：完整内容（含页面看不到的地址）和它属于哪段对话的哪一问。
#[derive(Clone, Debug)]
struct Kept {
    plan: Value,
    kind: String,
    ids: BTreeSet<i64>,
    chat: String,
    turn: usize,
    basis: String,
    at: Instant,
}

/// 问鸿雁在内存里的状态（不落盘，与原系统相同）。
#[derive(Debug, Default)]
pub(crate) struct AskState {
    chats: Mutex<Vec<(String, Chat)>>,
    plans: Mutex<Vec<(String, Kept)>>,
    cancel: AtomicBool,
}

fn text(v: &Value) -> String {
    v.as_str().map_or_else(|| if v.is_null() { String::new() } else { v.to_string() }, str::to_owned)
}

fn picks(value: Option<&Value>, len: usize, code: ErrorCode) -> AppResult<Option<Vec<usize>>> {
    let Some(v) = value.filter(|v| !v.is_null()) else { return Ok(None) };
    let list = v.as_array().filter(|l| !l.is_empty()).ok_or_else(|| AppError::new(code))?;
    let mut out = Vec::new();
    for i in list {
        let i = i
            .as_u64()
            .filter(|_| i.is_u64())
            .map(|i| i as usize)
            .filter(|i| *i < len)
            .ok_or_else(|| AppError::new(code))?;
        if !out.contains(&i) {
            out.push(i);
        }
    }
    Ok(Some(out))
}

/// 工具读写的东西：这个账号的邮件、存档、通讯录、任务中心和工作记忆。
pub(crate) struct Source<'a> {
    app: &'a App,
    account: Arc<Account>,
}

impl Source<'_> {
    fn center(&self) -> AppResult<Arc<TaskCenter>> {
        self.app.tasks()
    }
}

impl Backend for Source<'_> {
    fn search(&self, keywords: &str, offset: usize, limit: usize, filters: &Map<String, Value>) -> AppResult<Value> {
        let parsed = hy_core::search::SearchFilters::parse(&Value::Object(filters.clone()))?;
        let found = self.account.mail.search_server(keywords, offset as i64, &parsed)?;
        let rows: Vec<hy_mail::Row> = found.rows.into_iter().take(limit).collect();
        // 来源卡片要像列表里的邮件一样能打开。
        let fresh: Vec<&hy_mail::Row> = rows.iter().filter(|r| self.account.cache.summary(&r.id).is_none()).collect();
        let fids: BTreeSet<&str> = fresh.iter().map(|r| r.fid.as_str()).collect();
        for fid in fids {
            let batch: Vec<hy_mail::Row> = fresh.iter().filter(|r| r.fid == fid).map(|r| (*r).clone()).collect();
            let _ = self.account.cache.put_summaries(fid, &batch, false);
        }
        Ok(json!({"rows": to_value(rows)?, "total": found.total}))
    }

    fn archive(&self, keywords: &str, offset: usize, limit: usize, filters: &Map<String, Value>) -> AppResult<Value> {
        let day = |k: &str| filters.get(k).and_then(Value::as_str).map(|d| hy_core::mail_time::epoch_seconds(d) as f64);
        let search = hy_archive::Search {
            terms: keywords.split_whitespace().collect(),
            sender: filters.get("from").and_then(Value::as_str).unwrap_or_default(),
            since: day("since"),
            until: day("until").map(|u| u + 86400.0),
            subject_only: false,
            limit: offset + limit,
        };
        let (rows, total) = self.account.archive.catalog()?.search(&search);
        Ok(json!({"rows": rows.into_iter().skip(offset).take(limit).collect::<Vec<_>>(), "total": total}))
    }

    fn read(&self, mid: &str) -> AppResult<MessageDocument> {
        Ok(self.account.mail.document(mid)?.doc.clone())
    }

    fn auto_allow(&self, mid: &str) -> bool {
        self.app.ai_access(mid, hy_core::consent::EncryptionState::Decrypted, false) == hy_core::consent::Access::Ok
    }

    fn attachment_texts(&self, doc: &MessageDocument, total: usize) -> Vec<(String, String, bool)> {
        hy_mail::attachments::attachment_texts(doc, None, total)
            .into_iter()
            .map(|t| (t.name, t.text, t.truncated))
            .collect()
    }

    fn match_people(&self, name: &str) -> AppResult<Vec<Value>> {
        let people = self.account.contacts.find_people(name)?;
        Ok(people.into_iter().take(5).map(|p| json!({"name": p.name, "email": p.email})).collect())
    }

    fn folders(&self) -> Value {
        let known = self.account.mail.known_folders();
        let mut out = json!({"names": {}, "targets": []});
        for f in &known {
            let role = f.role.map(|r| r.as_str().to_owned()).unwrap_or_default();
            out["names"][f.id.as_str()] = json!(f.name);
            if let Some(t) = out["targets"].as_array_mut() {
                t.push(json!({"id": f.id, "name": f.name, "role": role}));
            }
            if ["inbox", "sent", "trash"].contains(&role.as_str()) {
                out[role.as_str()] = json!(f.id);
            }
        }
        out
    }

    fn tasks(&self, view: &str, query: &str) -> AppResult<Vec<Value>> {
        let center = self.center()?;
        let all = center.store.tasks();
        let rows = center.overview(view, query)?["rows"].as_array().cloned().unwrap_or_default();
        Ok(rows
            .iter()
            .filter_map(|r| {
                let task = all.get(&r["id"].as_i64()?)?;
                let mut fields: Map<String, Value> = hy_tasks::rules::COLUMNS
                    .iter()
                    .map(|(f, _)| {
                        (
                            (*f).to_owned(),
                            if *f == "id" { json!(task.id) } else { json!(task.get(f).unwrap_or_default()) },
                        )
                    })
                    .collect();
                fields.insert("overdue".into(), r["overdue"].clone());
                Some(Value::Object(fields))
            })
            .collect())
    }

    fn task(&self, id: i64) -> AppResult<Value> {
        let mut d = self.center()?.get(id)?;
        if let Some(links) = d["links"].as_array_mut() {
            for link in links {
                let mid = text(&link["mid"]);
                let row = if mid.is_empty() { None } else { self.account.mail.summary(&mid) };
                link["row"] = row.map_or(Value::Null, |r| to_value(r).unwrap_or(Value::Null));
            }
        }
        Ok(d)
    }

    fn mine(&self, task: &Value) -> bool {
        let owner = text(&task["owner"]).trim().to_owned();
        let name = guard(&self.account.identity).1.clone();
        let user = self.account.username.split('@').next().unwrap_or_default().to_owned();
        owner.is_empty()
            || owner.contains(hy_tasks::rules::OWNER_DEFAULT)
            || [name, user].iter().filter(|n| !n.is_empty()).any(|n| owner.to_lowercase().contains(&n.to_lowercase()))
    }

    fn pending(&self) -> AppResult<Vec<Value>> {
        let linked: BTreeSet<String> =
            self.center()?.store.links(None)?.iter().map(|l| text(&l["mid"])).filter(|m| !m.is_empty()).collect();
        let rows = self.app.understand_view("act")?["rows"].as_array().cloned().unwrap_or_default();
        Ok(rows.into_iter().filter(|r| !linked.contains(&text(&r["id"]))).collect())
    }

    fn plan(&self, actions: &Value) -> AppResult<(Vec<Value>, Vec<Value>)> {
        let checked = hy_tasks::actions::check_actions(actions)?;
        let preview = self.center()?.preview(&checked)?;
        Ok((checked.iter().map(|a| to_value(a).unwrap_or(Value::Null)).collect(), preview))
    }

    fn thread(&self, task: i64) -> AppResult<Value> {
        self.app.assist_thread(&self.account, &*self.center()?, task)
    }

    fn groups(&self, addresses: &[String]) -> AppResult<Vec<Value>> {
        Ok(self.app.assist_groups(&self.account, addresses))
    }

    fn memory(&self, project: &str, text_query: &str, history: bool) -> AppResult<(String, Vec<Value>)> {
        let Some(memory) = self.app.understand_on() else { return Ok((String::new(), Vec::new())) };
        let listed = self.app.projects();
        let name = if project.is_empty() { String::new() } else { hy_memory::facts::resolve(project, &listed) };
        if !project.is_empty() && name.is_empty() {
            return Ok((String::new(), Vec::new()));
        }
        let found = hy_memory::facts::search(&memory.facts(), &name, text_query, history, &listed);
        let facts = found
            .iter()
            .map(|f| {
                let mut v = crate::facts::fact_view(f, "");
                let rows: Vec<Value> = f
                    .sources
                    .iter()
                    .filter(|s| !s.mid.is_empty())
                    .filter_map(|s| self.account.mail.summary(&s.mid))
                    .filter_map(|r| to_value(r).ok())
                    .collect();
                v["rows"] = Value::Array(rows);
                v
            })
            .collect();
        Ok((name, facts))
    }

    fn followups(&self) -> AppResult<Vec<Value>> {
        self.app.followups()
    }

    fn about(&self) -> BTreeMap<String, (String, String)> {
        let Ok(items) = self.app.profile_items() else { return BTreeMap::new() };
        hy_memory::profile::refs(&items)
            .into_iter()
            .filter_map(|(r, id)| items.iter().find(|e| e.id == id).map(|e| (r, (id.clone(), e.text.clone()))))
            .collect()
    }

    fn note(&self, id: &str) -> AppResult<(String, String)> {
        let items = self.app.note_items();
        let numbered = vec![("N1".to_owned(), id.to_owned())];
        let (found, body) = hy_memory::notes::read(&items, "N1", &numbered)?;
        let title = found.title.clone();
        let _ = self
            .app
            .notes_change(|now| Ok((hy_memory::notes::touch(&now, &[id.to_owned()], crate::memory::now()), ())));
        Ok((title, body))
    }

    fn save_note(&self, change: &Value, refs: &BTreeMap<String, String>, by_ai: bool) -> AppResult<Value> {
        let numbered: Vec<(String, String)> = refs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let by = if by_ai { "ai" } else { "user" };
        self.app.notes_change(|items| {
            let before: BTreeMap<String, BTreeSet<String>> =
                items.iter().map(|n| (n.id.clone(), n.log.iter().map(|e| e.id.clone()).collect())).collect();
            let who = hy_memory::notes::Author { by, mid: "", inside: true, sender: "" };
            let (items, result) = hy_memory::notes::apply(&items, change, &who, &numbered, &[], crate::memory::now());
            let found = items.iter().find(|n| n.id == result.note);
            let old = before.get(&result.note).cloned().unwrap_or_default();
            let logs: Vec<String> = found
                .map(|n| n.log.iter().map(|e| e.id.clone()).filter(|i| !old.contains(i)).collect())
                .unwrap_or_default();
            let mut out = to_value(&result)?;
            out["title"] = json!(found.map(|n| n.title.clone()).unwrap_or_default());
            out["logs"] = json!(logs);
            Ok((items, out))
        })
    }

    fn now(&self) -> NaiveDateTime {
        chrono::Local::now().naive_local()
    }

    fn epoch_ms(&self, at: NaiveDateTime) -> i64 {
        at.and_local_timezone(chrono::Local).single().map_or(0, |t| t.timestamp_millis())
    }
}

impl App {
    pub(crate) fn ask_source(&self) -> AppResult<Source<'_>> {
        Ok(Source { app: self, account: self.account()? })
    }

    /// 这个问题可用的工具。
    fn ask_features(&self) -> Features {
        let understand = self.understand_on().is_some();
        let memory = self.memory().is_ok();
        Features {
            tasks: true,
            archive: self.account().is_ok_and(|a| a.archive.on()),
            pending: understand,
            plan: true,
            drafting: true,
            actions: self.ai_record().get("actions") != Some(&Value::Bool(false)),
            memory: understand,
            followups: understand,
            about: memory,
            notes: memory,
            save_note: memory,
        }
    }

    /// 用户自己的名字和地址（问鸿雁里的「我」）。
    fn me(&self, account: &Account) -> String {
        let (addresses, name) = guard(&account.identity).clone();
        let mut out: Vec<String> = Vec::new();
        for v in std::iter::once(name).chain([account.username.clone()]).chain(addresses) {
            if !v.is_empty() && !out.contains(&v) {
                out.push(v);
            }
        }
        out.join("、")
    }

    fn ask_mailbox(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let bad = || AppError::new(ErrorCode::InvalidQuestion);
        let a = Args(params);
        let question = params.get("question").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        let allow: Vec<String> = match params.get("allow") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(l)) if l.len() <= 20 => l.iter().map(text).collect(),
            _ => return Err(bad()),
        };
        let chat = a.str_or("chat", "").map_err(|_| bad())?;
        let current = a.str_or("current", "").map_err(|_| bad())?;
        let current_task = a.int_or("current_task", 0).map_err(|_| bad())?;
        let redo = a.bool_or("redo", false).map_err(|_| bad())?;
        if question.is_empty()
            || question.chars().count() > 500
            || chat.chars().count() > 40
            || current.chars().count() > 200
            || !(0..100_000).contains(&current_task)
        {
            return Err(bad());
        }
        let account = self.account()?;
        let client = self.ai_client()?;
        self.ask.cancel.store(false, Ordering::SeqCst);
        let (key, conversation, turns, shown, restarted) = {
            let mut chats = guard(&self.ask.chats);
            let found = chats.iter().find(|(k, _)| !chat.is_empty() && *k == chat);
            match found {
                Some((k, c)) => (k.clone(), c.conversation.clone(), c.turns.clone(), c.shown.clone(), false),
                None => {
                    let key = hy_core::id::random_hex(8);
                    while chats.len() >= CHATS {
                        chats.remove(0);
                    }
                    let c = Chat::default();
                    let conversation = c.conversation.clone();
                    chats.push((key.clone(), c));
                    (key, conversation, Vec::new(), Vec::new(), !chat.is_empty())
                }
            }
        };
        let turns = if redo { turns[..turns.len().saturating_sub(1)].to_vec() } else { turns };
        let source = self.ask_source()?;
        let features = self.ask_features();
        let tools = AssistantTools::new(&source, features, &conversation);
        tools.begin(&allow, &question, features);
        let row = if current.is_empty() { None } else { account.mail.summary(&current) };
        let row = row.map(to_value).transpose()?;
        let here = row.as_ref().map(|r| tools.add(r));
        let task_here = if current_task > 0 {
            match source.task(current_task) {
                Ok(d) => Some(tools.add_task(&d["task"])),
                Err(e) if e.code == ErrorCode::TaskNotFound => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let seen = row.as_ref().map(|r| {
            let joined = format!("{}, {}", text(&r["from"]), text(&r["to"]));
            let mut addresses: Vec<String> =
                hy_core::address::parse_list(&joined).into_iter().map(|m| m.address).collect();
            addresses.push(text(&r["fromEmail"]));
            self.seen(&[], &addresses, &text(&r["subject"]))
        });
        let about = About { projects: true, numbered: true, seen, stable: false, attach_bodies: true };
        let (mut refs, mut bodies) = (Vec::new(), Vec::new());
        let about_text = self.about_text(&about, &mut refs, &mut bodies);
        tools.set_note_refs(refs.into_iter().collect());
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let me = self.me(&account);
        let ask = Ask {
            question: &question,
            today: &today,
            history: &turns,
            known: &shown,
            current: here.as_deref(),
            current_task: task_here.as_deref(),
            me: &me,
            about: &about_text,
            repair: true,
        };
        let mut call = |messages: &[Value], specs: Option<&[Value]>| -> AppResult<Message> {
            let result = client.complete(messages, specs, hy_ai::agent::ANSWER_TOKENS, false, 0.3);
            let usage = result.as_ref().ok().map(|(_, u)| *u);
            self.count_ai(usage.as_ref().map_or(0, |u| u.total_tokens), usage.as_ref());
            let (reply, _) = result?;
            Ok(Message {
                content: reply.content,
                tool_calls: reply
                    .tool_calls
                    .into_iter()
                    .map(|c| Call { id: c.id, name: c.name, arguments: c.arguments, extra: c.extra })
                    .collect(),
            })
        };
        let mut progress = |step: &Value, _: usize| self.emit("askProgress", step.clone());
        let cancelled = || self.ask.cancel.load(Ordering::SeqCst);
        let answered = hy_ai::agent::ask(&ask, &mut call, &tools, &mut progress, &cancelled);
        if let Some(e) = tools.failure() {
            return Err(e);
        }
        let answer = answered?;
        let full_plans = tools.plans();
        self.bump_feedback(&[("proposals", full_plans.len() as i64), ("askRepaired", i64::from(answer.repaired))]);
        let turns: Vec<(String, String)> =
            turns.into_iter().chain([(question.clone(), answer.answer.clone())]).collect();
        let turn = turns.len();
        let cited: Vec<String> = answer
            .sources
            .iter()
            .map(|s| s.reference.clone())
            .chain(answer.tasks.iter().map(|t| t.reference.clone()))
            .collect();
        let mut shown: Vec<String> = shown.into_iter().filter(|r| !cited.contains(r)).chain(cited.clone()).collect();
        shown.drain(..shown.len().saturating_sub(SHOWN));
        if let Some((_, c)) = guard(&self.ask.chats).iter_mut().find(|(k, _)| *k == key) {
            (c.turns, c.shown) = (turns, shown);
        }
        let plans: Vec<Value> = full_plans.iter().map(|p| self.keep_plan(p, &key, &question, turn)).collect();
        let mut out = to_value(&answer)?;
        out["plans"] = Value::Array(plans);
        out["model"] = json!(client.model());
        out["chat"] = json!(key);
        out["turn"] = json!(turn);
        out["restarted"] = json!(restarted);
        Ok(out)
    }

    /// 存下一个计划 → 页面看到的样子（id 和预览，或起草卡片：名字和域名，从不给地址）。
    fn keep_plan(&self, plan: &Value, chat: &str, question: &str, turn: usize) -> Value {
        let kind = plan["kind"].as_str().unwrap_or("tasks").to_owned();
        let ids: BTreeSet<i64> = if kind == "tasks" {
            plan["actions"].as_array().into_iter().flatten().filter_map(|a| a["id"].as_i64()).collect()
        } else {
            BTreeSet::new()
        };
        let key = hy_core::id::random_hex(8);
        {
            let mut plans = guard(&self.ask.plans);
            plans.retain(|(_, old)| old.at.elapsed() <= PLAN_TTL && !(old.chat == chat && !old.ids.is_disjoint(&ids)));
            while plans.len() >= PLANS {
                plans.remove(0);
            }
            plans.push((
                key.clone(),
                Kept {
                    plan: plan.clone(),
                    kind: kind.clone(),
                    ids,
                    chat: chat.to_owned(),
                    turn,
                    basis: question.to_owned(),
                    at: Instant::now(),
                },
            ));
        }
        let mut view = json!({"id": key, "ref": plan["ref"], "kind": kind, "summary": plan["summary"]});
        match kind.as_str() {
            "draft" => view["draft"] = self.draft_view(plan),
            "link" => {
                let mails: Vec<Value> = plan["mails"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|m| json!({"mid": m["mid"], "subject": m["subject"], "fromName": m["fromName"], "date": m["date"]}))
                    .collect();
                view["link"] = json!({"task": plan["task"], "mails": mails});
            }
            "remember" => {
                let items: Vec<Value> = plan["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|i| {
                        let group = hy_memory::profile::GROUPS
                            .iter()
                            .find(|g| g.0 == i["group"].as_str().unwrap_or_default())
                            .map_or("", |g| g.1);
                        json!({"group": group, "text": i["text"], "was": i["was"]})
                    })
                    .collect();
                view["remember"] = json!({"items": items});
            }
            "mail" => {
                view["basis"] = json!(question.chars().take(200).collect::<String>());
                view["mail"] = json!({"op": plan["op"], "what": plan["what"], "count": plan["mids"].as_array().map_or(0, Vec::len),
                    "folder": plan["folderName"], "samples": plan["samples"], "skipped": plan["skipped"], "local": plan["local"]});
            }
            _ => view["preview"] = plan["preview"].clone(),
        }
        view
    }

    /// 页面送回来的计划；过期、种类不对 → AI_PLAN_EXPIRED。
    fn plan_entry(&self, id: &str, kind: &str) -> AppResult<Kept> {
        guard(&self.ask.plans)
            .iter()
            .find(|(k, e)| k == id && e.kind == kind && e.at.elapsed() <= PLAN_TTL)
            .map(|(_, e)| e.clone())
            .ok_or_else(|| AppError::new(ErrorCode::AiPlanExpired))
    }

    fn drop_plan(&self, id: &str) {
        guard(&self.ask.plans).retain(|(k, _)| k != id);
    }

    fn keep_raw(&self, kept: Kept) -> String {
        let key = hy_core::id::random_hex(8);
        let mut plans = guard(&self.ask.plans);
        while plans.len() >= PLANS {
            plans.remove(0);
        }
        plans.push((key.clone(), kept));
        key
    }

    /// 对话知道用户对这一问的计划做了什么（追问时不再提）。
    fn chat_note(&self, entry: &Kept, note: &str) {
        if let Some((_, c)) = guard(&self.ask.chats).iter_mut().find(|(k, _)| *k == entry.chat)
            && entry.turn > 0
            && entry.turn <= c.turns.len()
        {
            c.turns[entry.turn - 1].1.push_str(note);
        }
    }

    fn assistant_plan_run(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let id = Args(params).str("plan")?.to_owned();
        let entry = self.plan_entry(&id, "tasks")?;
        let all: Vec<Value> = entry.plan["actions"].as_array().cloned().unwrap_or_default();
        let chosen: Vec<Value> = match picks(params.get("picks"), all.len(), ErrorCode::TaskInvalid)? {
            Some(p) => all.iter().enumerate().filter(|(i, _)| p.contains(i)).map(|(_, a)| a.clone()).collect(),
            None => all.clone(),
        };
        self.drop_plan(&id);
        let center = self.tasks()?;
        let actions: Vec<hy_tasks::actions::Action> =
            serde_json::from_value(Value::Array(chosen.clone())).map_err(|_| invalid())?;
        let mut result = center.run_plan(&actions, &entry.basis)?;
        let done: Vec<i64> = result["done"].as_array().into_iter().flatten().filter_map(|d| d["id"].as_i64()).collect();
        if !done.is_empty() {
            self.bump_feedback(&[("plansAccepted", 1)]);
        }
        let failed = result["failed"].as_array().map_or(0, Vec::len);
        let shown = if done.is_empty() {
            "无".to_owned()
        } else {
            done.iter().map(|d| format!("#{d}")).collect::<Vec<_>>().join("、")
        };
        let left = all.len() - chosen.len();
        let tail = if left > 0 { format!("，没有勾选 {left} 项") } else { String::new() };
        let r = text(&entry.plan["ref"]);
        self.chat_note(
            &entry,
            &format!("\n（用户已确认执行计划 {r}：成功 {} 项（{shown}），失败 {failed} 项{tail}。）", done.len()),
        );
        // 提醒回信：完成、改状态、记进展之后，会话在等用户时问一句要不要告诉对方。
        let mut told: Vec<Value> = Vec::new();
        for d in result["done"].as_array().into_iter().flatten() {
            let id = d["id"].as_i64().unwrap_or(0);
            let action = all.iter().find(|a| a["id"].as_i64() == Some(id)).unwrap_or(d);
            if let Some((what, points)) = nudge_what(action)
                && !told.iter().any(|t| t[0] == id)
            {
                told.push(json!([id, what, points]));
            }
        }
        result["nudge"] = json!("");
        if !told.is_empty() {
            let plan = json!({"ref": r, "told": told});
            let key =
                self.keep_raw(Kept { plan, kind: "nudge".into(), ids: BTreeSet::new(), at: Instant::now(), ..entry });
            result["nudge"] = json!(key);
        }
        Ok(Self::unblocked(&center, result, &done))
    }

    fn assistant_mail_run(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let id = Args(params).str("plan")?.to_owned();
        let entry = self.plan_entry(&id, "mail")?;
        let mids: Vec<String> = entry.plan["mids"].as_array().into_iter().flatten().map(text).collect();
        if mids.len() > MAIL_PLAN_LIMIT {
            return Err(ErrorCode::AiPlanTooLarge.into());
        }
        self.drop_plan(&id);
        let account = self.account()?;
        let op = text(&entry.plan["op"]);
        let before: BTreeMap<String, Option<hy_mail::Row>> =
            mids.iter().map(|m| (m.clone(), account.cache.summary(m))).collect();
        let mut call = Map::new();
        call.insert("mid".into(), json!(mids));
        let method = match op.as_str() {
            "read" | "unread" => {
                call.insert("read".into(), json!(op == "read"));
                "setFlags"
            }
            "flag" | "unflag" => {
                call.insert("flagged".into(), json!(op == "flag"));
                "setFlags"
            }
            "move" => {
                call.insert("folder_id".into(), entry.plan["folder"].clone());
                "move"
            }
            _ => "delete",
        };
        let result = self.domain_call(method, &call)?;
        let done: Vec<String> = result["done"].as_array().into_iter().flatten().map(text).collect();
        let failed = result["failed"].as_array().map_or(0, Vec::len);
        if !done.is_empty() {
            self.bump_feedback(&[("plansAccepted", 1)]);
        }
        let tail = if failed > 0 { format!("，{failed} 封未完成") } else { String::new() };
        let note = format!(
            "\n（用户已执行计划 {}：{} {} 封{tail}。）",
            text(&entry.plan["ref"]),
            text(&entry.plan["what"]),
            done.len()
        );
        self.chat_note(&entry, &note);
        let mut undo = String::new();
        if !done.is_empty() {
            let flag = if op == "flag" || op == "unflag" { "flagged" } else { "read" };
            let mut was = Map::new();
            for m in &done {
                let row = before.get(m).cloned().flatten();
                let value = match (&row, op.as_str()) {
                    (Some(r), "move" | "trash") => json!(r.fid),
                    (None, "move" | "trash") => json!(""),
                    (Some(r), _) => json!(r.flag(flag)), // 没有这个标记就是 false（原系统当作不知道，撤销时跳过）。
                    (None, _) => Value::Null,
                };
                was.insert(m.clone(), value);
            }
            let plan = json!({"ref": entry.plan["ref"], "op": op, "was": was});
            undo = self.keep_raw(Kept { plan, kind: "undo".into(), ids: BTreeSet::new(), at: Instant::now(), ..entry });
        }
        Ok(
            json!({"done": done, "failed": result["failed"], "folders": result["folders"], "shared": result["shared"], "undo": undo}),
        )
    }

    fn assistant_mail_undo(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let id = Args(params).str("undo")?.to_owned();
        let entry = self.plan_entry(&id, "undo")?;
        self.drop_plan(&id);
        let op = text(&entry.plan["op"]);
        let mut groups: Vec<(Value, Vec<String>)> = Vec::new();
        for (mid, was) in entry.plan["was"].as_object().into_iter().flatten() {
            if was.is_null() || was == "" {
                continue;
            }
            match groups.iter_mut().find(|(w, _)| w == was) {
                Some((_, list)) => list.push(mid.clone()),
                None => groups.push((was.clone(), vec![mid.clone()])),
            }
        }
        let account = self.account()?;
        let (mut done, mut failed) = (Vec::<Value>::new(), Vec::<Value>::new());
        let mut last = json!({"folders": to_value(account.mail.known_folders())?, "shared": []});
        for (was, mids) in groups {
            let mut call = Map::new();
            call.insert("mid".into(), json!(mids));
            let method = if op == "move" || op == "trash" {
                call.insert("folder_id".into(), was);
                "move"
            } else {
                let flag = if op == "flag" || op == "unflag" { "flagged" } else { "read" };
                call.insert(flag.into(), json!(was == true));
                "setFlags"
            };
            last = self.domain_call(method, &call)?;
            done.extend(last["done"].as_array().cloned().unwrap_or_default());
            failed.extend(last["failed"].as_array().cloned().unwrap_or_default());
        }
        self.chat_note(
            &entry,
            &format!("\n（用户已撤销计划 {}：{} 封已恢复。）", text(&entry.plan["ref"]), done.len()),
        );
        if !done.is_empty() {
            self.bump_feedback(&[("plansUndone", 1)]);
        }
        Ok(json!({"done": done, "failed": failed, "folders": last["folders"], "shared": last["shared"]}))
    }

    fn assistant_nudge(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let id = Args(params).str("nudge")?.to_owned();
        let entry = self.plan_entry(&id, "nudge")?;
        self.drop_plan(&id);
        let account = self.account()?;
        let center = self.tasks()?;
        for told in entry.plan["told"].as_array().into_iter().flatten() {
            let task_id = told[0].as_i64().unwrap_or(0);
            let Ok(found) = self.assist_thread(&account, &center, task_id) else { continue };
            let rows = found["rows"].as_array().cloned().unwrap_or_default();
            let Some(last) = rows.last() else { continue };
            let held = center
                .store
                .get(&format!("assist_nudge:{task_id}"))
                .ok()
                .flatten()
                .map(|v| text(&v))
                .unwrap_or_default();
            if last["mine"] == true || held == text(&last["id"]) {
                continue;
            }
            let mref = guard(&self.ask.chats)
                .iter()
                .find(|(k, _)| *k == entry.chat)
                .map(|(_, c)| c.conversation.clone())
                .map(|conversation| {
                    let source = Source { app: self, account: account.clone() };
                    AssistantTools::new(&source, Features::default(), &conversation).add(last)
                })
                .unwrap_or_default();
            let first = hy_core::address::parse_list(&text(&last["from"])).into_iter().next();
            let sender = Some(text(&last["fromEmail"]))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| first.as_ref().map(|m| m.address.clone()).unwrap_or_default());
            let name = [
                text(&last["fromName"]),
                first.map(|m| m.name).unwrap_or_default(),
                sender.split('@').next().unwrap_or_default().to_owned(),
            ]
            .into_iter()
            .find(|n| !n.is_empty())
            .unwrap_or_else(|| pick("对方", "the other side").into());
            let mut people: Vec<String> = rows
                .iter()
                .flat_map(|r| r["people"].as_array().cloned().unwrap_or_default())
                .map(|p| text(&p["email"]).to_lowercase())
                .collect();
            people.sort();
            people.dedup();
            let what = text(&told[1]);
            let points: Vec<String> =
                told[2].as_array().into_iter().flatten().take(8).map(|p| text(p).chars().take(120).collect()).collect();
            let subject = text(&last["subject"]);
            let shown_subject =
                if subject.is_empty() { pick("（无主题）", "(No subject)").to_owned() } else { subject.clone() };
            let date = text(&last["date"]);
            let plan = json!({"ref": format!("{}·回信", text(&entry.plan["ref"])), "kind": "draft",
                "summary": say!("回复《{shown_subject}》", "Reply to “{shown_subject}”"), "actions": [], "reply": true, "mid": last["id"], "mode": "reply",
                "group": "", "task": task_id, "people": people, "nudge": true, "subject": subject,
                "purpose": say!("告知{what}", "Tell them: {what}"), "points": points,
                "mail": {"ref": mref, "subject": shown_subject, "fromName": name, "domain": sender.rsplit('@').next().unwrap_or_default(),
                    "date": date.chars().take(16).collect::<String>()}});
            self.chat_note(
                &entry,
                &format!("\n（助理提醒：#{task_id} 的会话最后一封是{name}发的，用户还没回；已提议回一封告知{what}。）"),
            );
            let day: String = date.chars().skip(5).take(5).collect();
            let view = self.keep_plan(&plan, &entry.chat, &entry.basis, entry.turn);
            return Ok(
                json!({"text": say!("最后一封是{name} {day} 发的，你还没回。要回一封告诉对方{what}吗？", "The last message is from {name} on {day} and you haven't replied. Reply to tell them: {what}?"),
                "task": task_id, "plan": view}),
            );
        }
        Ok(Value::Null)
    }

    fn assistant_nudge_dismiss(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let id = Args(params).str("plan")?.to_owned();
        let entry = self.plan_entry(&id, "draft")?;
        if entry.plan["nudge"] != true {
            return Err(ErrorCode::AiPlanExpired.into());
        }
        self.drop_plan(&id);
        let task = entry.plan["task"].as_i64().unwrap_or(0);
        self.tasks()?.store.set(&format!("assist_nudge:{task}"), entry.plan["mid"].clone())?; // 只存邮件 id。
        Ok(json!(true))
    }

    fn assistant_remember_run(&self, params: &Map<String, Value>) -> AppResult<Value> {
        use hy_memory::profile;
        let id = Args(params).str("plan")?.to_owned();
        let card = self.plan_entry(&id, "remember")?;
        let all: Vec<Value> = card.plan["items"].as_array().cloned().unwrap_or_default();
        let lines: Vec<Value> = match picks(params.get("picks"), all.len(), ErrorCode::AiInvalidInput)? {
            Some(p) => p.iter().map(|i| all[*i].clone()).collect(),
            None => all,
        };
        let mut items = self.profile_items()?;
        for line in &lines {
            let (group, words) = (text(&line["group"]), text(&line["text"]));
            if items.iter().any(|e| e.state() == "current" && e.group == group && profile::same(&e.text, &words)) {
                continue;
            }
            let mut made = profile::entry(&group, &words, "user", "chat", "", "", "pending")?;
            let replaces = text(&line["replaces"]);
            if !replaces.is_empty() {
                made.replaces = Some(replaces);
            }
            let made_id = made.id.clone();
            items.push(made);
            items = profile::keep_one(&items, &made_id, "user")?;
        }
        self.memory()?.set("profile", &items)?;
        self.drop_plan(&id);
        let said: Vec<String> = lines.iter().map(|l| text(&l["text"])).collect();
        self.chat_note(&card, &format!("\n（用户已记住：{}）", said.join("；")));
        Ok(json!({"kept": lines.len()}))
    }

    fn assistant_link_run(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let id = Args(params).str("plan")?.to_owned();
        let entry = self.plan_entry(&id, "link")?;
        let mails = entry.plan["mails"].as_array().cloned().unwrap_or_default();
        let chosen = picks(params.get("picks"), mails.len(), ErrorCode::AiInvalidInput)?
            .ok_or_else(|| AppError::new(ErrorCode::AiInvalidInput))?;
        self.drop_plan(&id);
        let task = entry.plan["task"].as_i64().unwrap_or(0);
        for i in &chosen {
            let mut call = Map::new();
            call.insert("id".into(), json!(task));
            call.insert("mid".into(), mails[*i]["mid"].clone());
            self.domain_call("taskLink", &call)?;
        }
        let refs: Vec<String> = chosen.iter().map(|i| text(&mails[*i]["ref"])).collect();
        self.chat_note(&entry, &format!("\n（用户已关联 {} 到任务 #{task}。）", refs.join("、")));
        Ok(json!({"task": task, "linked": chosen.len()}))
    }

    /// 任务关联邮件所在的会话，旧的在前；每行加 mine（用户本人发的）和 people（除用户以外的人）。
    pub(crate) fn assist_thread(&self, account: &Account, center: &TaskCenter, task: i64) -> AppResult<Value> {
        let (own, internal) = self.own(account);
        let own: BTreeSet<String> = own.iter().filter(|a| !a.is_empty()).map(|a| a.to_lowercase()).collect();
        let mut rows: BTreeMap<String, hy_mail::Row> = BTreeMap::new();
        for link in center.get(task)?["links"].as_array().into_iter().flatten() {
            let mid = text(&link["mid"]);
            if mid.is_empty() || account.mail.summary(&mid).is_none() {
                continue;
            }
            let found = match account.mail.thread(&mid) {
                Ok(t) => t.rows,
                Err(_) => account.mail.summary(&mid).into_iter().collect(),
            };
            rows.extend(found.into_iter().map(|r| (r.id.clone(), r)));
        }
        let mut sorted: Vec<hy_mail::Row> = rows.into_values().collect();
        sorted.sort_by(|a, b| a.ts.total_cmp(&b.ts));
        let mut out = Vec::new();
        for r in sorted {
            let first = hy_core::address::parse_list(&r.from).into_iter().next().map(|m| m.address).unwrap_or_default();
            let sender = if r.from_email.is_empty() { first } else { r.from_email.clone() }.to_lowercase();
            let mut value = to_value(&r)?;
            let to = match &value["to"] {
                Value::Array(l) => l.iter().map(text).collect::<Vec<_>>().join(", "),
                other => text(other),
            };
            let people: Vec<Value> = hy_core::address::parse_list(&format!("{}, {to}", r.from))
                .into_iter()
                .filter(|m| m.address.contains('@') && !own.contains(&m.address.to_lowercase()))
                .map(|m| {
                    let name = m.name.trim().trim_matches(['"', '\'']).to_owned();
                    let name =
                        if name.is_empty() { m.address.split('@').next().unwrap_or_default().to_owned() } else { name };
                    json!({"name": name, "email": m.address})
                })
                .collect();
            value["mine"] = json!(own.contains(&sender));
            value["people"] = Value::Array(people);
            out.push(value);
        }
        Ok(json!({"rows": out, "internal": internal}))
    }

    /// 收件人组（不含地址）：名字、人数、主送/抄送、域名、公司外几人、和会话重合几人；重合多的在前。
    pub(crate) fn assist_groups(&self, account: &Account, addresses: &[String]) -> Vec<Value> {
        let internal: BTreeSet<String> = self.internal_domains().into_iter().collect();
        let near: BTreeSet<String> = addresses.iter().map(|a| a.to_lowercase()).collect();
        let mut out: Vec<Value> = account
            .mail
            .recipient_groups()
            .iter()
            .map(|g| {
                let emails: Vec<String> = g.members.iter().map(|m| m.email.to_lowercase()).collect();
                let domain = |e: &String| e.rsplit('@').next().unwrap_or_default().to_owned();
                let mut domains: Vec<String> = emails.iter().map(domain).collect::<BTreeSet<_>>().into_iter().collect();
                domains.truncate(5);
                json!({"id": g.id, "name": g.name, "count": emails.len(),
                    "to": g.members.iter().filter(|m| m.field == "to").count(), "cc": g.members.iter().filter(|m| m.field == "cc").count(),
                    "domains": domains, "external": emails.iter().filter(|e| !internal.contains(&domain(e))).count(),
                    "overlap": emails.iter().filter(|e| near.contains(*e)).count()})
            })
            .collect();
        out.sort_by_key(|g| (std::cmp::Reverse(g["overlap"].as_u64().unwrap_or(0)), text(&g["name"]).to_lowercase()));
        out
    }

    fn remembered_group(&self, task: i64) -> String {
        if task == 0 {
            return String::new();
        }
        self.tasks()
            .ok()
            .and_then(|c| c.store.get(&format!("assist_group:{task}")).ok().flatten())
            .map(|v| text(&v))
            .unwrap_or_default()
    }

    fn draft_view(&self, plan: &Value) -> Value {
        let Ok(account) = self.account() else { return Value::Null };
        let internal: BTreeSet<String> = self.internal_domains().into_iter().collect();
        let people: Vec<String> = plan["people"].as_array().into_iter().flatten().map(text).collect();
        let groups = self.assist_groups(&account, &people);
        let task = plan["task"].as_i64().unwrap_or(0);
        let default = [text(&plan["group"]), self.remembered_group(task)]
            .into_iter()
            .find(|g| groups.iter().any(|x| text(&x["id"]) == *g))
            .unwrap_or_default();
        let mut view = json!({"reply": plan["reply"], "subject": plan["subject"], "purpose": plan["purpose"], "points": plan["points"],
            "task": task, "group": default, "groups": groups.into_iter().take(50).collect::<Vec<_>>(), "scheduleAt": plan["scheduleAt"]});
        if plan["reply"] == true {
            view["mail"] = plan["mail"].clone();
            view["mode"] = plan["mode"].clone();
        } else {
            let contacts: Vec<Value> = plan["contacts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| {
                    let domain = text(&c["email"]).rsplit('@').next().unwrap_or_default().to_owned();
                    json!({"name": c["name"], "external": !internal.contains(&domain.to_lowercase()), "domain": domain})
                })
                .collect();
            view["contacts"] = Value::Array(contacts);
        }
        view
    }

    fn assistant_draft_compose(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let a = Args(params);
        let id = a.str("plan")?.to_owned();
        let entry = self.plan_entry(&id, "draft")?;
        let account = self.account()?;
        let target = params.get("target").map_or_else(|| "reply".to_owned(), text);
        let reply = entry.plan["reply"] == true;
        let group =
            if account.mail.recipient_groups().iter().any(|g| g.id == target) { target.clone() } else { String::new() };
        let plain: &[&str] = if reply { &["reply", "reply_all"] } else { &[""] };
        if group.is_empty() && !plain.contains(&target.as_str()) {
            return Err(ErrorCode::GroupNotFound.into());
        }
        let compose = |mode: &str, mid: Option<&Value>| {
            let mut call = Map::new();
            call.insert("mode".into(), json!(mode));
            if let Some(m) = mid {
                call.insert("mid".into(), m.clone());
            }
            self.domain_call("compose", &call)
        };
        let groups = |to: Value| {
            let mut call = Map::new();
            call.insert("groups".into(), json!([group]));
            call.insert("to".into(), to);
            call.insert("cc".into(), json!([]));
            self.domain_call("applyRecipientGroups", &call)
        };
        let mut value = if reply {
            let mut value =
                compose(if target == "reply_all" { "reply_all" } else { "reply" }, Some(&entry.plan["mid"]))?;
            if !group.is_empty() {
                let keep = if a.bool_or("keep_sender", false)? {
                    json!(
                        value["to"]
                            .as_array()
                            .map(|l| l.iter().take(1).cloned().collect::<Vec<_>>())
                            .unwrap_or_default()
                    )
                } else {
                    json!([])
                };
                let lists = groups(keep)?;
                (value["to"], value["cc"]) = (lists["to"].clone(), lists["cc"].clone());
            }
            value
        } else {
            let contacts = entry.plan["contacts"].as_array().cloned().unwrap_or_default();
            let kept = match params.get("contacts").filter(|v| !v.is_null()) {
                None => (0..contacts.len()).collect(),
                Some(Value::Array(l)) => {
                    let mut out: Vec<usize> = Vec::new();
                    for i in l {
                        let i = i.as_u64().filter(|_| i.is_u64()).map(|i| i as usize).filter(|i| *i < contacts.len());
                        let i = i.ok_or_else(|| AppError::new(ErrorCode::AiInvalidInput))?;
                        if !out.contains(&i) {
                            out.push(i);
                        }
                    }
                    out
                }
                Some(_) => return Err(ErrorCode::AiInvalidInput.into()),
            };
            let named = |c: &Value| {
                let (name, email) = (text(&c["name"]), text(&c["email"]));
                if name.is_empty() { email } else { format!("\"{name}\" <{email}>") }
            };
            let mut value = compose("new", None)?;
            value["to"] = json!(kept.iter().map(|i| named(&contacts[*i])).collect::<Vec<_>>());
            value["subject"] = entry.plan["subject"].clone();
            if !group.is_empty() {
                let lists = groups(value["to"].clone())?;
                (value["to"], value["cc"]) = (lists["to"].clone(), lists["cc"].clone());
            }
            value
        };
        let task = entry.plan["task"].as_i64().unwrap_or(0);
        if task != 0
            && (!group.is_empty() || reply)
            && let Ok(center) = self.tasks()
        {
            let _ = center.store.set(&format!("assist_group:{task}"), json!(group)); // 只存组的 id。
        }
        let sent_to: Vec<String> = value["to"]
            .as_array()
            .into_iter()
            .flatten()
            .take(3)
            .map(|v| {
                let m = hy_core::address::parse_list(&text(v)).into_iter().next().unwrap_or_default();
                if m.name.is_empty() { m.address.split('@').next().unwrap_or_default().to_owned() } else { m.name }
            })
            .collect();
        if let Some((_, kept)) = guard(&self.ask.plans).iter_mut().find(|(k, _)| *k == id) {
            kept.plan["sentTo"] = json!(sent_to);
        }
        if !entry.plan["scheduleAt"].is_null() {
            value["scheduleAt"] = entry.plan["scheduleAt"].clone(); // 定时只设在草稿上：仍由用户点发送。
        }
        value["assist"] = json!(true);
        value["assistPlan"] = json!(id);
        Ok(value)
    }

    fn assistant_draft_write(&self, params: &Map<String, Value>) -> AppResult<Value> {
        use hy_ai::writing;
        let a = Args(params);
        let id = a.str("plan")?.to_owned();
        let entry = self.plan_entry(&id, "draft")?;
        let points: Vec<String> = match params.get("points").filter(|v| !v.is_null()) {
            Some(Value::Array(l)) => writing::clean_points(&l.iter().map(text).collect::<Vec<_>>()),
            Some(_) => return Err(invalid()),
            None => entry.plan["points"].as_array().into_iter().flatten().map(text).collect(),
        };
        self.ai_client()?;
        let purpose = text(&entry.plan["purpose"]);
        let (messages, seen) = if entry.plan["reply"] == true {
            let mid = text(&entry.plan["mid"]);
            let (document, _) = self.ai_document(&mid, a.bool_or("allow_encrypted", false)?)?;
            let date = self.account()?.mail.summary(&mid).map(|r| r.date).unwrap_or_default();
            let messages = writing::draft_messages(&document.doc, &purpose, "", &date, &points)?;
            (messages, self.seen(&[&document.doc], &[], &purpose))
        } else {
            let task = entry.plan["task"].as_i64().unwrap_or(0);
            let found =
                if task == 0 { None } else { self.tasks().ok().and_then(|c| c.store.tasks().get(&task).cloned()) };
            let fields: BTreeMap<String, String> = ["system", "content", "latest", "next"]
                .iter()
                .filter_map(|k| {
                    let v = found.as_ref()?.get(k)?.to_owned();
                    (!v.is_empty()).then(|| ((*k).to_owned(), v.chars().take(600).collect()))
                })
                .collect();
            let contacts = entry.plan["contacts"].as_array().cloned().unwrap_or_default();
            let names: Vec<String> = contacts.iter().map(|c| text(&c["name"])).collect();
            let messages = writing::new_messages(&purpose, &points, &names, &fields)?;
            let emails: Vec<String> = contacts.iter().map(|c| text(&c["email"])).collect();
            let subject =
                format!("{} {}", text(&entry.plan["subject"]), fields.get("system").cloned().unwrap_or_default());
            (messages, self.seen(&[], &emails, &subject))
        };
        let about = About { projects: true, seen: Some(seen), attach_bodies: true, ..About::default() };
        let messages = self.with_about(messages, &about);
        let req: String = a.str_or("req", "")?.chars().take(40).collect();
        let written = self.ai_stream(&messages, &req, writing::WRITE_TOKENS)?;
        Ok(json!({"text": writing::tidy_draft(&written, &self.my_names())}))
    }

    /// 助理起草的信发出（或排队）了：给它的任务提议一条进展，要用户确认（从不自己写）。没有任务时 None。
    pub(crate) fn assistant_sent(&self, id: &str) -> AppResult<Value> {
        let entry = self.plan_entry(id, "draft")?;
        let task = entry.plan["task"].as_i64().unwrap_or(0);
        if entry.plan["sent"] == true || task == 0 {
            return Ok(Value::Null);
        }
        if let Some((_, kept)) = guard(&self.ask.plans).iter_mut().find(|(k, _)| k == id) {
            kept.plan["sent"] = json!(true);
        }
        self.chat_note(&entry, &format!("\n（用户已发出按计划 {} 起草的邮件。）", text(&entry.plan["ref"])));
        let center = self.tasks()?;
        if entry.plan["reply"] == true {
            // 已经回了：不再为那封提醒（发出的那封可能还没进列表）。
            center.store.set(&format!("assist_nudge:{task}"), entry.plan["mid"].clone())?;
        }
        let names: Vec<String> =
            entry.plan["sentTo"].as_array().into_iter().flatten().map(text).filter(|n| !n.is_empty()).collect();
        let names = if names.is_empty() { "对方".to_owned() } else { names.join("、") };
        let purpose = text(&entry.plan["purpose"]);
        let line = if purpose.is_empty() {
            format!("已发邮件给{names}。")
        } else {
            format!("已发邮件给{names}：{purpose}。")
        };
        let actions = hy_tasks::actions::check_actions(&json!([{"op": "progress", "id": task, "text": line}]))?;
        let preview = center.preview(&actions)?;
        let plan = json!({"ref": format!("{}′", text(&entry.plan["ref"])), "summary": pick("记一条进展", "Record progress"),
            "actions": to_value(&actions)?, "preview": preview});
        Ok(self.keep_plan(&plan, &entry.chat, &entry.basis, 0))
    }

    pub(crate) fn ask_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !METHODS.contains(&method) {
            return Ok(None);
        }
        let value = match method {
            "askMailbox" => self.ask_mailbox(params)?,
            "cancelAsk" => {
                self.ask.cancel.store(true, Ordering::SeqCst);
                json!(true)
            }
            "assistantPlanRun" => self.assistant_plan_run(params)?,
            "assistantMailRun" => self.assistant_mail_run(params)?,
            "assistantMailUndo" => self.assistant_mail_undo(params)?,
            "assistantNudge" => self.assistant_nudge(params)?,
            "assistantNudgeDismiss" => self.assistant_nudge_dismiss(params)?,
            "assistantRememberRun" => self.assistant_remember_run(params)?,
            "assistantLinkRun" => self.assistant_link_run(params)?,
            "assistantDraftCompose" => self.assistant_draft_compose(params)?,
            _ => self.assistant_draft_write(params)?,
        };
        Ok(Some(value))
    }
}

/// 一项做完的操作值得告诉对方什么：（说什么，要点）；不值得时 None。
fn nudge_what(action: &Value) -> Option<(String, Vec<String>)> {
    let fields = &action["fields"];
    let status = text(&fields["status"]);
    let status = if status.is_empty() {
        String::new()
    } else {
        say!("状态已改为「{status}」", "status is now “{status}”")
    };
    let one = |k: &Value| if text(k).is_empty() { Vec::new() } else { vec![text(k)] };
    match action["op"].as_str()? {
        "complete" => Some((pick("已完成", "it is done").into(), one(&action["note"]))),
        "cancel" => Some((pick("已取消", "it is cancelled").into(), one(&action["reason"]))),
        "reopen" => Some((pick("已重新打开", "it is open again").into(), one(&action["reason"]))),
        "progress" => {
            let points =
                [text(&action["text"]), text(&fields["blockers"])].into_iter().filter(|p| !p.is_empty()).collect();
            Some((if status.is_empty() { pick("最新进展", "the latest progress").into() } else { status }, points))
        }
        "update" if !status.is_empty() => Some((status, one(&fields["blockers"]))),
        _ => None,
    }
}
