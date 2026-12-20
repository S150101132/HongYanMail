//! 网络检测：按顺序停在第一处失败；域名或连接失败时再看公共站点分清是否完全没网。

use hy_protocol::netcheck::{GetFailure, Probe, TlsFailure, check};
use serde_json::Value;
use std::io;

#[derive(Default)]
struct Fake {
    no_network: bool,
    proxy: Option<(String, u16)>,
    dns: bool,
    refuse: Option<io::ErrorKind>,
    public: bool,
    tls: Option<TlsFailure>,
    get: Option<Result<u16, GetFailure>>,
}

impl Probe for Fake {
    fn local_address(&self) -> io::Result<()> {
        if self.no_network { Err(io::ErrorKind::NetworkUnreachable.into()) } else { Ok(()) }
    }
    fn proxy(&self) -> Option<(String, u16)> {
        self.proxy.clone()
    }
    fn resolve(&self, _: &str, _: u16) -> io::Result<()> {
        if self.dns { Err(io::ErrorKind::NotFound.into()) } else { Ok(()) }
    }
    fn connect(&self, host: &str, _: u16) -> io::Result<()> {
        if host == "www.baidu.com" {
            return if self.public { Ok(()) } else { Err(io::ErrorKind::TimedOut.into()) };
        }
        self.refuse.map_or(Ok(()), |k| Err(k.into()))
    }
    fn handshake(&self, _: &str, _: u16) -> Result<(), TlsFailure> {
        self.tls.map_or(Ok(()), Err)
    }
    fn get(&self, _: &str) -> Result<u16, GetFailure> {
        self.get.unwrap_or(Ok(200))
    }
}

const URL: &str = "https://mail.example.invalid/coremail/";

fn codes(v: &Value) -> Vec<String> {
    v["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| format!("{}:{}", s["step"], s["code"]).replace('"', ""))
        .collect()
}

#[test]
fn every_link_passes_or_the_first_broken_one_is_named() {
    let all = check(URL, &Fake::default());
    assert_eq!(codes(&all), ["local:OK", "dns:OK", "tcp:OK", "tls:OK", "http:OK"]);
    assert!(all["failed"].is_null() && all["internet"].is_null());

    let none = check(URL, &Fake { no_network: true, ..Fake::default() });
    assert_eq!((codes(&none), none["failed"].as_str()), (vec!["local:NO_NETWORK".to_owned()], Some("local")));

    let dns = check(URL, &Fake { dns: true, public: true, ..Fake::default() });
    assert_eq!((dns["failed"].as_str(), dns["internet"].as_bool()), (Some("dns"), Some(true)));
    let slow = check(URL, &Fake { refuse: Some(io::ErrorKind::TimedOut), ..Fake::default() });
    assert_eq!((codes(&slow).last().cloned(), slow["internet"].as_bool()), (Some("tcp:TIMEOUT".into()), Some(false)));
    let refused = check(URL, &Fake { refuse: Some(io::ErrorKind::ConnectionRefused), public: true, ..Fake::default() });
    assert_eq!(codes(&refused).last().cloned(), Some("tcp:REFUSED".into()));

    let cert = check(URL, &Fake { tls: Some(TlsFailure::CertInvalid), ..Fake::default() });
    assert_eq!((codes(&cert).last().cloned(), cert["failed"].as_str()), (Some("tls:CERT_INVALID".into()), Some("tls")));
    let plain = check("http://mail.example.invalid/", &Fake::default());
    assert_eq!(codes(&plain), ["local:OK", "dns:OK", "tcp:OK", "http:OK"]);

    let proxy = Fake {
        proxy: Some(("proxy.invalid".into(), 8080)),
        refuse: Some(io::ErrorKind::ConnectionRefused),
        ..Fake::default()
    };
    let via = check(URL, &proxy);
    assert_eq!(
        (codes(&via), via["failed"].as_str()),
        (vec!["local:OK".to_owned(), "proxy:PROXY_UNREACHABLE".to_owned()], Some("proxy"))
    );

    let down = check(URL, &Fake { get: Some(Ok(502)), ..Fake::default() });
    assert_eq!(
        (codes(&down).last().cloned(), down["failed"].as_str()),
        (Some("http:SERVER_ERROR".into()), Some("http"))
    );
    let lost = check(URL, &Fake { get: Some(Err(GetFailure::Timeout)), ..Fake::default() });
    assert_eq!(codes(&lost).last().cloned(), Some("http:TIMEOUT".into()));
    assert!(check(URL, &Fake { get: Some(Ok(404)), ..Fake::default() })["failed"].is_null());
}
