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
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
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
