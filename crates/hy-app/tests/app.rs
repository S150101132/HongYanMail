//! 应用门面：登录与快速启动、会话过期重登、被拒的密码不反复试、偏好校正、读信标已读、未知方法拒绝。

#[path = "../../hy-mail/tests/common/mod.rs"]
mod common;

use common::{Fake, Identity, Scratch, folder, ok, summary};
use hy_app::App;
use hy_app::online::{Connector, Server};
use hy_core::attachment::DraftAttachment;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::{FolderRole, MessagePage, MessageSummary};
use hy_mail::contacts::DirectoryServer;
use hy_mail::rules::RuleServer;
use hy_mail::send::ComposeServer;
use hy_mail::sending::SentServer;
use hy_protocol::client::Mailbox;
use hy_protocol::compose::{ComposeAction, ReplyKind};
use hy_protocol::delivery::{DeliveryRecord, RecallResult};
use hy_protocol::directory::{Candidate, Department, Person, PersonDetails};
use hy_protocol::settings::AutoReply;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// 这些服务器操作在这里的用例里不该被调到：一律报断网。
macro_rules! offline {
    ($( $tr:path { $( fn $name:ident(&self $(, $ty:ty)*) -> $ret:ty; )* } )*) => {
        $( impl $tr for Fake { $( fn $name(&self $(, _: $ty)*) -> $ret { Err(AppError::new(ErrorCode::NetworkError)) } )* } )*
    };
}

offline! {
    ComposeServer {
        fn compose_continue(&self, &Map<String, Value>) -> AppResult<String>;
        fn prepare_reply(&self, &str, ReplyKind, bool, &Mailbox) -> AppResult<String>;
        fn upload_attachment(&self, &str, &DraftAttachment, bool) -> AppResult<Value>;
        fn compose_data_url(&self, &str, &str) -> AppResult<String>;
        fn compose_submit(&self, ComposeAction, &str, &Map<String, Value>) -> AppResult<Value>;
        fn deliver_preencoded(&self, &str, &[(&str, &str)], &str) -> AppResult<Value>;
        fn account_zone(&self) -> AppResult<chrono::FixedOffset>;
    }
    SentServer {
        fn delivery_history(&self, &str, &Mailbox) -> AppResult<Vec<DeliveryRecord>>;
        fn recall(&self, &str) -> AppResult<RecallResult>;
        fn scheduled_messages(&self, i64) -> AppResult<Vec<MessageSummary>>;
        fn unschedule(&self, &str) -> AppResult<String>;
    }
    DirectoryServer {
        fn match_contacts(&self, &str, usize) -> AppResult<Vec<Candidate>>;
        fn directory_tree(&self) -> AppResult<Vec<Department>>;
        fn directory_members(&self, &str) -> AppResult<(Vec<Person>, usize)>;
        fn person_details(&self, &str) -> AppResult<Option<PersonDetails>>;
        fn head_image(&self, &str) -> AppResult<Option<Vec<u8>>>;
        fn personal_contacts(&self) -> AppResult<Vec<Candidate>>;
    }
    RuleServer {
        fn mail_rules(&self) -> AppResult<Vec<Map<String, Value>>>;
        fn add_mail_rule(&self, &Map<String, Value>) -> AppResult<()>;
        fn update_mail_rule(&self, &Value) -> AppResult<()>;
        fn remove_mail_rule(&self, &Value) -> AppResult<()>;
        fn move_mail_rule(&self, &Value, &Value) -> AppResult<()>;
        fn set_mail_rule_disabled(&self, &Value, bool) -> AppResult<()>;
        fn rule_matches(&self, &Value, &str, i64, i64) -> AppResult<MessagePage>;
        fn auto_reply(&self) -> AppResult<AutoReply>;
        fn set_auto_reply(&self, &AutoReply) -> AppResult<AutoReply>;
    }
}

impl Server for Fake {
    fn identities(&self) -> AppResult<Vec<String>> {
        Ok(vec!["wang@example.invalid".into(), "alias@example.invalid".into()])
    }
    fn display_name(&self) -> AppResult<String> {
        Ok("王".into())
    }
    fn close(&self) {}
    fn session(&self) -> Option<Value> {
        Some(json!({"sid": "kept"}))
    }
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
        (view["subject"].as_str(), view["marking"].as_bool(), view["flags"]["read"].as_bool()),
        (Some("hi"), Some(true), Some(true))
    );
    assert!(!s.fake.calls().iter().any(|c| c.starts_with("flags")), "the body does not wait for the server");
    assert_eq!(ok(call(&s.app, "markOpened", json!({"mid": "m1"}))), json!(true));
    assert_eq!(ok(call(&s.app, "markOpened", json!({"mid": "m1"}))), json!(true), "still read, nothing to undo");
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

