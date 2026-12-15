//! 类型化客户端的行为基线（对应原 test_desktop_adapter_integration / test_desktop_server_semantics 等）。

mod common;

use common::*;
use hy_core::ErrorCode;
use hy_core::model::FolderRole;
use hy_core::search::SearchFilters;
use hy_protocol::http::{Failure, Response};
use hy_protocol::{Coremail, Mailbox};
use serde_json::{Map, Value, json};

fn client(responses: Vec<Result<Response, Failure>>) -> (Coremail, std::sync::Arc<Script>) {
    let folders = ok(r#"{"code":"S_OK","var":[{"id":1,"name":"收件箱","flags":{"system":true}}]}"#);
    let mut all = vec![ok(SIMPLE_FORM), ok("X.s = 'test';"), folders];
    all.extend(responses);
    let script = std::sync::Arc::new(Script { responses: std::sync::Mutex::new(all.into()), ..Script::default() });
    let c = Coremail::login(BASE, "uid", "pw", script.clone()).unwrap_or_else(|e| panic!("{e}"));
    script.requests.lock().unwrap_or_else(|e| e.into_inner()).clear();
    (c, script)
}

fn body(script: &Script, i: usize) -> Value {
    serde_json::from_slice(&requests(script)[i].body).unwrap_or_default()
}

#[test]
fn folders_are_flattened_with_parents_and_only_verified_roles() {
    let (c, _) = client(vec![ok(r#"{"code":"S_OK","var":[
        {"id":1,"name":"收件箱","flags":{"system":true},"stats":{"messageCount":10,"unreadMessageCount":2}},
        {"id":4,"name":"已删除","flags":{"system":true}},
        {"id":3,"name":"已发送","flags":{"system":true}},
        {"id":100,"name":"项目","children":[{"id":101,"name":"子项"}]}]}"#)]);
    let f = c.list_folders(&Mailbox::own()).unwrap_or_default();
    let ids: Vec<&str> = f.iter().map(|x| x.remote_id.as_str()).collect();
    assert_eq!(ids, ["1", "4", "3", "100", "101"]);
    assert_eq!(f[0].role, Some(FolderRole::Inbox));
    assert_eq!(f[0].counts.get("unreadMessageCount"), Some(&json!(2)));
    assert_eq!(f[1].role, Some(FolderRole::Trash));
    assert_eq!(f[2].role, None, "sent is not guessed from its id or name");
    assert_eq!(f[4].parent.as_deref(), Some("100"));
}

#[test]
fn a_failed_first_folder_list_means_rejected_login() {
    let script = std::sync::Arc::new(Script {
        responses: std::sync::Mutex::new(
            vec![ok(SIMPLE_FORM), ok("X.s = 'test';"), ok(r#"{"code":"FA_INVALID_SESSION"}"#)].into(),
        ),
        ..Script::default()
    });
    let err = Coremail::login(BASE, "uid", "pw", script).err().map(|e| e.code);
    assert_eq!(err, Some(ErrorCode::AuthRejected));
}

#[test]
fn list_carries_total_and_summary_fields() {
    let (c, script) = client(vec![ok(r#"{"code":"S_OK","total":57,"var":[
        {"id":"m1","subject":"Weekly","from":["A <a@x.com>","b@y.com"],"to":"me@x.com","date":"2026-10-17 09:00:00",
         "flags":{"read":true,"scheduleDelivery":true},"sentDate":"2026-10-18 12:00:00","size":321,"summary":"hello","tag":["t1",7,{"x":1}]}]}"#)]);
    let page = c.list_messages("1", 0, 50, &Mailbox::parse("@9").unwrap_or_default()).unwrap_or_default();
    assert_eq!(page.total, Some(57));
    let m = &page.items[0];
    assert_eq!(m.sender, "A <a@x.com>, b@y.com");
    assert_eq!(m.schedule_at.as_deref(), Some("2026-10-18T09:00:00Z"));
    assert_eq!(m.tags, ["t1", "7"]);
    assert_eq!(m.size, Some(321));
    assert!(m.flag("read"));
    let b = body(&script, 0);
    assert_eq!(b["fid"], 1);
    assert_eq!(b["mboxa"], "@9");
    assert_eq!(b["summaryWindowSize"], 120);
    assert_eq!(c.list_messages("1", 0, 101, &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::InvalidPage));
}

#[test]
fn reads_retry_network_failures_but_writes_never_do() {
    let (c, script) = client(vec![Err(Failure::Network), Err(Failure::Tls), ok(r#"{"code":"S_OK","var":[]}"#)]);
    assert!(c.list_messages("1", 0, 10, &Mailbox::own()).is_ok());
    assert_eq!(requests(&script).len(), 3);
    let (c, script) = client(vec![Err(Failure::Network)]);
    let mut flags = Map::new();
    flags.insert("read".into(), json!(true));
    assert_eq!(c.set_flags(&["m1".into()], &flags, &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::NetworkError));
    assert_eq!(requests(&script).len(), 1);
}

#[test]
fn flag_updates_return_only_confirmed_ids() {
    let (c, script) = client(vec![ok(r#"{"code":"S_OK","originalMsgInfos":[{"id":"a"}]}"#), ok(r#"{"code":"S_OK"}"#)]);
    let mut flags = Map::new();
    flags.insert("flagged".into(), json!(true));
    let ids = vec!["a".to_owned(), "b".to_owned(), "a".to_owned()];
    assert_eq!(c.set_flags(&ids, &flags, &Mailbox::own()).unwrap_or_default(), ["a"]);
    assert_eq!(body(&script, 0)["ids"], json!(["a", "b"]));
    assert_eq!(c.set_flags(&ids, &flags, &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::MailUpdateUnconfirmed));
    flags.insert("deleted".into(), json!(true));
    assert_eq!(c.set_flags(&ids, &flags, &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::InvalidMailAction));
}

#[test]
fn moves_only_to_known_folders() {
    let (c, script) = client(vec![
        ok(r#"{"code":"S_OK","var":[{"id":1},{"id":7}]}"#),
        ok(r#"{"code":"S_OK","originalMsgInfos":[{"id":"m"}]}"#),
    ]);
    assert_eq!(
        c.move_messages(&["m".into()], "9", &Mailbox::own()).map_err(|e| e.code),
        Err(ErrorCode::InvalidMailAction)
    );
    assert_eq!(c.move_messages(&["m".into()], "7", &Mailbox::own()).unwrap_or_default(), ["m"]);
    assert_eq!(body(&script, 1)["attrs"]["fid"], 7);
}

#[test]
fn search_fields_follow_webmail_form() {
    let f = SearchFilters::parse(
        &json!({"with":"a@x.com","since":"2026-10-01","scope":"subject","folder":"3","unread":true}),
    )
    .unwrap_or_default();
    let (pattern, fields) = Coremail::search_fields("budget", &f);
    assert_eq!(pattern, "");
    let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("dealings"), Some("a@x.com"));
    assert_eq!(get("subject"), Some("budget"));
    assert_eq!(get("sentDate"), Some("2026-10-01:"));
    assert_eq!(get("fid"), Some("3"));
    assert_eq!(get("read"), Some("false"));
}

#[test]
fn search_dates_are_converted_from_the_account_zone() {
    let (c, script) = client(vec![
        ok(r#"{"code":"S_OK","total":1,"var":[{"id":"m","fid":1,"date":"2026-10-17 14:00:00"}]}"#),
        ok(r#"{"code":"S_OK","var":{"time_zone":"Asia/Shanghai"}}"#),
    ]);
    let r = c.search("hello", 0, 20, &SearchFilters::default(), true).unwrap_or_default();
    assert_eq!(r.total, 1);
    assert_eq!(r.messages[0].date_text, "2026-10-17 09:00:00");
    assert_eq!(r.messages[0].folder_id, "1");
    let reqs = requests(&script);
    assert!(reqs[0].url.contains("XT/jsp/mail.jsp?func=searchMessages&sid=test"));
    assert_eq!(String::from_utf8_lossy(&reqs[0].body), "pattern=hello&start=0&limit=20&summaryWindowSize=100");
    assert_eq!(
        c.search("  ", 0, 20, &SearchFilters::default(), false).map_err(|e| e.code),
        Err(ErrorCode::InvalidSearch)
    );
}

#[test]
fn fetched_mail_must_look_like_mail() {
    let (c, _) =
        client(vec![ok("From: a@x.com\r\nX-Other: 1\r\n\r\nbody"), ok("From: a@x.com\r\nSubject: s\r\n\r\nbody")]);
    assert_eq!(c.fetch_mime("m", &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::MessageUnavailable));
    assert!(c.fetch_mime("m", &Mailbox::own()).is_ok());
}

#[test]
fn folder_management_guards() {
    let (c, script) = client(vec![
        ok(
            r#"{"code":"S_OK","var":[{"id":1,"flags":{"system":true}},{"id":7,"name":"A","stats":{"messageCount":2}}]}"#,
        ),
        ok(
            r#"{"code":"S_OK","var":[{"id":1,"flags":{"system":true}},{"id":7,"name":"A","stats":{"messageCount":2}}]}"#,
        ),
        ok(r#"{"code":"S_OK","var":[{"id":1}]}"#),
        ok(r#"{"code":"S_OK","var":12}"#),
        ok(r#"{"code":"S_OK","var":[{"id":1},{"id":12,"name":"新建"}]}"#),
    ]);
    assert_eq!(c.rename_folder("1", "x", &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::SystemFolder));
    assert_eq!(c.delete_folder("7", &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::FolderNotEmpty));
    assert_eq!(c.create_folder(" 新建 ", None, &Mailbox::own()).ok().as_deref(), Some("12"));
    assert_eq!(body(&script, 3)["items"], json!([{"name":"新建","parent":0}]));
    assert_eq!(c.create_folder("a/b", None, &Mailbox::own()).map_err(|e| e.code), Err(ErrorCode::InvalidFolderName));
}

#[test]
fn mailbox_ids_are_validated() {
    assert!(Mailbox::parse("").map(|m| m.is_own()).unwrap_or(false));
    assert!(Mailbox::parse("@dept-01").is_ok());
    for bad in ["dept", "@", "@a/b", "@a b"] {
        assert_eq!(Mailbox::parse(bad).map_err(|e| e.code), Err(ErrorCode::InvalidMailAction), "{bad}");
    }
}
