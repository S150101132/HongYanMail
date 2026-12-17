//! 收件人证书：公司目录按地址返回的证书，只接受证书里写着这个地址的。查到的缓存 10 分钟，
//! 查不到的缓存 1 分钟，最多记 500 个地址。

use crate::Mail;
use crate::read::lock;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hy_core::AppResult;
use hy_core::address::normalize_recipients;
use hy_crypto::{Cert, CertificateInfo, TrustStatus};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HIT: Duration = Duration::from_secs(600);
const MISS: Duration = Duration::from_secs(60);
const KEEP: usize = 500;

/// 证书（查不到为 None）和有效期限。
type Entry = (Option<Vec<u8>>, Instant);

/// 哪些收件人有公司证书。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Coverage {
    pub missing: Vec<String>,
    pub covered: Vec<String>,
}

pub struct Certificates {
    mail: Arc<Mail>,
    cache: Mutex<HashMap<String, Entry>>,
}

impl std::fmt::Debug for Certificates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certificates").finish_non_exhaustive()
    }
}

/// 证书写的是这个地址（主题邮箱或备用名），而且现在能用来加密（未过期、用途允许）。
fn usable(der: &[u8], address: &str) -> bool {
    Cert::from_der(der)
        .is_ok_and(|c| c.can_encrypt(chrono::Utc::now()) && c.emails().iter().any(|e| e.eq_ignore_ascii_case(address)))
}

impl Certificates {
    pub fn new(mail: Arc<Mail>) -> Self {
        Self { mail, cache: Mutex::new(HashMap::new()) }
    }

    /// 小写地址 → 证书 DER（只含查到的）。
    pub fn find(&self, emails: &[String]) -> AppResult<HashMap<String, Vec<u8>>> {
        let addresses = normalize_recipients(emails)?;
        let now = Instant::now();
        let mut found = HashMap::new();
        let mut missing = Vec::new();
        {
            let cache = lock(&self.cache);
            for a in &addresses {
                let key = a.to_lowercase();
                match cache.get(&key) {
                    Some((der, until)) if *until > now => {
                        if let Some(der) = der {
                            found.insert(key, der.clone());
                        }
                    }
                    _ => missing.push(a.clone()),
                }
            }
        }
        if missing.is_empty() {
            return Ok(found);
        }
        let fetched = self.mail.server.public_certificates(&missing)?;
        let mut cache = lock(&self.cache);
        for a in missing {
            let key = a.to_lowercase();
            let der = fetched
                .get(&key)
                .and_then(|b| STANDARD.decode(b.split_whitespace().collect::<String>()).ok())
                .filter(|der| usable(der, &key));
            cache.insert(key.clone(), (der.clone(), now + if der.is_some() { HIT } else { MISS }));
            if let Some(der) = der {
                found.insert(key, der);
            }
        }
        if cache.len() > KEEP {
            let mut by_age: Vec<(String, Instant)> = cache.iter().map(|(k, (_, t))| (k.clone(), *t)).collect();
            by_age.sort_by_key(|(_, t)| *t);
            for (k, _) in by_age.into_iter().take(cache.len() - KEEP) {
                cache.remove(&k);
            }
        }
        Ok(found)
    }

    /// 写信窗口的“可加密”提示。只认纯地址。
    pub fn coverage(&self, recipients: &[String]) -> AppResult<Coverage> {
        let addresses = normalize_recipients(recipients)?;
        if addresses.is_empty() {
            return Ok(Coverage::default());
        }
        let found = self.find(&addresses)?;
        let (covered, missing) = addresses.into_iter().partition(|a| found.contains_key(&a.to_lowercase()));
        Ok(Coverage { missing, covered })
    }

    /// 加密用的证书信息。
    pub fn infos(&self, found: &HashMap<String, Vec<u8>>) -> AppResult<Vec<CertificateInfo>> {
        let now = chrono::Utc::now();
        found.values().map(|der| Ok(Cert::from_der(der)?.describe(TrustStatus::Directory, now))).collect()
    }
}
