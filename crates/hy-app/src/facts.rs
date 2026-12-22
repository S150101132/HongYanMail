//! 工作记忆（M2/M3）：项目清单、事实时间线、本周你需要知道的、人物卡片、在等别人。

use crate::{App, Args};
use hy_ai::language::{for_reader, saved_in_current, stamp};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::i18n::pick;
use hy_core::project::Project;
use hy_memory::facts::{self, Fact, norm};
use hy_memory::store::MemoryStore;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

const FACT_METHODS: [&str; 11] = [
    "memoryProjects",
    "memoryProject",
    "memoryFacts",
    "memoryRecent",
    "memoryCorrect",
    "memoryWeek",
    "memoryWeekBrief",
    "memoryPerson",
    "followups",
    "followupDismiss",
    "todayWaiting",
];
const NAME: usize = 30;
const PROJECTS: usize = 60;
/// 理解层看多少天的邮件；在等别人：发出几天后算在等、不用跟进最多记几封。
pub(crate) const UNDERSTAND_DAYS: f64 = 30.0;
const FOLLOWUP_DAYS: f64 = 3.0;
const FOLLOWUP_KEEP: usize = 500;
static ASKING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[?？]|请|麻烦|能否|是否|可否|确认|please|could you|can you|kindly|let me know|advise")
        .unwrap_or_else(|e| panic!("{e}"))
});

fn invalid() -> AppError {
    AppError::new(ErrorCode::MemoryInvalid)
}

/// 页面看到的事实：来源不带 Message-ID。
pub(crate) fn fact_view(f: &Fact, was: &str) -> Value {
    let sources: Vec<Value> = f
        .sources
        .iter()
        .map(|s| json!({"mid": s.mid, "subject": s.subject, "date": s.date, "from": s.from, "internal": s.internal}))
        .collect();
    json!({"id": f.id, "project": f.project, "type": f.kind, "text": f.text, "date": f.date, "state": f.state,
        "actor": if f.actor.is_empty() { "ai" } else { f.actor.as_str() }, "was": was, "sources": sources})
}

/// 本周（offset 0，到今天）或上周（offset 1）：从周日起。
fn week_range(offset: i64) -> (String, String) {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    let back = i64::from((today.weekday().num_days_from_monday() + 1) % 7) + offset * 7;
    let sunday = today - chrono::Duration::days(back);
    let end = if offset == 0 { today } else { sunday + chrono::Duration::days(6) };
    (sunday.to_string(), end.to_string())
}

impl App {
    /// 理解层开着（设置里打开，且这个账号的工作记忆库可用）。
    pub(crate) fn understand_on(&self) -> Option<Arc<MemoryStore>> {
        let on = self.prefs().get("understand").and_then(Value::as_str) == Some("on");
        on.then(|| self.memory().ok()).flatten()
    }

    /// 本人的地址（小写）：账号和各个身份。
    fn mine(&self) -> HashSet<String> {
        let Ok(account) = self.account() else { return HashSet::new() };
        let mut out: HashSet<String> = crate::guard(&account.identity).0.iter().map(|a| a.to_lowercase()).collect();
        out.insert(account.username.to_lowercase());
        out.retain(|a| !a.is_empty());
        out
    }

    fn memory_projects(&self) -> AppResult<Value> {
        let all = self.memory()?.facts();
        let listed = self.projects();
        let count = |name: &str, state: &str| all.values().filter(|f| f.project == name && f.state == state).count();
        let mut out = Vec::new();
        for top in listed.iter().filter(|p| p.parent.is_empty()) {
            for p in std::iter::once(top).chain(listed.iter().filter(|x| x.parent == top.name)) {
                let mut v = serde_json::to_value(p).map_err(|_| invalid())?;
                v["facts"] = json!(count(&p.name, "current"));
                v["pending"] = json!(count(&p.name, "pending"));
                v["systems"] = json!(listed.iter().filter(|x| x.parent == p.name).count());
                out.push(v);
            }
        }
        Ok(json!(out))
    }

