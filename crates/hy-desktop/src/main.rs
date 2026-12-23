//! 鸿雁桌面宿主（ADR-0008）：tao 窗口 + wry（WebView2）承载 `web/` 里的原界面。
//! 界面经 `qwebchannel.js` 垫片调用 `bridge.call(id, method, args)`；这里把调用交给 `hy_app::App`，
//! 写操作排在一个邮件线程上按顺序执行，只读的另开线程（读信不排在收信后面）。
#![windows_subsystem = "windows"]

use hy_app::App;
use hy_core::error::{AppError, ErrorCode, login_message, user_message};
use hy_core::i18n::{self, Lang, pick};
use hy_core::say;
use poll::{ask_poll, keep_polling, poll, poll_soon, sent_notice};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::WindowBuilder;
use tray::Act;
use wry::WebViewBuilder;
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
use wry::http::{Request, Response, StatusCode, header::CONTENT_TYPE};

/// WebView2 上私有协议 `hongyan://app/` 表现为 `https://hongyan.app/`。
#[cfg(windows)]
const APP_URL: &str = "https://hongyan.app/index.html";
const APP_ORIGIN: &str = "https://hongyan.app/";
#[cfg(not(windows))]
const APP_URL: &str = "hongyan://app/index.html";
#[cfg(windows)]
mod com;
mod letters;
mod natives;
#[cfg(windows)]
mod pdf;
mod place;
mod poll;
#[cfg(windows)]
mod single;
#[cfg(windows)]
mod startup;
#[cfg(windows)]
mod tray;

const SHIM: &str = include_str!("qwebchannel.js");
/// 只读、不排队的方法（原系统的 fast / reader 线程池）。
const READERS: [&str; 9] = [
    "savedLogin",
    "prefs",
    "profile",
    "cachedView",
    "openMessage",
    "certificateStatus",
    "sharedMailboxes",
    // 启动时已经在做了，等它做完，不排在收信后面。
    "autoLogin",
    // 下载十几封正文可能要很久：不挡住收信和写操作。
    "prefetch",
];

/// AI 调用要等最多一分钟：各自一个线程，邮件操作不排在它后面（原 AI_METHODS）。
const AI_METHODS: [&str; 20] = [
    "summarize",
    "aiTest",
    "aiModels",
    "askMailbox",
    "tasksCommand",
    "tasksFromMail",
    "taskStoryTitles",
    "tasksAutoMail",
    "weeklyGenerate",
    "replyIdeas",
    "draftReply",
    "writeFromNote",
    "styleTables",
    "summarizeThread",
    "understandMail",
    "assistantDraftWrite",
    "memoryWeekBrief",
    "aboutDraft",
    "contactCompanies",
    "notesBackfill",
];

#[derive(Debug)]
enum UserEvent {
    /// 回给哪个窗口（0 是主窗口，其余是读信窗口）的哪次调用。
    Reply(u64, String, bool, String),
    /// 发给主窗口的事件。
    Event(String, String),
    Window(u64, natives::Window),
    /// 在托盘图标上做了什么。
    Tray(Act),
    /// 后来启动的那个鸿雁交过来的事。
    Ask(single::Ask),
    /// 收信之后：收件箱未读数，和有新邮件时的提醒（标题、正文、点开的邮件）。
    Mail(i64, Option<(String, String, String)>),
    /// 后台发信的结果（标题、正文、点开看哪里；窗口不在时提醒）。
    Sent(String, String, NoticeTarget),
    /// 退出登录了。
    SignedOut,
    /// 界面语言切换了：立刻更新标题、托盘提示和托盘菜单。
    Language,
    /// 每分钟一次：标题上的每日一句。
    Title,
    /// 打印用的文档载入好了。
    Printable(u64),
    /// 导出 PDF 写完了（成功与否）。
    Printed(u64, bool),
    /// 弹出的窗口的页面换了标题（任务栏上靠它分清哪封信）。
    Named(u64, String),
    /// 等写信窗口存好等得够久了（第几次）。
    Late(u64),
}

/// 界面文件夹：`HONGYAN_WEB_DIR`，否则程序旁的 `web`，开发时是仓库里的 `web`。
fn web_dir(beside: &Path) -> PathBuf {
    if let Some(dir) = std::env::var_os("HONGYAN_WEB_DIR") {
        return PathBuf::from(dir);
    }
    let candidate = beside.join("web");
    if candidate.join("index.html").is_file() {
        return candidate;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web")
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

/// `hongyan://` 资源：只给 web 文件夹里的文件；`..` 和绝对路径一律 404。
fn serve(web: &Path, request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let path = request.uri().path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    let not_found =
        || Response::builder().status(StatusCode::NOT_FOUND).body(Cow::Borrowed(&b""[..])).unwrap_or_default();
    if path == "qwebchannel.js" {
        return Response::builder()
            .header(CONTENT_TYPE, content_type(path))
            .body(Cow::Borrowed(SHIM.as_bytes()))
            .unwrap_or_else(|_| not_found());
    }
    if path.split('/').any(|p| p == ".." || p.is_empty() || p.contains(':') || p.contains('\\')) {
        return not_found();
    }
    match std::fs::read(web.join(path)) {
        // 页面开始时就要知道语言：写在 <html> 上（i18n.js 读）。
        Ok(body) if path == "index.html" => Response::builder()
            .header(CONTENT_TYPE, content_type(path))
            .body(Cow::Owned(
                String::from_utf8_lossy(&body)
                    .replacen("<html ", &format!("<html data-lang=\"{}\" ", i18n::current().code()), 1)
                    .into_bytes(),
            ))
            .unwrap_or_else(|_| not_found()),
        Ok(body) => Response::builder()
            .header(CONTENT_TYPE, content_type(path))
            .body(Cow::Owned(body))
            .unwrap_or_else(|_| not_found()),
        Err(_) => not_found(),
    }
}

/// 邮件线程上的一件事：界面的调用，或撤销等待结束后的发出。
enum Job {
    Page(u64, String, String, String),
    Release(String, i64),
    /// 退出：前面排着的（存草稿、正在发的信）做完了告诉它，后来的不再做。
    Last(mpsc::Sender<()>),
    /// 收信（定时、立即收信、断网后重试）；结果作为 synced / syncError 事件广播。
    Poll,
}

fn error_payload(e: &AppError) -> Value {
    let code = e.code.as_str();
    json!({"code": code, "message": user_message(code)})
}

/// 发送进入撤销等待（state Held）时，等 delayMs 后把发出排到邮件线程上（原 hold_send 计时器）。
fn hold_if_held(method: &str, ok: bool, payload: &str, serial: &mpsc::Sender<Job>) {
    if method != "send" || !ok {
        return;
    }
    let Ok(value) = serde_json::from_str::<Value>(payload) else { return };
    if value.get("state").and_then(Value::as_str) != Some("Held") {
        return;
    }
    let local_id = value.get("localId").and_then(Value::as_str).unwrap_or_default().to_owned();
    let revision = value.get("revision").and_then(Value::as_i64).unwrap_or(0);
    let ms = value.get("delayMs").and_then(Value::as_u64).unwrap_or(0);
    let serial = serial.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        let _ = serial.send(Job::Release(local_id, revision));
    });
}

