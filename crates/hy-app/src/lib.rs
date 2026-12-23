//! 应用门面（替代原 `app/backend.py`）：界面的每个 bridge 方法在 `App::call` 的方法表里分派到一个用例；
//! 结果里的错误码补上文字；会话与重登在 `Online`。不放领域规则：规则在下层 crate。

mod about;
mod about_draft;
mod actions;
mod aftersend;
mod ai;
mod archive;
mod ask;
mod assist;
mod autosave;
pub mod certificates;
mod compose;
mod daily;
pub mod demo;
mod facts;
pub mod import;
mod lang;
mod mcp;
mod memory;
mod notes;
pub mod online;
mod people;
pub mod prefs;
mod sync;
mod task_ai;
mod tasks;
mod understand;
mod understand_ai;
pub mod usage;
mod weekly;

use certificates::Certificates;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_crypto::service::CryptoService;
use hy_mail::certs::Certificates as MailCerts;
use hy_mail::contacts::Contacts;
use hy_mail::draft::DraftStore;
use hy_mail::outbox::{BuildSmime, Outbox};
use hy_mail::rules::Rules;
use hy_mail::send::Submitter;
use hy_mail::sending::Sending;
use hy_mail::smime::SmimeBuilder;
use hy_mail::{Mail, MailCache};
use hy_vault::Protector;
use online::{Connector, Login, Online};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

pub const DEFAULT_SERVER: &str = "https://newmail.inspur.com/coremail/";

/// 已打开的账号：加密缓存和它上面的邮件用例。
#[derive(Debug)]
pub struct Account {
    pub username: String,
    pub cache: Arc<MailCache>,
    pub mail: Arc<Mail>,
    pub contacts: Arc<Contacts>,
    pub rules: Arc<Rules>,
    pub drafts: Arc<DraftStore>,
    pub submitter: Arc<Submitter>,
    pub sending: Arc<Sending>,
    /// 工作记忆库；打不开时是错误码（邮件照常用）。
    pub(crate) memory: Result<Arc<hy_memory::store::MemoryStore>, ErrorCode>,
    identity: Arc<Mutex<(Vec<String>, String)>>,
    /// 这次运行已从服务器刷新过身份（快速启动时还是缓存的）。
    identity_fresh: std::sync::atomic::AtomicBool,
    /// 这次登录里理解层失败过的邮件等。
    pub(crate) understood: Mutex<understand::Session>,
    /// 理解的几封同时调 AI，写记忆一封一封来。
    pub(crate) understand_write: Mutex<()>,
    /// 本地存档（只读）。
    pub(crate) archive: Arc<archive::Archive>,
}

pub struct App {
    pub data_dir: PathBuf,
    protector: Arc<dyn Protector>,
    pub crypto: Arc<CryptoService>,
    online: Arc<Online>,
    account: RwLock<Option<Arc<Account>>>,
    opener: Mutex<Option<sync::Opener>>,
    /// 任务中心：第一次用到时才打开。
    tasks: Mutex<Option<Arc<hy_tasks::center::TaskCenter>>>,
    ai: Mutex<ai::AiState>,
    /// 读改写 ai.bin 时一次一个。
    ai_lock: Mutex<()>,
    /// 网络检查用的探测。
    probe: Mutex<Arc<dyn hy_protocol::netcheck::Probe>>,
    /// 正在流式输出的回答（req → 要不要停）：几个写信窗口可以同时起草，各停各的。
    ai_running: Mutex<BTreeMap<String, Arc<AtomicBool>>>,
    /// 改资料时一次一个。
    notes_lock: Mutex<()>,
    /// 宿主给页面发事件（流式文字、进度）。
    events: Mutex<Option<Events>>,
    usage: usage::UsageTracker,
    /// 问鸿雁的对话和计划（只在内存里）。
    ask: ask::AskState,
    autostart: Mutex<Option<Box<dyn prefs::Autostart>>>,
    /// 上次去取每日一句的时间。
    daily_tried: Mutex<Option<std::time::Instant>>,
    /// 启动时打开账号，一次一个。
    opening: Mutex<()>,
    /// 本机只读 MCP 的编号和使用次数。
    mcp: mcp::McpState,
}

