//! 鸿雁桌面宿主（ADR-0008）：tao 窗口 + wry（WebView2）承载 `web/` 里的原界面。
//! 界面经 `qwebchannel.js` 垫片调用 `bridge.call(id, method, args)`；这里把调用交给 `hy_app::App`，
//! 写操作排在一个邮件线程上按顺序执行，只读的另开线程（读信不排在收信后面）。
#![windows_subsystem = "windows"]

use hy_app::App;
use hy_core::error::{AppError, ErrorCode, login_message, user_message};
use hy_core::i18n::{self, Lang, pick};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::WindowBuilder;
use wry::WebViewBuilder;
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
use wry::http::{Request, Response, StatusCode, header::CONTENT_TYPE};

/// WebView2 上私有协议 `hongyan://app/` 表现为 `https://hongyan.app/`。
#[cfg(windows)]
const APP_URL: &str = "https://hongyan.app/index.html";
#[cfg(not(windows))]
const APP_URL: &str = "hongyan://app/index.html";
#[cfg(windows)]
mod com;
mod natives;
#[cfg(windows)]
mod pdf;

const SHIM: &str = include_str!("qwebchannel.js");
/// 只读、不排队的方法（原系统的 fast / reader 线程池）。
const READERS: [&str; 7] =
    ["savedLogin", "prefs", "profile", "cachedView", "openMessage", "certificateStatus", "sharedMailboxes"];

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
    /// 打印用的文档载入好了。
    Printable(u64),
    /// 导出 PDF 写完了（成功与否）。
    Printed(u64, bool),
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
    /// 收信（定时、立即收信、断网后重试）；结果作为 synced / syncError 事件广播。
    Poll,
}

fn error_payload(e: &AppError) -> Value {
    let code = e.code.as_str();
    json!({"code": code, "message": user_message(code)})
}

/// 收一次信；成功后补发离线发件箱（原 internal:poll / internal:flush）。断网时 15 秒后重试。
fn poll(app: &App, proxy: &EventLoopProxy<UserEvent>, serial: &mpsc::Sender<Job>) {
    let emit = |name: &str, value: &Value| {
        let _ = proxy.send_event(UserEvent::Event(name.into(), value.to_string()));
    };
    match app.call("poll", &Map::new()) {
        Ok(value) => {
            emit("synced", &value);
            if let Ok(flushed) = app.call("flushOutbox", &Map::new())
                && flushed["results"].as_array().is_some_and(|r| !r.is_empty())
            {
                emit("outboxFlushed", &flushed);
            }
        }
        Err(e) => {
            if hy_core::error::NETWORK.contains(&e.code) {
                let serial = serial.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(15));
                    let _ = serial.send(Job::Poll);
                });
            }
            emit("syncError", &error_payload(&e));
        }
    }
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
        std::thread::sleep(std::time::Duration::from_millis(ms));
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
static MCP_APP: std::sync::OnceLock<Arc<App>> = std::sync::OnceLock::new();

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
    if result.is_ok() && matches!(method, "setMcp" | "setFeatureHidden") {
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
                let _ = proxy.send_event(UserEvent::Event("authRequired".into(), "null".into()));
            } else if !sign_in && matches!(error.code, ErrorCode::AuthRejected | ErrorCode::AuthChallenge) {
                let payload = json!({"message": login_message(code, &error.category)}).to_string();
                let _ = proxy.send_event(UserEvent::Event("authRequired".into(), payload));
            }
            (false, json!({"code": code, "message": text}).to_string())
        }
    }
}