/// `HONGYAN_TRACE=1` 时把方法名、耗时和结果（ok 或固定错误码，不含任何内容）追加到数据目录的 trace.log。
fn trace(app: &App, method: &str, started: std::time::Instant, outcome: &str) {
    use std::io::Write;
    if std::env::var_os("HONGYAN_TRACE").is_some()
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(app.data_dir.join("trace.log"))
    {
        let _ = writeln!(f, "{method} {}ms {outcome}", started.elapsed().as_millis());
    }
}

/// 本机只读 MCP 的监听（「允许本机 AI 工具读取邮箱」打开时才有）。
static MCP: std::sync::LazyLock<hy_mcp::host::Host> = std::sync::LazyLock::new(Default::default);
static MCP_APP: OnceLock<Arc<App>> = OnceLock::new();

/// 按 mcp.key 开或关监听：启动时，以及开关、试隐藏之后。
fn mcp_sync() {
    let Some(app) = MCP_APP.get() else { return };
    match app.mcp_record() {
        Some(record) => {
            let app = app.clone();
            MCP.start(&record, Arc::new(move |m: &Value| app.mcp_answer(m)));
        }
        None => MCP.stop(),
    }
}

/// 一次调用的结果：成功是结果 JSON；失败只给固定码和固定文字（从不回显服务器或异常文字）。
fn run(app: &App, method: &str, args: &str, proxy: &EventLoopProxy<UserEvent>) -> (bool, String) {
    let started = std::time::Instant::now();
    let params: Option<Map<String, Value>> =
        serde_json::from_str::<Value>(args).ok().and_then(|v| v.as_object().cloned());
    let result = match params {
        Some(p) => app.call(method, &p),
        None => Err(AppError::new(ErrorCode::InvalidRequest)),
    };
    if result.is_ok() && method == "logout" {
        let _ = proxy.send_event(UserEvent::SignedOut);
    }
    if result.is_ok() && method == "setLanguage" {
        let _ = proxy.send_event(UserEvent::Language);
    }
    if result.is_ok() && method == "setMcp" {
        mcp_sync();
    }
    match result {
        Ok(value) => {
            // 发送等结果的状态（Accepted、NeedsSigningKey……）是固定词，一起记下。
            let state =
                value.get("state").and_then(Value::as_str).filter(|s| s.chars().all(|c| c.is_ascii_alphabetic()));
            trace(app, method, started, state.unwrap_or("ok"));
            (true, value.to_string())
        }
        Err(error) => {
            let code = error.code.as_str();
            trace(app, method, started, code);
            let sign_in = matches!(method, "login" | "autoLogin");
            let text = if sign_in { login_message(code, &error.category) } else { user_message(code).to_owned() };
            if !sign_in && matches!(error.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) {
                let why = app.refused().map(|e| login_message(e.code.as_str(), &e.category));
                let payload = why.map_or(Value::Null, |message| json!({"message": message}));
                let _ = proxy.send_event(UserEvent::Event("authRequired".into(), payload.to_string()));
            } else if !sign_in && matches!(error.code, ErrorCode::AuthRejected | ErrorCode::AuthChallenge) {
                let payload = json!({"message": login_message(code, &error.category)}).to_string();
                let _ = proxy.send_event(UserEvent::Event("authRequired".into(), payload));
            }
            (false, json!({"code": code, "message": text}).to_string())
        }
    }
}

