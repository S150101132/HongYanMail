//! 单跳 HTTP 的接缝：生产实现用 ureq（ADR-0002），测试用脚本化实现。
//! 重定向、同源检查和 Cookie 都在 `transport` 里处理，这一层只发一次请求、读回有上限的响应。

use std::time::Duration;

/// 一次 HTTP 请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// 一次 HTTP 响应（任何状态码都作为响应返回）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn headers_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// 失败种类；不带任何远端文字。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Tls,
    Network,
    TooLarge,
}

/// 发一次请求。实现必须：不跟随重定向、不自动处理 Cookie、读取正文不超过 `limit` 字节。
pub trait Client: Send + Sync {
    fn send(&self, request: &Request, limit: u64) -> Result<Response, Failure>;
}

/// 生产实现：ureq + native-tls（SChannel）+ 系统根证书。
#[derive(Debug)]
pub struct UreqClient {
    agent: ureq::Agent,
}

/// 部署上唯一验证过的 User-Agent（原 Python 客户端 urllib 的默认值）。
/// Coremail 会按 UA 分流（例如移动版页面），更换前先做只读登录探测。
pub const VERIFIED_USER_AGENT: &str = "Python-urllib/3.12";

/// 新建一条连接要 0.5 到 2 秒，用过的留着：服务器 60 秒左右才断（2026-12-23 实测 55 秒可用、70 秒已断），
/// 离它远一点，免得发信正好碰上断开。
const KEEP: Duration = Duration::from_secs(40);
/// 同时下载正文、列表和推送时都不用新建。
const KEPT: usize = 10;

impl UreqClient {
    pub fn new(timeout: Duration) -> Self {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .max_idle_age(KEEP)
            .max_idle_connections(KEPT)
            .max_idle_connections_per_host(KEPT)
            .user_agent(VERIFIED_USER_AGENT)
            .build()
            .new_agent();
        Self { agent }
    }
}

impl Default for UreqClient {
    fn default() -> Self {
        Self::new(Duration::from_secs(30))
    }
}

impl Client for UreqClient {
    fn send(&self, request: &Request, limit: u64) -> Result<Response, Failure> {
        let mut builder = ureq::http::Request::builder()
            .method(match request.method {
                Method::Get => "GET",
                Method::Post => "POST",
            })
            .uri(&request.url);
        for (k, v) in &request.headers {
            builder = builder.header(k, v);
        }
        // GET 不带正文（否则 ureq 会发 `Content-Length: 0`）；POST 不复制正文。
        let run = match request.method {
            Method::Get => builder.body(()).map(|r| self.agent.run(r)),
            Method::Post => builder.body(request.body.as_slice()).map(|r| self.agent.run(r)),
        };
        let mut response = run.map_err(|_| Failure::Network)?.map_err(classify)?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_owned(), v.to_owned())))
            .collect();
        let body = response.body_mut().with_config().limit(limit).read_to_vec().map_err(classify)?;
        Ok(Response { status, headers, body })
    }
}

fn classify(error: ureq::Error) -> Failure {
    match error {
        ureq::Error::Tls(_) | ureq::Error::NativeTls(_) | ureq::Error::TlsRequired => Failure::Tls,
        ureq::Error::BodyExceedsLimit(_) => Failure::TooLarge,
        _ => Failure::Network,
    }
}
