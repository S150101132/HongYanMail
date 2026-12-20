//! 「关于我 · 资料」：参考资料。AI 从邮件整理（每处改动可撤销），用户写的行和锁定的资料 AI 从不改。

use crate::App;
use crate::memory::now;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_memory::notes::{self, Author, Fields, Gone, MAX_NOTES, Note};
use serde_json::{Map, Value, json};

const NOTE_METHODS: [&str; 7] =
    ["notesList", "noteSave", "noteRemove", "noteState", "noteUndo", "noteStale", "aboutToNote"];

fn invalid() -> AppError {
    AppError::new(ErrorCode::NoteInvalid)
}

/// 删掉或撤销的 AI 资料：同一域名一段时间内不再从邮件建（最多记 100 条）。
fn remember_gone(app: &App, gone: Gone) -> AppResult<()> {
    let memory = app.memory()?;
    let mut list: Vec<Gone> = memory.get("notesGone").unwrap_or_default();
    list.push(gone);
    let skip = list.len().saturating_sub(100);
    memory.set("notesGone", &list[skip..])
}

impl App {
    /// 资料页：当前的和归档的、AI 最近整理（7 天）、开关。
    pub(crate) fn notes_list(&self) -> AppResult<Value> {
        let items = self.note_items();
        let numbered = notes::refs(&items, false);
        let catalog = notes::prompt(&items, &[], &[], false, true);
        let shown = catalog
            .lines()
            .filter(|l| {
                l.strip_prefix("- N").is_some_and(|r| {
                    r.split(' ').next().is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                        && r.contains(' ')
                })
            })
            .count();
        let mut rows: Vec<&Note> = items.iter().collect();
        let key = |n: &Note| {
            (if n.folder.is_empty() { "\u{ffff}".to_owned() } else { n.folder.clone() }, n.title.to_lowercase())
        };
        rows.sort_by_key(|n| key(n));
        let at = now();
        let list: Vec<Value> = rows
            .iter()
            .map(|n| {
                let mut v = notes::view(n, at);
                let reference = numbered.iter().find(|(_, id)| *id == n.id).map(|(r, _)| r.clone()).unwrap_or_default();
                v["ref"] = json!(reference);
                v
            })
            .collect();
        let recent: Vec<Value> = notes::recent(&items, 7.0, at).into_iter().take(100).collect();
        let on = self.prefs().get("notesFromMail").and_then(Value::as_bool).unwrap_or(true);
        Ok(json!({"notes": list, "recent": recent, "cut": notes::current(&items).len().saturating_sub(shown),
            "on": on, "max": MAX_NOTES, "body": notes::BODY}))
    }