fn main() -> wry::Result<()> {
    let started = Instant::now();
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let mut data = hy_app::data_root(&beside);
    // 演示：合成数据、不联网；数据目录用一个单独的子文件夹，每次从头开始，退出时删掉。
    let demo = std::env::args_os().skip(1).any(|a| a == "--demo");
    if demo {
        data.push("demo");
    }
    let program = std::env::current_exe().unwrap_or_default();
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    // 资源管理器里双击的 .eml：登录收信后在读信窗口里只读打开。
    let mut waiting: Vec<PathBuf> = args.iter().filter_map(|a| single::eml_path(a)).take(1).collect();
    com::app_id();
    // 登录前的提示先跟系统语言；打开数据目录后再换成用户选过的。
    #[cfg(windows)]
    hy_core::i18n::set(Lang::from_langid(com::ui_langid()));
    let trial = demo || std::env::var_os("HONGYAN_DATA_DIR").is_some();
    let owner = match single::start(&data, trial, waiting.first().map(PathBuf::as_path)) {
        single::Start::Owner(owner) => owner,
        single::Start::HandedOver => return Ok(()),
        single::Start::Busy => {
            notice(
                pick("鸿雁已经在运行", "Hongyan is already running"),
                pick(
                    "另一个鸿雁正在运行，但没有回应。请先从托盘图标退出它，再重新打开。",
                    "Another copy of Hongyan is running but did not answer. Quit it from its tray icon, then open Hongyan again.",
                ),
            );
            return Ok(());
        }
    };
    if demo {
        let _ = std::fs::remove_dir_all(&data); // 上次没删掉的；没有别的演示在用（上面已经是主人）。
    }
    if !trial {
        offer_import(&data);
    }
    let connect = if demo { hy_app::demo::connector() } else { hy_app::online::coremail() };
    let app = match App::new(&data, Arc::new(hy_vault::Dpapi), connect) {
        Ok(app) => Arc::new(app),
        Err(_) => {
            let folder = data.display();
            notice(
                pick("鸿雁无法启动", "Hongyan cannot start"),
                &say!(
                    "无法写入本机数据目录：\n{folder}",
                    "The data folder on this computer cannot be written:\n{folder}"
                ),
            );
            return Ok(());
        }
    };
    // 试运行也不碰：开机启动的那条命令带不上 HONGYAN_DATA_DIR。
    if !trial {
        let autostart = startup::Autostart::new(&program);
        autostart.refresh();
        app.set_autostart(Box::new(autostart));
    }
    #[cfg(windows)]
    app.start_language(Lang::from_langid(com::ui_langid()));
    if demo {
        app.go_offline();
        // 页面打开时已经登录。
        let _ = app.login(hy_app::demo::SERVER, hy_app::demo::ACCOUNT, "demo", false);
    }
    // 窗口和页面还在准备时就打开缓存、连服务器、收信：页面一出来就是新的。
    let (serial, queue) = mpsc::channel::<Job>();
    let speed = {
        let app = app.clone();
        move |step: &str| app.note_speed(&format!("start {step} {}ms", started.elapsed().as_millis()))
    };
    if !demo {
        app.keep_session(hy_app::online::resume_coremail());
        let (app, serial, speed) = (app.clone(), serial.clone(), speed.clone());
        std::thread::spawn(move || {
            if app.auto_login().is_ok() {
                speed("account");
                ask_poll(&serial);
            }
        });
    }
    let web = web_dir(&beside);
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    // 不收鼠标的原始移动消息：用不到，而鼠标每动一下都会让主线程跑一圈。
    event_loop.set_device_event_filter(tao::event_loop::DeviceEventFilter::Always);
    let proxy = event_loop.create_proxy();
    let asks = proxy.clone();
    owner.listen(move |ask| {
        let _ = asks.send_event(UserEvent::Ask(ask));
    });
    let clicks = proxy.clone();
    let mut tray = tray::Tray::new(
        pick("鸿雁", "Hongyan"),
        tray_menu(),
        Box::new(move |act| {
            let _ = clicks.send_event(UserEvent::Tray(act));
        }),
    );
    let tray_shown = move |tray: &Option<tray::Tray>| {
        tray.as_ref().is_some_and(tray::Tray::added) && startup::tray_recorded(&program) != Some(false)
    };
    // 开机自动启动：只有托盘图标；没有图标的电脑上最小化到任务栏。
    let minimized = args.iter().any(|a| a.as_os_str() == "--minimized");
    let hidden = minimized && tray_shown(&tray);
    let window = fit(WindowBuilder::new(), event_loop.primary_monitor())
        .with_title(pick("鸿雁", "Hongyan"))
        .with_window_icon(icon())
        .with_min_inner_size(tao::dpi::LogicalSize::new(960.0, 600.0))
        .with_visible(!hidden)
        .build(&event_loop)
        .map_err(|_| wry::Error::InitScriptError)?;
    if minimized && !hidden {
        window.set_minimized(true);
    }

    // 邮件线程：写操作按到达顺序执行。
    {
        let (app, proxy, again, speed) = (app.clone(), proxy.clone(), serial.clone(), speed.clone());
        std::thread::spawn(move || {
            let mut first = true;
            for job in queue {
                match job {
                    Job::Page(win, id, method, args) => {
                        let (ok, payload) = run(&app, &method, &args, &proxy);
                        hold_if_held(&method, ok, &payload, &again);
                        let _ = proxy.send_event(UserEvent::Reply(win, id, ok, payload));
                    }
                    Job::Poll if LEAVING.load(Ordering::SeqCst) => {}
                    Job::Poll => poll(&app, &proxy, &again, || {
                        if std::mem::take(&mut first) {
                            speed("mail");
                        }
                    }),
                    Job::Last(done) => {
                        let _ = done.send(());
                        break;
                    }
                    Job::Release(local_id, revision) => {
                        // 撤销等待结束：结果作为 sendResult 事件广播（原 internal:release）。
                        let value = app.release_send(&local_id, revision).unwrap_or_else(|e| {
                            let code = e.code.as_str();
                            json!({"state": "Error", "localId": local_id, "code": code, "message": user_message(code)})
                        });
                        if let Some((title, text, open)) = sent_notice(std::slice::from_ref(&value)) {
                            let _ = proxy.send_event(UserEvent::Sent(title, text, open));
                        }
                        let _ = proxy.send_event(UserEvent::Event("sendResult".into(), value.to_string()));
                    }
                }
            }
        });
    }
    app.set_opener(Box::new(natives::shell_open));
    let events = proxy.clone();
    app.set_events(Box::new(move |name, value| {
        let _ = events.send_event(UserEvent::Event(name.to_owned(), value.to_string()));
    }));
    let loop_serial = serial.clone();
    // 实时推送：有变化就收信（短暂合并连着来的几条）；断线重连后补收一次。
    let pushed = Arc::new(AtomicBool::new(false));
    let push = Arc::new({
        let (on_change, on_connect, state) = (serial.clone(), serial.clone(), pushed.clone());
        app.push(
            move || poll_soon(&on_change),
            move |connected| {
                state.store(connected, Ordering::SeqCst);
                if connected {
                    ask_poll(&on_connect);
                }
            },
        )
    });
    {
        // 标题上的每日一句：过了零点、断网或睡眠之后也会换。
        let (app, proxy) = (app.clone(), proxy.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            loop {
                if !demo {
                    app.refresh_daily();
                }
                if proxy.send_event(UserEvent::Title).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(60));
            }
        });
    }
    let _ = MCP_APP.set(app.clone());
    mcp_sync();
    let shared = Shared { app: app.clone(), proxy: proxy.clone(), serial: serial.clone(), web: web.clone() };
    speed("window");
    let webview = page(&shared, 0, APP_URL, &window)?;
    speed("webview");
    {
        use wry::WebViewExtWindows;
        com::reload_after_crash(&webview.webview());
    }
    let mut readers: Vec<Reader> = Vec::new();
    let mut places = place::Places::open(&shared.app.data_dir);
    // 正在关全部写信窗口：都存好关掉之后要做的事，和这是第几次。
    let mut settling: Option<(After, u64)> = None;
    let mut settles = 0u64;
    let mut printing: Vec<Printing> = Vec::new();
    let mut next_reader = 0u64;
    // 已登录：.eml 可以打开了；定时收信线程只启动一次。
    let mut ready = false;
    let mut polling = false;
    let mut unread = 0i64;
    // 点系统提醒时打开什么：新邮件，或失败后的「待发送」。
    let mut latest = NoticeTarget::None;
    let mut told_tray = false;

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        let front = || {
            window.set_visible(true);
            window.set_minimized(false);
            window.set_focus();
        };
        let to_page = |name: &str, value: Value| {
            let script = format!("window.__hyEvent({},{})", json!(name), Value::String(value.to_string()));
            let _ = webview.evaluate_script(&script);
        };
        let title = |unread: i64| {
            let line = shared.app.daily_line();
            let name = pick("鸿雁", "Hongyan");
            window.set_title(&if unread > 0 {
                format!("({unread}) {name}　　{line}")
            } else {
                format!("{name}　　{line}")
            });
        };
        let mut settle = |after: After, readers: &[Reader], settling: &mut Option<(After, u64)>| {
            settles += 1;
            for r in readers.iter().filter(|r| r.letter.is_some()) {
                r.ask_close();
            }
            *settling = Some((after, settles));
            let (proxy, turn) = (shared.proxy.clone(), settles);
            std::thread::spawn(move || {
                std::thread::sleep(SETTLE_WAIT);
                let _ = proxy.send_event(UserEvent::Late(turn));
            });
        };
        match event {
            Event::UserEvent(UserEvent::Named(win, name)) => {
                if let Some(r) = readers.iter().find(|r| r.key == win) {
                    r.window.set_title(&name);
                }
            }
            // 页面没有回应：退出照常（排着的存草稿在退出时做完），其余作罢。
            Event::UserEvent(UserEvent::Late(turn)) => {
                if settling.as_ref().is_some_and(|(_, t)| *t == turn) {
                    match settling.take() {
                        Some((After::Quit, _)) => *control_flow = ControlFlow::Exit,
                        _ => {
                            letters::letters().keep();
                            to_page("lettersClosed", json!(false));
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::Tray(act)) => match act {
                Act::Open => front(),
                Act::Compose => {
                    front();
                    if ready {
                        to_page("compose", Value::Null);
                    }
                }
                Act::Sync => {
                    if ready {
                        ask_poll(&loop_serial);
                    } else {
                        front();
                    }
                }
                Act::Quit => settle(After::Quit, &readers, &mut settling),
                Act::Notice => {
                    front();
                    match &latest {
                        NoticeTarget::Message(id) => to_page("openMessage", json!(id)),
                        NoticeTarget::Pending => to_page("showPending", Value::Null),
                        NoticeTarget::Drafts => to_page("showDrafts", Value::Null),
                        NoticeTarget::None => {}
                    }
                }
            },
            Event::UserEvent(UserEvent::Ask(single::Ask::Show)) => front(),
            Event::UserEvent(UserEvent::Ask(single::Ask::Open(path))) => {
                if ready {
                    open_eml(&path, &mut readers, &mut next_reader, &shared, target, &webview, &window);
                } else {
                    front(); // 还没登录：先把窗口给用户，登录收信后打开。
                    waiting.push(path);
                }
            }
            Event::UserEvent(UserEvent::Mail(count, fresh)) => {
                if count != unread {
                    unread = count;
                    title(unread);
                    tray_tip(tray.as_ref(), unread);
                }
                if let Some((head, text, id)) = fresh {
                    latest = NoticeTarget::Message(id);
                    if let Some(t) = &tray {
                        t.balloon(&head, &text);
                    }
                    window.request_user_attention(Some(tao::window::UserAttentionType::Informational));
                }
            }
            Event::UserEvent(UserEvent::Sent(head, text, open)) => {
                if !window.is_visible()
                    && let Some(t) = &tray
                {
                    latest = open;
                    t.balloon(&head, &text);
                }
            }
            Event::UserEvent(UserEvent::Title) => title(unread),
            Event::UserEvent(UserEvent::Language) => {
                title(unread);
                tray_tip(tray.as_ref(), unread);
                if let Some(t) = &tray {
                    t.set_menu(tray_menu());
                }
            }
            Event::UserEvent(UserEvent::SignedOut) => {
                ready = false;
                unread = 0;
                latest = NoticeTarget::None;
                title(0);
                tray_tip(tray.as_ref(), 0);
                // 停推送要等它的线程，不在界面线程上等；下次登录用新的会话重新开始。
                let (push, pushed) = (push.clone(), pushed.clone());
                std::thread::spawn(move || {
                    push.stop();
                    pushed.store(false, Ordering::SeqCst);
                });
            }
            Event::UserEvent(UserEvent::Window(win, natives::Window::Print(html, pdf))) => {
                next_reader += 1;
                // 系统打印对话框打开后不知道什么时候打完：上一次的留到下一次打印才关。
                printing.retain(|p| p.pdf.is_some());
                if let Some(job) = Printing::start(&shared.app, target, &shared.proxy, next_reader, win, &html, pdf) {
                    printing.push(job);
                } else {
                    printed(&webview, &readers, win, "print", false);
                }
            }
            Event::UserEvent(UserEvent::Printable(key)) => {
                if let Some(job) = printing.iter().find(|p| p.key == key)
                    && !job.go(&shared.proxy)
                {
                    let (win, kind) = (job.win, job.kind());
                    printing.retain(|p| p.key != key);
                    printed(&webview, &readers, win, kind, false);
                }
            }
            Event::UserEvent(UserEvent::Printed(key, ok)) => {
                if let Some(job) = printing.iter().find(|p| p.key == key) {
                    if ok && let Some(path) = &job.pdf {
                        natives::saved(path);
                    }
                    let win = job.win;
                    printing.retain(|p| p.key != key);
                    printed(&webview, &readers, win, "pdf", ok);
                }
            }
            Event::UserEvent(UserEvent::Reply(win, id, ok, payload)) => {
                let script = format!("window.__hyReply({},{ok},{})", Value::String(id), Value::String(payload));
                if win == 0 {
                    let _ = webview.evaluate_script(&script);
                } else if let Some(r) = readers.iter().find(|r| r.key == win) {
                    let _ = r.webview.evaluate_script(&script);
                }
            }
            Event::UserEvent(UserEvent::Event(name, payload)) => {
                let script = format!("window.__hyEvent({},{})", json!(name), Value::String(payload));
                let _ = webview.evaluate_script(&script);
                // AI 的文字写给提问的那个窗口：都发，各认各的编号。
                if FOR_ALL.contains(&name.as_str()) {
                    for r in &readers {
                        let _ = r.webview.evaluate_script(&script);
                    }
                }
            }
            Event::UserEvent(UserEvent::Window(win, w)) if win != 0 => match w {
                // 读信窗口：关的是它自己；查找在它自己的页面里。
                natives::Window::Close => close(&mut readers, &mut places, target, |r| r.key == win),
                natives::Window::KeepLetter => {
                    if let Some(r) = readers.iter_mut().find(|r| r.key == win) {
                        r.asked = None;
                        r.front();
                    }
                    letters::letters().keep();
                    if let Some((After::Tell, _)) = settling.take() {
                        to_page("lettersClosed", json!(false));
                    }
                }
                natives::Window::Find(text, backward) => {
                    if let Some(r) = readers.iter().find(|r| r.key == win) {
                        let _ = r.webview.evaluate_script(&find_script(&text, backward));
                    }
                }
                natives::Window::Tint(color) => {
                    if let Some(r) = readers.iter().find(|r| r.key == win) {
                        com::tint_caption(r.window.hwnd(), &color);
                    }
                }
                natives::Window::Unread(_) => {} // 未读数归主窗口。
                natives::Window::Quit => settle(After::Quit, &readers, &mut settling),
                natives::Window::MailTo(address) => to_page("mailto", json!(address)),
                natives::Window::Notify(name, value) if name == "openSettings" => {
                    front();
                    to_page("openSettings", serde_json::from_str(&value).unwrap_or_default());
                }
                natives::Window::OpenLetter(token) => {
                    if settling.is_some() {
                        letters::letters().ask_close(token); // 正在退出：一开就存好关掉。
                    }
                    open_letter(token, &mut readers, &mut next_reader, &mut places, &shared, target, &window);
                }
                other => main_window(other, &mut readers, &mut next_reader, &shared, target, &webview, &window),
            },
            Event::UserEvent(UserEvent::Window(_, w)) => match w {
                natives::Window::Tint(color) => com::tint_caption(window.hwnd(), &color),
                natives::Window::MailTo(address) => to_page("mailto", json!(address)),
                natives::Window::Unread(n) => {
                    unread = n;
                    title(unread);
                    tray_tip(tray.as_ref(), unread);
                }
                natives::Window::Quit => settle(After::Quit, &readers, &mut settling),
                natives::Window::CloseLetters => settle(After::Tell, &readers, &mut settling),
                // 页面里选了“最小化，继续收信”。
                natives::Window::Close => {
                    to_background(&window, tray.as_ref().filter(|_| tray_shown(&tray)), &shared.app, &mut told_tray);
                }
                natives::Window::Find(text, backward) => {
                    let _ = webview.evaluate_script(&find_script(&text, backward));
                }
                natives::Window::SyncNow => ask_poll(&loop_serial),
                natives::Window::Sync => {
                    // 登录好了（离线时用缓存也算）：双击的 .eml 现在可以打开。
                    ready = true;
                    for path in std::mem::take(&mut waiting) {
                        open_eml(&path, &mut readers, &mut next_reader, &shared, target, &webview, &window);
                    }
                    if !polling {
                        polling = true;
                        speed("list");
                        keep_polling(shared.app.clone(), pushed.clone(), loop_serial.clone());
                    }
                    if !demo && !pushed.load(Ordering::SeqCst) {
                        push.start();
                    }
                    ask_poll(&loop_serial);
                }
                natives::Window::OpenLetter(token) => {
                    if settling.is_some() {
                        letters::letters().ask_close(token); // 正在退出：一开就存好关掉。
                    }
                    open_letter(token, &mut readers, &mut next_reader, &mut places, &shared, target, &window);
                }
                other => main_window(other, &mut readers, &mut next_reader, &shared, target, &webview, &window),
            },
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } if window_id != window.id() => {
                match readers.iter_mut().find(|r| r.window.id() == window_id && r.letter.is_some()) {
                    // 上次点 ✕ 很久了页面还没回应（卡死了）：再点一次就关。
                    Some(r) if r.asked.is_some_and(|t| t.elapsed() > SETTLE_WAIT) => {
                        close(&mut readers, &mut places, target, |r| r.window.id() == window_id);
                    }
                    // 写信窗口：页面先存好草稿，再自己来关。页面还没起来时不关（信还在它手里），一直起不来才关。
                    Some(r) if r.ready() => {
                        r.asked.get_or_insert_with(Instant::now);
                        r.tell("letterClose", &json!({"all": false}));
                    }
                    Some(r) if r.since.elapsed() < STUCK => {}
                    _ => close(&mut readers, &mut places, target, |r| r.window.id() == window_id),
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                // 没登录或演示时后台没有事做，直接退出。
                let choice = (!demo && shared.app.account().is_ok()).then(|| shared.app.prefs()["closeAction"].clone());
                match choice.as_ref().map(|c| c.as_str().unwrap_or_default()) {
                    None | Some("quit") => settle(After::Quit, &readers, &mut settling),
                    Some("") => to_page("askClose", json!({"tray": tray_shown(&tray)})),
                    Some(_) => {
                        to_background(
                            &window,
                            tray.as_ref().filter(|_| tray_shown(&tray)),
                            &shared.app,
                            &mut told_tray,
                        );
                    }
                }
            }
            Event::LoopDestroyed => {
                remember(&readers, &mut places, &screens(target).0);
                tray = None; // 先拿走图标和窗口，不留点不动的。
                window.set_visible(false);
                readers.clear();
                LEAVING.store(true, Ordering::SeqCst);
                let (done, finished) = mpsc::channel();
                if loop_serial.send(Job::Last(done)).is_ok() {
                    let _ = finished.recv_timeout(EXIT_WAIT);
                }
                shared.app.leave();
                if demo {
                    let _ = shared.app.logout(false); // 放开缓存文件才删得掉；WebView2 占着的下次启动再删。
                    let _ = std::fs::remove_dir_all(&shared.app.data_dir);
                }
            }
            _ => {}
        }
        // 写信窗口都关好了（或本来就没有）。
        if settling.is_some() && readers.iter().all(|r| r.letter.is_none()) {
            match settling.take() {
                Some((After::Quit, _)) => *control_flow = ControlFlow::Exit,
                _ => to_page("lettersClosed", json!(true)),
            }
        }
    });
}

