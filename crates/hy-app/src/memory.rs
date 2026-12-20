//! 工作记忆库（每个账号一个 cache/<key>.memory.db）和「关于我」进入 AI 调用的唯一方式。
//! 记忆库打不开时邮件照常用，只有用到它的功能报 MEMORY_UNAVAILABLE。

use crate::{App, guard};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::project::Project;
use hy_memory::notes::{self, Note, Seen};
use hy_memory::profile;
use hy_memory::store::MemoryStore;
use hy_mime::MessageDocument;
use serde_json::Value;
use std::sync::Arc;

/// 一次 AI 调用要带上的「关于我」。
#[derive(Clone, Debug, Default)]
pub(crate) struct About {
    /// 附上项目清单（理解新邮件自己列项目时不附）。
    pub projects: bool,
    /// 行带 A1… 编号（可能提出修改的调用）。
    pub numbered: bool,
    /// 手头邮件里的人和主题：附上命中的资料。
    pub seen: Option<(Vec<String>, String)>,
    pub stable: bool,
    pub attach_bodies: bool,
}

pub(crate) fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl App {
    pub(crate) fn memory(&self) -> AppResult<Arc<MemoryStore>> {
        let account = self.account()?;
        account.memory.clone().map_err(AppError::new)
    }

    /// 任务中心的未完成任务（只在已经打开时；不为这个打开）。
    pub(crate) fn open_tasks(&self) -> Vec<hy_tasks::rules::Task> {
        let Some(center) = guard(&self.tasks).clone() else { return Vec::new() };
        if center.mode() == "off" {
            return Vec::new();
        }
        center.store.tasks().into_values().filter(hy_tasks::rules::Task::is_open).collect()
    }

    /// 项目清单：手动添加的，再加上未完成任务的系统。
    pub(crate) fn projects(&self) -> Vec<Project> {
        let manual: Vec<Project> = self.memory().ok().and_then(|m| m.get("projects")).unwrap_or_default();
        let mut systems: Vec<String> =
            self.open_tasks().iter().map(|t| t.system.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        systems.sort();
        systems.dedup();
        hy_memory::facts::project_list(&manual, &systems)
    }

    pub(crate) fn note_items(&self) -> Vec<Note> {
        self.memory().ok().and_then(|m| m.get::<Value>("notes")).map(|v| notes::notes(&v)).unwrap_or_default()
    }

    /// 改资料：在锁里读、改、写（页面、理解层、问鸿雁都会写）。
    pub(crate) fn notes_change<T>(&self, change: impl FnOnce(Vec<Note>) -> AppResult<(Vec<Note>, T)>) -> AppResult<T> {
        let _one = guard(&self.notes_lock);
        let memory = self.memory()?;
        let items = memory.get::<Value>("notes").map(|v| notes::notes(&v)).unwrap_or_default();
        let (items, out) = change(items)?;
        memory.set("notes", &items)?;
        Ok(out)
    }

    /// 手头邮件给资料匹配用的：除自己以外的所有人、主题。
    pub(crate) fn seen(
        &self,
        documents: &[&MessageDocument],
        addresses: &[String],
        text: &str,
    ) -> (Vec<String>, String) {
        let (own, _) = self.account().map(|a| self.own(&a)).unwrap_or_default();
        let own: Vec<String> = own.iter().map(|a| a.to_lowercase()).collect();
        let mut found: Vec<String> = addresses.to_vec();
        let mut subjects: Vec<String> = if text.is_empty() { Vec::new() } else { vec![text.to_owned()] };
        for doc in documents {
            for key in ["from", "to", "cc"] {
                let joined = doc.headers.get(key).map(|v| v.join(", ")).unwrap_or_default();
                found.extend(hy_core::address::parse_list(&joined).into_iter().map(|m| m.address));
            }
            subjects.push(doc.headers.get("subject").map(|v| v.join(", ")).unwrap_or_default());
        }
        let mut out: Vec<String> = Vec::new();
        for a in found.iter().filter(|a| a.contains('@')).map(|a| a.to_lowercase()) {
            if !own.contains(&a) && !out.contains(&a) {
                out.push(a);
            }
        }
        out.truncate(100);
        (out, subjects.join(" ").chars().take(500).collect())
    }

    /// 「关于我」和资料的文字（没有时为空）；用到的资料记为最近用过。任何一步失败都只是少带，不让 AI 调用失败。
    pub(crate) fn about_text(
        &self,
        about: &About,
        refs: &mut Vec<(String, String)>,
        bodies: &mut Vec<String>,
    ) -> String {
        let Ok(memory) = self.memory() else { return String::new() };
        let entries = memory.get::<Value>("profile").map(|v| profile::entries(&v)).unwrap_or_default();
        let projects = if about.projects { self.projects() } else { Vec::new() };
        let me = profile::prompt(&entries, &projects, about.numbered);
        let items = self.note_items();
        *refs = notes::refs(&items, about.stable);
        let (attached, related) = match &about.seen {
            Some((addresses, text)) => notes::matching(&items, &Seen { addresses, text }),
            None => (Vec::new(), Vec::new()),
        };
        let note_text = notes::prompt(&items, &attached, &related, about.stable, about.attach_bodies);
        if !attached.is_empty() {
            let body = notes::attached_bodies(&items, &attached);
            if !body.is_empty() {
                bodies.push(body);
            }
            let _ = self.notes_change(|now_items| Ok((notes::touch(&now_items, &attached, now()), ())));
        }
        [me, note_text].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n")
    }

    /// 带上「关于我」和资料后的消息。（要资料编号和附上正文的调用——理解新邮件、问鸿雁——接入时另加。）
    pub(crate) fn with_about(&self, messages: Vec<Value>, about: &About) -> Vec<Value> {
        let (mut refs, mut bodies) = (Vec::new(), Vec::new());
        let text = self.about_text(about, &mut refs, &mut bodies);
        hy_ai::material::with_profile(messages, &text)
    }
}

/// 打开账号的工作记忆库；失败时留下错误码（邮件不受影响）。
pub(crate) fn open_store(
    path: &std::path::Path,
    protector: &dyn hy_vault::Protector,
) -> Result<Arc<MemoryStore>, ErrorCode> {
    MemoryStore::open(path, protector).map(Arc::new).map_err(|e| e.code)
}
