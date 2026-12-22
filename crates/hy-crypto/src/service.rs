//! 本机证书服务：解锁 PFX（可多张）、选主证书、解密收到的加密邮件、提供签名身份。

use crate::cert::{Cert, CertificateInfo, TrustStatus};
use crate::envelope::{self, looks_like_enveloped_data, looks_like_signed_data};
use crate::error::{CryptoError, CryptoResult};
use crate::signature::{SignatureReport, unwrap_signed};
use chrono::{DateTime, Utc};
use hy_core::text::too_many_multiparts;
use rsa::PrivateKey;
use serde::Serialize;
use std::sync::{Mutex, PoisonError};

pub const MAX_PFX_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_DECRYPT_ENVELOPE: usize = 64 * 1024 * 1024;
pub const MAX_PLAINTEXT: usize = 64 * 1024 * 1024;
const PKCS7_TYPES: [&str; 2] = ["application/pkcs7-mime", "application/x-pkcs7-mime"];
const RSA_KEY: &str = "1.2.840.113549.1.1.1";

/// 邮件的加密封装格式（只看邮件头）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EnvelopeFormat {
    #[serde(rename = "smime-enveloped-data")]
    SmimeEnvelopedData,
    #[serde(rename = "unsupported-crypto")]
    UnsupportedCrypto,
}

/// 加密邮件的格式；明文邮件为 None。
pub fn detect_envelope_format(raw: &[u8]) -> CryptoResult<Option<EnvelopeFormat>> {
    if raw.len() > MAX_DECRYPT_ENVELOPE {
        return Err(CryptoError::MessageTooLarge);
    }
    let Ok((headers, _)) = mailparse::parse_headers(raw) else { return Ok(None) };
    let ctype = headers
        .iter()
        .find(|h| h.get_key_ref().eq_ignore_ascii_case("content-type"))
        .map(|h| mailparse::parse_content_type(&h.get_value()))
        .unwrap_or_default();
    Ok(match ctype.mimetype.as_str() {
        t if PKCS7_TYPES.contains(&t) => {
            let enveloped = ctype.params.get("smime-type").is_some_and(|v| v.eq_ignore_ascii_case("enveloped-data"));
            Some(if enveloped { EnvelopeFormat::SmimeEnvelopedData } else { EnvelopeFormat::UnsupportedCrypto })
        }
        "multipart/encrypted" => Some(EnvelopeFormat::UnsupportedCrypto),
        _ => None,
    })
}

/// 解密结果。`mime_bytes` 是可读的内层 MIME。
#[derive(Clone)]
pub struct DecryptionResult {
    pub mime_bytes: Vec<u8>,
    /// "smime-enveloped-data" 或 "smime-enveloped-data+signed-data"。
    pub format: &'static str,
    pub signature: Option<SignatureReport>,
}

impl std::fmt::Debug for DecryptionResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecryptionResult").field("format", &self.format).field("bytes", &self.mime_bytes.len()).finish()
    }
}

impl DecryptionResult {
    /// "unsigned"、"valid"、"invalid"、"unverifiable"。
    pub fn signature_status(&self) -> &'static str {
        self.signature.as_ref().map_or("unsigned", |r| r.status.as_str())
    }
}

/// 解锁列表里的一项（设置页显示）。
#[derive(Clone, Debug, Serialize)]
pub struct UnlockedEntry {
    pub fingerprint: String,
    pub serial: String,
    pub emails: Vec<String>,
    pub subject: String,
    pub not_before: DateTime<Utc>,
    pub not_after: DateTime<Utc>,
    pub source: String,
    pub primary: bool,
}

#[derive(Clone)]
struct Unlocked {
    info: CertificateInfo,
    cert: Cert,
    key: PrivateKey,
    chain: Vec<Cert>,
    source: String,
}

/// 签名用的证书、私钥和附带的证书链。
#[derive(Clone)]
pub struct SigningIdentity {
    pub cert: Cert,
    pub key: PrivateKey,
    pub chain: Vec<Cert>,
}

impl std::fmt::Debug for SigningIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningIdentity").field("fingerprint", &self.cert.fingerprint()).finish_non_exhaustive()
    }
}

/// 排序键：有效期内、能签名、能加密、到期晚、生效晚的在前。
fn rank(entry: &Unlocked, now: DateTime<Utc>) -> (bool, bool, bool, DateTime<Utc>, DateTime<Utc>) {
    let i = &entry.info;
    (i.not_before <= now && now <= i.not_after, entry.cert.can_sign(), i.can_encrypt, i.not_after, i.not_before)
}