/// 点击系统提醒时要打开什么。
#[derive(Debug, Clone, PartialEq)]
pub enum NoticeTarget {
    None,
    Drafts,
    Message(String),
    Pending,
}

fn tray_menu() -> Vec<(Act, &'static str)> {
    vec![
        (Act::Open, pick("打开鸿雁", "Open Hongyan")),
        (Act::Compose, pick("写邮件", "New message")),
        (Act::Sync, pick("立即收信", "Check mail now")),
        (Act::Quit, pick("退出鸿雁", "Quit Hongyan")),
    ]
}

/// 写信窗口都关好以后：退出，或告诉主窗口（退出登录、换账号）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Quit,
    Tell,
}

/// 写信窗口存草稿最多等这么久。
const SETTLE_WAIT: Duration = Duration::from_secs(20);
/// 写信窗口的页面这么久还没起来，点 ✕ 就直接关。
const STUCK: Duration = Duration::from_secs(8);

/// 正在退出：排着的收信不做了。
static LEAVING: AtomicBool = AtomicBool::new(false);
/// 退出时最多等邮件线程这么久。
const EXIT_WAIT: Duration = Duration::from_secs(20);

/// 每个窗口都要收到的事件。
const FOR_ALL: [&str; 1] = ["aiStream"];

/// 主窗口的大小：屏幕放得下 1360×860 就用它，小屏幕或放大过的屏幕直接最大化，不会伸到任务栏下面。
fn fit(builder: WindowBuilder, monitor: Option<tao::monitor::MonitorHandle>) -> WindowBuilder {
    let (width, height) = (1360.0, 860.0);
    let roomy = monitor.is_none_or(|m| {
        let size = m.size().to_logical::<f64>(m.scale_factor());
        size.width >= width + 40.0 && size.height >= height + 100.0
    });
    builder.with_inner_size(tao::dpi::LogicalSize::new(width, height)).with_maximized(!roomy)
}