/// 上次的会话接着用；失效了登录一次；退出登录后不留。
#[test]
fn the_last_session_is_continued_after_a_restart() {
    let s = setup("resume");
    let file = s._scratch.0.join("session.bin");
    let resumer = |fake: &Arc<Fake>| -> hy_app::online::Resumer {
        let fake = fake.clone();
        Box::new(move |_, saved| {
            let server: Arc<dyn Server> = fake.clone();
            (saved["sid"] == "kept").then_some(server)
        })
    };
    s.app.keep_session(resumer(&s.fake));
    let me = json!({"username": "wang@example.invalid", "password": "pw", "remember": true});
    ok(call(&s.app, "login", me));
    assert!(file.exists());
    // 再启动一次：同一个数据目录，会话还在。
    let connects = s.connects.clone();
    let fake = s.fake.clone();
    let connect: Connector = Box::new(move |_| {
        connects.fetch_add(1, Ordering::SeqCst);
        let server: Arc<dyn Server> = fake.clone();
        Ok(server)
    });
    let next = ok(App::new(&s._scratch.0, Arc::new(Identity), connect));
    next.keep_session(resumer(&s.fake));
    let before = s.connects.load(Ordering::SeqCst);
    ok(call(&next, "autoLogin", json!({})));
    ok(call(&next, "folders", json!({})));
    ok(call(&next, "autoLogin", json!({})));
    ok(call(&next, "folders", json!({})));
    assert_eq!(s.connects.load(Ordering::SeqCst), before, "no sign-in while the session lives");
    s.fake.expire.store(true, Ordering::SeqCst);
    ok(call(&next, "folders", json!({})));
    assert_eq!(s.connects.load(Ordering::SeqCst), before + 1, "one sign-in after it expired");
    ok(call(&next, "logout", json!({})));
    assert!(!file.exists());
    // 不保持登录：不存会话。
    ok(call(&next, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    assert!(!file.exists());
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
    // 页面再问一次自动登录：同一个密码不再试，原因留着给登录框。
    ok(call(&s.app, "autoLogin", json!({})));
    assert!(call(&s.app, "messages", json!({"folder_id": "1"})).is_err());
    assert_eq!(s.connects.load(Ordering::SeqCst), tried);
    assert_eq!(s.app.refused().map(|e| e.code), Some(ErrorCode::AuthRejected));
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

/// 缓存的密钥丢了：说清楚，不动原文件；用户同意后旧文件改名留着，新缓存能登录。
#[test]
fn a_locked_cache_is_rebuilt_only_on_request_and_kept_aside() {
    let s = setup("rebuild");
    let args = json!({"username": "wang@example.invalid", "password": "pw"});
    ok(call(&s.app, "login", args.clone()));
    assert_eq!(
        ok(call(&s.app, "rebuildCache", json!({"server": hy_app::DEFAULT_SERVER, "username": "wang@example.invalid"}))),
        false
    );
    ok(call(&s.app, "logout", json!({})));
    let dir = s._scratch.0.join("cache");
    let names = || -> Vec<String> {
        std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{e}"))
            .flatten()
            .map(|f| f.file_name().to_string_lossy().into_owned())
            .collect()
    };
    for name in names().iter().filter(|n| n.contains("key") && !n.contains("memory") && !n.contains("archive")) {
        std::fs::remove_file(dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
    }
    let locked = call(&s.app, "login", args.clone()).err().map(|e| e.code);
    assert_eq!(locked, Some(ErrorCode::CacheLocked), "{:?}", names());
    let who = json!({"server": hy_app::DEFAULT_SERVER, "username": "wang@example.invalid"});
    assert_eq!(ok(call(&s.app, "rebuildCache", who)), true);
    assert!(names().iter().any(|n| n.contains(".db.locked-")));
    ok(call(&s.app, "login", args));
}

/// 开机启动听注册表的：公司策略不许改时，界面看到的是真实状态。
#[test]
fn autostart_follows_the_registry_not_the_account() {
    struct Fixed(bool);
    impl hy_app::prefs::Autostart for Fixed {
        fn enabled(&self) -> bool {
            self.0
        }
        fn set(&self, _: bool) -> bool {
            self.0
        }
    }
    let s = setup("autostart");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw"})));
    s.app.set_autostart(Box::new(Fixed(false)));
    let set = ok(call(&s.app, "setPrefs", json!({"values": {"autostart": true}})));
    assert_eq!(set["autostart"], false);
    s.app.set_autostart(Box::new(Fixed(true)));
    assert_eq!(ok(call(&s.app, "prefs", json!({})))["autostart"], true);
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

#[test]
fn compose_save_hold_and_undo_a_send() {
    let s = setup("compose");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw"})));
    ok(call(&s.app, "setPrefs", json!({"values": {"signature": "<p>王</p>", "undoSeconds": 10}})));
    let new = ok(call(&s.app, "compose", json!({"mode": "new"})));
    assert_eq!(new["fromChoices"], json!(["alias@example.invalid", "wang@example.invalid"]));
    assert!(new["html"].as_str().unwrap_or_default().ends_with("<div class=\"hy-signature\"><p>王</p></div>"));
    ok(call(&s.app, "folders", json!({})));
    ok(call(&s.app, "messages", json!({"folder_id": "1"})));
    let reply = ok(call(&s.app, "compose", json!({"mode": "reply", "mid": "m1"})));
    assert_eq!(
        (reply["to"].clone(), reply["subject"].as_str(), reply["replySourceId"].as_str()),
        (json!(["li@example.invalid"]), Some("Re: hi"), Some("m1"))
    );
    let mut value = new.clone();
    value["subject"] = json!("周报");
    let saved = ok(call(&s.app, "saveDraft", json!({"value": value})));
    assert_eq!(saved["revision"], 1);
    value["revision"] = saved["revision"].clone(); // 页面每次保存后记下新版本号。
    assert_eq!(ok(call(&s.app, "listDrafts", json!({})))[0]["subject"], "周报");
    assert_eq!(
        call(&s.app, "send", json!({"value": value, "hold": true})).err().map(|e| e.code),
        Some(ErrorCode::RecipientRequired)
    );
    value["to"] = json!(["li@example.invalid"]);
    let held = ok(call(&s.app, "send", json!({"value": value, "hold": true})));
    assert_eq!((held["state"].as_str(), held["delayMs"].as_u64()), (Some("Held"), Some(10_000)));
    assert_eq!(ok(call(&s.app, "heldSends", json!({})))[0]["subject"], "周报");
    let back = ok(call(&s.app, "cancelSend", json!({"local_id": value["localId"]})));
    assert_eq!((back["subject"].as_str(), back["to"].clone()), (Some("周报"), json!(["li@example.invalid"])));
    assert_eq!(call(&s.app, "releaseSend", json!({})).err().map(|e| e.code), Some(ErrorCode::OperationNotAllowed));
    let restored = ok(call(&s.app, "restoreDraft", json!({"local_id": value["localId"]})));
    assert_eq!(restored["revision"], 2);
}

#[test]
fn contacts_and_recipient_groups() {
    let s = setup("people");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw"})));
    ok(call(&s.app, "folders", json!({})));
    ok(call(&s.app, "messages", json!({"folder_id": "1"})));
    let found = ok(call(&s.app, "suggest", json!({"query": "li@"})));
    assert_eq!((found[0]["email"].as_str(), found[0]["source"].as_str()), (Some("li@example.invalid"), Some("recent")));
    let group = ok(call(
        &s.app,
        "saveRecipientGroup",
        json!({"value": {"id": null, "name": "项目组", "members": [{"email": "li@example.invalid", "field": "cc"}, "zh@example.invalid"]}}),
    ));
    assert_eq!(group["members"].as_array().map(Vec::len), Some(2));
    let applied =
        ok(call(&s.app, "applyRecipientGroups", json!({"group_ids": [group["id"]], "to": ["zh@example.invalid"]})));
    assert_eq!(
        (applied["to"].clone(), applied["cc"].clone(), applied["added"].as_u64()),
        (json!(["zh@example.invalid"]), json!(["li@example.invalid"]), Some(1))
    );
    assert_eq!(ok(call(&s.app, "messageRecipients", json!({"mid": "m1"}))), json!([]));
    assert_eq!(ok(call(&s.app, "deleteRecipientGroup", json!({"group_id": group["id"]}))), json!([]));
}

#[test]
fn poll_reports_new_unread_mail_after_the_first_sync() {
    let s = setup("poll");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw"})));
    ok(call(&s.app, "folders", json!({})));
    let first = ok(call(&s.app, "poll", json!({})));
    assert_eq!(
        (first["inbox"].as_str(), first["new"].clone(), first["rows"][0]["id"].as_str()),
        (Some("1"), json!([]), Some("m1"))
    );
    let opened = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = opened.clone();
    s.app.set_opener(Box::new(move |p| {
        seen.lock().unwrap_or_else(|e| e.into_inner()).push(p.to_path_buf());
        Ok(())
    }));
    assert_eq!(ok(call(&s.app, "encryptionCheck", json!({"recipients": []}))), json!({"missing": [], "covered": []}));
}

/// 任务中心经应用层：试导入后可建任务、完成时带上可继续的受阻任务、关联当前邮件、邮件旁的 #编号。
#[test]
fn tasks_go_through_the_app_and_link_the_open_mail() {
    let s = setup("tasks");
    let folder = s._scratch.0.join("任务");
    ok(std::fs::create_dir_all(&folder).map_err(|_| AppError::new(ErrorCode::Internal)));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hy-tasks/tests/fixtures/books/default");
    for f in [hy_tasks::transfer::OPEN_FILE, hy_tasks::transfer::DONE_FILE] {
        ok(std::fs::copy(fixture.join(f), folder.join(f)).map_err(|_| AppError::new(ErrorCode::Internal)));
    }
    let refused = call(&s.app, "taskCreate", json!({"fields": {"content": "x"}}));
    assert_eq!(refused.err().map(|e| e.code), Some(ErrorCode::TaskNotImported));
    ok(call(&s.app, "tasksSetFolder", json!({"folder": folder.to_string_lossy()})));
    ok(call(&s.app, "tasksImport", json!({"mode": "trial"})));
    let created = ok(call(&s.app, "taskCreate", json!({"fields": {"content": "写周报"}})));
    let id = created["ids"][0].as_i64().unwrap_or_default();
    assert!(id > 0, "{created}");

    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "openMessage", json!({"mid": "m1"})));
    ok(call(&s.app, "taskLink", json!({"id": id, "mid": "m1"})));
    assert_eq!(ok(call(&s.app, "tasksMailIndex", json!({})))["m1"], json!([id]));

    let got = ok(call(&s.app, "taskGet", json!({"id": id})));
    assert_eq!(got["newMails"], json!([]));
    assert!(got["relations"].is_object(), "{got}");
    let rev = got["rev"].clone();
    assert!(rev.is_i64(), "{got}");
    let overview = ok(call(&s.app, "tasksOverview", json!({"view": "open"})));
    let row = overview["rows"].as_array().and_then(|r| r.iter().find(|r| r["id"] == id)).cloned().unwrap_or_default();
    assert_eq!(row["newMail"], 0, "{overview}");

    let done = ok(call(&s.app, "taskComplete", json!({"id": id, "rev": rev})));
    assert_eq!(done["unblocked"], json!([]), "{done}");
    assert!(ok(call(&s.app, "taskStory", json!({"id": id})))["steps"].is_array());
}

/// 发送前检查不需要登录；参数类型不对时是固定错误码。
#[test]
fn precheck_flags_a_greeting_and_rejects_bad_input() {
    let s = setup("precheck");
    let got =
        ok(call(&s.app, "precheck", json!({"text": "张三：你好", "to": [{"name": "李四", "email": "li@x.invalid"}]})));
    assert!(got["issues"].as_array().is_some_and(|i| !i.is_empty()), "{got}");
    let bad = call(&s.app, "precheck", json!({"text": 3}));
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::AiInvalidInput));
}

/// 固定回答的 AI 服务。
struct Answer;

impl hy_llm::Http for Answer {
    fn send(
        &self,
        _: &str,
        _: &str,
        _: &[(&str, &str)],
        _: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn std::io::Read + Send>), hy_llm::Failure> {
        let body =
            json!({"choices": [{"message": {"content": "好"}}], "usage": {"prompt_tokens": 7, "completion_tokens": 1}});
        Ok((200, Box::new(std::io::Cursor::new(body.to_string().into_bytes()))))
    }
}

/// AI 设置：没 Key 时先说没设置；各服务商的 Key 分开保存；测试一次计入本月用量；加密邮件设置校验。
#[test]
fn ai_settings_keep_a_key_per_service_and_count_usage() {
    let s = setup("ai");
    s.app.set_ai_http(Arc::new(Answer));
    assert_eq!(call(&s.app, "aiTest", json!({})).err().map(|e| e.code), Some(ErrorCode::AiNotConfigured));
    let set = ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    assert_eq!((set["hasKey"].as_bool(), set["actions"].as_bool()), (Some(true), Some(true)));
    let gemini = hy_llm::GEMINI_BASE_URL;
    assert_eq!(ok(call(&s.app, "setAiSettings", json!({"base_url": gemini})))["hasKey"], false);
    ok(call(&s.app, "setAiSettings", json!({"key": "gm-key-000002"})));
    let back = ok(call(&s.app, "setAiSettings", json!({"base_url": hy_llm::DEFAULT_BASE_URL})));
    assert_eq!(back["hasKey"], true, "{back}");
    let tested = ok(call(&s.app, "aiTest", json!({})));
    assert_eq!(tested["usage"], json!({"tokens": 8, "calls": 1}));
    assert_eq!(ok(call(&s.app, "cancelAi", json!({}))), json!(true));

    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let enc = ok(call(&s.app, "setAiEncrypted", json!({"allow": true, "senders": [" Boss@X.invalid ", "@y.invalid"]})));
    assert_eq!(enc, json!({"allow": true, "folders": [], "senders": ["boss@x.invalid", "@y.invalid"]}));
    let bad = call(&s.app, "setAiEncrypted", json!({"senders": ["no at"]}));
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::UnderstandInvalid));
    assert_eq!(ok(call(&s.app, "aiEncrypted", json!({})))["allow"], true);
}

