//! 规则、标签、自动回复：服务器形状 ↔ 设置页形状（对应原 tests/test_rules_tags*.py）。

mod common;

use common::*;
use hy_core::ErrorCode;
use hy_protocol::Mailbox;
use hy_protocol::settings::*;
use serde_json::{Map, Value, json};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn input(v: Value) -> RuleInput {
    serde_json::from_value(v).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn tag_colours_round_trip_through_the_palette() {
    assert_eq!(tag_color(Some(&json!("3"))), "#30aed5");
    assert_eq!(tag_color(Some(&json!(0))), "#cc0000");
    assert_eq!(tag_color(Some(&json!("#ABCDEF"))), "#abcdef");
    assert_eq!(tag_color(Some(&json!("9"))), PALETTE[0]);
    assert_eq!(tag_color(None), PALETTE[0]);
    assert_eq!(stored_color("#30AED5").ok().as_deref(), Some("3"));
    assert_eq!(stored_color("#123456").ok().as_deref(), Some("#123456"));
    assert_eq!(stored_color("red").err().map(|e| e.code), Some(ErrorCode::InvalidTag));
}

#[test]
fn tags_are_named_after_colour_and_sorted_newest_first() {
    let tags = tags_view(
        &json!([["11", {"color": 0}], ["x18c0f000000", {"color": "#ffa83d", "name": "项目"}], ["19", {}], [""], 5]),
    )
    .unwrap_or_default();
    let ids: Vec<&str> = tags.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["x18c0f000000", "19", "11"]);
    assert_eq!((tags[0].name.as_str(), tags[0].named), ("项目", true));
    assert_eq!((tags[2].name.as_str(), tags[2].named), ("红色标签", false));
    assert!(tags_view(&json!({})).is_err());
    assert_eq!(new_tag_id(&["x10".into()], 16).ok().as_deref(), Some("x11"));
    assert_eq!(clean_tag_name(" 合同 ").ok().as_deref(), Some("合同"));
    assert!(clean_tag_name("a/b").is_err());
}

#[test]
fn rule_view_maps_server_spelling_and_marks_unknown_parts_read_only() {
    let raw = obj(json!({"id": 7, "name": "供应商", "continue": false, "operator": "or", "condictions": [
        {"field": "from", "operator": "=", "operand": "a@x.com, b@y.com", "listOfValues": true},
        {"field": "flags", "operator": "contains", "operand": ["linkAttached", "attached"]},
        {"field": "size", "operator": ">", "operand": 2}],
        "actions": [{"type": "move", "target": 100}, {"type": "flags", "value": {"flagged": true, "label0": 1}},
                    {"type": "tags", "value": ["x1"]}, {"type": "forward", "target": "c@z.com", "keepLocal": true}]}));
    let v = rule_view(&raw);
    assert!(v.editable && v.stop && v.enabled && v.match_mode == "any");
    assert_eq!(
        serde_json::to_value(&v.conditions).unwrap_or_default(),
        json!([
        {"field": "from", "op": "=", "value": "a@x.com,b@y.com"}, {"field": "attachment"},
        {"field": "size", "op": ">", "value": 2048}])
    );
    assert_eq!(
        serde_json::to_value(&v.actions).unwrap_or_default(),
        json!([
        {"type": "move", "folder": "100"}, {"type": "flag"}, {"type": "tag", "tag": "x1"},
        {"type": "forward", "to": "c@z.com"}])
    );
    let mut odd = raw.clone();
    odd.insert("schedule".into(), json!(1));
    assert!(!rule_view(&odd).editable, "unknown key");
    let vip =
        obj(json!({"id": 1, "name": "##VIP", "conditions": [{"field": "from", "operator": "=", "operand": "a@x"}],
        "actions": [{"type": "flags", "value": {"read": true}}]}));
    assert!(!rule_view(&vip).editable);
    assert_eq!(rule_view(&vip).counts.conditions, 1);
}

#[test]
fn rule_server_builds_webmail_shapes_and_validates_targets() {
    let folders = vec!["1".to_owned(), "100".to_owned()];
    let tags = vec!["x1".to_owned()];
    let view = input(json!({"name": " 供应商 ", "match": "any", "stop": true, "conditions": [
        {"field": "from", "op": "=", "value": "a@x.com"}, {"field": "subject", "value": "报价"},
        {"field": "attachment"}, {"field": "size", "op": ">", "value": 1536}],
        "actions": [{"type": "move", "folder": "100"}, {"type": "forward", "to": "c@z.com"}, {"type": "tag", "tag": "x1"}]}));
    let server = rule_server(&view, &folders, &tags, Some(&json!(7))).unwrap_or_default();
    assert_eq!(server["name"], "供应商");
    assert_eq!(
        (server["continue"].clone(), server["operator"].clone(), server["id"].clone()),
        (json!(false), json!("or"), json!(7))
    );
    assert_eq!(server["conditions"][0]["extractAddress"], true);
    assert_eq!(server["conditions"][1]["operator"], "contains");
    assert!(server["conditions"][1].get("forAddress").is_none());
    assert_eq!(server["conditions"][3]["operand"], 2, "1536/1024 rounds half to even");
    assert_eq!(server["actions"][0]["target"], 100);
    assert_eq!(server["actions"][1]["keepLocal"], true);
    for bad in [
        json!({"name": "x", "conditions": [{"field": "from", "value": "a"}], "actions": [{"type": "move", "folder": "9"}]}),
        json!({"name": "x", "conditions": [{"field": "body", "value": "a"}], "actions": [{"type": "read"}]}),
        json!({"name": "x", "conditions": [{"field": "size", "op": ">", "value": 10}], "actions": [{"type": "read"}]}),
        json!({"name": "x", "conditions": [{"field": "from", "value": "a"}], "actions": [{"type": "forward", "to": "nobody"}]}),
        json!({"name": "", "conditions": [{"field": "from", "value": "a"}], "actions": [{"type": "read"}]}),
        json!({"name": "x", "conditions": [], "actions": [{"type": "read"}]}),
    ] {
        assert_eq!(rule_server(&input(bad), &folders, &tags, None).err().map(|e| e.code), Some(ErrorCode::InvalidRule));
    }
}

