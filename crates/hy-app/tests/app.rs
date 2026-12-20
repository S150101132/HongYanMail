//! 应用门面：登录与快速启动、会话过期重登、被拒的密码不反复试、偏好校正、读信标已读、未知方法拒绝。

#[path = "../../hy-mail/tests/common/mod.rs"]
mod common;

use common::{Fake, Identity, Scratch, folder, ok, summary};
use hy_app::App;
use hy_app::online::{Connector, Server};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::FolderRole;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

impl Server for Fake {
    fn identities(&self) -> AppResult<Vec<String>> {
        Ok(vec!["wang@example.invalid".into(), "alias@example.invalid".into()])
    }
    fn display_name(&self) -> AppResult<String> {
        Ok("王".into())
    }
    fn close(&self) {}
}

struct Setup {
    app: App,
    fake: Arc<Fake>,
    connects: Arc<AtomicUsize>,
    reject: Arc<AtomicBool>,
    _scratch: Scratch,
}

fn setup(name: &str) -> Setup {
    let scratch = Scratch::new(&format!("app-{name}"));
    let mut fake = Fake::default();
    fake.folders.insert(String::new(), vec![folder("1", "收件箱", Some(FolderRole::Inbox), 1)]);
    fake.pages.insert("1".into(), vec![summary("m1", "1", Some(100))]);
    fake.mime.insert(
        "m1".into(),
        b"From: li@example.invalid\r\nSubject: hi\r\nDate: Wed, 02 Dec 2026 07:00:00 +0000\r\n\r\nbody\r\n".to_vec(),
    );
    let fake = Arc::new(fake);
    let (connects, reject) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let (f, c, r) = (fake.clone(), connects.clone(), reject.clone());
    let connect: Connector = Box::new(move |_| {
        c.fetch_add(1, Ordering::SeqCst);
        if r.load(Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::AuthRejected));
        }
        let server: Arc<dyn Server> = f.clone();
        Ok(server)
    });
    let app = ok(App::new(&scratch.0, Arc::new(Identity), connect));
    Setup { app, fake, connects, reject, _scratch: scratch }
}

fn call(app: &App, method: &str, args: Value) -> AppResult<Value> {
    app.call(method, args.as_object().unwrap_or(&Map::new()))
}

#[test]
fn login_then_read_the_inbox_and_open_a_mail() {
    let s = setup("login");
    assert_eq!(ok(call(&s.app, "savedLogin", json!({})))["server"], hy_app::DEFAULT_SERVER);
    let profile = ok(call(
        &s.app,
        "login",
        json!({"server": "", "username": " wang@example.invalid ", "password": "pw", "remember": true}),
    ));
    assert_eq!((profile["account"].as_str(), profile["name"].as_str()), (Some("wang@example.invalid"), Some("王")));
    assert_eq!(profile["identities"], json!(["alias@example.invalid", "wang@example.invalid"]));
    assert_eq!(profile["internalDomains"], json!(["example.invalid"]));
    assert_eq!(
        ok(call(&s.app, "savedLogin", json!({}))),
        json!({"server": hy_app::DEFAULT_SERVER, "username": "wang@example.invalid", "remember": true})
    );
    let folders = ok(call(&s.app, "folders", json!({"refresh": true})));
    assert_eq!(folders[0]["id"], "1");
    let page = ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    assert_eq!(page["rows"][0]["id"], "m1");
    assert_eq!(ok(call(&s.app, "cachedView", json!({"folder_id": "1"})))["rows"][0]["id"], "m1");
    let view = ok(call(&s.app, "openMessage", json!({"mid": "m1"})));
    assert_eq!(
        (view["subject"].as_str(), view["markedRead"].as_bool(), view["flags"]["read"].as_bool()),
        (Some("hi"), Some(true), Some(true))
    );
    assert!(s.fake.calls().iter().any(|c| c.starts_with("flags m1")));
    assert_eq!(call(&s.app, "bogus", json!({})).err().map(|e| e.code), Some(ErrorCode::OperationNotAllowed));
    ok(call(&s.app, "logout", json!({"forget": true})));
    assert_eq!(ok(call(&s.app, "savedLogin", json!({})))["remember"], false);
    assert_eq!(call(&s.app, "folders", json!({})).err().map(|e| e.code), Some(ErrorCode::NotAuthenticated));
}