/// AI 服务按顺序给出的回答。
struct Replies(std::sync::Mutex<Vec<String>>);

impl hy_llm::Http for Replies {
    fn send(
        &self,
        _: &str,
        _: &str,
        _: &[(&str, &str)],
        _: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn std::io::Read + Send>), hy_llm::Failure> {
        let next = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(0);
        let body = json!({"choices": [{"message": {"content": next}}], "usage": {"total_tokens": 10}});
        Ok((200, Box::new(std::io::Cursor::new(body.to_string().into_bytes()))))
    }
}

/// 总结这封：没下载的邮件不去下载；总结留在本机，再问直接给；回复方向只认邮件里写出的地址。
#[test]
fn summarize_and_reply_ideas_use_the_opened_mail() {
    let s = setup("summary");
    let answers = vec![
        json!({"conclusion": "要开会", "points": ["周三"], "actions": [], "for_me": false, "who": ""}).to_string(),
        json!({"ideas": [{"label": "同意", "hint": "确认参加"}, {"label": "转给", "hint": "x", "to": "nobody@else.invalid"}]})
            .to_string(),
    ];
    s.app.set_ai_http(Arc::new(Replies(std::sync::Mutex::new(answers))));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    let unopened = call(&s.app, "summarize", json!({"mid": "m1"}));
    assert_eq!(unopened.err().map(|e| e.code), Some(ErrorCode::AiMailUnavailable));
    ok(call(&s.app, "openMessage", json!({"mid": "m1"})));
    let first = ok(call(&s.app, "summarize", json!({"mid": "m1"})));
    assert_eq!((first["conclusion"].as_str(), first["encrypted"].as_bool()), (Some("要开会"), Some(false)), "{first}");
    assert_eq!(ok(call(&s.app, "summarize", json!({"mid": "m1"})))["cached"], true);
    let ideas = ok(call(&s.app, "replyIdeas", json!({"mid": "m1"})));
    assert_eq!(ideas["ideas"][0]["label"], "同意", "{ideas}");
    assert!(ideas["ideas"][1].get("to").is_none(), "{ideas}");
}

/// 流式回答的 AI 服务：两段文字。
struct Streamed;

impl hy_llm::Http for Streamed {
    fn send(
        &self,
        _: &str,
        _: &str,
        _: &[(&str, &str)],
        _: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn std::io::Read + Send>), hy_llm::Failure> {
        let piece = |t: &str| format!("data: {}\n\n", json!({"choices": [{"delta": {"content": t}}]}));
        let body = format!("{}{}data: [DONE]\n\n", piece("好的，"), piece("我参加。"));
        Ok((200, Box::new(std::io::Cursor::new(body.into_bytes()))))
    }
}

/// 起草回复：文字以 aiStream 事件陆续发给页面，最后整段给回。
#[test]
fn draft_reply_streams_to_the_page() {
    let s = setup("draft-reply");
    s.app.set_ai_http(Arc::new(Streamed));
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let sink = seen.clone();
    s.app.set_events(Box::new(move |name, value| {
        if name == "aiStream" && value["req"] == "r1" {
            sink.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push_str(value["delta"].as_str().unwrap_or_default());
        }
    }));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "openMessage", json!({"mid": "m1"})));
    let got = ok(call(&s.app, "draftReply", json!({"mid": "m1", "idea": "同意", "req": "r1"})));
    assert_eq!(got["text"], "好的，我参加。");
    assert_eq!(*seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner), "好的，我参加。");
}

/// 会话总结：一封邮件不算会话；状态列出要用的和还没下载的。
#[test]
fn a_single_mail_is_not_a_thread() {
    let s = setup("thread-ai");
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    let status = ok(call(&s.app, "threadAiStatus", json!({"mid": "m1"})));
    assert_eq!(status, json!({"ids": ["m1"], "missing": ["m1"], "encrypted": 0, "leftOut": 0}));
    let one = call(&s.app, "summarizeThread", json!({"mid": "m1"}));
    assert_eq!(one.err().map(|e| e.code), Some(ErrorCode::AiNotAThread));
}

/// 口述成信：不需要邮件也能写；收件人格式不对是固定码。表格整理：输入不对时不发给 AI。
#[test]
fn write_from_note_and_style_tables_check_their_input() {
    let s = setup("note-write");
    s.app.set_ai_http(Arc::new(Streamed));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let got = ok(call(
        &s.app,
        "writeFromNote",
        json!({"note": "告诉李四周三开会", "to": [{"name": "李四", "email": "li@example.invalid"}], "req": "w"}),
    ));
    assert_eq!(got["text"], "好的，我参加。");
    let bad = call(&s.app, "writeFromNote", json!({"note": "x", "to": "li"}));
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::AiInvalidInput));
    assert!(call(&s.app, "styleTables", json!({"tables": "nope"})).is_err());
}