#[test]
fn same_rule_ignores_list_spelling() {
    let a = rule_view(&obj(json!({"id": 1, "name": "r", "conditions": [
        {"field": "from", "operator": "=", "operand": "Ann <A@x.com>, b@y.com"}], "actions": [{"type": "flags", "value": {"read": true}}]})));
    let b = rule_view(&obj(json!({"id": 2, "name": "r", "conditions": [
        {"field": "from", "operator": "=", "operand": "b@y.com,a@X.com"}], "actions": [{"type": "flags", "value": {"read": true}}]})));
    assert!(same_rule(&a, &b));
    let c = rule_view(&obj(json!({"id": 2, "name": "r", "conditions": [
        {"field": "subject", "operator": "=", "operand": "b@y.com,a@X.com"}], "actions": [{"type": "flags", "value": {"read": true}}]})));
    assert!(!same_rule(&a, &c));
}

#[test]
fn auto_reply_validation_follows_webmail() {
    let base =
        AutoReply {
            enabled: true, text: " 休假 ".into(), start: "2026-12-20 00:00:00".into(), ..AutoReply::default()
        };
    let now = "2026-12-15 10:00:00";
    let attrs = base.to_server(now).unwrap_or_default();
    assert_eq!(
        attrs,
        json!({"autorepmode": 1, "autoreptext": "休假",
        "autorep_condition": {"begintime": "2026-12-20 00:00:00", "endtime": "", "instation": 0}, "autorep_welcometip": 0})
    );
    let code = |r: AutoReply| r.to_server(now).err().map(|e| e.code);
    assert_eq!(code(AutoReply { start: String::new(), ..base.clone() }), Some(ErrorCode::InvalidAutoreply));
    assert_eq!(
        code(AutoReply { end: "2026-12-19 00:00:00".into(), ..base.clone() }),
        Some(ErrorCode::InvalidAutoreply)
    );
    assert_eq!(
        code(AutoReply { start: "2026-12-01 00:00:00".into(), end: "2026-12-10 00:00:00".into(), ..base.clone() }),
        Some(ErrorCode::AutoreplyEnded)
    );
    assert_eq!(code(AutoReply { start: "2026/12/20".into(), ..base.clone() }), Some(ErrorCode::InvalidAutoreply));
    let view = AutoReply::from_server(&json!({"autorepmode": "1", "autoreptext": "t", "time_zone": "GMT+03:00",
        "autorep_condition": {"begintime": "bad", "instation": 1}}));
    assert!(view.enabled && view.internal_only && view.start.is_empty() && view.zone == "GMT+03:00");
}

#[test]
fn rule_calls_send_webmail_payloads() {
    let s_ok = || ok(r#"{"code":"S_OK"}"#);
    let (c, script) =
        client(vec![ok(r#"{"code":"S_OK","var":[{"id":1,"name":"a"}]}"#), s_ok(), s_ok(), s_ok(), s_ok()]);
    assert_eq!(c.mail_rules().map(|r| r.len()).ok(), Some(1));
    c.add_mail_rule(&json!({"name": "a"}).as_object().cloned().unwrap_or_default()).unwrap_or_else(|e| panic!("{e}"));
    c.move_mail_rule(&json!(1), &json!("2")).unwrap_or_else(|e| panic!("{e}"));
    c.set_mail_rule_disabled(&json!(1), true).unwrap_or_else(|e| panic!("{e}"));
    c.remove_mail_rule(&json!(1)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(body(&script, 1), json!({"items": [{"disabled": false, "name": "a"}]}));
    assert_eq!(body(&script, 2), json!({"id": 1, "ref": "2", "value": 0}));
    assert_eq!(body(&script, 3), json!({"items": [{"id": 1, "disabled": true}]}));
    assert_eq!(body(&script, 4), json!({"ids": [1]}));
    assert_eq!(c.remove_mail_rule(&json!(null)).err().map(|e| e.code), Some(ErrorCode::InvalidRule));
}

#[test]
fn message_tags_are_deduplicated_and_bounded() {
    let (c, script) = client(vec![ok(r#"{"code":"S_OK"}"#)]);
    let ids = c.update_message_tags(&["m1".into(), "m1".into(), "m2".into()], &["x1".into()], &[], &Mailbox::own());
    assert_eq!(ids.ok(), Some(vec!["m1".to_owned(), "m2".to_owned()]));
    assert_eq!(body(&script, 0), json!({"ids": ["m1", "m2"], "add": ["x1"]}));
    let none = c.update_message_tags(&["m1".into()], &[], &[], &Mailbox::own());
    assert_eq!(none.err().map(|e| e.code), Some(ErrorCode::InvalidMailAction));
}