    /// 加或改项目清单的一项：role、别名（同一个的别的名字，事实并过来）、所属项目、改名（旧名变别名）；或去掉手动加的。
    fn memory_project(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let memory = self.memory()?;
        let opt_str = |k: &str| -> AppResult<Option<String>> {
            match params.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.trim().to_owned())),
                Some(_) => Err(invalid()),
            }
        };
        let name = opt_str("name")?.unwrap_or_default();
        let (role, rename) = (opt_str("role")?, opt_str("rename")?);
        let parent = match params.get("parent") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.chars().count() <= NAME => Some(s.clone()),
            Some(_) => return Err(invalid()),
        };
        let aliases: Option<Vec<String>> = match params.get("aliases") {
            None | Some(Value::Null) => None,
            Some(Value::Array(list)) if list.len() <= 10 => Some(
                list.iter()
                    .map(|a| {
                        a.as_str().filter(|s| (1..=NAME).contains(&s.trim().chars().count())).map(|s| s.to_owned())
                    })
                    .collect::<Option<_>>()
                    .ok_or_else(invalid)?,
            ),
            Some(_) => return Err(invalid()),
        };
        let remove = params.get("remove").and_then(Value::as_bool).unwrap_or(false);
        let size = |s: &str| s.chars().count();
        if name.is_empty()
            || size(&name) > NAME
            || role.as_ref().is_some_and(|r| !["own", "watch"].contains(&r.as_str()))
            || rename.as_ref().is_some_and(|r| !(1..=NAME).contains(&size(r)))
        {
            return Err(invalid());
        }
        let listed = self.projects();
        let mut manual: Vec<Project> = memory.get::<Vec<Project>>("projects").unwrap_or_default();
        manual.retain(|p| !p.name.is_empty());
        let mut found = manual.iter().position(|p| norm(&p.name) == norm(&name));
        let mut moved: HashSet<String> = HashSet::new();
        if remove {
            if let Some(i) = found.take() {
                let gone = manual.remove(i).name;
                for p in &mut manual {
                    if p.parent == gone {
                        p.parent.clear();
                    }
                }
            }
        } else {
            let i = match found {
                Some(i) => i,
                None => {
                    if manual.len() >= PROJECTS {
                        return Err(invalid());
                    }
                    let known = listed.iter().find(|p| norm(&p.name) == norm(&name));
                    let mut made = Project::new(
                        known.map_or(name.as_str(), |k| k.name.as_str()),
                        known.map_or("watch", |k| k.role.as_str()),
                        "",
                    );
                    made.source = known.map_or_else(|| "manual".to_owned(), |k| k.source.clone());
                    manual.push(made);
                    manual.len() - 1
                }
            };
            found = Some(i);
            if let Some(r) = role {
                manual[i].role = r;
            }
            if let Some(new) = rename.filter(|r| norm(r) != norm(&manual[i].name)) {
                let current = norm(&manual[i].name);
                let taken = listed
                    .iter()
                    .filter(|p| norm(&p.name) != current)
                    .any(|p| std::iter::once(&p.name).chain(&p.aliases).any(|n| norm(n) == norm(&new)));
                if taken {
                    return Err(invalid()); // 别的项有这个名字：用别名合并。
                }
                let old = manual[i].name.clone();
                manual[i].aliases.retain(|a| norm(a) != norm(&new));
                manual[i].aliases.push(old.clone());
                manual[i].name = new.clone();
                moved.insert(norm(&old));
                for p in &mut manual {
                    if p.parent == old {
                        p.parent = new.clone();
                    }
                }
            }
            if let Some(list) = aliases {
                let own = norm(&manual[i].name);
                manual[i].aliases = list.iter().filter(|a| norm(a) != own).map(|a| a.trim().to_owned()).collect();
                let merged: HashSet<String> = manual[i].aliases.iter().map(|a| norm(a)).collect();
                let keep_name = manual[i].name.clone();
                let keep_parent = manual[i].parent.clone();
                let gone: Vec<String> = manual
                    .iter()
                    .filter(|p| p.name != keep_name && merged.contains(&norm(&p.name)))
                    .map(|p| p.name.clone())
                    .collect();
                manual.retain(|p| !gone.contains(&p.name)); // 并进这一项；它的系统一起过来。
                for p in &mut manual {
                    if gone.contains(&p.parent) {
                        p.parent = if keep_parent.is_empty() { keep_name.clone() } else { String::new() };
                    }
                }
                found = manual.iter().position(|p| p.name == keep_name);
                moved.extend(merged);
            }
            let i = found.ok_or_else(invalid)?;
            if let Some(parent) = parent {
                let me = manual[i].name.clone();
                let target = if parent.trim().is_empty() {
                    None
                } else {
                    let t = listed.iter().find(|p| norm(&p.name) == norm(&parent)).cloned();
                    let bad = t.as_ref().is_none_or(|t| !t.parent.is_empty() || norm(&t.name) == norm(&me))
                        || listed.iter().any(|x| x.parent == me);
                    if bad {
                        return Err(invalid()); // 只有一层：有系统的项目还是项目。
                    }
                    t
                };
                if let Some(t) = &target
                    && !manual.iter().any(|p| norm(&p.name) == norm(&t.name))
                {
                    let mut copy = t.clone();
                    copy.parent.clear();
                    manual.push(copy);
                }
                manual[i].parent = target.map(|t| t.name).unwrap_or_default();
            }
        }
        memory.set("projects", &manual)?;
        if let (Some(i), false) = (found, remove)
            && !moved.is_empty()
        {
            let to = manual[i].name.clone();
            for mut fact in memory.facts().into_values().filter(|f| moved.contains(&norm(&f.project))) {
                fact.project = to.clone();
                memory.put_fact(&fact)?;
            }
        }
        self.memory_projects()
    }

    /// 一个项目（含系统）的事实，最新的在前，带它替换掉的文字（时间线）。
    fn memory_facts(&self, project: &str) -> AppResult<Value> {
        let listed = self.projects();
        let name = facts::resolve(project, &listed);
        let entry = listed.iter().find(|p| p.name == name).ok_or_else(|| AppError::new(ErrorCode::MemoryNotFound))?;
        let rows: Vec<Value> = facts::timeline(&self.memory()?.facts(), &name, &listed)
            .iter()
            .map(|r| fact_view(&r.fact, &r.was))
            .collect();
        let systems: Vec<&str> = listed.iter().filter(|p| p.parent == name).map(|p| p.name.as_str()).collect();
        Ok(json!({"project": name, "parent": entry.parent, "systems": systems, "facts": rows}))
    }

    /// 读信栏的「这个项目最近」：最新两条当前事实和在等的条数。
    fn memory_recent(&self, project: &str) -> Value {
        let empty = json!({"project": "", "facts": [], "pending": 0});
        let Some(memory) = self.understand_on() else { return empty };
        let listed = self.projects();
        let name = facts::resolve(project, &listed);
        let Some(entry) = listed.iter().find(|p| p.name == name) else { return empty };
        let all = memory.facts();
        let mut rows = facts::search(&all, &name, "", false, &listed);
        if rows.len() < 2 && !entry.parent.is_empty() {
            for f in facts::search(&all, &entry.parent, "", false, &listed) {
                if !rows.contains(&f) {
                    rows.push(f);
                }
            }
        }
        let names = facts::family(if entry.parent.is_empty() { &name } else { &entry.parent }, &listed);
        let pending = all.values().filter(|f| names.contains(&f.project) && f.state == "pending").count();
        let shown: Vec<Value> = rows.iter().take(2).map(|f| fact_view(f, "")).collect();
        json!({"project": name, "parent": entry.parent, "facts": shown, "pending": pending})
    }

    /// 这条不对、已过时、改成，或接受 / 不接受在等的替换。
    fn memory_correct(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let memory = self.memory()?;
        let a = Args(params);
        let fact_id = match params.get("fact_id") {
            Some(Value::Number(n)) => n.to_string(),
            _ => a.str_or("fact_id", "")?,
        };
        let action = params.get("action").and_then(Value::as_str).unwrap_or_default();
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let n = text.chars().count();
        if !["wrong", "stale", "edit", "accept", "reject"].contains(&action)
            || (action == "edit" && !(1..=hy_ai::understand::FACT).contains(&n))
        {
            return Err(invalid());
        }
        let changed = facts::correct(&memory.facts(), &fact_id, action, &text)
            .ok_or_else(|| AppError::new(ErrorCode::MemoryNotFound))?;
        for fact in &changed {
            memory.put_fact(fact)?;
        }
        let project = changed.first().map(|f| f.project.clone()).unwrap_or_default();
        self.memory_facts(&facts::top(&project, &self.projects()))
    }

    fn week_offset(params: &Map<String, Value>) -> AppResult<i64> {
        match params.get("offset") {
            None | Some(Value::Null) => Ok(0),
            Some(v) => v.as_i64().filter(|o| *o == 0 || *o == 1).ok_or_else(invalid),
        }
    }

    /// 本周你需要知道的（offset 1：上周）：按项目，这一周的事实。
    fn memory_week(&self, offset: i64) -> Value {
        let Some(memory) = self.understand_on() else { return json!({"from": "", "to": "", "groups": []}) };
        let (start, end) = week_range(offset);
        let groups: Vec<Value> = facts::week(&memory.facts(), &start, &end, &self.projects())
            .iter()
            .map(|g| {
                let shown: Vec<Value> = g.facts.iter().map(|r| fact_view(&r.fact, &r.was)).collect();
                json!({"project": g.project, "facts": shown, "key": g.key})
            })
            .collect();
        json!({"from": start, "to": end, "groups": groups})
    }

    /// 本周你需要知道的，AI 概括：每个项目一句话和最多 3 点。同一周同样的事实保存着；有新的或改了的就重新概括。
    fn memory_week_brief(&self, offset: i64, refresh: bool) -> AppResult<Value> {
        let Some(memory) = self.understand_on() else { return Ok(json!({"from": "", "to": "", "projects": {}})) };
        let (start, end) = week_range(offset);
        let groups = facts::week(&memory.facts(), &start, &end, &self.projects());
        if groups.is_empty() {
            return Ok(json!({"from": start, "to": end, "projects": {}}));
        }
        let client = self.ai_client()?;
        let shape: Vec<Value> = groups
            .iter()
            .map(|g| {
                json!([
                    g.project,
                    g.facts.iter().map(|r| json!([r.fact.id, r.fact.state, r.fact.text])).collect::<Vec<_>>()
                ])
            })
            .collect();
        let blob = hy_core::stored::python_json(&json!([start, end, shape]), false);
        let key: String = sha2::Digest::finalize(<sha2::Sha256 as sha2::Digest>::new_with_prefix(blob.as_bytes()))
            .iter()
            .take(12)
            .map(|b| format!("{b:02x}"))
            .collect();
        let account = self.account()?;
        let mut saved: Map<String, Value> = account.cache.get("memoryBriefs").unwrap_or_default();
        if !refresh && let Some(kept) = saved.get(&key).filter(|s| saved_in_current(s)) {
            let mut out = kept.clone();
            out["cached"] = json!(true);
            return Ok(out);
        }
        let names: Vec<String> = groups.iter().map(|g| g.project.clone()).collect();
        let asked: Vec<hy_ai::weekly::WeekGroup> = groups
            .iter()
            .map(|g| hy_ai::weekly::WeekGroup {
                project: g.project.clone(),
                facts: g
                    .facts
                    .iter()
                    .map(|r| hy_ai::weekly::WeekFact {
                        project: r.fact.project.clone(),
                        kind: r.fact.kind.clone(),
                        text: r.fact.text.clone(),
                        date: r.fact.date.clone(),
                        state: r.fact.state.clone(),
                        was: r.was.clone(),
                    })
                    .collect(),
            })
            .collect();
        let messages = for_reader(hy_ai::weekly::build_messages(&asked, &start, &end), "brief 和 points ");
        let content = self.ai_call(&messages, hy_ai::weekly::WEEK_TOKENS, true)?;
        let mut result = json!({"from": start, "to": end, "projects": hy_ai::weekly::parse(&content, &names)?,
            "model": client.model(), "at": chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()});
        stamp(&mut result);
        saved.remove(&key);
        saved.insert(key, result.clone());
        let skip = saved.len().saturating_sub(8);
        let trimmed: Map<String, Value> = saved.into_iter().skip(skip).collect();
        account.cache.set("memoryBriefs", &trimmed).map_err(|_| crate::stored())?;
        Ok(result)
    }

    /// 在等别人：最近 30 天、至少 3 天前我发出的、问了收件人什么的邮件，会话里之后没有别人的、也没有我更新的。只算本机有的。
    pub(crate) fn followups(&self) -> AppResult<Vec<Value>> {
        let Some(memory) = self.understand_on() else { return Ok(Vec::new()) };
        let account = self.account()?;
        let folders = account.mail.known_folders();
        let sent: HashSet<String> =
            folders.iter().filter(|f| f.role == Some(hy_core::model::FolderRole::Sent)).map(|f| f.id.clone()).collect();
        let (now, mine) = (hy_core::id::unix_now(), self.mine());
        let (cutoff, ready) = (now - UNDERSTAND_DAYS * 86400.0, now - FOLLOWUP_DAYS * 86400.0);
        let dismissed: HashSet<String> =
            memory.get::<Vec<String>>("followupDismissed").unwrap_or_default().into_iter().collect();
        let skip = account.mail.skipped_folders();
        let mail = account.cache.matching(|r| {
            r.mailbox.is_none()
                && r.ts >= cutoff
                && !skip.contains(&r.fid)
                && !r.flags.get("draft").copied().unwrap_or(false)
                && !r.flags.get("scheduleDelivery").copied().unwrap_or(false)
        });
        let mut threads: std::collections::HashMap<String, Vec<&hy_mail::cache::Row>> =
            std::collections::HashMap::new();
        for r in &mail {
            threads.entry(hy_core::conversation::conversation_key(&r.subject)).or_default().push(r);
        }
        let mut out: Vec<(i64, Value)> = Vec::new();
        for r in &mail {
            if !sent.contains(&r.fid)
                || r.ts > ready
                || dismissed.contains(&r.id)
                || !ASKING.is_match(&format!("{} {}", r.subject, r.preview))
            {
                continue;
            }
            let to: Vec<hy_core::address::Mailbox> = hy_core::address::parse_list(&r.to)
                .into_iter()
                .filter(|m| !m.address.is_empty() && !mine.contains(&m.address.to_lowercase()))
                .collect();
            if to.is_empty() {
                continue;
            }
            let key = hy_core::conversation::conversation_key(&r.subject);
            let answered = !key.is_empty()
                && threads.get(&key).into_iter().flatten().any(|x| {
                    x.ts > r.ts
                        && x.id != r.id
                        && (sent.contains(&x.fid) || !mine.contains(&x.from_email.to_lowercase()))
                });
            if answered {
                continue; // 有人回了，或已经又催过（要催的是我最新那封）。
            }
            let waiting = ((now - r.ts) / 86400.0).floor() as i64;
            let names: Vec<&str> = to
                .iter()
                .take(5)
                .map(|m| if m.name.is_empty() { m.address.as_str() } else { m.name.as_str() })
                .collect();
            let mut v = serde_json::to_value(r).map_err(|_| invalid())?;
            v["waiting"] = json!(waiting);
            v["toNames"] = json!(names.join(pick("、", ", ")));
            out.push((waiting, v));
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.0));
        Ok(out.into_iter().map(|(_, v)| v).collect())
    }

    /// 人物卡片：这个人负责什么（提到他的负责人事实）、最近的往来、他等我处理的、我等他回的。
    fn memory_person(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let email = params.get("email").and_then(Value::as_str).map(|e| e.trim().to_lowercase()).unwrap_or_default();
        let name = match params.get("name") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) if s.chars().count() <= 100 => s.clone(),
            Some(_) => return Err(invalid()),
        };
        if email.is_empty() || email.chars().count() > 200 || !email.contains('@') {
            return Err(invalid());
        }
        let Some(memory) = self.understand_on() else { return Ok(json!({"on": false})) };
        let account = self.account()?;
        let cutoff = hy_core::id::unix_now() - 90.0 * 86400.0;
        let mut rows = account.cache.matching(|r| {
            r.mailbox.is_none()
                && r.ts >= cutoff
                && !r.flags.get("draft").copied().unwrap_or(false)
                && (r.from_email.to_lowercase() == email || r.to.to_lowercase().contains(&email))
        });
        rows.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        let from_them = |r: &hy_mail::cache::Row| r.from_email.to_lowercase() == email;
        let mut names: HashSet<String> = std::iter::once(name.as_str())
            .chain(rows.iter().filter(|r| from_them(r)).map(|r| r.from_name.as_str()))
            .map(norm)
            .filter(|n| !n.is_empty() && *n != email)
            .collect();
        names.insert(norm(email.split('@').next().unwrap_or_default()));
        let owner: Vec<Value> = memory
            .facts()
            .values()
            .filter(|f| f.state == "current" && f.kind == "owner")
            .filter(|f| {
                let text = norm(&f.text);
                names.iter().any(|n| n.chars().count() >= 2 && text.contains(n.as_str()))
            })
            .take(5)
            .map(|f| fact_view(f, ""))
            .collect();
        let light = |r: &hy_mail::cache::Row| json!({"id": r.id, "subject": r.subject, "date": r.date});
        let mut waiting = Vec::new();
        for r in rows.iter().filter(|r| from_them(r)) {
            let card = memory.card(&r.id).unwrap_or(Value::Null);
            let is = |k: &str| card.get(k).is_some_and(|v| v.as_bool().unwrap_or(!v.is_null()));
            if card.get("kind").and_then(Value::as_str) == Some("act") && is("sure") && !is("done") {
                let text = |k: &str| card.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
                let mut v = light(r);
                v["ask"] = json!(text("ask").or_else(|| text("gist")).unwrap_or_default());
                waiting.push(v);
            }
        }
        let chase: Vec<Value> = self
            .followups()?
            .into_iter()
            .filter(|r| r["to"].as_str().is_some_and(|t| t.to_lowercase().contains(&email)))
            .take(5)
            .map(|r| json!({"id": r["id"], "subject": r["subject"], "date": r["date"], "waiting": r["waiting"]}))
            .collect();
        let about: Vec<String> = self
            .profile_items()?
            .into_iter()
            .filter(|e| e.group == "people" && e.email == email)
            .take(3)
            .map(|e| e.text)
            .collect();
        let recent: Vec<Value> = rows.iter().take(5).map(light).collect();
        waiting.truncate(5);
        Ok(json!({"on": true, "about": about, "owner": owner, "recent": recent, "waiting": waiting, "chase": chase}))
    }

    fn fact_action_inner(&self, method: &str, params: &Map<String, Value>) -> AppResult<Value> {
        let a = Args(params);
        match method {
            "memoryProjects" => self.memory_projects(),
            "memoryProject" => self.memory_project(params),
            "memoryFacts" => self.memory_facts(params.get("project").and_then(Value::as_str).unwrap_or_default()),
            "memoryRecent" => Ok(self.memory_recent(params.get("project").and_then(Value::as_str).unwrap_or_default())),
            "memoryCorrect" => self.memory_correct(params),
            "memoryWeek" => Ok(self.memory_week(Self::week_offset(params)?)),
            "memoryWeekBrief" => self.memory_week_brief(Self::week_offset(params)?, a.bool_or("refresh", false)?),
            "memoryPerson" => self.memory_person(params),
            "followups" => Ok(json!(self.followups()?)),
            "followupDismiss" => {
                let mid = params
                    .get("mid")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty() && m.chars().count() <= 200)
                    .ok_or_else(invalid)?;
                let memory = self.memory()?;
                let mut kept: Vec<String> = memory.get::<Vec<String>>("followupDismissed").unwrap_or_default();
                kept.retain(|m| m != mid);
                if !a.bool_or("undo", false)? {
                    kept.push(mid.to_owned());
                }
                let skip = kept.len().saturating_sub(FOLLOWUP_KEEP);
                memory.set("followupDismissed", &kept[skip..])?;
                Ok(json!(self.followups()?.len()))
            }
            "todayWaiting" => {
                let center = self.tasks()?;
                let tasks: Vec<Value> = if center.mode() == "off" {
                    Vec::new()
                } else {
                    let rows = center.overview("open", "")?;
                    rows["rows"].as_array().into_iter().flatten().filter(|t| t["status"] == "受阻").cloned().collect()
                };
                Ok(json!({"mail": self.followups()?, "tasks": tasks}))
            }
            _ => Err(invalid()),
        }
    }

    pub(crate) fn fact_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !FACT_METHODS.contains(&method) {
            return Ok(None);
        }
        self.fact_action_inner(method, params).map(Some)
    }
}