/// 关于我：加、改、批量加（已有的跳过）、删；格式不对是 PROFILE_INVALID。
#[test]
fn about_me_entries_are_the_users() {
    let s = setup("about");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let added = ok(call(&s.app, "aboutEntry", json!({"group": "role", "text": "  负责 BI  报表 "})));
    let entry = added["entries"][0].clone();
    assert_eq!(
        (entry["text"].as_str(), entry["by"].as_str(), entry["state"].as_str()),
        (Some("负责 BI 报表"), Some("user"), Some("current"))
    );
    assert_eq!(added["groups"].as_array().map(Vec::len), Some(4));
    let id = entry["id"].as_str().unwrap_or_default().to_owned();
    let changed = ok(call(&s.app, "aboutEntry", json!({"id": id, "text": "负责 BI 和 CRM"})));
    assert_eq!(changed["entries"][0]["id"], id.as_str());
    let more = ok(call(
        &s.app,
        "aboutAdd",
        json!({"entries": [{"group": "role", "text": "负责BI和CRM"}, {"group": "ways", "text": "先邮件后电话"}]}),
    ));
    assert_eq!(more["added"], 1, "{more}");
    let bad = call(&s.app, "aboutEntry", json!({"group": "nope", "text": "x"}));
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::ProfileInvalid));
    let left = ok(call(&s.app, "aboutRemove", json!({"ids": [id]})));
    assert_eq!(left["entries"].as_array().map(Vec::len), Some(1));
}

/// 资料：新建、锁定、删除；从「人」移到资料后条目变成以前。
#[test]
fn notes_are_saved_and_people_move_into_them() {
    let s = setup("notes");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let saved = ok(call(&s.app, "noteSave", json!({"title": "客户 A", "text": "联系人张三\n每周例会"})));
    let id = saved["saved"].as_str().unwrap_or_default().to_owned();
    assert_eq!(saved["notes"].as_array().map(Vec::len), Some(1), "{saved}");
    assert_eq!(saved["notes"][0]["ref"], "N1");
    ok(call(&s.app, "noteState", json!({"id": id, "locked": true})));
    let person =
        ok(call(&s.app, "aboutEntry", json!({"group": "people", "text": "李四是客户 PM", "email": "li@x.invalid"})));
    let pid = person["entries"][0]["id"].clone();
    let moved = ok(call(&s.app, "aboutToNote", json!({"ids": [pid], "note": id})));
    assert_eq!((moved["added"].as_u64(), moved["entries"][0]["state"].as_str()), (Some(1), Some("past")), "{moved}");
    assert_eq!(ok(call(&s.app, "noteRemove", json!({"id": id})))["notes"], json!([]));
    assert_eq!(
        call(&s.app, "noteState", json!({"id": "x", "locked": "yes"})).err().map(|e| e.code),
        Some(ErrorCode::NoteInvalid)
    );
}

/// 功能表和方法表与原系统一字不差；主动调用计数，试隐藏可撤回，导出有周报。
#[test]
fn usage_counts_active_calls_and_hides_features() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/usage_features.json")).unwrap_or_else(|e| panic!("{e}"));
    let features: Vec<Value> = hy_app::usage::FEATURES.iter().map(|f| json!([f.0, f.1, f.2, f.3, f.4])).collect();
    assert_eq!(json!(features), fixture["features"]);
    for (method, feature) in fixture["methods"].as_object().cloned().unwrap_or_default() {
        assert_eq!(hy_app::usage::resolve_feature(&method, &Map::new()), feature.as_str(), "{method}");
    }
    let s = setup("usage");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "notesList", json!({})));
    let report = ok(call(&s.app, "usageReport", json!({})));
    let notes =
        report["items"].as_array().and_then(|i| i.iter().find(|x| x["id"] == "ai.notes").cloned()).unwrap_or_default();
    assert_eq!((notes["total"].as_i64(), notes["tier"].as_str()), (Some(1), Some("low")), "{notes}");
    let hidden = ok(call(&s.app, "setFeatureHidden", json!({"feature_id": "ai.notes", "hidden": true})));
    assert_eq!(hidden["counts"]["hidden"], 1);
    assert!(call(&s.app, "setFeatureHidden", json!({"feature_id": "nope", "hidden": true})).is_err());
    let (name, text) = s.app.usage_export();
    assert!(name.starts_with("hongyan-usage-") && text.contains("当前「试隐藏」验证中"), "{text}");
    let saved = std::fs::read_to_string(s.app.data_dir.join("usage.json")).unwrap_or_default();
    assert!(saved.contains("\"ai.notes\"") && !saved.contains("wang@"), "{saved}");
}

/// 工作记忆：项目清单加、改名（旧名成别名）、挂到项目下；理解层关着时本周、在等别人为空。
#[test]
fn memory_projects_and_waiting() {
    let s = setup("facts");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "memoryProject", json!({"name": "鸿雁", "role": "own"})));
    ok(call(&s.app, "memoryProject", json!({"name": "门户"})));
    let renamed = ok(call(&s.app, "memoryProject", json!({"name": "鸿雁", "rename": "HY"})));
    assert_eq!(
        (renamed[0]["name"].as_str(), renamed[0]["aliases"][0].as_str()),
        (Some("HY"), Some("鸿雁")),
        "{renamed}"
    );
    let nested = ok(call(&s.app, "memoryProject", json!({"name": "门户", "parent": "hy"})));
    assert_eq!((nested[0]["systems"].as_u64(), nested[1]["parent"].as_str()), (Some(1), Some("HY")), "{nested}");
    let bad = call(&s.app, "memoryProject", json!({"name": "HY", "parent": "门户"}));
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::MemoryInvalid));
    let facts = ok(call(&s.app, "memoryFacts", json!({"project": "鸿雁"})));
    assert_eq!((facts["project"].as_str(), facts["systems"][0].as_str()), (Some("HY"), Some("门户")), "{facts}");
    assert_eq!(
        call(&s.app, "memoryFacts", json!({"project": "无"})).err().map(|e| e.code),
        Some(ErrorCode::MemoryNotFound)
    );
    assert_eq!(ok(call(&s.app, "memoryWeek", json!({})))["from"], "");
    ok(call(&s.app, "setPrefs", json!({"values": {"understand": "on"}})));
    let week = ok(call(&s.app, "memoryWeek", json!({"offset": 1})));
    assert_eq!(week["from"].as_str().map(str::len), Some(10), "{week}");
    assert_eq!(ok(call(&s.app, "followupDismiss", json!({"mid": "m1"}))), json!(0));
    assert_eq!(ok(call(&s.app, "memoryPerson", json!({"email": "li@x.invalid"})))["on"], true);
    assert_eq!(ok(call(&s.app, "todayWaiting", json!({})))["mail"], json!([]));
}

/// 理解层：打开后待读队列有收件箱的邮件，下载正文后不再缺；规则、改正、清除。
#[test]
fn understand_queue_rules_and_status() {
    let s = setup("understand");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "folders", json!({})));
    let page = ok(call(&s.app, "messages", json!({"folder_id": "1"})));
    assert_eq!(page["rows"][0]["ts"].as_f64().map(|t| t > 1.7e9), Some(true), "{page}");
    assert_eq!(ok(call(&s.app, "understandPending", json!({})))["ids"], json!([]));
    let status = ok(call(&s.app, "setUnderstand", json!({"state": "on"})));
    assert_eq!((status["state"].as_str(), status["available"].as_bool()), (Some("on"), Some(true)), "{status}");
    let pending = ok(call(&s.app, "understandPending", json!({})));
    assert_eq!(
        (pending["ids"].clone(), pending["missing"].clone(), pending["left"].as_u64()),
        (json!(["m1"]), json!(["m1"]), Some(1))
    );
    assert_eq!(ok(call(&s.app, "understandFetch", json!({"ids": ["m1"]}))), json!(0));
    assert_eq!(ok(call(&s.app, "understandPending", json!({})))["missing"], json!([]));
    assert_eq!(ok(call(&s.app, "understandCards", json!({"ids": ["m1"]}))), json!({}));
    let added = ok(call(&s.app, "understandAddRule", json!({"sender": "LI@example.invalid", "kind": "ignore"})));
    assert_eq!((added["rule"]["sender"].as_str(), added["changed"].as_u64()), (Some("li@example.invalid"), Some(0)));
    assert_eq!(ok(call(&s.app, "understandRules", json!({}))).as_array().map(Vec::len), Some(1));
    let missing = call(&s.app, "understandCorrect", json!({"mid": "m1", "kind": "act"}));
    assert_eq!(missing.err().map(|e| e.code), Some(ErrorCode::UnderstandNotFound));
    assert_eq!(ok(call(&s.app, "understandView", json!({"kind": "act"})))["total"], 0);
    assert_eq!(ok(call(&s.app, "understandClear", json!({})))["rules"], 0);
    assert!(call(&s.app, "setUnderstand", json!({"state": "maybe"})).is_err());
}