/// 已解锁证书都只在内存里；私钥从不写盘、不交给子进程。
#[derive(Default)]
pub struct CryptoService {
    entries: Mutex<Vec<Unlocked>>,
}

impl std::fmt::Debug for CryptoService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CryptoService").field("unlocked", &self.lock_entries().len()).finish()
    }
}

/// PFX → (私钥, 与私钥配对的证书, 其余证书)。
fn open_pfx(data: &[u8], password: &str) -> CryptoResult<(PrivateKey, Cert, Vec<Cert>)> {
    use p12_keystore::{KeyStore, KeyStoreEntry, Pkcs12ImportPolicy};
    use rsa::pkcs8::DecodePrivateKey;
    let store = KeyStore::from_pkcs12(data, password, Pkcs12ImportPolicy::Relaxed)
        .map_err(|_| CryptoError::CertUnlockFailed)?;
    let chain = store
        .entries()
        .find_map(|(_, e)| match e {
            KeyStoreEntry::PrivateKeyChain(c) => Some(c.clone()),
            _ => None,
        })
        .ok_or(CryptoError::CertPrivateKeyMissing)?;
    let certs: Vec<Cert> = chain.certs().iter().filter_map(|c| Cert::from_der(c.as_der()).ok()).collect();
    if certs.is_empty() {
        return Err(CryptoError::CertPrivateKeyMissing);
    }
    if chain.key().oid().to_string() != RSA_KEY {
        return Err(CryptoError::CertAlgorithmUnsupported);
    }
    let key = PrivateKey::from_pkcs8_der(chain.key().as_der()).map_err(|_| CryptoError::CertUnlockFailed)?;
    let public = key.to_public_key();
    let position =
        certs.iter().position(|c| c.rsa_public_key().as_ref() == Some(&public)).ok_or(CryptoError::CertKeyMismatch)?;
    let mut rest = certs;
    let cert = rest.remove(position);
    Ok((key, cert, rest))
}