/// 发给页面的事件：名字和内容。
pub type Events = Box<dyn Fn(&str, Value) + Send + Sync>;

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App").field("data_dir", &self.data_dir).finish_non_exhaustive()
    }
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::InvalidRequest)
}

/// 账号的本机文件名：服务器和账号的摘要。
fn account_key(server: &str, username: &str) -> String {
    let digest = Sha256::digest(format!("{server}\n{}", username.to_lowercase()).as_bytes());
    digest.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn stored() -> AppError {
    AppError::new(ErrorCode::LocalStorageUnavailable)
}

/// 页面参数里的字段。
struct Args<'a>(&'a Map<String, Value>);

impl Args<'_> {
    fn str(&self, k: &str) -> AppResult<&str> {
        match self.0.get(k) {
            Some(Value::String(s)) => Ok(s),
            _ => Err(invalid()),
        }
    }
    fn str_or(&self, k: &str, default: &'static str) -> AppResult<String> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(default.to_owned()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(Value::Number(n)) => Ok(n.to_string()),
            _ => Err(invalid()),
        }
    }
    fn bool_or(&self, k: &str, default: bool) -> AppResult<bool> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            _ => Err(invalid()),
        }
    }
    fn opt_bool(&self, k: &str) -> AppResult<Option<bool>> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            _ => Err(invalid()),
        }
    }
    fn int_or(&self, k: &str, default: i64) -> AppResult<i64> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(default),
            Some(v) => v.as_i64().ok_or_else(invalid),
        }
    }
    fn object(&self, k: &str) -> AppResult<&Map<String, Value>> {
        self.0.get(k).and_then(Value::as_object).ok_or_else(invalid)
    }
}

fn to_value(value: impl serde::Serialize) -> AppResult<Value> {
    serde_json::to_value(value).map_err(|_| AppError::new(ErrorCode::Internal))
}