/// 理解新邮件：AI 卡片存下，事实进工作记忆，关于用户的事在「关于我」里等确认；坏回答修一次。
#[test]
fn understand_mail_keeps_the_card_facts_and_ideas() {
    let s = setup("understand-mail");
    let card = json!({"kind": "act", "sure": true, "gist": "周三开会", "tag": "会议", "ask": "确认参会", "due": "2026-12-25",
        "project": "HY", "facts": [{"project": "HY", "type": "date", "text": "周三开评审会"}],
        "me": [{"group": "people", "text": "李四是客户 PM"}]});
    let answers = vec!["不是 JSON".to_owned(), card.to_string()];
    s.app.set_ai_http(Arc::new(Replies(std::sync::Mutex::new(answers))));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "folders", json!({})));
    ok(call(&s.app, "messages", json!({"folder_id": "1"})));
    ok(call(&s.app, "openMessage", json!({"mid": "m1", "mark_read": false})));
    ok(call(&s.app, "setPrefs", json!({"values": {"understand": "on", "memoryFacts": true}})));
    ok(call(&s.app, "memoryProject", json!({"name": "HY", "role": "own"})));
    let got = ok(call(&s.app, "understandMail", json!({"mid": "m1"})));
    assert_eq!(
        (got["kind"].as_str(), got["ask"].as_str(), got["actor"].as_str()),
        (Some("act"), Some("确认参会"), Some("ai")),
        "{got}"
    );
    assert_eq!(ok(call(&s.app, "understandCards", json!({"ids": ["m1"]})))["m1"]["gist"], "周三开会");
    assert_eq!(ok(call(&s.app, "understandPending", json!({})))["left"], 0);
    let facts = ok(call(&s.app, "memoryFacts", json!({"project": "HY"})));
    assert_eq!(facts["facts"][0]["text"], "周三开评审会", "{facts}");
    let about = ok(call(&s.app, "aboutMe", json!({})));
    assert_eq!(
        (about["entries"][0]["state"].as_str(), about["entries"][0]["mid"].as_str()),
        (Some("pending"), Some("m1")),
        "{about}"
    );
    let status = ok(call(&s.app, "understandStatus", json!({})));
    assert_eq!((status["counts"]["act"].as_u64(), status["month"].as_u64()), (Some(1), Some(1)), "{status}");
    let view = ok(call(&s.app, "understandView", json!({"kind": "act"})));
    assert_eq!(view["rows"][0]["card"]["due"], "2026-12-25");
    let done = ok(call(&s.app, "understandSetDone", json!({"ids": ["m1"]})));
    assert_eq!(done["changed"], json!(["m1"]));
    let fixed = ok(call(&s.app, "understandCorrect", json!({"mid": "m1", "kind": "know"})));
    assert_eq!((fixed["actor"].as_str(), fixed["ask"].as_str()), (Some("user"), Some("")));
}

/// 周报：打开本周，保存用户改的总结；生成下周计划时保留总结，周不对时拒绝保存。
#[test]
fn weekly_open_save_and_generate_the_plan() {
    let s = setup("weekly");
    let slot = json!({"morning": ["整理需求"], "afternoon": ["评审"], "evening": ["写周报"]});
    let answers = vec![json!({"days": vec![slot; 7]}).to_string()];
    s.app.set_ai_http(Arc::new(Replies(std::sync::Mutex::new(answers))));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let mut record = ok(call(&s.app, "weeklyOpen", json!({"offset": 0})));
    assert_eq!(record["key"].as_str().map(|k| k.contains("-W")), Some(true), "{record}");
    record["days"][0] = json!("周一做了评审");
    assert_eq!(ok(call(&s.app, "weeklySave", json!({"record": record.clone()}))), json!(true));
    let made = ok(call(&s.app, "weeklyGenerate", json!({"part": "plan", "offset": 0})));
    assert_eq!(
        (made["days"][0].as_str(), made["plan"][6]["evening"][0].as_str()),
        (Some("周一做了评审"), Some("写周报")),
        "{made}"
    );
    record["key"] = json!("1999-W01");
    let stale = call(&s.app, "weeklySave", json!({"record": record}));
    assert_eq!(stale.err().map(|e| e.code), Some(ErrorCode::WeeklyWeekChanged));
    assert!(call(&s.app, "weeklyGenerate", json!({"part": "x"})).is_err());
}

/// 任务助手：一句话的计划先预览再执行；邮件转为任务带上邮件；自动更新不在任务会话里的邮件只留建议，看过的不再看。
#[test]
fn task_assistant_previews_plans_and_auto_mail_only_suggests() {
    let s = setup("task-ai");
    let folder = s._scratch.0.join("任务");
    ok(std::fs::create_dir_all(&folder).map_err(|_| AppError::new(ErrorCode::Internal)));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hy-tasks/tests/fixtures/books/default");
    for f in [hy_tasks::transfer::OPEN_FILE, hy_tasks::transfer::DONE_FILE] {
        ok(std::fs::copy(fixture.join(f), folder.join(f)).map_err(|_| AppError::new(ErrorCode::Internal)));
    }
    ok(call(&s.app, "tasksSetFolder", json!({"folder": folder.to_string_lossy()})));
    ok(call(&s.app, "tasksImport", json!({"mode": "trial"})));
    let id = ok(call(&s.app, "taskCreate", json!({"fields": {"content": "准备评审会"}})))["ids"][0]
        .as_i64()
        .unwrap_or_default();
    let progress = |text: &str, fit: &str| {
        json!({"reply": "好", "fit": fit, "actions": [{"op": "progress", "id": id, "text": text}]}).to_string()
    };
    let answers = vec![
        progress("约了会议室", ""),
        progress("对方确认周三", ""),
        progress("对方确认周三", "yes"),
        json!({"items": []}).to_string(),
    ];
    s.app.set_ai_http(Arc::new(Replies(std::sync::Mutex::new(answers))));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "openMessage", json!({"mid": "m1"})));

    let plan = ok(call(&s.app, "tasksCommand", json!({"text": format!("#{id} 约了会议室")})));
    assert_eq!(
        (plan["actions"][0]["op"].as_str(), plan["preview"].as_array().map(Vec::len)),
        (Some("progress"), Some(1)),
        "{plan}"
    );
    let run = ok(call(&s.app, "tasksCommandRun", json!({"actions": plan["actions"], "text": "约了会议室"})));
    assert_eq!(run["done"][0]["id"], id, "{run}");
    assert!(run["unblocked"].is_array());
    assert!(call(&s.app, "tasksCommand", json!({"text": " "})).is_err());

    let from = ok(call(&s.app, "tasksFromMail", json!({"mids": ["m1"], "target": id})));
    assert_eq!((from["target"].clone(), from["mails"][0]["mid"].as_str()), (json!(id), Some("m1")), "{from}");
    assert_eq!(from["actions"][0]["mails"][0]["mid"], "m1");
    assert_eq!(from["actions"][0]["date"], "2026-12-02", "{from}");
    assert!(from["preview"][0]["changes"].as_object().is_some_and(|c| !c.is_empty()), "{}", from["preview"]);
    let limit = call(&s.app, "tasksFromMail", json!({"mids": []}));
    assert_eq!(limit.err().map(|e| e.code), Some(ErrorCode::TaskMailLimit));

    let auto = ok(call(&s.app, "tasksAutoMail", json!({"task": id, "mids": ["m1"]})));
    assert_eq!(
        (auto["applied"].clone(), auto["suggested"].clone(), auto["skipped"].as_str()),
        (json!([]), json!([id]), Some("unsure")),
        "{auto}"
    );
    let again = ok(call(&s.app, "tasksAutoMail", json!({"task": id, "mids": ["m1"]})));
    assert_eq!(again["skipped"], "seen");
    assert_eq!(ok(call(&s.app, "tasksNewMail", json!({}))), json!([]));
    let story = ok(call(&s.app, "taskStoryTitles", json!({"id": id})));
    assert!(story["missing"].as_array().is_some_and(|m| !m.is_empty()), "{story}");
}