impl CryptoService {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_entries(&self) -> std::sync::MutexGuard<'_, Vec<Unlocked>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sorted(entries: &mut [Unlocked], now: DateTime<Utc>) {
        entries.sort_by_key(|e| std::cmp::Reverse(rank(e, now)));
    }

    /// 解锁一个 PFX（同一张证书再次解锁会替换旧的）。`source` 只用于显示。
    pub fn unlock_bytes(
        &self,
        data: &[u8],
        password: &str,
        source: &str,
        now: DateTime<Utc>,
    ) -> CryptoResult<CertificateInfo> {
        if data.len() > MAX_PFX_BYTES {
            return Err(CryptoError::CertFileTooLarge);
        }
        let (key, cert, chain) = open_pfx(data, password)?;
        let info = cert.describe(TrustStatus::OwnKey, now);
        let mut entries = self.lock_entries();
        entries.retain(|e| e.info.fingerprint != info.fingerprint);
        entries.push(Unlocked { info: info.clone(), cert, key, chain, source: source.to_owned() });
        Self::sorted(&mut entries, now);
        Ok(info)
    }

    pub fn remove(&self, fingerprint: &str) -> bool {
        let mut entries = self.lock_entries();
        let before = entries.len();
        entries.retain(|e| e.info.fingerprint != fingerprint);
        entries.len() != before
    }

    pub fn lock(&self) {
        self.lock_entries().clear();
    }

    pub fn unlocked_entries(&self, now: DateTime<Utc>) -> Vec<UnlockedEntry> {
        let mut entries = self.lock_entries();
        Self::sorted(&mut entries, now);
        entries
            .iter()
            .enumerate()
            .map(|(index, e)| UnlockedEntry {
                fingerprint: e.info.fingerprint.clone(),
                serial: e.cert.serial_hex(),
                emails: e.info.emails.clone(),
                subject: e.info.subject.clone(),
                not_before: e.info.not_before,
                not_after: e.info.not_after,
                source: e.source.clone(),
                primary: index == 0,
            })
            .collect()
    }

    /// 主证书在前的解锁项；多张时按信封声明的收件人把匹配的排前面。
    fn ordered(&self, envelope_der: Option<&[u8]>) -> Vec<Unlocked> {
        let entries = self.lock_entries().clone();
        let Some(der_bytes) = envelope_der.filter(|_| entries.len() > 1) else { return entries };
        let (serials, skis) = envelope::recipient_identifiers(der_bytes);
        if serials.is_empty() && skis.is_empty() {
            return entries;
        }
        let (matched, unmatched): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| {
            serials.contains(&e.cert.serial()) || e.cert.subject_key_identifier().is_some_and(|s| skis.contains(&s))
        });
        matched.into_iter().chain(unmatched).collect()
    }

    /// 解密收到的加密邮件，返回可读的 MIME。官方客户端先签名后加密，所以明文通常是一层不透明签名：
    /// 验证并剥掉它；里面若还有加密层则明确拒绝，不当正文显示。
    pub fn decrypt(&self, envelope_mime: &[u8], sender: &str, now: DateTime<Utc>) -> CryptoResult<DecryptionResult> {
        if self.lock_entries().is_empty() {
            return Err(CryptoError::CertLocked);
        }
        if envelope_mime.len() > MAX_DECRYPT_ENVELOPE || too_many_multiparts(envelope_mime) {
            return Err(CryptoError::MessageTooLarge);
        }
        let message = mailparse::parse_mail(envelope_mime).map_err(|_| CryptoError::UnsupportedEncryptionFormat)?;
        let enveloped = PKCS7_TYPES.contains(&message.ctype.mimetype.as_str())
            && message.ctype.params.get("smime-type").is_some_and(|v| v.eq_ignore_ascii_case("enveloped-data"));
        if !enveloped {
            return Err(CryptoError::UnsupportedEncryptionFormat);
        }
        let envelope_der = message.get_body_raw().unwrap_or_default();
        if envelope_der.is_empty() {
            return Err(CryptoError::InvalidEncryptedMessage);
        }
        let mut plain = None;
        let mut last = CryptoError::DecryptFailed;
        for entry in self.ordered(Some(&envelope_der)) {
            match envelope::decrypt_message(&envelope_der, &entry.key) {
                Ok((bytes, _)) => {
                    plain = Some(bytes);
                    break;
                }
                // 这把钥对不上（或它对应的条目用了不支持的密钥传输算法）：试下一把。
                Err(e @ (CryptoError::DecryptFailed | CryptoError::EncryptedAlgorithmUnsupported)) => last = e,
                Err(other) => return Err(other),
            }
        }
        let mut plain = plain.ok_or(last)?;
        if plain.len() > MAX_PLAINTEXT {
            return Err(CryptoError::MessageTooLarge);
        }
        let mut result = DecryptionResult { mime_bytes: Vec::new(), format: "smime-enveloped-data", signature: None };
        if let Some((content, report)) = unwrap_signed(&plain, sender, now)? {
            if content.is_empty() {
                return Err(CryptoError::NestedCryptoUnsupported); // 分离签名，没有可显示的内容。
            }
            plain = content;
            result.format = "smime-enveloped-data+signed-data";
            result.signature = Some(report);
        }
        if !too_many_multiparts(&plain)
            && let Ok(inner) = mailparse::parse_mail(&plain)
            && PKCS7_TYPES.contains(&inner.ctype.mimetype.as_str())
        {
            let inner_der = inner.get_body_raw().unwrap_or_default();
            if looks_like_enveloped_data(&inner_der) || looks_like_signed_data(&inner_der) {
                return Err(CryptoError::NestedCryptoUnsupported);
            }
            return Err(if inner_der.is_empty() {
                CryptoError::InvalidEncryptedMessage
            } else {
                CryptoError::UnsupportedEncryptionFormat
            });
        }
        result.mime_bytes = plain;
        Ok(result)
    }

    /// 签名身份：主证书，或证书邮箱含 `email` 的第一张。
    pub fn signing_identity(&self, email: &str, now: DateTime<Utc>) -> CryptoResult<SigningIdentity> {
        let mut entries = self.lock_entries();
        if entries.is_empty() {
            return Err(CryptoError::CertLocked);
        }
        Self::sorted(&mut entries, now);
        let target = email.to_lowercase();
        let chosen =
            entries.iter().find(|e| !target.is_empty() && e.info.emails.contains(&target)).unwrap_or(&entries[0]);
        if !chosen.cert.can_sign() {
            return Err(CryptoError::CertSignUsage);
        }
        Ok(SigningIdentity { cert: chosen.cert.clone(), key: chosen.key.clone(), chain: chosen.chain.clone() })
    }
}
