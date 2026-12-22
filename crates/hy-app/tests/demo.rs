//! 演示模式：合成邮箱走一遍日常操作。全程不联网。

#[path = "../../hy-mail/tests/common/mod.rs"]
mod common;

use common::{Identity, Scratch};
use hy_app::{App, demo};
use serde_json::{Map, Value, json};
use std::sync::Arc;

fn call(app: &App, method: &str, args: Value) -> Value {
    app.call(method, args.as_object().unwrap_or(&Map::new())).unwrap_or_else(|e| panic!("{method}: {e:?}"))
}

fn ids(page: &Value) -> Vec<String> {
    let rows = page["rows"].as_array().or_else(|| page["messages"].as_array()).or_else(|| page.as_array());
    rows.into_iter().flatten().filter_map(|r| r["id"].as_str().map(str::to_owned)).collect()
}

fn start(name: &str) -> (App, Scratch) {
    let scratch = Scratch::new(name);
    let app = App::new(&scratch.0, Arc::new(Identity), demo::connector()).unwrap_or_else(|e| panic!("{e:?}"));
    app.login(demo::SERVER, demo::ACCOUNT, "demo", false).unwrap_or_else(|e| panic!("{e:?}"));
    (app, scratch)
}

#[test]
fn demo_mailbox_reads_searches_and_moves() {
    let (app, _scratch) = start("demo-read");
    let folders = call(&app, "folders", json!({}));
    assert_eq!(folders.as_array().map(Vec::len), Some(6), "{folders}");
    let inbox = ids(&call(&app, "messages", json!({"folder_id": "1"})));
    assert_eq!(inbox.len(), 50);
    let open = call(&app, "openMessage", json!({"mid": "demo1"}));
    assert!(open.to_string().contains("支持需求清单.csv"), "{open}");
    assert!(open.to_string().contains("邮箱工作台交互优化"));
    let invite = call(&app, "openMessage", json!({"mid": "demo6"}));
    assert!(invite.to_string().contains("设计评审第二轮"), "{invite}");
    call(&app, "move", json!({"mid": ["demo2"], "folder_id": "4"}));
    assert_eq!(ids(&call(&app, "messages", json!({"folder_id": "4"}))), ["demo2"]);
    assert!(!call(&app, "scheduled", json!({})).to_string().is_empty());
    call(&app, "directory", json!({}));
    call(&app, "rules", json!({}));
    call(&app, "autoReply", json!({}));
}

/// 写一封、发一封：`patch` 改新草稿；返回发送结果。
fn send(app: &App, patch: Value) -> Value {
    let mut value = call(app, "compose", json!({"mode": "new"}));
    for (k, v) in patch.as_object().into_iter().flatten() {
        value[k] = v.clone();
    }
    call(app, "send", json!({"value": value, "hold": false}))
}

#[test]
fn demo_mail_is_sent_plain_and_encrypted_and_can_be_reopened() {
    let (app, _scratch) = start("demo-send");
    let subject = "演示外部邮件";
    let sent = send(
        &app,
        json!({"to": ["partner@external.example"], "subject": subject, "html": "<p>你好，演示</p>", "encrypt": false}),
    );
    assert_eq!(sent["state"], "Accepted", "{sent}");
    let folder = call(&app, "messages", json!({"folder_id": "3"}));
    assert!(folder.to_string().contains(subject), "{folder}");
    let sent =
        send(&app, json!({"to": ["lihua@example.invalid"], "subject": "加密", "html": "<p>密</p>", "encrypt": true}));
    assert_eq!(sent["state"], "Accepted", "{sent}");
    let folder = call(&app, "messages", json!({"folder_id": "3"}));
    assert!(folder.to_string().contains("你好，演示"), "预览用自己的正文：{folder}");
    let sealed = folder["rows"].as_array().and_then(|r| r.iter().find(|r| r["subject"] == "加密")).cloned();
    let opened = call(&app, "openMessage", json!({"mid": sealed.unwrap_or_default()["id"]}));
    assert!(!opened.to_string().contains("<p>密</p>"), "{opened}");
}

#[test]
fn demo_never_touches_the_network() {
    let (app, _scratch) = start("demo-offline");
    app.go_offline();
    let check = call(&app, "networkCheck", json!({}));
    assert_eq!(check["steps"].as_array().map(Vec::len), Some(1), "{check}");
}

#[test]
fn demo_covers_every_side_page() {
    let (app, _scratch) = start("demo-pages");
    call(&app, "folders", json!({}));
    call(&app, "messages", json!({"folder_id": "1"}));
    for method in [
        "scheduled",
        "sharedMailboxes",
        "tags",
        "rules",
        "autoReply",
        "senderLists",
        "personalContacts",
        "listDrafts",
        "outbox",
        "contactsScan",
        "todayWaiting",
        "followups",
        "notesList",
        "tasksStatus",
        "usageReport",
        "aiSettings",
    ] {
        call(&app, method, json!({}));
    }
    let shared = call(&app, "messages", json!({"folder_id": "1@rd"}));
    assert!(shared.to_string().contains("【部门】"), "{shared}");
    let status = call(&app, "deliveryStatus", json!({"mid": "demo121"}));
    assert!(status.to_string().contains("example"), "{status}");
    let found = call(&app, "searchServer", json!({"query": "预算"}));
    assert!(found.to_string().contains("季度预算"), "{found}");
    for i in 0..140 {
        call(&app, "openMessage", json!({"mid": format!("demo{i}")}));
    }
}