/// 定时邮件改期、改内容只对还在等待的定时邮件；时间不对先拒绝。公司名一批也没有未知域名时不问 AI。
#[test]
fn scheduled_edits_check_first_and_companies_need_unknown_domains() {
    let s = setup("scheduled");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    ok(call(&s.app, "openMessage", json!({"mid": "m1"})));
    let code = |r: AppResult<Value>| r.err().map(|e| e.code);
    assert_eq!(code(call(&s.app, "editScheduled", json!({"mid": "m1"}))), Some(ErrorCode::NotScheduled));
    assert_eq!(
        code(call(&s.app, "reschedule", json!({"mid": "m1", "schedule_at": 0}))),
        Some(ErrorCode::InvalidSchedule)
    );
    let later = (chrono::Utc::now().timestamp() + 3600) * 1000;
    assert_eq!(
        code(call(&s.app, "reschedule", json!({"mid": "m1", "schedule_at": later}))),
        Some(ErrorCode::NotScheduled)
    );
    assert_eq!(code(call(&s.app, "editScheduled", json!({"mid": "arc:x"}))), Some(ErrorCode::DraftUnavailable));
    assert_eq!(ok(call(&s.app, "contactCompanies", json!({}))), json!({"found": 0}));
}

/// 本地存档：没设时为空，设了账号文件夹后扫描、列表、搜索；打开存档邮件只读，不标已读。
#[test]
fn archive_is_off_until_set_then_scanned_listed_searched_and_opened() {
    let s = setup("archive");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let code = |r: AppResult<Value>| r.err().map(|e| e.code);
    assert_eq!(ok(call(&s.app, "archiveView", json!({}))), json!({"rows": [], "total": 0}));
    assert_eq!(code(call(&s.app, "archiveScan", json!({}))), Some(ErrorCode::ArchiveNotFound));
    let status = ok(call(&s.app, "archiveStatus", json!({})));
    assert_eq!((status["folder"].as_str(), status["messages"].as_i64()), (Some(""), Some(0)));

    let account = s._scratch.0.join("官方客户端").join("me@inspur.com");
    let packs =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hy-archive/tests/fixtures/archive/me/archmails");
    ok(std::fs::create_dir_all(account.join("archmails")).map_err(|_| AppError::new(ErrorCode::Internal)));
    for name in ["00.cmpack", "01.cmpack"] {
        ok(std::fs::copy(packs.join(name), account.join("archmails").join(name))
            .map_err(|_| AppError::new(ErrorCode::Internal)));
    }
    let nowhere = call(&s.app, "setArchiveFolder", json!({"folder": s._scratch.0.join("nowhere").to_string_lossy()}));
    assert_eq!(code(nowhere), Some(ErrorCode::ArchiveNotFound));
    let bad_pst =
        call(&s.app, "setArchiveFolder", json!({"folder": "", "pst": account.join("x.txt").to_string_lossy()}));
    assert_eq!(code(bad_pst), Some(ErrorCode::ArchivePstNotFound));
    let set = ok(call(&s.app, "setArchiveFolder", json!({"folder": format!("\"{}\"", account.to_string_lossy())})));
    assert_eq!(set["folder"].as_str(), Some(account.to_string_lossy().as_ref()));

    let scanned = ok(call(&s.app, "archiveScan", json!({})));
    assert_eq!(
        (scanned["messages"].as_i64(), scanned["failed"].clone(), scanned["scanning"].clone()),
        (Some(4), json!([]), Value::Null)
    );
    assert_eq!(scanned["lastScan"]["scanned"], 2);
    let view = ok(call(&s.app, "archiveView", json!({"offset": 0, "limit": 2})));
    assert_eq!((view["total"].as_i64(), view["rows"].as_array().map(Vec::len)), (Some(4), Some(2)));
    let found = ok(call(&s.app, "searchArchive", json!({"query": "team", "filters": {"attachment": true}})));
    assert_eq!(found["total"], 1, "{found}");
    let none = ok(call(&s.app, "searchArchive", json!({"query": "uat", "filters": {"unread": true}})));
    assert_eq!(none["total"], 0);
    let mid = found["rows"][0]["id"].as_str().unwrap_or_default().to_owned();
    let opened = ok(call(&s.app, "openMessage", json!({"mid": mid})));
    assert_eq!(
        (opened["imported"].clone(), opened["archived"].clone(), opened["fid"].as_str()),
        (json!(true), json!(true), Some("archive"))
    );
    assert_eq!(opened["subject"], "周报");
    assert!(opened.get("marking").is_none(), "{opened}");
}

/// 「关于我」初版：准备只读；没配 AI 只看通讯录；参考资料只收文本文件；AI 的草稿去重、限组、邮箱只留材料里有的。
#[test]
fn about_draft_prepares_then_drafts_only_new_checked_entries() {
    let s = setup("about-draft");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let prepared = ok(call(&s.app, "aboutPrepare", json!({})));
    assert!(prepared["sent"].is_u64() && prepared["failed"] == 0, "{prepared}");
    let plain = ok(call(&s.app, "aboutDraft", json!({})));
    assert_eq!(plain["ai"], false, "{plain}");
    let pdf = call(&s.app, "aboutDraft", json!({"reference": "x.pdf"}));
    assert_eq!(pdf.err().map(|e| e.code), Some(ErrorCode::ProfileReference));

    let note = s._scratch.0.join("me.md");
    ok(std::fs::write(&note, "我在利雅得做 BI 报表。\r\n\r\n\r\n\r\n负责 CRM 交付。")
        .map_err(|_| AppError::new(ErrorCode::Internal)));
    let answer = json!({"entries": [
        {"group": "role", "text": "浪潮 BI 交付", "src": "ref"},
        {"group": "role", "text": "浪潮 BI 交付", "src": "ref"},
        {"group": "boss", "text": "不认识的组"},
        {"group": "people", "text": "张三：客户方对接人", "email": "nobody@example.invalid", "src": "mail"},
        {"group": "ways", "text": "对客户用英文", "src": "zzz"}]});
    s.app.set_ai_http(Arc::new(Replies(std::sync::Mutex::new(vec![format!("```json\n{answer}\n```")]))));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    let made = ok(call(&s.app, "aboutDraft", json!({"reference": note.to_string_lossy()})));
    let entries = made["entries"].as_array().cloned().unwrap_or_default();
    let brief: Vec<(String, String, String, String)> = entries
        .iter()
        .map(|e| {
            let f = |k: &str| e[k].as_str().unwrap_or_default().to_owned();
            (f("group"), f("text"), f("email"), f("src"))
        })
        .collect();
    assert_eq!(
        brief,
        [
            ("role".into(), "浪潮 BI 交付".into(), String::new(), "ref".into()),
            ("people".into(), "张三：客户方对接人".into(), String::new(), "mail".into()),
            ("ways".into(), "对客户用英文".into(), String::new(), String::new()),
        ],
        "{made}"
    );
    assert_eq!((made["ai"].clone(), made["used"]["reference"].clone()), (json!(true), json!(true)));
}

