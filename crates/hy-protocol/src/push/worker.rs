//! 后台线程：保持一条推送连接，断开后按退避重连。

use super::channel::{Channel, Clock, Connect, monotonic};
use super::config::Credentials;
use super::packets::{
    EIO_CLOSE, EIO_MESSAGE, PushError, PushResult, SIO_CONNECT, SIO_DISCONNECT, SIO_ERROR, parse_eio, parse_sio,
};
use super::socket::TlsConnect;
use crate::http::Client;
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// 认证后等待 `ready` 的上限（秒）。
const READY_TIMEOUT: f64 = 20.0;
const SHUTDOWN_WAIT: Duration = Duration::from_secs(3);

/// 带全抖动的指数退避，成功后归零。
#[derive(Debug)]
pub struct Backoff {
    base: f64,
    cap: f64,
    factor: f64,
    attempt: i32,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { base: 2.0, cap: 300.0, factor: 2.0, attempt: 0 }
    }
}

impl Backoff {
    /// 下一次等待秒数；`random` ∈ [0, 1)。
    pub fn next(&mut self, random: f64) -> f64 {
        let ceiling = self.cap.min(self.base * self.factor.powi(self.attempt));
        self.attempt = self.attempt.saturating_add(1).min(64);
        ceiling / 2.0 + ceiling / 2.0 * random
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushState {
    Connecting,
    Connected,
    Waiting,
    Stopped,
}

impl PushState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Waiting => "waiting",
            Self::Stopped => "stopped",
        }
    }
}

type CredentialsFn = dyn Fn() -> Result<Option<Credentials>, ()> + Send + Sync;
type ChangeFn = dyn Fn(&str) + Send + Sync;
type StateFn = dyn Fn(PushState, Option<PushError>) + Send + Sync;

/// 依赖（测试时替换）。
pub struct Environment {
    pub http: Arc<dyn Client>,
    pub connect: Arc<dyn Connect>,
    pub clock: Clock,
    pub random: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl std::fmt::Debug for Environment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Environment")
    }
}

impl Environment {
    pub fn real(http: Arc<dyn Client>) -> Self {
        Self {
            http,
            connect: Arc::new(TlsConnect),
            clock: monotonic(),
            random: Arc::new(fastrand::f64),
            now_ms: Arc::new(|| chrono::Utc::now().timestamp_millis()),
        }
    }
}

struct Shared {
    /// 当前代号。每次 start/stop 加一；工作线程的代号不等于它就该停（超时未退出的旧线程不会被下一次 start 复活）。
    generation: Mutex<u64>,
    wake: Condvar,
    state: Mutex<PushState>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 推送客户端。`credentials()` 未登录时返回 `Ok(None)`；`on_change(kind)` 在工作线程上
/// 对每条推送调用，kind 是主题的最后一段（`in_mail`/`mod_mail`/`del_mail`）。
pub struct PushClient {
    credentials: Arc<CredentialsFn>,
    on_change: Arc<ChangeFn>,
    on_state: Arc<StateFn>,
    env: Arc<Environment>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for PushClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushClient").field("state", &self.state()).finish()
    }
}

impl PushClient {
    pub fn new(
        credentials: Arc<CredentialsFn>,
        on_change: Arc<ChangeFn>,
        on_state: Arc<StateFn>,
        env: Environment,
    ) -> Self {
        Self {
            credentials,
            on_change,
            on_state,
            env: Arc::new(env),
            shared: Arc::new(Shared {
                generation: Mutex::new(0),
                wake: Condvar::new(),
                state: Mutex::new(PushState::Stopped),
            }),
            thread: Mutex::new(None),
        }
    }

    pub fn state(&self) -> PushState {
        *lock(&self.shared.state)
    }

    pub fn start(&self) {
        let mut thread = lock(&self.thread);
        if thread.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        if let Some(old) = thread.take() {
            let _ = old.join(); // 已结束，立即返回。
        }
        let generation = {
            let mut g = lock(&self.shared.generation);
            *g += 1;
            *g
        };
        let worker = Worker {
            credentials: self.credentials.clone(),
            on_change: self.on_change.clone(),
            on_state: self.on_state.clone(),
            env: self.env.clone(),
            shared: self.shared.clone(),
            backoff: Backoff::default(),
            generation,
        };
        *thread = std::thread::Builder::new().name("hongyan-push".into()).spawn(move || worker.run()).ok();
    }

    /// 停止，最多等 3 秒让线程退出（网络调用卡住时不阻塞调用方；线程随后自行结束）。
    /// 可以在回调里调用（不会等自己）。
    pub fn stop(&self) {
        let mut thread = lock(&self.thread); // 与 start() 串行。
        *lock(&self.shared.generation) += 1;
        self.shared.wake.notify_all();
        let Some(t) = thread.take() else { return };
        if t.thread().id() == std::thread::current().id() {
            return;
        }
        let deadline = std::time::Instant::now() + SHUTDOWN_WAIT;
        while !t.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if t.is_finished() {
            let _ = t.join();
        }
    }
}