fn icon() -> Option<tao::window::Icon> {
    use tao::platform::windows::IconExtWindows;
    tao::window::Icon::from_resource(1, None).ok()
}

fn tray_tip(tray: Option<&tray::Tray>, unread: i64) {
    let Some(tray) = tray else { return };
    if unread > 0 {
        tray.tip(&say!("鸿雁 · {unread} 封未读", "Hongyan · {unread} unread"));
    } else {
        tray.tip(pick("鸿雁", "Hongyan"));
    }
}

/// 留在后台：有托盘图标时藏起窗口（全周期只提示一次去了哪里），没有时最小化到任务栏。
fn to_background(window: &tao::window::Window, tray: Option<&tray::Tray>, app: &App, told: &mut bool) {
    let Some(tray) = tray else {
        window.set_minimized(true);
        return;
    };
    window.set_visible(false);
    let already = *told || app.prefs().get("toldTray").and_then(Value::as_bool).unwrap_or(false);
    *told = true;
    if !already {
        let mut values = Map::new();
        values.insert("toldTray".into(), Value::Bool(true));
        let _ = app.set_prefs(&values);
        tray.balloon(
            pick("鸿雁仍在后台运行", "Hongyan is still running"),
            pick(
                "新邮件会在这里提醒。右键托盘图标可退出。",
                "New mail is announced here. Right-click the tray icon to quit.",
            ),
        );
    }
}