/// AI 服务按顺序给出的回复：文字或工具调用（name, arguments）。
struct Script(std::sync::Mutex<Vec<Value>>);

impl hy_llm::Http for Script {
    fn send(
        &self,
        _: &str,
        _: &str,
        _: &[(&str, &str)],
        _: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn std::io::Read + Send>), hy_llm::Failure> {
        let next = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(0);
        let message = match next {
            Value::String(text) => json!({"role": "assistant", "content": text}),
            call => json!({"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": call[0], "arguments": call[1].to_string()}}]}),
        };
        let body = json!({"choices": [{"message": message}], "usage": {"total_tokens": 10}});
        Ok((200, Box::new(std::io::Cursor::new(body.to_string().into_bytes()))))
    }
}

/// 问鸿雁：计划只在用户点执行时写入，一次；邮件操作能撤销；对话接着问；过期或不认识的计划拒绝。
#[test]
fn ask_mailbox_keeps_plans_until_the_user_runs_them() {
    let s = setup("ask");
    let folder = s._scratch.0.join("任务");
    ok(std::fs::create_dir_all(&folder).map_err(|_| AppError::new(ErrorCode::Internal)));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hy-tasks/tests/fixtures/books/default");
    for f in [hy_tasks::transfer::OPEN_FILE, hy_tasks::transfer::DONE_FILE] {
        ok(std::fs::copy(fixture.join(f), folder.join(f)).map_err(|_| AppError::new(ErrorCode::Internal)));
    }
    ok(call(&s.app, "tasksSetFolder", json!({"folder": folder.to_string_lossy()})));
    ok(call(&s.app, "tasksImport", json!({"mode": "trial"})));
    let id = ok(call(&s.app, "taskCreate", json!({"fields": {"content": "准备评审会"}})))["ids"][0]
        .as_i64()
        .unwrap_or_default();
    let task = format!("T{id}");
    let answers = vec![
        json!(["plan_tasks", {"summary": "记进展", "actions": [{"op": "progress", "task": task, "text": "约了会议室"}]}]),
        json!(format!("已拟好计划 [{task}]")),
        json!(["plan_mail", {"action": "read", "mails": ["M1"], "summary": "标为已读"}]),
        json!("已拟好 [M1]"),
    ];
    s.app.set_ai_http(Arc::new(Script(std::sync::Mutex::new(answers))));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));

    let bad = call(&s.app, "askMailbox", json!({"question": " "}));
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::InvalidQuestion));
    let asked = ok(call(&s.app, "askMailbox", json!({"question": "记一下约了会议室", "current_task": id})));
    let chat = asked["chat"].as_str().unwrap_or_default().to_owned();
    assert_eq!(
        (asked["turn"].clone(), asked["restarted"].clone(), chat.len()),
        (json!(1), json!(false), 16),
        "{asked}"
    );
    let plan = &asked["plans"][0];
    assert_eq!((plan["kind"].as_str(), plan["preview"].as_array().map(Vec::len)), (Some("tasks"), Some(1)), "{asked}");
    let plan_id = plan["id"].as_str().unwrap_or_default().to_owned();
    let wrong = call(&s.app, "assistantMailRun", json!({"plan": plan_id}));
    assert_eq!(wrong.err().map(|e| e.code), Some(ErrorCode::AiPlanExpired));
    let run = ok(call(&s.app, "assistantPlanRun", json!({"plan": plan_id})));
    assert_eq!(run["done"][0]["id"], id, "{run}");
    assert!(run["unblocked"].is_array() && run["nudge"].as_str().is_some_and(|n| n.len() == 16), "{run}");
    assert_eq!(ok(call(&s.app, "assistantNudge", json!({"nudge": run["nudge"]}))), Value::Null); // 任务没关联邮件。
    let twice = call(&s.app, "assistantPlanRun", json!({"plan": plan_id}));
    assert_eq!(twice.err().map(|e| e.code), Some(ErrorCode::AiPlanExpired));

    let next = ok(call(&s.app, "askMailbox", json!({"question": "把这封标为已读", "chat": chat, "current": "m1"})));
    assert_eq!((next["chat"].as_str(), next["turn"].clone()), (Some(chat.as_str()), json!(2)), "{next}");
    let mail = &next["plans"][0];
    assert_eq!((mail["kind"].as_str(), mail["mail"]["count"].clone()), (Some("mail"), json!(1)), "{next}");
    let done = ok(call(&s.app, "assistantMailRun", json!({"plan": mail["id"]})));
    assert_eq!(done["done"], json!(["m1"]), "{done}");
    let undone = ok(call(&s.app, "assistantMailUndo", json!({"undo": done["undo"]})));
    assert_eq!(undone["done"], json!(["m1"]), "{undone}");
    let again = call(&s.app, "assistantMailUndo", json!({"undo": done["undo"]}));
    assert_eq!(again.err().map(|e| e.code), Some(ErrorCode::AiPlanExpired));

    assert_eq!(ok(call(&s.app, "cancelAsk", json!({}))), json!(true));
    let gone = call(&s.app, "assistantDraftCompose", json!({"plan": "nope"}));
    assert_eq!(gone.err().map(|e| e.code), Some(ErrorCode::AiPlanExpired));
}

/// 助理卡片：记住写进「关于我」待确认；关联只关联勾选的；回复卡片不给地址，不是提醒的不能「不用」。
#[test]
fn assistant_cards_remember_link_and_draft() {
    let s = setup("assist-cards");
    let folder = s._scratch.0.join("任务");
    ok(std::fs::create_dir_all(&folder).map_err(|_| AppError::new(ErrorCode::Internal)));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hy-tasks/tests/fixtures/books/default");
    for f in [hy_tasks::transfer::OPEN_FILE, hy_tasks::transfer::DONE_FILE] {
        ok(std::fs::copy(fixture.join(f), folder.join(f)).map_err(|_| AppError::new(ErrorCode::Internal)));
    }
    ok(call(&s.app, "tasksSetFolder", json!({"folder": folder.to_string_lossy()})));
    ok(call(&s.app, "tasksImport", json!({"mode": "trial"})));
    let id = ok(call(&s.app, "taskCreate", json!({"fields": {"content": "准备评审会"}})))["ids"][0]
        .as_i64()
        .unwrap_or_default();
    let task = format!("T{id}");
    let answers = vec![
        json!(["remember_me", {"items": [{"group": "role", "text": "负责 BI 报表"}, {"group": "ways", "text": "周五写周报"}]}]),
        json!("好的"),
        json!(["suggest_links", {"task": task, "mails": ["M1"]}]),
        json!("这封可能相关 [M1]"),
        json!(["draft_reply", {"mail": "M1", "purpose": "确认参加", "points": ["周三可以"], "task": task}]),
        json!("拟好了 [M1]"),
    ];
    s.app.set_ai_http(Arc::new(Script(std::sync::Mutex::new(answers))));
    ok(call(&s.app, "setAiSettings", json!({"key": "sk-deepseek-0001"})));
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    ok(call(&s.app, "openMessage", json!({"mid": "m1"})));

    let asked = ok(call(&s.app, "askMailbox", json!({"question": "记住：我负责 BI 报表，周五写周报"})));
    let card = &asked["plans"][0];
    assert_eq!(
        (card["kind"].as_str(), card["remember"]["items"][0]["group"].as_str()),
        (Some("remember"), Some("我的岗位")),
        "{asked}"
    );
    let bad = call(&s.app, "assistantRememberRun", json!({"plan": card["id"], "picks": [5]}));
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::AiInvalidInput));
    assert_eq!(ok(call(&s.app, "assistantRememberRun", json!({"plan": card["id"], "picks": [1]})))["kept"], 1);
    let about = ok(call(&s.app, "aboutMe", json!({})));
    assert!(about.to_string().contains("周五写周报") && !about.to_string().contains("负责 BI 报表"), "{about}");

    let chat = asked["chat"].clone();
    let linked = ok(call(
        &s.app,
        "askMailbox",
        json!({"question": "这个任务关联哪封邮件", "chat": chat, "current": "m1", "current_task": id}),
    ));
    let card = &linked["plans"][0];
    assert_eq!(card["link"]["mails"][0]["mid"], "m1", "{linked}");
    assert_eq!(ok(call(&s.app, "assistantLinkRun", json!({"plan": card["id"], "picks": [0]})))["linked"], 1);
    assert_eq!(ok(call(&s.app, "tasksMailIndex", json!({})))["m1"], json!([id]));

    let drafted = ok(call(&s.app, "askMailbox", json!({"question": "回复他确认参加", "chat": chat, "current": "m1"})));
    let card = &drafted["plans"][0];
    assert_eq!((card["kind"].as_str(), card["draft"]["reply"].clone()), (Some("draft"), json!(true)), "{drafted}");
    assert_eq!(card["draft"]["mail"]["domain"], "example.invalid", "{drafted}");
    assert!(!card.to_string().contains("\"email\"") && card["draft"].get("people").is_none(), "{card}");
    let no = call(&s.app, "assistantNudgeDismiss", json!({"plan": card["id"]}));
    assert_eq!(no.err().map(|e| e.code), Some(ErrorCode::AiPlanExpired));
    let group = call(&s.app, "assistantDraftCompose", json!({"plan": card["id"], "target": "G9"}));
    assert_eq!(group.err().map(|e| e.code), Some(ErrorCode::GroupNotFound));
}

