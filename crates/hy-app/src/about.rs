//! 「关于我」页面：四组条目，用户增删改、AI 提议等用户记住、以前的可恢复。AI 从不自己改。

use crate::App;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_memory::profile::{self, CURRENT, Entry, GROUPS, REJECTED};
use serde_json::{Map, Value, json};

const ABOUT_METHODS: [&str; 6] = ["aboutMe", "aboutRemove", "aboutPending", "aboutRestore", "aboutEntry", "aboutAdd"];

fn invalid() -> AppError {
    AppError::new(ErrorCode::ProfileInvalid)
}

fn ids(params: &Map<String, Value>, most: usize) -> AppResult<Vec<String>> {
    let list =
        params.get("ids").and_then(Value::as_array).filter(|l| !l.is_empty() && l.len() <= most).ok_or_else(invalid)?;
    list.iter().map(|i| i.as_str().map(str::to_owned).ok_or_else(invalid)).collect()
}

impl App {
    pub(crate) fn profile_items(&self) -> AppResult<Vec<Entry>> {
        Ok(self.memory()?.get::<Value>("profile").map(|v| profile::entries(&v)).unwrap_or_default())
    }

    fn save_profile(&self, items: &[Entry]) -> AppResult<()> {
        self.memory()?.set("profile", items)
    }

    /// 页面：四组（各有几条太长发不出去）和全部条目。
    pub(crate) fn about_me_view(&self) -> AppResult<Value> {
        let items = self.profile_items()?;
        let fitted = profile::cut(&items, false);
        let groups: Vec<Value> = GROUPS
            .iter()
            .map(|(key, title, _, _)| {
                let left = fitted.iter().find(|f| f.0 == *key).map_or(0, |f| f.2);
                json!({"key": key, "title": title, "left": left})
            })
            .collect();
        let text_of = |id: &Option<String>| {
            id.as_ref().and_then(|i| items.iter().find(|e| &e.id == i)).map(|e| e.text.clone()).unwrap_or_default()
        };
        let entries: Vec<Value> = items
            .iter()
            .map(|e| {
                let until = e
                    .until
                    .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
                    .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                json!({"id": e.id, "group": e.group, "text": e.text, "email": e.email, "by": e.by, "src": e.src,
                    "mid": e.mid.clone().unwrap_or_default(), "state": e.state(), "replaces": text_of(&e.replaces), "until": until})
            })
            .collect();
        Ok(json!({"groups": groups, "entries": entries, "ai": self.ai_client().is_ok()}))
    }

    fn about_action_inner(&self, method: &str, params: &Map<String, Value>) -> AppResult<Value> {
        match method {
            "aboutMe" => {}
            "aboutRemove" => {
                let gone = ids(params, 200)?;
                let items: Vec<Entry> = self.profile_items()?.into_iter().filter(|e| !gone.contains(&e.id)).collect();
                self.save_profile(&items)?;
            }
            "aboutPending" => {
                // 记住，或不用（同样的字以后不再提）。
                let memory = self.memory()?;
                let items = self.profile_items()?;
                let id = params.get("id").and_then(Value::as_str).ok_or_else(invalid)?;
                let found = items.iter().find(|e| e.id == id && e.state() == "pending").cloned().ok_or_else(invalid)?;
                let keep = match params.get("keep") {
                    None => true,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err(invalid()),
                };
                let items = if keep {
                    profile::keep_one(&items, id, "ai")?
                } else {
                    let mut rejected: Vec<String> = memory.get("profileRejected").unwrap_or_default();
                    rejected.push(found.text);
                    let skip = rejected.len().saturating_sub(REJECTED);
                    memory.set("profileRejected", &rejected[skip..])?;
                    items.into_iter().filter(|e| e.id != id).collect()
                };
                self.save_profile(&items)?;
            }
            "aboutRestore" => {
                let id = params.get("id").map_or(Some(""), Value::as_str).ok_or_else(invalid)?;
                self.save_profile(&profile::restore(&self.profile_items()?, id)?)?;
            }
            "aboutEntry" => self.about_entry(params)?,
            "aboutAdd" => {
                // 用户勾选的草稿行：照 AI 写的（by ai）或用户改过的（by user）；已有的跳过。
                let list = params.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
                if list.len() > CURRENT || !list.iter().all(Value::is_object) {
                    return Err(invalid());
                }
                let mut made = Vec::new();
                for e in &list {
                    let by = if e.get("edited") == Some(&Value::Bool(true)) { "user" } else { "ai" };
                    let src =
                        e.get("src").and_then(Value::as_str).filter(|s| ["ref", "mail", "dir", "task"].contains(s));
                    let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default();
                    made.push(profile::entry(s("group"), s("text"), by, src.unwrap_or(""), s("email"), "", "current")?);
                }
                let (items, added) = profile::merged(&self.profile_items()?, made)?;
                self.save_profile(&items)?;
                let mut out = self.about_me_view()?;
                out["added"] = json!(added);
                return Ok(out);
            }
            _ => {}
        }
        self.about_me_view()
    }

    /// 加一条（没有 id）、改或删一条；用户写的、改的归用户。src 'fix' 和 mid：改正那封邮件的卡片时给的理由。
    fn about_entry(&self, params: &Map<String, Value>) -> AppResult<()> {
        let s = |k: &str| -> AppResult<String> {
            match params.get(k) {
                None | Some(Value::Null) => Ok(String::new()),
                Some(Value::String(v)) => Ok(v.clone()),
                Some(_) => Err(invalid()),
            }
        };
        let (id, group, text, email, src, mid) = (s("id")?, s("group")?, s("text")?, s("email")?, s("src")?, s("mid")?);
        let remove = match params.get("remove") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(invalid()),
        };
        let known_mail = || self.account().ok().and_then(|acc| acc.cache.summary(&mid)).is_some();
        if id.chars().count() > 20
            || !["", "fix"].contains(&src.as_str())
            || (!mid.is_empty() && (src != "fix" || !known_mail()))
        {
            return Err(invalid());
        }
        let mut items = self.profile_items()?;
        if id.is_empty() {
            let made = profile::entry(&group, &text, "user", &src, &email, &mid, "current")?;
            items = profile::merged(&items, vec![made])?.0;
        } else {
            let found = items.iter().find(|e| e.id == id).cloned().ok_or_else(invalid)?;
            if remove {
                items.retain(|e| e.id != id);
            } else {
                let group = if group.is_empty() { found.group.clone() } else { group };
                let made = profile::entry(&group, &text, "user", &found.src, &email, "", "current")?;
                for e in &mut items {
                    if e.id == id {
                        *e = Entry { id: id.clone(), ..made.clone() };
                    }
                }
            }
        }
        self.save_profile(&items)
    }

    pub(crate) fn about_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !ABOUT_METHODS.contains(&method) {
            return Ok(None);
        }
        self.about_action_inner(method, params).map(Some)
    }
}
