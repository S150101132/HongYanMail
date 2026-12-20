//! 连不上服务器时逐步检查网络：哪一段断了。
//!
//! 按顺序检查，遇到第一处失败就停；每步结果只有固定的步骤名和结果码，从不带异常或服务器文字。
//! 只读：一次域名解析、几次 TCP 连接、一次 TLS 握手、一次登录页 GET（不带 cookie、不带会话）。

use serde_json::{Value, json};
use std::io;
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// 公共站点：分清「完全没网」和「只是邮件服务器连不上」。
const PUBLIC_HOST: (&str, u16) = ("www.baidu.com", 443);

/// TLS 握手失败的两种原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsFailure {
    CertInvalid,
    Failed,
}

/// GET 没拿到状态码的两种原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GetFailure {
    Timeout,
    NoResponse,
}

/// 网络操作，测试里可替换。
pub trait Probe: Send + Sync {
    fn local_address(&self) -> io::Result<()>;
    /// 邮件会话会走的代理（主机，端口）。
    fn proxy(&self) -> Option<(String, u16)>;
    fn resolve(&self, host: &str, port: u16) -> io::Result<()>;
    /// 超时用 `ErrorKind::TimedOut`。
    fn connect(&self, host: &str, port: u16) -> io::Result<()>;
    fn handshake(&self, host: &str, port: u16) -> Result<(), TlsFailure>;
    /// 4xx、5xx 也是 Ok(状态码)。
    fn get(&self, url: &str) -> Result<u16, GetFailure>;
}

/// 真实网络。
#[derive(Debug)]
pub struct SystemProbe {
    pub timeout: Duration,
}

impl Default for SystemProbe {
    fn default() -> Self {
        Self { timeout: Duration::from_secs(6) }
    }
}

impl SystemProbe {
    fn stream(&self, host: &str, port: u16) -> io::Result<TcpStream> {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "no address");
        for address in (host, port).to_socket_addrs()? {
            match TcpStream::connect_timeout(&address, self.timeout) {
                Ok(stream) => return Ok(stream),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

impl Probe for SystemProbe {
    fn local_address(&self) -> io::Result<()> {
        // UDP 的 connect 只选出口网卡，不发任何东西。
        let socket = UdpSocket::bind(("0.0.0.0", 0))?;
        socket.connect(("8.8.8.8", 53))?;
        socket.local_addr().map(|_| ())
    }

    fn proxy(&self) -> Option<(String, u16)> {
        let proxy = ureq::Proxy::try_from_env()?;
        Some((proxy.host().to_owned(), proxy.port()))
    }

    fn resolve(&self, host: &str, port: u16) -> io::Result<()> {
        (host, port).to_socket_addrs().map(|_| ())
    }

    fn connect(&self, host: &str, port: u16) -> io::Result<()> {
        self.stream(host, port).map(|_| ())
    }

    fn handshake(&self, host: &str, port: u16) -> Result<(), TlsFailure> {
        let stream = self.stream(host, port).map_err(|_| TlsFailure::Failed)?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let connector = native_tls::TlsConnector::new().map_err(|_| TlsFailure::Failed)?;
        match connector.connect(host, stream) {
            Ok(_) => Ok(()),
            // 只用来分类，不外传。
            Err(e) if e.to_string().to_lowercase().contains("certificat") => Err(TlsFailure::CertInvalid),
            Err(_) => Err(TlsFailure::Failed),
        }
    }

    fn get(&self, url: &str) -> Result<u16, GetFailure> {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_global(Some(self.timeout * 2))
            .user_agent(crate::http::VERIFIED_USER_AGENT)
            .build()
            .new_agent();
        match agent.get(url).header("Accept", "text/html").call() {
            Ok(response) => Ok(response.status().as_u16()),
            Err(ureq::Error::Timeout(_)) => Err(GetFailure::Timeout),
            Err(_) => Err(GetFailure::NoResponse),
        }
    }
}

fn step(name: &str, ok: bool, code: &str, start: Instant) -> Value {
    json!({"step": name, "ok": ok, "code": code, "ms": start.elapsed().as_millis() as u64})
}

/// `{"steps": [{step, ok, code, ms}], "failed": 步骤名或 null, "internet": bool 或 null}`。
pub fn check(server_url: &str, probe: &dyn Probe) -> Value {
    let parsed = url::Url::parse(server_url).ok();
    let scheme = parsed.as_ref().map_or("https", url::Url::scheme).to_owned();
    let host = parsed.as_ref().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    let port = parsed.as_ref().and_then(url::Url::port).unwrap_or(if scheme == "https" { 443 } else { 80 });
    let mut steps = Vec::new();
    let done = |steps: Vec<Value>, failed: Option<&str>, internet: Option<bool>| json!({"steps": steps, "failed": failed, "internet": internet});
    let public = || probe.connect(PUBLIC_HOST.0, PUBLIC_HOST.1).is_ok();

    let start = Instant::now();
    if probe.local_address().is_err() {
        steps.push(step("local", false, "NO_NETWORK", start));
        return done(steps, Some("local"), None);
    }
    steps.push(step("local", true, "OK", start));

    if let Some((proxy_host, proxy_port)) = probe.proxy() {
        let start = Instant::now();
        if probe.connect(&proxy_host, proxy_port).is_err() {
            steps.push(step("proxy", false, "PROXY_UNREACHABLE", start));
            return done(steps, Some("proxy"), None);
        }
        steps.push(step("proxy", true, "OK", start));
    } else {
        let start = Instant::now();
        if host.is_empty() || probe.resolve(&host, port).is_err() {
            steps.push(step("dns", false, "DNS_FAILED", start));
            return done(steps, Some("dns"), Some(public()));
        }
        steps.push(step("dns", true, "OK", start));
        let start = Instant::now();
        if let Err(e) = probe.connect(&host, port) {
            let code = if e.kind() == io::ErrorKind::TimedOut { "TIMEOUT" } else { "REFUSED" };
            steps.push(step("tcp", false, code, start));
            return done(steps, Some("tcp"), Some(public()));
        }
        steps.push(step("tcp", true, "OK", start));
        if scheme == "https" {
            let start = Instant::now();
            match probe.handshake(&host, port) {
                Ok(()) => steps.push(step("tls", true, "OK", start)),
                Err(failure) => {
                    let code = if failure == TlsFailure::CertInvalid { "CERT_INVALID" } else { "TLS_FAILED" };
                    steps.push(step("tls", false, code, start));
                    return done(steps, Some("tls"), None);
                }
            }
        }
    }

    let start = Instant::now();
    match probe.get(server_url) {
        Ok(status) => {
            let ok = status < 500;
            steps.push(step("http", ok, if ok { "OK" } else { "SERVER_ERROR" }, start));
            done(steps, if ok { None } else { Some("http") }, None)
        }
        Err(failure) => {
            let code = if failure == GetFailure::Timeout { "TIMEOUT" } else { "NO_RESPONSE" };
            steps.push(step("http", false, code, start));
            done(steps, Some("http"), None)
        }
    }
}