/// 打开时自动存档：原文存成 .eml；再打开是 exists；同名不同内容换编号；没设置的文件夹不存。
#[test]
fn opening_mail_saves_it_where_the_folder_says() {
    let s = setup("autosave");
    let target = s._scratch.0.join("存档");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    assert!(ok(call(&s.app, "openMessage", json!({"mid": "m1"}))).get("autoSaved").is_none());
    ok(call(&s.app, "setPrefs", json!({"values": {"autoSave": {"1": target.to_string_lossy()}}})));
    assert_eq!(ok(call(&s.app, "openMessage", json!({"mid": "m1"})))["autoSaved"], "saved");
    assert_eq!(ok(call(&s.app, "openMessage", json!({"mid": "m1"})))["autoSaved"], "exists");
    let file = target.join("subject m1.eml");
    let saved = std::fs::read(&file).unwrap_or_default();
    assert!(saved.starts_with(b"From: li@example.invalid"), "{}", String::from_utf8_lossy(&saved));
    ok(std::fs::write(&file, b"other").map_err(|_| AppError::new(ErrorCode::Internal)));
    assert_eq!(ok(call(&s.app, "openMessage", json!({"mid": "m1"})))["autoSaved"], "saved");
    assert!(target.join("subject m1 (2).eml").is_file());
}

/// 只读打开 .eml：不是邮件的拒绝；打开后像普通邮件一样能读，标为导入的；不进服务器。
#[test]
fn an_eml_file_opens_read_only() {
    let s = setup("eml");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    let mail = &ok(s.app.account()).mail;
    let bad = mail.import_eml(b"just some text\r\nwithout headers".to_vec());
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::EmlInvalid));
    let raw = b"From: zhao@example.invalid\r\nSubject: =?UTF-8?B?5Lya6K6u?=\r\nDate: Wed, 02 Dec 2026 07:00:00 +0000\r\n\r\nhello\r\n";
    let mid = ok(mail.import_eml(raw.to_vec()));
    assert!(mid.starts_with("eml:") && mid.len() == 28, "{mid}");
    assert_eq!(ok(mail.import_eml(raw.to_vec())), mid);
    let view = ok(call(&s.app, "openMessage", json!({"mid": mid})));
    assert_eq!(
        (view["subject"].as_str(), view["imported"].clone(), view.get("archived").is_none()),
        (Some("会议"), json!(true), true),
        "{view}"
    );
    assert_eq!(ok(s.app.export_eml(&mid)).1, raw.to_vec());
    let gone = call(&s.app, "openMessage", json!({"mid": "eml:000000000000000000000000"}));
    assert_eq!(gone.err().map(|e| e.code), Some(ErrorCode::MessageUnavailable));
}

/// 打印文档：信头转义、只许内联样式和 data: 图片（允许远程图片时才加 http/https）；不标已读。
#[test]
fn print_html_is_a_standalone_locked_down_page() {
    let s = setup("print");
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    let mail = &ok(s.app.account()).mail;
    let page = ok(mail.print_html("m1", false));
    assert!(
        page.contains("img-src data:; font-src data:") && page.contains("<td>发件人</td><td>li@example.invalid</td>"),
        "{page}"
    );
    assert!(page.contains("<div style=\"white-space:pre-wrap\">body"), "{page}");
    assert!(ok(mail.print_html("m1", true)).contains("img-src data: https: http:;"));
    assert_eq!(ok(s.app.file_stem("m1")), "subject m1");
}

/// 本机只读 MCP：开关写 mcp.key；只给只读工具；用一次记一次；试隐藏时等于关着；关掉删文件。
#[test]
fn mcp_answers_read_only_tools_while_on() {
    let s = setup("mcp");
    let rpc =
        |id: i64, method: &str, params: Value| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    let off = s.app.mcp_answer(&rpc(1, "tools/call", json!({"name": "search_mail", "arguments": {"query": "x"}})));
    assert!(
        off.unwrap_or_default()["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|t| t.contains("NOT_AUTHENTICATED"))
    );
    ok(call(&s.app, "login", json!({"username": "wang@example.invalid", "password": "pw", "remember": false})));
    ok(call(&s.app, "messages", json!({"folder_id": "1", "offset": 0, "limit": 50})));
    let status = ok(call(&s.app, "mcpStatus", json!({})));
    assert_eq!((status["enabled"].clone(), status["calls"].clone()), (json!(false), json!(0)));
    let off = s.app.mcp_answer(&rpc(2, "tools/call", json!({"name": "search_mail", "arguments": {"query": "x"}})));
    assert!(off.unwrap_or_default()["result"]["content"][0]["text"].as_str().is_some_and(|t| t.contains("MCP_OFF")));

    assert_eq!(ok(call(&s.app, "setMcp", json!({"enabled": true})))["enabled"], json!(true));
    let record = s.app.mcp_record().expect("record");
    assert_eq!(ok(call(&s.app, "setMcp", json!({"enabled": true}))).get("enabled"), Some(&json!(true)));
    assert_eq!(s.app.mcp_record(), Some(record), "turning it on again keeps the key");
    let list = s.app.mcp_answer(&rpc(3, "tools/list", json!({}))).unwrap_or_default();
    let names: Vec<&str> =
        list["result"]["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
    assert!(
        names.contains(&"search_mail")
            && names.contains(&"read_mail")
            && !names.iter().any(|n| n.contains("draft") || n.contains("plan")),
        "{names:?}"
    );
    let found = s
        .app
        .mcp_answer(&rpc(4, "tools/call", json!({"name": "search_mail", "arguments": {"keywords": "subject"}})))
        .unwrap_or_default();
    assert_eq!(found["result"]["isError"], json!(false), "{found}");
    let refused = s
        .app
        .mcp_answer(&rpc(5, "tools/call", json!({"name": "propose_mail_actions", "arguments": {}})))
        .unwrap_or_default();
    assert_eq!(refused["result"]["isError"], json!(true));
    let status = ok(call(&s.app, "mcpStatus", json!({})));
    assert!(status["calls"] == json!(1) && status["last"].as_str().is_some_and(|l| l.len() == 16), "{status}");

    assert_eq!(ok(call(&s.app, "setMcp", json!({"enabled": false})))["enabled"], json!(false));
    assert!(!s.app.data_dir.join("mcp.key").exists());
    assert!(call(&s.app, "setMcp", json!({"enabled": "yes"})).is_err());
}