fn notice(title: &str, text: &str) {
    let _ =
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Warning).set_title(title).set_description(text).show();
}

/// 第一次启动：问要不要把原来 Python 版的资料复制一份过来。原来的不动。
fn offer_import(data: &Path) {
    let Some(old) = hy_app::import::old_data().filter(|_| hy_app::import::is_fresh(data)) else { return };
    let title = pick("第一次打开新版鸿雁", "First start of the new Hongyan");
    loop {
        // 先试着占住原来版本的互斥量：没开着就不提退出旧版，也防止询问期间旧版启动。
        let held = com::own_mutex(single::OLD_MUTEX);
        let description = if held.is_some() {
            pick(
                "要把原来版本的资料复制一份过来吗？\n\n包括登录信息、设置、签名、草稿、任务、工作记忆和邮件缓存。原来的版本不受影响，之后两版各用各的，改动不会互相同步。\n\n点“是”开始复制，点“否”从空白开始。",
                "Copy your data from the earlier version?\n\nThis covers sign-in, settings, signatures, drafts, tasks, work memory and the mail cache. The earlier version is not changed; afterwards the two are separate and do not sync.\n\nChoose Yes to copy, or No to start empty.",
            )
        } else {
            pick(
                "要把原来版本的资料复制一份过来吗？\n\n包括登录信息、设置、签名、草稿、任务、工作记忆和邮件缓存。原来的版本不受影响，之后两版各用各的，改动不会互相同步。\n\n原来的版本正在运行，请先从它的托盘图标退出，再点“是”。点“否”从空白开始。",
                "Copy your data from the earlier version?\n\nThis covers sign-in, settings, signatures, drafts, tasks, work memory and the mail cache. The earlier version is not changed; afterwards the two are separate and do not sync.\n\nThe earlier version is running. Quit it from its tray icon first, then choose Yes. Choose No to start empty.",
            )
        };
        let yes = rfd::MessageDialog::new()
            .set_title(title)
            .set_buttons(rfd::MessageButtons::YesNo)
            .set_description(description)
            .show();
        if yes != rfd::MessageDialogResult::Yes {
            return;
        }
        // 原来开着时再确认一次它已经退出了；本来没开着的继续占着互斥量直到复制完。
        let Some(_closed) = held.or_else(|| com::own_mutex(single::OLD_MUTEX)) else {
            notice(
                title,
                pick(
                    "原来的版本还开着。请从它的托盘图标选“退出”，再试一次。",
                    "The earlier version is still running. Choose Quit from its tray icon, then try again.",
                ),
            );
            continue;
        };
        if hy_app::import::import(&old, data, &hy_vault::Dpapi).is_err() {
            notice(
                title,
                pick(
                    "没有复制成功，原来的资料没有变化。这次从空白开始；登录之前再次打开还会询问。",
                    "The copy failed; the earlier data is unchanged. Hongyan starts empty now and asks again next time if you have not signed in.",
                ),
            );
        }
        return;
    }
}

/// 双击的 .eml 在读信窗口里只读打开。
fn open_eml(
    path: &Path,
    readers: &mut Vec<Reader>,
    next: &mut u64,
    shared: &Shared,
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    main: &wry::WebView,
    main_win: &tao::window::Window,
) {
    match open_eml_file(&shared.app, path) {
        Ok(mid) => main_window(natives::Window::OpenReader(mid), readers, next, shared, target, main, main_win),
        Err(code) => notice(pick("打开邮件文件", "Open message file"), user_message(code.as_str())),
    }
}

/// 各窗口的页面共用的东西。
struct Shared {
    app: Arc<App>,
    proxy: EventLoopProxy<UserEvent>,
    serial: mpsc::Sender<Job>,
    web: PathBuf,
}

/// 一个弹出的窗口：读信（双击弹出）或写信。同一个界面的另一种布局，和主窗口共用邮件线程。
struct Reader {
    key: u64,
    /// 读的那封邮件；写信窗口是空的。
    mid: String,
    letter: Option<letters::Ticket>,
    since: Instant,
    /// 点过 ✕，页面还没回应。
    asked: Option<Instant>,
    webview: wry::WebView,
    window: tao::window::Window,
}

impl Reader {
    fn front(&self) {
        self.window.set_minimized(false);
        self.window.set_focus();
    }

    fn tell(&self, name: &str, value: &Value) {
        let script = format!("window.__hyEvent({},{})", json!(name), Value::String(value.to_string()));
        let _ = self.webview.evaluate_script(&script);
    }

    /// 要这封信存好就关；页面还没起来时，随信一起告诉它。
    fn ask_close(&self) {
        if let Some(t) = &self.letter {
            letters::letters().ask_close(t.0);
        }
        self.tell("letterClose", &json!({"all": true}));
    }