/// 数据目录：`HONGYAN_DATA_DIR`，否则 `%LOCALAPPDATA%\Hongyan-rs`，写不了时程序旁的 `HongyanData`。
/// 和原来的 Python 版（`CoremailDesktopPreview`）分开；它的资料由 `import` 复制过来。
pub fn data_root(beside_program: &Path) -> PathBuf {
    if let Some(dir) = std::env::var_os("HONGYAN_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let preferred = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join(hy_mcp::DATA_FOLDER);
    let writable = |dir: &Path| {
        std::fs::create_dir_all(dir).is_ok() && {
            let probe = dir.join(".write-test");
            let ok = std::fs::write(&probe, b"").is_ok();
            let _ = std::fs::remove_file(&probe);
            ok
        }
    };
    let beside = beside_program.join("HongyanData");
    if writable(&preferred) || !writable(&beside) { preferred } else { beside }
}

/// 比这慢的调用记下来。
const SLOW: std::time::Duration = std::time::Duration::from_millis(400);

impl App {
    pub fn new(data_dir: &Path, protector: Arc<dyn Protector>, connect: Connector) -> AppResult<Self> {
        std::fs::create_dir_all(data_dir).map_err(|_| stored())?;
        Ok(Self {
            data_dir: data_dir.to_owned(),
            protector,
            crypto: Arc::new(CryptoService::new()),
            online: Arc::new(Online::new(connect)),
            account: RwLock::new(None),
            opener: Mutex::new(None),
            tasks: Mutex::new(None),
            ai: Mutex::new(ai::AiState::new(Arc::new(hy_llm::UreqHttp::new(std::time::Duration::from_secs(60))))),
            ai_lock: Mutex::new(()),
            probe: Mutex::new(Arc::new(hy_protocol::netcheck::SystemProbe::default())),
            ai_running: Mutex::default(),
            notes_lock: Mutex::new(()),
            events: Mutex::new(None),
            usage: usage::UsageTracker::new(data_dir.join("usage.json")),
            ask: ask::AskState::default(),
            autostart: Mutex::new(None),
            daily_tried: Mutex::new(None),
            opening: Mutex::new(()),
            mcp: mcp::McpState::default(),
        })
    }

    /// 保存的密码被服务器拒绝的原因（之后没再登录过）：后台先发现时，登录框也要说得出为什么。
    pub fn refused(&self) -> Option<AppError> {
        self.online.refused()
    }

    /// 记住服务器会话，下次启动接着用（ADR-0011）。
    pub fn keep_session(&self, resume: online::Resumer) {
        self.online.keep(self.data_dir.join("session.bin"), self.protector.clone(), resume);
    }

    pub fn account(&self) -> AppResult<Arc<Account>> {
        self.account
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| AppError::new(ErrorCode::NotAuthenticated))
    }

    fn certificates(&self) -> Certificates<'_> {
        Certificates { file: self.data_dir.join("certificate.bin"), protector: &*self.protector, crypto: &self.crypto }
    }

    /// 界面的一次调用。方法名就是原系统 `BACKEND_METHODS` 的键；不认识的方法拒绝。
    pub fn call(&self, method: &str, params: &Map<String, Value>) -> AppResult<Value> {
        let started = std::time::Instant::now();
        let result = self.dispatch(method, params);
        if started.elapsed() >= SLOW {
            self.note_speed(&format!("{method} {}ms", started.elapsed().as_millis()));
        }
        // 出了问题能查：只记方法名、固定错误码和耗时。没登录、填错内容这类日常提示不记。
        if let Err(e) = &result
            && !matches!(e.code, ErrorCode::NotAuthenticated | ErrorCode::InvalidRequest)
        {
            let line = format!("{method} {} {}ms", e.code.as_str(), started.elapsed().as_millis());
            hy_core::diagnostics::append(&self.data_dir.join("hongyan-errors.log"), &line);
        }
        result
    }

    /// 快慢的记录：只有步骤或方法名和毫秒数。
    pub fn note_speed(&self, line: &str) {
        hy_core::diagnostics::append(&self.data_dir.join("hongyan-speed.log"), line);
    }

    fn dispatch(&self, method: &str, params: &Map<String, Value>) -> AppResult<Value> {
        self.usage.record_method(method, params); // 只计主动用到的功能，被动的轮询不算。
        let a = Args(params);
        let mut result = match method {
            "savedLogin" => self.saved_login(),
            "networkCheck" => {
                let server = self.saved_login()["server"].as_str().unwrap_or(DEFAULT_SERVER).to_owned();
                let probe = guard(&self.probe).clone();
                hy_protocol::netcheck::check(&server, probe.as_ref())
            }
            "login" => self.login(
                &a.str_or("server", "")?,
                &a.str_or("username", "")?,
                &a.str_or("password", "")?,
                a.bool_or("remember", false)?,
            )?,
            "autoLogin" => self.auto_login()?,
            "rebuildCache" => self.rebuild_cache(&a.str_or("server", "")?, &a.str_or("username", "")?)?,
            "logout" => self.logout(a.bool_or("forget", false)?)?,
            "profile" => self.profile()?,
            "prefs" => Value::Object(self.prefs()),
            "setPrefs" => Value::Object(self.set_prefs(a.object("values")?)?),
            "folders" => to_value(self.account()?.mail.folders(a.bool_or("refresh", true)?)?)?,
            "sharedMailboxes" if self.usage.is_hidden("mail.shared") => json!([]), // 试隐藏了：不列也不刷新。
            "sharedMailboxes" => to_value(self.account()?.mail.shared_mailboxes(a.bool_or("refresh", true)?)?)?,
            "cachedView" => {
                let limit = usize::try_from(a.int_or("limit", 50)?).map_err(|_| invalid())?;
                to_value(self.account()?.mail.cached_view(
                    &a.str_or("folder_id", "")?,
                    a.bool_or("unread_only", false)?,
                    limit,
                ))?
            }
            "messages" => to_value(self.account()?.mail.messages(
                &a.str_or("folder_id", "")?,
                a.int_or("offset", 0)?,
                a.int_or("limit", 50)?,
                a.bool_or("unread_only", false)?,
            )?)?,
            "openMessage" => self.open_message(a.str("mid")?, a.opt_bool("mark_read")?)?,
            "markOpened" => json!(self.account()?.mail.settle_read(a.str("mid")?)),
            "certificateStatus" => self.certificates().status(),
            "forgetCertificate" => {
                let text = |k: &str| params.get(k).and_then(Value::as_str);
                self.certificates().forget(text("fingerprint"), text("path"))?;
                self.clear_documents();
                self.certificates().status()
            }
            _ => self.domain_call(method, params)?,
        };
        hy_core::error::with_text(&mut result);
        Ok(result)
    }

    /// 宿主接收事件。
    pub fn set_events(&self, events: Events) {
        *guard(&self.events) = Some(events);
    }

    pub(crate) fn emit(&self, name: &str, value: Value) {
        if let Some(events) = guard(&self.events).as_ref() {
            events(name, value);
        }
    }

    /// 演示：AI 服务和网络检查都不碰网络。
    pub fn go_offline(&self) {
        self.set_ai_http(demo::ai_http());
        *guard(&self.probe) = Arc::new(demo::NoNetwork);
    }

    /// 换掉调用 AI 服务的 HTTP（测试用假的）。
    pub fn set_ai_http(&self, http: Arc<dyn hy_llm::Http>) {
        *guard(&self.ai) = ai::AiState::new(http);
    }

    /// 解锁个人证书（宿主弹出选文件对话框后调用）；返回证书状态。
    pub fn unlock_certificate(&self, path: &str, password: &str, remember: bool) -> AppResult<Value> {
        self.certificates().unlock(path, password, remember)?;
        self.clear_documents();
        let mut status = self.certificates().status();
        hy_core::error::with_text(&mut status);
        Ok(status)
    }

    /// 按领域分派其余方法；哪个领域都不认识就拒绝。
    fn domain_call(&self, method: &str, params: &Map<String, Value>) -> AppResult<Value> {
        type Domain = fn(&App, &str, &Map<String, Value>) -> AppResult<Option<Value>>;
        const DOMAINS: [Domain; 20] = [
            App::mail_action,
            App::compose_action,
            App::people_action,
            App::sync_action,
            App::task_action,
            App::ai_action,
            App::assist_action,
            App::about_action,
            App::note_action,
            App::usage_action,
            App::fact_action,
            App::understand_action,
            App::understand_ai_action,
            App::weekly_action,
            App::task_ai_action,
            App::archive_action,
            App::about_draft_action,
            App::ask_action,
            App::mcp_action,
            App::lang_action,
        ];
        for domain in DOMAINS {
            if let Some(value) = domain(self, method, params)? {
                return Ok(value);
            }
        }
        Err(AppError::new(ErrorCode::OperationNotAllowed))
    }

    // 账号 ----------------------------------------------------------------

    fn account_file(&self) -> PathBuf {
        self.data_dir.join("account.bin")
    }

    fn read_login(&self) -> Option<Map<String, Value>> {
        let sealed = std::fs::read(self.account_file()).ok()?;
        serde_json::from_slice::<Value>(&self.protector.unprotect(&sealed).ok()?).ok()?.as_object().cloned()
    }

    fn save_login(&self, server: &str, username: &str, password: &str, remember: bool) -> AppResult<()> {
        // 与原系统同形（键序 server、username、password；原系统用 json.loads 读，写法不影响）。
        let record = json!({"server": server, "username": username, "password": if remember { password } else { "" }});
        let bytes = serde_json::to_vec(&record).map_err(|_| stored())?;
        let sealed = self.protector.protect(&bytes).map_err(|_| stored())?;
        std::fs::write(self.account_file(), sealed).map_err(|_| stored())
    }

    pub fn saved_login(&self) -> Value {
        match self.read_login() {
            Some(v) => {
                let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                json!({"server": text("server"), "username": text("username"), "remember": !text("password").is_empty()})
            }
            None => json!({"server": DEFAULT_SERVER, "username": "", "remember": false}),
        }
    }

    pub fn login(&self, server: &str, username: &str, password: &str, remember: bool) -> AppResult<Value> {
        let _one = guard(&self.opening);
        let server = Some(server.trim()).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_SERVER).to_owned();
        let username = username.trim().to_owned();
        if username.is_empty() || password.is_empty() {
            return Err(AppError::new(ErrorCode::AuthRejected));
        }
        self.online.login(
            Login { server: server.clone(), username: username.clone(), password: password.to_owned() },
            remember,
        )?;
        self.save_login(&server, &username, password, remember)?;
        self.open_account(&server, &username, true)?;
        self.profile()
    }

    /// 快速启动：先打开加密缓存显示上次的邮箱，第一次需要服务器时再登录；离线时缓存照样显示。
    /// 宿主一启动就先做一次，界面来问时等它做完直接用，不做两遍。
    pub fn auto_login(&self) -> AppResult<Value> {
        let _one = guard(&self.opening);
        let saved = self.read_login().ok_or_else(|| AppError::new(ErrorCode::NotAuthenticated))?;
        let text = |k: &str| saved.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        if text("password").is_empty() {
            return Err(AppError::new(ErrorCode::NotAuthenticated));
        }
        if !self.account().is_ok_and(|a| a.username == text("username")) {
            self.open_account(&text("server"), &text("username"), false)?;
        }
        self.online.defer(Login { server: text("server"), username: text("username"), password: text("password") });
        self.profile()
    }

    pub fn logout(&self, forget: bool) -> AppResult<Value> {
        let _one = guard(&self.opening); // 启动时的自动登录先完，免得它把刚退出的账号又打开。
        self.online.logout();
        if forget {
            let saved = self.saved_login();
            let text = |k: &str| saved.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            self.save_login(&text("server"), &text("username"), "", false)?;
        }
        *self.account.write().unwrap_or_else(PoisonError::into_inner) = None;
        Ok(json!(true))
    }

    fn open_account(&self, server: &str, username: &str, online: bool) -> AppResult<()> {
        let key = account_key(server, username);
        let current = self.account.read().unwrap_or_else(PoisonError::into_inner).clone();
        let account = match current.filter(|a| a.username == username) {
            Some(a) => a,
            None => {
                let dir = self.data_dir.join("cache");
                std::fs::create_dir_all(&dir).map_err(|_| stored())?;
                let cache = MailCache::open(&dir.join(format!("{key}.db")), &*self.protector)
                    .map_err(|e| if e == hy_vault::VaultError::Locked { ErrorCode::CacheLocked } else { stored().code })
                    .map_err(AppError::new)?;
                let cache = Arc::new(cache);
                let mail = Arc::new(Mail::new(self.online.clone(), cache.clone(), self.crypto.clone()));
                let identity: Map<String, Value> = cache.get("identity").unwrap_or_default();
                let names: Vec<String> = identity
                    .get("identities")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .filter(|v: &Vec<String>| !v.is_empty())
                    .unwrap_or_else(|| vec![username.to_owned()]);
                let name = identity.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                let identity = Arc::new(Mutex::new((names, name)));
                let memory = memory::open_store(&dir.join(format!("{key}.memory.db")), &*self.protector);
                self.services(username, cache, mail, identity, memory, dir.join(format!("{key}.archive.db")))
            }
        };
        *self.account.write().unwrap_or_else(PoisonError::into_inner) = Some(account.clone());
        self.certificates().auto_unlock();
        if online {
            self.refresh_identity(&account);
        } else {
            let mut id = guard(&account.identity);
            if !id.0.iter().any(|i| i == username) && username.contains('@') {
                id.0.insert(0, username.to_owned());
            }
        }
        Ok(())
    }

    /// 缓存解不开、用户同意重建之后：把旧缓存改名留在原处（从不删除，找回密钥还能用），下次登录建新的。
    fn rebuild_cache(&self, server: &str, username: &str) -> AppResult<Value> {
        let _one = guard(&self.opening);
        let saved = self.saved_login();
        let or_saved = |given: &str, k: &str| match given.trim() {
            "" => saved[k].as_str().unwrap_or_default().to_owned(),
            text => text.to_owned(),
        };
        let key = account_key(&or_saved(server, "server"), &or_saved(username, "username"));
        let file = self.data_dir.join("cache").join(format!("{key}.db"));
        let key_file = hy_vault::key_path(&file);
        if !file.exists() && !key_file.exists() {
            return Ok(json!(false)); // 没有这个账号的缓存；不要顺手建一个空的。
        }
        // 只有真的解不开才动它。
        if !matches!(MailCache::open(&file, &*self.protector), Err(hy_vault::VaultError::Locked)) {
            return Ok(json!(false));
        }
        let stamp = chrono::Local::now().format("%Y%m%d%H%M%S");
        let suffixed = |path: &Path, suffix: &str| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        };
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for path in [file.clone(), suffixed(&file, "-wal"), suffixed(&file, "-shm"), key_file] {
            if !path.exists() {
                continue;
            }
            let aside = suffixed(&path, &format!(".locked-{stamp}"));
            if std::fs::rename(&path, &aside).is_err() {
                // 要么全改名，要么都不动：几个文件拆开就再也打不开了。
                for (from, to) in moved.iter().rev() {
                    let _ = std::fs::rename(to, from);
                }
                return Err(stored());
            }
            moved.push((path, aside));
        }
        Ok(json!(true))
    }

    /// 账号上的用例：通讯录、规则、草稿、发件箱与发送（草稿和发件箱在数据目录下，原系统同位置）。
    fn services(
        &self,
        username: &str,
        cache: Arc<MailCache>,
        mail: Arc<Mail>,
        identity: Arc<Mutex<(Vec<String>, String)>>,
        memory: Result<Arc<hy_memory::store::MemoryStore>, ErrorCode>,
        archive_path: PathBuf,
    ) -> Arc<Account> {
        let archive = Arc::new(archive::Archive::new(archive_path, self.protector.clone(), cache.clone()));
        mail.set_local(archive.clone());
        let certs = Arc::new(MailCerts::new(mail.clone()));
        let drafts = Arc::new(DraftStore::new(&self.data_dir.join("drafts"), self.protector.clone()));
        let submitter = Arc::new(Submitter::new(self.online.clone(), mail.clone()));
        let (m, c, id) = (mail.clone(), certs.clone(), identity.clone());
        let build: BuildSmime = Box::new(move |draft| {
            let display_name = guard(&id).1.clone();
            SmimeBuilder { mail: m.clone(), certificates: c.clone(), display_name }.build(draft)
        });
        let outbox =
            Arc::new(Outbox::new(&self.data_dir.join("outbox"), self.protector.clone(), submitter.clone(), build));
        let sending = Arc::new(Sending::new(mail.clone(), drafts.clone(), outbox, certs, self.online.clone()));
        Arc::new(Account {
            username: username.to_owned(),
            contacts: Arc::new(Contacts::new(self.online.clone(), mail.clone())),
            rules: Arc::new(Rules::new(self.online.clone(), mail.clone())),
            cache,
            mail,
            drafts,
            submitter,
            sending,
            memory,
            identity,
            identity_fresh: std::sync::atomic::AtomicBool::new(false),
            understood: Mutex::new(understand::Session::default()),
            understand_write: Mutex::new(()),
            archive,
        })
    }

    /// 发件地址和显示名从服务器读（存进缓存供下次启动）；读不到就保留已有的。
    fn refresh_identity(&self, account: &Account) {
        // 会话失效要传出去，才会重新登录再读；别的失败各算各的，下次收信再读。
        fn read<T>(r: AppResult<T>) -> AppResult<Option<T>> {
            match r {
                Err(e) if online::REAUTH.contains(&e.code) => Err(e),
                other => Ok(other.ok()),
            }
        }
        let (identities, name) =
            self.online.run(|s| Ok((read(s.identities())?, read(s.display_name())?))).unwrap_or((None, None));
        if identities.is_none() && name.is_none() {
            return;
        }
        account.identity_fresh.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut id = guard(&account.identity);
        if let Some(mut list) = identities {
            list.sort();
            id.0 = if list.is_empty() { vec![account.username.clone()] } else { list };
        }
        if let Some(name) = name {
            id.1 = name;
        }
        let _ = account.cache.set("identity", &json!({"identities": id.0, "name": id.1}));
        if !id.0.contains(&account.username) && account.username.contains('@') {
            let username = account.username.clone();
            id.0.insert(0, username);
        }
    }

    /// 同事就是账号自己的邮件域里的地址。
    pub fn internal_domains(&self) -> Vec<String> {
        let Ok(account) = self.account() else { return Vec::new() };
        let id = guard(&account.identity);
        let mut domains: Vec<String> = std::iter::once(&account.username)
            .chain(id.0.iter())
            .filter_map(|a| a.rsplit_once('@').map(|(_, d)| d.to_lowercase()))
            .collect();
        domains.sort();
        domains.dedup();
        domains
    }

    pub fn profile(&self) -> AppResult<Value> {
        let account = self.account().ok();
        let (identities, name) = account.as_ref().map(|a| guard(&a.identity).clone()).unwrap_or_default();
        Ok(json!({"account": account.as_ref().map(|a| a.username.clone()), "name": name, "identities": identities,
            "prefs": self.prefs(), "internalDomains": self.internal_domains(), "certificate": self.certificates().status()}))
    }

    // 偏好 ----------------------------------------------------------------

    pub fn prefs(&self) -> Map<String, Value> {
        let mut prefs = prefs::read(self.account().ok().and_then(|a| a.cache.get("prefs")));
        if let Some(a) = guard(&self.autostart).as_ref() {
            prefs.insert("autostart".into(), a.enabled().into());
        }
        prefs
    }

    pub fn set_prefs(&self, values: &Map<String, Value>) -> AppResult<Map<String, Value>> {
        // 读出来、改、写回去：宿主和页面同时改时不互相盖掉。
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let account = self.account()?;
        let mut merged = prefs::merge(self.prefs(), values)?;
        if let Some(on) = values.get("autostart").and_then(Value::as_bool)
            && let Some(a) = guard(&self.autostart).as_ref()
        {
            merged.insert("autostart".into(), a.set(on).into());
        }
        account.cache.set("prefs", &merged).map_err(|_| stored())?;
        Ok(merged)
    }

    pub fn set_autostart(&self, autostart: Box<dyn prefs::Autostart>) {
        *guard(&self.autostart) = Some(autostart);
    }

    /// 退出之前：还在撤销等待里的信不发，留在本机草稿，下次启动提示。
    pub fn leave(&self) {
        if let Ok(account) = self.account() {
            let _ = account.sending.abandon_held();
        }
    }

    /// 后台下载正文，打开时就不用等；返回下载了几封。
    pub fn prefetch(&self, ids: &[String], limit: usize) -> usize {
        self.account().map_or(0, |a| a.mail.prefetch(ids, limit))
    }

    // 读信 ----------------------------------------------------------------

    fn clear_documents(&self) {
        if let Ok(account) = self.account() {
            account.mail.clear_documents();
        }
    }

    /// 阅读窗格：邮件视图；按偏好（或页面指定）打开即标已读，只读的共享邮箱不改。
    pub fn open_message(&self, mid: &str, mark_read: Option<bool>) -> AppResult<Value> {
        let account = self.account()?;
        let mut view = to_value(account.mail.message_view(mid)?)?;
        if view["mailbox"].is_null()
            && let Some(saved) = self.auto_save(&account, mid, view["fid"].as_str().unwrap_or_default())
        {
            view["autoSaved"] = json!(saved);
        }
        let wanted =
            mark_read.unwrap_or_else(|| self.prefs().get("markReadOnOpen").and_then(Value::as_bool).unwrap_or(true));
        // 告诉服务器要等一个来回：正文先显示，界面随后调 markOpened。
        if wanted && account.mail.marks_read_on_open(mid) {
            view["flags"]["read"] = json!(true);
            view["marking"] = json!(true);
        }
        Ok(view)
    }
}
