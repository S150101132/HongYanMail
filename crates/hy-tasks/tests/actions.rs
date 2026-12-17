//! 任务助手操作的规范化：与原系统 assistant.parse_plan 对同样输入的结果逐字相同。

use hy_tasks::actions;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[test]
fn actions_are_normalized_as_the_original_did() {
    let items = json!([
        {"op": " Progress ", "id": "12", "text": "  做了 #N1 ", "latest": 0, "fields": {"status": "受阻", "owner": "x", "next": 3}},
        {"op": "update", "id": 7.9, "fields": {"due": " 2026-01-01 ", "bogus": "y"}, "note": "n"},
        {"op": "create", "ref": "N2", "fields": {"content": "新"}, "mails": [{"mid": "m1", "subject": null, "date": "2026-03-04 10:00"}, {"subject": "no mid"}]},
        {"op": "cancel", "id": 3, "reason": "r"}, {"op": "reopen", "id": 4, "status": "已完成"}, {"op": "complete", "id": "x"}, {"op": "delete", "id": 1}
    ]);
    let got =
        serde_json::to_string(&actions::check_actions(&items).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_default();
    // Python: json.dumps(assistant.parse_plan(json.dumps({'actions': items}))['actions'], ensure_ascii=False)（去掉空格）
    let want = r#"[{"op":"progress","id":12,"text":"做了 #N1","date":"","latest":true,"fields":{"status":"受阻"}},{"op":"update","id":7,"fields":{"due":"2026-01-01"},"note":"n"},{"op":"create","fields":{"content":"新"},"note":"","ref":"N2","mails":[{"mid":"m1","messageId":"","subject":"","from":"","date":"2026-03-04 10:00","source":""}]},{"op":"cancel","id":3,"reason":"r","date":""},{"op":"reopen","id":4,"status":"进行中","reason":""}]"#;
    let (g, w): (Value, Value) =
        (serde_json::from_str(&got).unwrap_or_default(), serde_json::from_str(want).unwrap_or_default());
    assert_eq!(g, w);
    assert!(actions::check_actions(&json!([])).is_err());
}

#[test]
fn refs_and_source_notes() {
    let a = actions::action(
        &json!({"op": "progress", "id": 1, "text": "#N1 和 #N12 #N123", "fields": {"blockers": "依赖 #N1"}}),
    )
    .unwrap_or_default();
    let ids: BTreeMap<String, i64> = [("N1".to_owned(), 7), ("N12".to_owned(), 8)].into_iter().collect();
    let done = actions::resolve_refs(&a, &ids).unwrap_or_default();
    assert_eq!((done.text(), done.fields()["blockers"].as_str()), ("#7 和 #8 #N123", Some("依赖 #7")));
    let a = actions::action(&json!({"op": "progress", "id": 1, "text": "#N1中文"})).unwrap_or_default();
    assert!(actions::resolve_refs(&a, &BTreeMap::new()).is_none());
    let mail = |mid: &str, subject: &str| -> Map<String, Value> {
        json!({"mid": mid, "subject": subject, "date": "2026-03-04 10:00"}).as_object().cloned().unwrap_or_default()
    };
    let note = actions::source_note(&[mail("m", &"一".repeat(45)), mail("n", "")]);
    assert_eq!(note, format!("（邮件：{}… 等 2 封，03-04）", "一".repeat(40)));
}