#[test]
fn fast_start_signs_in_only_when_the_server_is_needed_and_once_after_expiry() {
    let s = setup("fast");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": true})));
    ok(call(&s.app, "logout", json!({})));
    let before = s.connects.load(Ordering::SeqCst);
    let profile = ok(call(&s.app, "autoLogin", json!({})));
    assert_eq!(profile["name"], "王", "the cached identity shows at once");
    assert_eq!(s.connects.load(Ordering::SeqCst), before, "no sign-in before the server is needed");
    ok(call(&s.app, "folders", json!({})));
    assert_eq!(s.connects.load(Ordering::SeqCst), before + 1);
    s.fake.expire.store(true, Ordering::SeqCst);
    ok(call(&s.app, "folders", json!({})));
    assert_eq!(s.connects.load(Ordering::SeqCst), before + 2, "one sign-in again after the session expired");
}

#[test]
fn a_rejected_saved_password_is_not_tried_again() {
    let s = setup("rejected");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": true})));
    ok(call(&s.app, "logout", json!({})));
    ok(call(&s.app, "autoLogin", json!({})));
    s.reject.store(true, Ordering::SeqCst);
    assert_eq!(
        call(&s.app, "messages", json!({"folder_id": "1"})).err().map(|e| e.code),
        Some(ErrorCode::AuthRejected)
    );
    let tried = s.connects.load(Ordering::SeqCst);
    assert_eq!(
        call(&s.app, "messages", json!({"folder_id": "1"})).err().map(|e| e.code),
        Some(ErrorCode::NotAuthenticated)
    );
    assert_eq!(s.connects.load(Ordering::SeqCst), tried);
}

#[test]
fn prefs_keep_known_values_within_limits() {
    let s = setup("prefs");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw"})));
    let prefs = ok(call(
        &s.app,
        "setPrefs",
        json!({"values": {"pollSeconds": 5, "listWidth": 2000, "theme": "dark", "notify": "yes", "colorAccent": "#ABCDEF",
        "undoSeconds": 7, "closeAction": "bogus", "hiddenFolders": ["a", "a", "", 3], "tables": {"theme": "report", "keepColors": "x"}, "unknown": 1}}),
    ));
    assert_eq!(
        (
            prefs["pollSeconds"].as_i64(),
            prefs["listWidth"].as_i64(),
            prefs["theme"].as_str(),
            prefs["notify"].as_bool()
        ),
        (Some(30), Some(900), Some("dark"), Some(true))
    );
    assert_eq!(
        (prefs["colorAccent"].as_str(), prefs["undoSeconds"].as_i64(), prefs["closeAction"].as_str()),
        (Some("#abcdef"), Some(10), Some(""))
    );
    assert_eq!(
        (prefs["hiddenFolders"].clone(), prefs["tables"].clone(), prefs.get("unknown")),
        (json!(["a"]), json!({"theme": "report"}), None)
    );
    assert_eq!(ok(call(&s.app, "prefs", json!({})))["listWidth"], 900);
}

#[test]
fn mail_actions_answer_in_the_shapes_the_page_expects() {
    let s = setup("actions");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw"})));
    ok(call(&s.app, "folders", json!({})));
    ok(call(&s.app, "messages", json!({"folder_id": "1"})));
    assert_eq!(ok(call(&s.app, "setFlags", json!({"mid": "m1", "flagged": true}))), json!({"flagged": true}));
    let many = ok(call(&s.app, "setFlags", json!({"mid": ["m1"], "read": true, "flagged": null})));
    assert_eq!((many["flags"].clone(), many["done"].clone()), (json!({"read": true}), json!(["m1"])));
    assert!(many["folders"].is_array() && many["shared"].is_array());
    assert_eq!(ok(call(&s.app, "searchCapabilities", json!({})))["server"][0], "attachment");
    assert_eq!(ok(call(&s.app, "threadCounts", json!({"ids": ["m1", "zz"]}))), json!({"m1": 1}));
    assert_eq!(
        call(&s.app, "addSenders", json!({"kind": "bogus", "values": []})).err().map(|e| e.code),
        Some(ErrorCode::InvalidSender)
    );
    assert_eq!(ok(call(&s.app, "move", json!({"mid": "m1", "folder_id": "1"}))), json!(true));
}