fn main() -> wry::Result<()> {
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let data = hy_app::data_root(&beside);
    let app = match App::new(&data, Arc::new(hy_vault::Dpapi), hy_app::online::coremail()) {
        Ok(app) => Arc::new(app),
        Err(_) => return Ok(()),
    };
    #[cfg(windows)]
    app.start_language(Lang::from_langid(com::ui_langid()));
    let web = web_dir(&beside);
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title(pick("鸿雁", "Hongyan"))
        .with_inner_size(tao::dpi::LogicalSize::new(1280.0, 820.0))
        .build(&event_loop)
        .map_err(|_| wry::Error::InitScriptError)?;

    // 邮件线程：写操作按到达顺序执行。
    let (serial, queue) = mpsc::channel::<Job>();
    {
        let (app, proxy, again) = (app.clone(), proxy.clone(), serial.clone());
        std::thread::spawn(move || {
            for job in queue {
                match job {
                    Job::Page(win, id, method, args) => {
                        let (ok, payload) = run(&app, &method, &args, &proxy);
                        hold_if_held(&method, ok, &payload, &again);
                        let _ = proxy.send_event(UserEvent::Reply(win, id, ok, payload));
                    }
                    Job::Poll => poll(&app, &proxy, &again),
                    Job::Release(local_id, revision) => {
                        // 撤销等待结束：结果作为 sendResult 事件广播（原 internal:release）。
                        let value = app.release_send(&local_id, revision).unwrap_or_else(|e| {
                            let code = e.code.as_str();
                            json!({"state": "Error", "localId": local_id, "code": code, "message": user_message(code)})
                        });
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
    let interval = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let _ = MCP_APP.set(app.clone());
    mcp_sync();
    let shared = Shared { app: app.clone(), proxy: proxy.clone(), serial: serial.clone(), web: web.clone() };
    let webview = page(&shared, 0, APP_URL).build(&window)?;
    let mut readers: Vec<Reader> = Vec::new();
    let mut printing: Vec<Printing> = Vec::new();
    // 资源管理器里双击的 .eml（命令行参数）：登录收信后在读信窗口里只读打开。
    let mut eml: Option<PathBuf> = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("eml")));
    let mut next_reader = 0u64;

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Window(win, natives::Window::Print(html, pdf))) => {
                next_reader += 1;
                // 系统打印对话框打开后不知道什么时候打完：上一次的留到下一次打印才关。
                printing.retain(|p| p.pdf.is_some());
                if let Some(job) = Printing::start(target, &shared.proxy, next_reader, win, &html, pdf) {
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
                if name == "synced"
                    && let Some(path) = eml.take()
                {
                    match open_eml_file(&shared.app, &path) {
                        Ok(mid) => main_window(
                            natives::Window::OpenReader(mid),
                            &mut readers,
                            &mut next_reader,
                            &shared,
                            target,
                            &webview,
                        ),
                        Err(code) => {
                            let _ = rfd::MessageDialog::new()
                                .set_level(rfd::MessageLevel::Warning)
                                .set_title(pick("打开邮件文件", "Open message file"))
                                .set_description(user_message(code.as_str()))
                                .show();
                        }
                    }
                }
                let script = format!("window.__hyEvent({},{})", Value::String(name), Value::String(payload));
                let _ = webview.evaluate_script(&script);
            }
            Event::UserEvent(UserEvent::Window(win, w)) if win != 0 => match w {
                // 读信窗口：关的是它自己；查找在它自己的页面里。
                natives::Window::Close => readers.retain(|r| r.key != win),
                natives::Window::Find(text, backward) => {
                    if let Some(r) = readers.iter().find(|r| r.key == win) {
                        let _ = r.webview.evaluate_script(&find_script(&text, backward));
                    }
                }
                other => main_window(other, &mut readers, &mut next_reader, &shared, target, &webview),
            },
            Event::UserEvent(UserEvent::Window(_, w)) => match w {
                natives::Window::Unread(n) => {
                    let name = pick("鸿雁", "Hongyan");
                    window.set_title(&if n > 0 { format!("{name} ({n})") } else { name.to_owned() });
                }
                natives::Window::Close => *control_flow = ControlFlow::Exit,
                natives::Window::Find(text, backward) => {
                    let _ = webview.evaluate_script(&find_script(&text, backward));
                }
                natives::Window::SyncNow => {
                    let _ = loop_serial.send(Job::Poll);
                }
                natives::Window::Sync(seconds) => {
                    // 第一次开计时器；之后只改间隔。
                    if interval.swap(seconds, std::sync::atomic::Ordering::SeqCst) == 0 {
                        let (interval, serial) = (interval.clone(), loop_serial.clone());
                        std::thread::spawn(move || {
                            loop {
                                let wait = interval.load(std::sync::atomic::Ordering::SeqCst).max(30);
                                std::thread::sleep(std::time::Duration::from_secs(wait));
                                if serial.send(Job::Poll).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                    let _ = loop_serial.send(Job::Poll);
                }
                other => main_window(other, &mut readers, &mut next_reader, &shared, target, &webview),
            },
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } if window_id != window.id() => {
                readers.retain(|r| r.window.id() != window_id);
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

/// 各窗口的页面共用的东西。
struct Shared {
    app: Arc<App>,
    proxy: EventLoopProxy<UserEvent>,
    serial: mpsc::Sender<Job>,
    web: PathBuf,
}

/// 一个读信窗口（双击弹出）：同一个界面的只读信布局，和主窗口共用邮件线程。
struct Reader {
    key: u64,
    mid: String,
    window: tao::window::Window,
    webview: wry::WebView,
}

/// WebView2 没有查找接口：用页面的 window.find（不区分大小写、循环找）。
fn find_script(text: &str, backward: bool) -> String {
    format!("window.find({},false,{backward},true)", Value::String(text.to_owned()))
}

/// 一个窗口的页面：`win` 标出调用从哪个窗口来，回复和窗口操作都回到它。
fn page<'a>(shared: &Shared, win: u64, url: &str) -> WebViewBuilder<'a> {
    let web = shared.web.clone();
    let (ipc_app, ipc_proxy, serial) = (shared.app.clone(), shared.proxy.clone(), shared.serial.clone());
    WebViewBuilder::new()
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
        .with_url(url)
}

/// 和窗口本身无关、在事件循环线程上做的事：开读信窗口、关掉全部、转给主窗口的事件。
fn main_window(
    w: natives::Window,
    readers: &mut Vec<Reader>,
    next: &mut u64,
    shared: &Shared,
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    main: &wry::WebView,
) {
    match w {
        natives::Window::OpenReader(mid) => {
            if let Some(r) = readers.iter().find(|r| r.mid == mid) {
                r.window.set_minimized(false);
                r.window.set_focus();
                return;
            }
            let Ok(window) = WindowBuilder::new()
                .with_title(pick("鸿雁 · 邮件", "Hongyan · Message"))
                .with_inner_size(tao::dpi::LogicalSize::new(980.0, 820.0))
                .with_min_inner_size(tao::dpi::LogicalSize::new(560.0, 420.0))
                .build(target)
            else {
                return;
            };
            *next += 1;
            let url = format!("{APP_URL}#reader={}", encode(&mid));
            let Ok(webview) = page(shared, *next, &url).build(&window) else { return };
            readers.push(Reader { key: *next, mid, window, webview });
        }
        natives::Window::CloseReaders => readers.clear(),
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
        let webview = WebViewBuilder::new()
            .with_html(html)
            .with_on_page_load_handler(move |event, _| {
                if matches!(event, wry::PageLoadEvent::Finished) {
                    let _ = proxy.send_event(UserEvent::Printable(key));
                }
            })
            .build(&window)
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