    /// 写信窗口的页面已经拿到它的信。
    fn ready(&self) -> bool {
        self.letter.as_ref().is_some_and(|t| letters::letters().taken(t.0))
    }

    fn place(&self) -> Option<place::Place> {
        if self.letter.is_none() || self.window.is_minimized() {
            return None;
        }
        let (at, size) = (self.window.outer_position().ok()?, self.window.inner_size().cast::<i32>());
        Some(place::Place { x: at.x, y: at.y, w: size.width, h: size.height, max: self.window.is_maximized() })
    }
}

type Target = tao::event_loop::EventLoopWindowTarget<UserEvent>;

/// 接着的屏幕，和它们的句柄（同一个顺序）。
fn screens(target: &Target) -> (Vec<place::Screen>, Vec<tao::monitor::MonitorHandle>) {
    let all: Vec<_> = target.available_monitors().collect();
    let of = |m: &tao::monitor::MonitorHandle| {
        let (at, size) = (m.position(), m.size().cast::<i32>());
        place::Screen { x: at.x, y: at.y, w: size.width, h: size.height, scale: m.scale_factor() }
    };
    (all.iter().map(of).collect(), all)
}

/// 记下写信窗口现在的位置和大小（最后开的那个为准）。
fn remember(readers: &[Reader], places: &mut place::Places, screens: &[place::Screen]) {
    if let Some(now) = readers.iter().rev().find_map(Reader::place) {
        places.set(screens, place::note(now, places.get(screens), screens));
    }
}

fn close(readers: &mut Vec<Reader>, places: &mut place::Places, target: &Target, which: impl Fn(&Reader) -> bool) {
    let gone: Vec<Reader> = readers.extract_if(.., |r| which(r)).collect();
    remember(&gone, places, &screens(target).0);
}

/// 打开一个写信窗口：放在上次的位置；没记过时放到主窗口不在的那个屏幕。
fn open_letter(
    token: u64,
    readers: &mut Vec<Reader>,
    next: &mut u64,
    places: &mut place::Places,
    shared: &Shared,
    target: &Target,
    main: &tao::window::Window,
) {
    let ticket = letters::Ticket(token);
    let (screens, monitors) = screens(target);
    remember(readers, places, &screens);
    let here = main.current_monitor().and_then(|m| monitors.iter().position(|o| *o == m)).unwrap_or(0);
    let others: Vec<(i32, i32)> = readers.iter().filter_map(Reader::place).map(|p| (p.x, p.y)).collect();
    let mut builder = WindowBuilder::new()
        .with_title(pick("鸿雁 · 写邮件", "Hongyan · New message"))
        .with_window_icon(icon())
        .with_min_inner_size(tao::dpi::LogicalSize::new(560.0, 420.0));
    let place = place::choose(places.get(&screens), &screens, here, &others);
    if let Some(p) = place {
        builder = builder
            .with_position(tao::dpi::PhysicalPosition::new(p.x, p.y))
            .with_inner_size(tao::dpi::PhysicalSize::new(p.w, p.h))
            .with_maximized(p.max);
    }
    let failed = || notice(pick("鸿雁", "Hongyan"), user_message(ErrorCode::Internal.as_str()));
    let Ok(window) = builder.build(target) else { return failed() };
    *next += 1;
    let Ok(webview) = page(shared, *next, &format!("{APP_URL}#letter={token}"), &window) else { return failed() };
    {
        use wry::WebViewExtWindows;
        com::reload_after_crash(&webview.webview());
    }
    let _ = webview.focus();
    readers.push(Reader {
        key: *next,
        mid: String::new(),
        letter: Some(ticket),
        since: Instant::now(),
        asked: None,
        webview,
        window,
    });
}

/// WebView2 没有查找接口：用页面的 window.find（不区分大小写、循环找）。
fn find_script(text: &str, backward: bool) -> String {
    format!("window.find({},false,{backward},true)", Value::String(text.to_owned()))
}

/// 所有页面都从这里建：无痕（正文、图片和缓存不留在磁盘上），WebView2 自己的文件放在数据目录里，不放程序旁边。
fn view(
    app: &App,
    window: &tao::window::Window,
    setup: impl for<'a> FnOnce(WebViewBuilder<'a>) -> WebViewBuilder<'a>,
) -> wry::Result<wry::WebView> {
    let mut context = wry::WebContext::new(Some(app.data_dir.join("webview")));
    setup(WebViewBuilder::new_with_web_context(&mut context).with_incognito(true)).build(window)
}

/// 一个窗口的页面：`win` 标出调用从哪个窗口来，回复和窗口操作都回到它。
fn page(shared: &Shared, win: u64, url: &str, window: &tao::window::Window) -> wry::Result<wry::WebView> {
    let web = shared.web.clone();
    let named = shared.proxy.clone();
    let (ipc_app, ipc_proxy, serial) = (shared.app.clone(), shared.proxy.clone(), shared.serial.clone());
    view(&shared.app, window, move |builder| {
        builder
            .with_custom_protocol("hongyan".into(), move |_id, request| serve(&web, &request))
            .with_https_scheme(true)
            .with_ipc_handler(move |request: Request<String>| {
                let Some(call) = serde_json::from_str::<Value>(request.body()).ok() else { return };
                let text = |k: &str| call.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                let (id, method, args) = (text("id"), text("method"), text("args"));
                if natives::NATIVE.contains(&method.as_str()) {
                    let (app, proxy) = (ipc_app.clone(), ipc_proxy.clone());
                    std::thread::spawn(move || {
                        let params = serde_json::from_str::<Value>(&args)
                            .ok()
                            .and_then(|v| v.as_object().cloned())
                            .unwrap_or_default();
                        let window = |w| {
                            let _ = proxy.send_event(UserEvent::Window(win, w));
                        };
                        let (ok, payload) = match natives::call(&app, &method, &params, &window) {
                            Ok(mut value) => {
                                hy_core::error::with_text(&mut value);
                                (true, value.to_string())
                            }
                            Err(e) => (false, error_payload(&e).to_string()),
                        };
                        let _ = proxy.send_event(UserEvent::Reply(win, id, ok, payload));
                    });
                } else if READERS.contains(&method.as_str()) || AI_METHODS.contains(&method.as_str()) {
                    let (app, proxy) = (ipc_app.clone(), ipc_proxy.clone());
                    std::thread::spawn(move || {
                        let (ok, payload) = run(&app, &method, &args, &proxy);
                        let _ = proxy.send_event(UserEvent::Reply(win, id, ok, payload));
                    });
                } else {
                    let _ = serial.send(Job::Page(win, id, method, args));
                }
            })
            .with_document_title_changed_handler(move |name| {
                if win != 0 && !name.is_empty() {
                    let _ = named.send_event(UserEvent::Named(win, name));
                }
            })
            // 页面只有鸿雁自己的；邮件里的链接和新窗口一律交给默认浏览器。
            .with_navigation_handler(|url| {
                let own = url.starts_with(APP_ORIGIN) || url.starts_with("about:") || url.starts_with("data:");
                if !own {
                    natives::open_url(&url);
                }
                own
            })
            .with_new_window_req_handler(|url, _| {
                natives::open_url(&url);
                wry::NewWindowResponse::Deny
            })
            .with_url(url)
    })
}

