#![allow(clippy::field_reassign_with_default)] // 假服务器按测试逐项填写，更好读。
//! 收信规则：保存核对、排序、对已有邮件执行与撤销。

mod common;

use common::{Fake, Scratch, folder, mail, ok, summary};
use hy_core::error::{AppResult, ErrorCode};
use hy_core::model::{FolderRole, MessagePage, MessageSummary};
use hy_mail::rules::{RuleServer, Rules};
use hy_protocol::settings::{AutoReply, RuleInput};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct FakeRules {
    rules: Mutex<Vec<Map<String, Value>>>,
    matches: Vec<MessageSummary>,
}

impl RuleServer for FakeRules {
    fn mail_rules(&self) -> AppResult<Vec<Map<String, Value>>> {
        Ok(self.rules.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn add_mail_rule(&self, rule: &Map<String, Value>) -> AppResult<()> {
        let mut rules = self.rules.lock().unwrap_or_else(|e| e.into_inner());
        let mut rule = rule.clone();
        rule.insert("id".into(), json!(rules.len() as i64 + 1));
        rules.push(rule);
        Ok(())
    }
    fn update_mail_rule(&self, _rule: &Value) -> AppResult<()> {
        Ok(())
    }
    fn remove_mail_rule(&self, id: &Value) -> AppResult<()> {
        self.rules.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| r.get("id") != Some(id));
        Ok(())
    }
    fn move_mail_rule(&self, id: &Value, neighbour: &Value) -> AppResult<()> {
        let mut rules = self.rules.lock().unwrap_or_else(|e| e.into_inner());
        let i = rules.iter().position(|r| r.get("id") == Some(id));
        let j = rules.iter().position(|r| r.get("id") == Some(neighbour));
        if let (Some(i), Some(j)) = (i, j) {
            rules.swap(i, j);
        }
        Ok(())
    }
    fn set_mail_rule_disabled(&self, id: &Value, disabled: bool) -> AppResult<()> {
        for r in self.rules.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
            if r.get("id") == Some(id) {
                r.insert("disabled".into(), json!(disabled));
            }
        }
        Ok(())
    }
    fn rule_matches(&self, _id: &Value, _folder_id: &str, offset: i64, _limit: i64) -> AppResult<MessagePage> {
        let items = if offset == 0 { self.matches.clone() } else { Vec::new() };
        Ok(MessagePage { total: Some(self.matches.len() as i64), items })
    }
    fn auto_reply(&self) -> AppResult<AutoReply> {
        Ok(AutoReply::default())
    }
    fn set_auto_reply(&self, view: &AutoReply) -> AppResult<AutoReply> {
        Ok(view.clone())
    }
}

fn input(name: &str) -> RuleInput {
    serde_json::from_value(json!({
        "name": name, "match": "all",
        "conditions": [{"field": "from", "op": "contains", "value": "boss@example.invalid"}],
        "actions": [{"type": "read"}, {"type": "move", "folder": "100"}],
    }))
    .unwrap_or_else(|e| panic!("{e}"))
}

fn setup(scratch: &Scratch, matches: Vec<MessageSummary>) -> (Rules, Arc<hy_mail::Mail>, Arc<Fake>) {
    let mut fake = Fake::default();
    fake.folders
        .insert(String::new(), vec![folder("1", "收件箱", Some(FolderRole::Inbox), 1), folder("100", "老板", None, 0)]);
    let mut inbox = matches.clone();
    if !inbox.iter().any(|m| m.remote_id == "other") {
        inbox.push(summary("other", "1", Some(1)));
    }
    fake.pages.insert("1".into(), inbox);
    let (mail, fake, _) = mail(scratch, fake);
    let mail = Arc::new(mail);
    ok(mail.folders(true));
    let rules = Rules::new(Arc::new(FakeRules { matches, ..FakeRules::default() }), mail.clone());
    (rules, mail, fake)
}

#[test]
fn rules_are_saved_checked_and_reordered() {
    let scratch = Scratch::new("rules");
    let (rules, _, _) = setup(&scratch, Vec::new());
    let (list, first) = ok(rules.save(&input("老板"), None));
    assert_eq!(list.len(), 1);
    assert_eq!(rules.save(&input("老板"), None).err().map(|e| e.code), Some(ErrorCode::RuleNameExists));
    let (_, second) = ok(rules.save(&input("老板2"), None));
    let moved = ok(rules.move_rule(&second, -1));
    assert_eq!(moved.first().map(|r| r.id.clone()), Some(second.clone()));
    assert!(!ok(rules.set_enabled(&first, false)).iter().find(|r| r.id == first).is_some_and(|r| r.enabled));
    assert_eq!(ok(rules.delete(&first)).len(), 1);
    assert_eq!(rules.delete(&json!(99)).err().map(|e| e.code), Some(ErrorCode::InvalidRule));
}

#[test]
fn applying_a_rule_can_be_undone() {
    let scratch = Scratch::new("applyrule");
    let mut hit = summary("m1", "1", Some(1));
    hit.flags.insert("read".into(), false.into());
    let (rules, mail, fake) = setup(&scratch, vec![hit]);
    let (_, id) = ok(rules.save(&input("老板"), None));
    let applied = ok(rules.apply(&id));
    assert_eq!((applied.done, applied.failed), (1, 0));
    let row = mail.cache().summary("m1");
    assert!(row.as_ref().is_some_and(|r| r.fid == "100" && r.flag("read")));
    // 断网时撤销失败，撤销信息保留，可以再试。
    fake.offline.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(rules.undo_apply().err().map(|e| e.code), Some(ErrorCode::NetworkError));
    fake.offline.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(ok(rules.undo_apply()).done, 1);
    let row = mail.cache().summary("m1");
    assert!(row.as_ref().is_some_and(|r| r.fid == "1" && !r.flag("read")));
    assert_eq!(rules.undo_apply().err().map(|e| e.code), Some(ErrorCode::OperationNotAllowed));
}

#[test]
fn a_match_as_large_as_the_inbox_is_not_trusted() {
    let scratch = Scratch::new("unverified");
    let rows = vec![summary("m1", "1", Some(1)), summary("other", "1", Some(1))];
    let (rules, _, _) = setup(&scratch, rows);
    let (_, id) = ok(rules.save(&input("老板"), None));
    assert_eq!(rules.apply(&id).err().map(|e| e.code), Some(ErrorCode::RuleMatchUnverified));
}
