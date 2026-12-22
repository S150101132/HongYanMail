//! 写信窗口的登记：每封信一个窗口，同一封信只开一个。
//! 页面交来的信先放在这里，窗口的页面载入后来取；页面崩溃重载时再取一次，从存过的草稿接着写。

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;

struct Letter {
    /// 本机草稿编号，和服务器草稿编号（存回服务器后会换）。
    local_id: String,
    server_id: String,
    job: Value,
    taken: bool,
}

/// 开着的写信窗口：编号从 1 起，不重复用。
#[derive(Default)]
pub struct Letters {
    last: u64,
    open: BTreeMap<u64, Letter>,
}

impl Letters {
    /// 登记一封信（`{draft, …}`）→（编号，是不是新开）。已经开着的给原来的编号。
    pub fn open(&mut self, job: &Value) -> (u64, bool) {
        let text = |k: &str| job["draft"][k].as_str().unwrap_or_default().to_owned();
        let (local_id, server_id) = (text("localId"), text("serverDraftId"));
        if let Some(token) = self.find(&local_id).or_else(|| self.find(&server_id)) {
            return (token, false);
        }
        self.last += 1;
        self.open.insert(self.last, Letter { local_id, server_id, job: job.clone(), taken: false });
        (self.last, true)
    }

    /// 本机编号或服务器编号对应的窗口。
    pub fn find(&self, id: &str) -> Option<u64> {
        let same = |l: &Letter| l.local_id == id || l.server_id == id;
        self.open.iter().find(|(_, l)| !id.is_empty() && same(l)).map(|(token, _)| *token)
    }

    /// 窗口的页面来取它的信；`again`：不是第一次取（页面重载过）。
    pub fn take(&mut self, token: u64) -> Option<Value> {
        let letter = self.open.get_mut(&token)?;
        let mut job = letter.job.clone();
        job["again"] = json!(std::mem::replace(&mut letter.taken, true));
        job["draft"]["serverDraftId"] = json!(letter.server_id);
        Some(job)
    }

    pub fn taken(&self, token: u64) -> bool {
        self.open.get(&token).is_some_and(|l| l.taken)
    }

    pub fn set_server_id(&mut self, token: u64, id: &str) {
        if let Some(letter) = self.open.get_mut(&token) {
            id.clone_into(&mut letter.server_id);
        }
    }

    pub fn close(&mut self, token: u64) {
        self.open.remove(&token);
    }
}

static LETTERS: Mutex<Letters> = Mutex::new(Letters { last: 0, open: BTreeMap::new() });

pub fn letters() -> std::sync::MutexGuard<'static, Letters> {
    LETTERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 窗口拿着它；窗口关掉（或没开成）时登记跟着去掉。
pub struct Ticket(pub u64);

impl Drop for Ticket {
    fn drop(&mut self) {
        letters().close(self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_window_for_each_letter() {
        let mut l = Letters::default();
        let a = json!({"draft": {"localId": "a", "subject": "甲"}});
        assert_eq!(l.open(&a), (1, true));
        assert_eq!(l.open(&a), (1, false));
        assert_eq!(l.open(&json!({"draft": {"localId": "b", "serverDraftId": "s1"}})), (2, true));
        // 同一封服务器草稿每次打开都有新的本机编号：按服务器编号认。
        assert_eq!(l.open(&json!({"draft": {"localId": "c", "serverDraftId": "s1"}})), (2, false));
        l.set_server_id(2, "s2");
        assert_eq!((l.find("s1"), l.find("s2"), l.find("")), (None, Some(2), None));
        l.close(1);
        assert_eq!(l.open(&a), (3, true));
    }

    #[test]
    fn a_reloaded_page_is_told_so() {
        let mut l = Letters::default();
        let (token, _) = l.open(&json!({"draft": {"localId": "a"}, "then": {"method": "x"}}));
        assert!(!l.taken(token));
        assert_eq!(l.take(token).map(|j| j["again"].clone()), Some(json!(false)));
        l.set_server_id(token, "s");
        let again = l.take(token).unwrap_or_default();
        assert_eq!((&again["again"], &again["draft"]["serverDraftId"]), (&json!(true), &json!("s")));
        assert!(l.take(99).is_none());
    }
}
