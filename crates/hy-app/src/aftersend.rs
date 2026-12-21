//! 发后跟进：服务器收下一封回复或转发之后（立即发、撤销等待后、离线发件箱），「要我做」卡片标已回复、
//! 提示可以关掉的任务、助理起草的信记一条进展待确认。任何一步失败只让那一项为空：信已经发出去了。

use crate::App;
use hy_core::conversation::conversation_key;
use hy_core::error::AppResult;
use hy_mail::draft::Draft;
use hy_tasks::rules::OPEN_STATUSES;
use serde_json::{Value, json};
use std::io::Write;

/// 提示的任务最多几条。
const TASKS_SHOWN: usize = 3;

impl App {
    /// 服务器收下的草稿 → {how, answered, tasks, plan}。
    pub(crate) fn after_send(&self, draft: &Draft) -> Value {
        let mid = draft.source_mid.as_str();
        let how = match (mid.is_empty(), draft.mode == "forward") {
            (true, _) => "",
            (false, true) => "forward",
            (false, false) => "reply",
        };
        let mut after = json!({"how": how, "answered": null, "tasks": [], "plan": null});
        if !mid.is_empty() {
            if quiet(self.understand_answered(mid, how)).is_some_and(|changed| changed) {
                after["answered"] = json!({"mid": mid, "how": how});
            }
            let tasks = quiet(self.tasks_for_reply(mid)).unwrap_or_default();
            after["tasks"] = json!(tasks.into_iter().take(TASKS_SHOWN).collect::<Vec<_>>());
        }
        if !draft.assist_plan.is_empty() {
            after["plan"] = quiet(self.assistant_sent(&draft.assist_plan)).unwrap_or(Value::Null);
        }
        after
    }

    /// 回复后只标「已回复」：回复不等于事情做完，卡片还留在列表里（排在还没回的后面），由用户标已处理。
    fn understand_answered(&self, mid: &str, how: &str) -> AppResult<bool> {
        let Some(memory) = self.understand_on() else { return Ok(false) };
        let Some(mut card) = memory.card(mid) else { return Ok(false) };
        if card["kind"] != "act" || card["sure"] != true || card["done"] == true || card["answered"] == how {
            return Ok(false);
        }
        card["answered"] = json!(how);
        memory.put_card(mid, &card)?;
        Ok(true)
    }

    /// 回复或转发发出后可以提议关掉的未完成任务：关联了这封邮件，或关联了同一会话（去掉 Re:/Fwd: 后主题相同）的邮件。
    /// 从不为这个打开任务中心。
    fn tasks_for_reply(&self, mid: &str) -> AppResult<Vec<Value>> {
        let opened = crate::guard(&self.tasks).is_some() || self.data_dir.join("tasks").exists();
        if !opened || self.usage.is_hidden("tasks.auto_mail") || self.usage.is_hidden("tasks.core") {
            return Ok(Vec::new());
        }
        let center = self.tasks()?;
        let account = self.account()?;
        let subject = account.mail.summary(mid).map(|r| r.subject).unwrap_or_default(); // 含本地存档的。
        let key = conversation_key(&subject);
        let mut ids: Vec<i64> = Vec::new();
        for link in center.store.links(None)? {
            let same = link["mid"].as_str() == Some(mid)
                || (!key.is_empty() && conversation_key(link["subject"].as_str().unwrap_or_default()) == key);
            let task = link["task"].as_i64().unwrap_or(0);
            if same && !ids.contains(&task) {
                ids.push(task);
            }
        }
        let tasks = center.store.tasks();
        Ok(ids
            .into_iter()
            .filter_map(|i| tasks.get(&i))
            .filter(|t| OPEN_STATUSES.contains(&t.status.as_str()))
            .map(|t| json!({"id": t.id, "content": t.content}))
            .collect())
    }
}

/// 一步失败：记一行（只有错误码），结果为空。
fn quiet<T>(step: AppResult<T>) -> Option<T> {
    step.map_err(|e| {
        let _ = writeln!(std::io::stderr(), "after-send step failed: {}", e.code.as_str());
    })
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hy_core::error::{AppError, ErrorCode};
    use std::sync::Arc;

    struct Plain;

    impl hy_vault::Protector for Plain {
        fn protect(&self, plain: &[u8]) -> hy_vault::VaultResult<Vec<u8>> {
            Ok(plain.to_vec())
        }
        fn unprotect(&self, sealed: &[u8]) -> hy_vault::VaultResult<Vec<u8>> {
            Ok(sealed.to_vec())
        }
    }

    /// 每一步失败都只让那一项为空；不是回复也不是助理起草的信，什么都不跟进。
    #[test]
    fn a_failing_step_leaves_only_its_part_empty() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-aftersend");
        let _ = std::fs::remove_dir_all(&dir);
        let connect: crate::online::Connector = Box::new(|_| Err(AppError::new(ErrorCode::NetworkError)));
        let app = App::new(&dir, Arc::new(Plain), connect).unwrap_or_else(|e| panic!("{e}"));
        let plain = Draft::default();
        assert_eq!(app.after_send(&plain), json!({"how": "", "answered": null, "tasks": [], "plan": null}));
        let reply =
            Draft { source_mid: "m1".into(), mode: "forward".into(), assist_plan: "gone".into(), ..Draft::default() };
        assert_eq!(app.after_send(&reply), json!({"how": "forward", "answered": null, "tasks": [], "plan": null}));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