/// 和窗口本身无关、在事件循环线程上做的事：开读信窗口、关掉全部、转给主窗口的事件。
fn main_window(
    w: natives::Window,
    readers: &mut Vec<Reader>,
    next: &mut u64,
    shared: &Shared,
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    main: &wry::WebView,
    main_win: &tao::window::Window,
) {
    match w {
        natives::Window::OpenReader(mid) => {
            if let Some(r) = readers.iter().find(|r| r.letter.is_none() && r.mid == mid) {
                return r.front();
            }
            let mut builder = WindowBuilder::new()
                .with_title(pick("鸿雁 · 邮件", "Hongyan · Message"))
                .with_window_icon(icon())
                .with_min_inner_size(tao::dpi::LogicalSize::new(560.0, 420.0));
            if let Some(m) = main_win.current_monitor().or_else(|| target.primary_monitor()) {
                let (at, size) = (m.position(), m.size().cast::<i32>());
                let screen = place::Screen { x: at.x, y: at.y, w: size.width, h: size.height, scale: m.scale_factor() };
                let open = readers.iter().filter(|r| r.letter.is_none()).count();
                let p = place::reader(&screen, open);
                builder = builder
                    .with_position(tao::dpi::PhysicalPosition::new(p.x, p.y))
                    .with_inner_size(tao::dpi::PhysicalSize::new(p.w, p.h));
            } else {
                builder = builder.with_inner_size(tao::dpi::LogicalSize::new(980.0, 820.0));
            }
            let Ok(window) = builder.build(target) else {
                return;
            };
            *next += 1;
            let url = format!("{APP_URL}#reader={}", encode(&mid));
            let Ok(webview) = page(shared, *next, &url, &window) else { return };
            readers.push(Reader { key: *next, mid, letter: None, since: Instant::now(), asked: None, webview, window });
        }
        natives::Window::CloseReaders => readers.retain(|r| r.letter.is_some()),
        natives::Window::FrontLetter(token) => {
            if let Some(r) = readers.iter().find(|r| r.letter.as_ref().is_some_and(|t| t.0 == token)) {
                r.front();
            }
        }
        natives::Window::TellLetter(token, name) => {
            if let Some(r) = readers.iter().find(|r| r.letter.as_ref().is_some_and(|t| t.0 == token)) {
                r.tell(name, &Value::Null);
            }
        }
        natives::Window::Notify(name, value) => {
            let script = format!("window.__hyEvent({},{})", Value::String(name), Value::String(value));
            let _ = main.evaluate_script(&script);
        }
        _ => {}
    }
}

/// 网址片段里的邮件编号（同 encodeURIComponent）。
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// 打印或导出 PDF：不显示的窗口里载入独立文档（页面策略不许脚本），载入后交给 WebView2。
struct Printing {
    key: u64,
    /// 发起的窗口：结果的 printed 事件发给它。
    win: u64,
    pdf: Option<PathBuf>,
    _window: tao::window::Window,
    webview: wry::WebView,
}

impl Printing {
    fn start(
        app: &App,
        target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
        proxy: &EventLoopProxy<UserEvent>,
        key: u64,
        win: u64,
        html: &str,
        pdf: Option<PathBuf>,
    ) -> Option<Self> {
        let window = WindowBuilder::new()
            .with_visible(false)
            .with_title(pick("鸿雁 · 打印", "Hongyan · Print"))
            .build(target)
            .ok()?;
        let proxy = proxy.clone();
        let webview = view(app, &window, move |builder| {
            builder.with_html(html).with_on_page_load_handler(move |event, _| {
                if matches!(event, wry::PageLoadEvent::Finished) {
                    let _ = proxy.send_event(UserEvent::Printable(key));
                }
            })
        })
        .ok()?;
        Some(Self { key, win, pdf, _window: window, webview })
    }

    fn kind(&self) -> &'static str {
        if self.pdf.is_some() { "pdf" } else { "print" }
    }

    /// 打印：系统打印对话框；导出：写 PDF，写完发 Printed。交不出去时 false。
    #[cfg(windows)]
    fn go(&self, proxy: &EventLoopProxy<UserEvent>) -> bool {
        use wry::WebViewExtWindows;
        let core = self.webview.webview();
        match &self.pdf {
            None => com::show_print_ui(&core),
            Some(path) => {
                let (proxy, key) = (proxy.clone(), self.key);
                com::print_to_pdf(
                    &core,
                    path,
                    Box::new(move |ok| {
                        let _ = proxy.send_event(UserEvent::Printed(key, ok));
                    }),
                )
            }
        }
    }

    #[cfg(not(windows))]
    fn go(&self, _: &EventLoopProxy<UserEvent>) -> bool {
        false
    }
}

/// 打印结果发给发起的窗口（失败只给固定文字）。
fn printed(main: &wry::WebView, readers: &[Reader], win: u64, kind: &str, ok: bool) {
    let message = if ok { "" } else { user_message("PRINT_FAILED") };
    let payload = json!({"kind": kind, "ok": ok, "message": message}).to_string();
    let script = format!("window.__hyEvent(\"printed\",{})", Value::String(payload));
    if win == 0 {
        let _ = main.evaluate_script(&script);
    } else if let Some(r) = readers.iter().find(|r| r.key == win) {
        let _ = r.webview.evaluate_script(&script);
    }
}

/// 读入双击的 .eml（太大、读不了的给固定错误码），只读导入 → eml: 编号。
fn open_eml_file(app: &App, path: &Path) -> Result<String, ErrorCode> {
    let size = std::fs::metadata(path).map_err(|_| ErrorCode::EmlUnreadable)?.len();
    if size > hy_mail::read::MAX_EML_BYTES as u64 {
        return Err(ErrorCode::EmlTooLarge);
    }
    let raw = std::fs::read(path).map_err(|_| ErrorCode::EmlUnreadable)?;
    app.account().and_then(|a| a.mail.import_eml(raw)).map_err(|e| e.code)
}
