//! 单次 HTTP 的接缝：生产用 ureq，测试用脚本化实现。

use std::io::Read;
use std::time::Duration;

/// 失败种类，不带远端文字。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Tls,
    Network,
    Timeout,
}

/// 发一次请求：不跟随重定向；任何状态码都作为响应返回；正文按需读取（流式）。
pub trait Http: Send + Sync {
    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn Read + Send>), Failure>;
}

#[derive(Debug)]
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    pub fn new(timeout: Duration) -> Self {
        Self::with(timeout, true)
    }

    /// 只给演示用：连本机的假 AI 服务（明文）。
    pub fn local(timeout: Duration) -> Self {
        Self::with(timeout, false)
    }

    fn with(timeout: Duration, https_only: bool) -> Self {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(https_only)
            .max_redirects(0)
            .max_redirects_will_error(false) // 3xx 作为响应返回（映射为 AI_NOT_FOUND），不跟随。
            .http_status_as_error(false)
            // 分阶段计时：流式回答可以很长，不能用总时长掐断。
            .timeout_connect(Some(timeout))
            .timeout_send_request(Some(timeout))
            .timeout_recv_response(Some(timeout))
            .timeout_recv_body(Some(timeout * 10))
            .build()
            .new_agent();
        Self { agent }
    }
}

fn classify(error: &ureq::Error) -> Failure {
    match error {
        ureq::Error::Tls(_) | ureq::Error::NativeTls(_) | ureq::Error::TlsRequired => Failure::Tls,
        ureq::Error::Timeout(_) => Failure::Timeout,
        _ => Failure::Network,
    }
}

impl Http for UreqHttp {
    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn Read + Send>), Failure> {
        let mut builder = ureq::http::Request::builder().method(method).uri(url);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let run = match body {
            Some(b) => builder.body(b).map(|r| self.agent.run(r)),
            None => builder.body(()).map(|r| self.agent.run(r)),
        };
        let response = run.map_err(|_| Failure::Network)?.map_err(|e| classify(&e))?;
        let status = response.status().as_u16();
        Ok((status, Box::new(response.into_body().into_reader())))
    }
}