impl Drop for PushClient {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker {
    credentials: Arc<CredentialsFn>,
    on_change: Arc<ChangeFn>,
    on_state: Arc<StateFn>,
    env: Arc<Environment>,
    shared: Arc<Shared>,
    backoff: Backoff,
    generation: u64,
}

/// 一轮连接内的状态。
struct Session<'a> {
    channel: Channel,
    creds: &'a Credentials,
    ready_by: Option<f64>,
}

impl Worker {
    fn stopped(&self) -> bool {
        *lock(&self.shared.generation) != self.generation
    }

    fn set(&self, state: PushState, code: Option<PushError>) {
        *lock(&self.shared.state) = state;
        (self.on_state)(state, code);
    }

    /// 等待 `seconds` 秒；期间被停止返回 true。
    fn wait(&self, seconds: f64) -> bool {
        let guard = lock(&self.shared.generation);
        let (guard, _) = self
            .shared
            .wake
            .wait_timeout_while(guard, Duration::from_secs_f64(seconds.max(0.0)), |g| *g == self.generation)
            .unwrap_or_else(PoisonError::into_inner);
        *guard != self.generation
    }

    fn run(mut self) {
        while !self.stopped() {
            let code = self.run_once();
            if self.stopped() {
                break;
            }
            self.set(PushState::Waiting, Some(code));
            let delay = if code == PushError::SessionChanged { 0.5 } else { self.backoff.next((self.env.random)()) };
            if self.wait(delay) {
                break;
            }
        }
        self.set(PushState::Stopped, None);
    }

    /// 一轮连接并监听；返回结束原因。
    fn run_once(&mut self) -> PushError {
        let creds = match (self.credentials)() {
            Err(()) => return PushError::Network,
            Ok(None) => return PushError::SignedOut,
            Ok(Some(c)) if c.topics.is_empty() => return PushError::Disabled,
            Ok(Some(c)) => c,
        };
        self.set(PushState::Connecting, None);
        let env = self.env.clone();
        let (channel, replay) =
            match Channel::open(&creds, env.http.as_ref(), env.connect.as_ref(), &env.clock, (env.now_ms)(), &|| {
                self.stopped()
            }) {
                Ok(v) => v,
                Err(e) => return e,
            };
        let mut session = Session { channel, creds: &creds, ready_by: Some((env.clock)() + READY_TIMEOUT) };
        if self.stopped() {
            session.channel.socket.close();
            return PushError::Stopped;
        }
        let result = self.listen(&mut session, &replay);
        session.channel.socket.close();
        match result {
            Ok(()) => PushError::Stopped,
            Err(e) => e,
        }
    }

    fn listen(&mut self, s: &mut Session<'_>, replay: &[String]) -> PushResult<()> {
        for packet in replay {
            let (kind, data) = parse_eio(packet)?;
            self.handle(s, kind, data)?;
        }
        let clock = self.env.clock.clone();
        let hs = s.channel.handshake.clone();
        let mut last_rx = clock();
        let mut next_ping = last_rx + hs.ping_interval;
        while !self.stopped() {
            let now = clock();
            if now >= next_ping {
                s.channel.socket.send_text("2")?;
                next_ping = now + hs.ping_interval;
            }
            if now - last_rx > hs.ping_interval + hs.ping_timeout {
                return Err(PushError::Timeout);
            }
            if let Some(text) = s.channel.socket.recv_text()? {
                last_rx = clock();
                let (kind, data) = parse_eio(&text)?;
                self.handle(s, kind, data)?;
            }
            if s.ready_by.is_some_and(|by| clock() > by) {
                return Err(PushError::AuthRejected); // 认证后一直没等到 ready。
            }
            if !(s.creds.alive)() {
                return Err(PushError::SessionChanged);
            }
        }
        Ok(())
    }

    fn handle(&mut self, s: &mut Session<'_>, kind: u8, data: &str) -> PushResult<()> {
        if kind == EIO_CLOSE {
            return Err(PushError::Closed);
        }
        if kind != EIO_MESSAGE {
            return Ok(());
        }
        let packet = parse_sio(data)?;
        if packet.nsp != "/" {
            return Ok(());
        }
        match (packet.kind, packet.event()) {
            (SIO_CONNECT, _) => s.channel.emit("auth", &s.creds.auth_payload())?,
            (SIO_DISCONNECT, _) => return Err(PushError::Closed),
            (SIO_ERROR, _) => return Err(PushError::AuthRejected),
            (_, Some("ready")) => {
                for topic in &s.creds.topics {
                    s.channel.emit("subscribe", &json!({"topic": topic}))?;
                }
                s.ready_by = None;
                self.backoff.reset();
                self.set(PushState::Connected, None);
            }
            (_, Some("message")) => {
                let topic = packet.args().first().and_then(|m| m.get("topic")).and_then(Value::as_str);
                if let Some(topic) = topic.filter(|t| s.creds.topics.iter().any(|x| x == t)) {
                    let kind = topic.trim_end_matches('/').rsplit('/').next().unwrap_or(topic);
                    (self.on_change)(kind);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