    fn note_action_inner(&self, method: &str, params: &Map<String, Value>) -> AppResult<Value> {
        let s = |k: &str| -> AppResult<String> {
            match params.get(k) {
                None | Some(Value::Null) => Ok(String::new()),
                Some(Value::String(v)) => Ok(v.clone()),
                Some(_) => Err(invalid()),
            }
        };
        let flag = |k: &str| -> AppResult<Option<bool>> {
            match params.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Bool(b)) => Ok(Some(*b)),
                Some(_) => Err(invalid()),
            }
        };
        match method {
            "notesList" => {}
            "noteSave" => {
                let text = s("text")?;
                let matches = params.get("match").cloned().unwrap_or(Value::Null);
                if text.chars().count() > notes::BODY * 2 || !(matches.is_null() || matches.is_object()) {
                    return Err(invalid());
                }
                let (id, title, folder, about) = (s("id")?, s("title")?, s("folder")?, s("about")?);
                let fields = Fields { title: &title, folder: &folder, about: &about, matches };
                let saved = self.notes_change(|items| notes::save(&items, &id, &fields, &text, now()))?;
                let mut out = self.notes_list()?;
                out["saved"] = json!(saved.id);
                return Ok(out);
            }
            "noteRemove" => {
                // 只有用户删；AI 从邮件建的，同一域名一段时间内不再建。
                let id = s("id")?;
                let gone = self.notes_change(|items| notes::remove(&items, &id))?;
                if gone.src == "mail" {
                    let domain = gone.matches.domains.first().cloned().unwrap_or_default();
                    remember_gone(self, Gone { title: gone.title, domain, at: now() })?;
                }
            }
            "noteState" => {
                let (archived, locked, checked) =
                    (flag("archived")?, flag("locked")?, flag("checked")?.unwrap_or(false));
                let id = s("id")?;
                self.notes_change(|mut items| {
                    if let Some(on) = archived {
                        items = if on { notes::archive(&items, &id)? } else { notes::unarchive(&items, &id)? };
                    }
                    if let Some(on) = locked {
                        items = notes::lock(&items, &id, on)?;
                    }
                    if checked {
                        items = notes::check(&items, &id, now())?;
                    }
                    Ok((items, ()))
                })?;
            }
            "noteUndo" => {
                let note = s("note")?;
                let logs = params
                    .get("logs")
                    .and_then(Value::as_array)
                    .filter(|l| !l.is_empty() && l.len() <= 40)
                    .ok_or_else(invalid)?;
                let logs: Vec<String> =
                    logs.iter().map(|l| l.as_str().map(str::to_owned).ok_or_else(invalid)).collect::<AppResult<_>>()?;
                let gone = self.notes_change(|mut items| {
                    let mut gone_list = Vec::new();
                    for log in logs.iter().rev() {
                        if !items.iter().any(|n| n.id == note) {
                            break; // 它建的资料在第一次撤销时已经没了。
                        }
                        let (next, gone) = notes::undo(&items, &note, log, now())?;
                        items = next;
                        gone_list.extend(gone.filter(|g| !g.domain.is_empty()));
                    }
                    Ok((items, gone_list))
                })?;
                for g in gone {
                    remember_gone(self, g)?;
                }
                self.bump_feedback(&[("notesUndone", 1)]);
            }
            "noteStale" => {
                let (note, stale) = (s("note")?, s("stale")?);
                let fix = flag("fix")?.unwrap_or(false);
                self.notes_change(|items| {
                    let items = if fix {
                        notes::stale_fix(&items, &note, &stale, now())?
                    } else {
                        notes::stale_drop(&items, &note, &stale)?
                    };
                    Ok((items, ()))
                })?;
            }
            "aboutToNote" => return self.about_to_note(params),
            _ => {}
        }
        self.notes_list()
    }

    /// 从「人」移到资料：勾选的条目作为用户的行加到一份资料（或标题为 title 的新资料），条目变成以前（可恢复）。
    fn about_to_note(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let profile_invalid = || AppError::new(ErrorCode::ProfileInvalid);
        let ids = params
            .get("ids")
            .and_then(Value::as_array)
            .filter(|l| !l.is_empty() && l.len() <= 80)
            .ok_or_else(profile_invalid)?;
        let ids: Vec<String> =
            ids.iter().map(|i| i.as_str().map(str::to_owned).ok_or_else(profile_invalid)).collect::<AppResult<_>>()?;
        let text = |k: &str| match params.get(k) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(v)) => Ok(v.clone()),
            Some(_) => Err(profile_invalid()),
        };
        let (note, title) = (text("note")?, text("title")?);
        let items = self.profile_items()?;
        let moving: Vec<&hy_memory::profile::Entry> =
            items.iter().filter(|e| ids.contains(&e.id) && e.state() == "current").collect();
        if moving.is_empty() {
            return Err(profile_invalid());
        }
        let lines: Vec<Value> = moving
            .iter()
            .map(|e| json!(if e.email.is_empty() { e.text.clone() } else { format!("{}（{}）", e.text, e.email) }))
            .collect();
        let result = self.notes_change(|now_items| {
            let numbered: Vec<(String, String)> =
                if note.is_empty() { Vec::new() } else { vec![("N0".to_owned(), note.clone())] };
            if !note.is_empty() && !notes::current(&now_items).iter().any(|n| n.id == note) {
                return Err(invalid());
            }
            let change = json!({"note": if note.is_empty() { "" } else { "N0" }, "title": title, "add": lines});
            let who = Author { by: "user", mid: "", inside: true, sender: "" };
            let (next, result) = notes::apply(&now_items, &change, &who, &numbered, &[], now());
            if result.note.is_empty() {
                return Err(AppError::new(if result.full == 0 { ErrorCode::NoteInvalid } else { ErrorCode::NoteFull }));
            }
            Ok((next, result))
        })?;
        let at = now();
        let gone: Vec<String> = moving.iter().map(|e| e.id.clone()).collect();
        let updated: Vec<hy_memory::profile::Entry> = items
            .iter()
            .map(|e| {
                let mut e = e.clone();
                if gone.contains(&e.id) {
                    e.state = "past".into();
                    e.until = Some(at);
                }
                e
            })
            .collect();
        self.memory()?.set("profile", &hy_memory::profile::trim_past(updated))?;
        let mut out = self.about_me_view()?;
        out["note"] = json!(result.note);
        out["added"] = json!(result.added);
        Ok(out)
    }

    /// 导入 .md（宿主读文件，只把文字交进来）：一份资料，每行都算用户的。
    pub fn note_import(&self, text: &str) -> AppResult<Value> {
        if text.len() > 64 * 1024 {
            return Err(AppError::new(ErrorCode::NoteImport));
        }
        let made = notes::from_md(text, now()).map_err(|e| {
            AppError::new(if e.code == ErrorCode::NoteFull { ErrorCode::NoteFull } else { ErrorCode::NoteImport })
        })?;
        let id = made.id.clone();
        self.notes_change(|mut items| {
            if notes::current(&items).len() >= MAX_NOTES {
                return Err(AppError::new(ErrorCode::NoteFull));
            }
            items.push(made);
            Ok((items, ()))
        })?;
        let mut out = self.notes_list()?;
        out["saved"] = json!(id);
        Ok(out)
    }

    /// 导出 .md →（文件名，文字）；宿主问存到哪里。
    pub fn note_export(&self, id: &str) -> AppResult<(String, String)> {
        let items = self.note_items();
        let found = items.iter().find(|n| n.id == id).ok_or_else(invalid)?;
        let mut name = String::new();
        for c in found.title.chars() {
            let bad = c.is_whitespace() || r#"\/:*?"<>|"#.contains(c);
            if !(bad && name.ends_with('_')) {
                name.push(if bad { '_' } else { c });
            }
        }
        let name: String = name.trim_matches('_').chars().take(60).collect();
        Ok((format!("{name}.md"), notes::to_md(found)))
    }

    pub(crate) fn note_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !NOTE_METHODS.contains(&method) {
            return Ok(None);
        }
        self.note_action_inner(method, params).map(Some)
    }
}
