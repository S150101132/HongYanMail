//! 证书：解析、描述（指纹、主题、邮箱、能否加密）、收件人证书检查、能否签名。

use crate::der::{self, Tlv};
use crate::error::CryptoError;
use chrono::{DateTime, Utc};
use der_crate::{Decode, Encode};
use serde::Serialize;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::{ExtendedKeyUsage, KeyUsage, SubjectAltName, SubjectKeyIdentifier};

pub const RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";
const EMAIL_PROTECTION: &str = "1.3.6.1.5.5.7.3.4";
const EMAIL_ADDRESS: &str = "1.2.840.113549.1.9.1";
const COMMON_NAME: &str = "2.5.4.3";
const ORGANIZATION: &str = "2.5.4.10";
/// RFC 4514 输出用的短名，与原系统（pyca/cryptography）一致；其余属性写点分 OID。
const SHORT_NAMES: [(&str, &str); 9] = [
    (COMMON_NAME, "CN"),
    ("2.5.4.7", "L"),
    ("2.5.4.8", "ST"),
    (ORGANIZATION, "O"),
    ("2.5.4.11", "OU"),
    ("2.5.4.6", "C"),
    ("2.5.4.9", "STREET"),
    ("0.9.2342.19200300.100.1.25", "DC"),
    ("0.9.2342.19200300.100.1.1", "UID"),
];

/// 证书的可信来源。只有后三种可以用来加密发送。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustStatus {
    Untrusted,
    /// 用户手动指定。
    ExplicitPin,
    /// 本人已解锁的证书。
    OwnKey,
    /// 公司服务器（同源已登录会话的证书目录）按地址返回。
    Directory,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct CertificateInfo {
    pub fingerprint: String,
    pub subject: String,
    pub emails: Vec<String>,
    pub not_before: DateTime<Utc>,
    pub not_after: DateTime<Utc>,
    pub can_encrypt: bool,
    pub trust_status: TrustStatus,
    #[serde(skip)]
    pub certificate_der: Vec<u8>,
}

impl std::fmt::Debug for CertificateInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CertificateInfo")
            .field("fingerprint", &self.fingerprint)
            .field("can_encrypt", &self.can_encrypt)
            .field("trust_status", &self.trust_status)
            .finish_non_exhaustive()
    }
}

/// 解析后的证书，附带原始编码。
#[derive(Clone, Debug)]
pub struct Cert {
    pub(crate) inner: Certificate,
    pub(crate) der: Vec<u8>,
}

fn time(t: x509_cert::time::Time) -> DateTime<Utc> {
    DateTime::from_timestamp(i64::try_from(t.to_unix_duration().as_secs()).unwrap_or(i64::MAX), 0).unwrap_or_default()
}

impl Cert {
    pub fn from_der(der: &[u8]) -> Result<Self, CryptoError> {
        let inner = Certificate::from_der(der).map_err(|_| CryptoError::CertFormatUnsupported)?;
        Ok(Self { inner, der: der.to_vec() })
    }

    pub fn der(&self) -> &[u8] {
        &self.der
    }

    pub fn fingerprint(&self) -> String {
        Sha256::digest(&self.der).iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn not_before(&self) -> DateTime<Utc> {
        time(self.inner.tbs_certificate().validity().not_before)
    }

    pub fn not_after(&self) -> DateTime<Utc> {
        time(self.inner.tbs_certificate().validity().not_after)
    }

    /// 序列号的大端无符号字节（去前导零）。
    pub fn serial(&self) -> Vec<u8> {
        der::magnitude(self.inner.tbs_certificate().serial_number().as_bytes()).to_vec()
    }

    pub fn serial_hex(&self) -> String {
        let hex: String = self.serial().iter().map(|b| format!("{b:02X}")).collect();
        let trimmed = hex.trim_start_matches('0');
        if trimmed.is_empty() { "0".into() } else { trimmed.into() }
    }

    /// 签发者名称的 DER 编码。
    pub fn issuer_der(&self) -> Vec<u8> {
        self.inner.tbs_certificate().issuer().to_der().unwrap_or_default()
    }

    fn subject_der(&self) -> Vec<u8> {
        self.inner.tbs_certificate().subject().to_der().unwrap_or_default()
    }

    pub fn subject(&self) -> String {
        rfc4514(&self.subject_der())
    }

    /// 签发者显示名：CN，没有则 O，再没有则完整 RFC 4514。
    pub fn issuer_name(&self) -> String {
        let issuer = self.issuer_der();
        let attrs = name_attributes(&issuer);
        [COMMON_NAME, ORGANIZATION]
            .iter()
            .find_map(|wanted| attrs.iter().find(|(oid, _)| oid == wanted).and_then(|(_, v)| string_value(v)))
            .unwrap_or_else(|| rfc4514(&issuer))
    }

    pub fn public_key_der(&self) -> Vec<u8> {
        self.inner.tbs_certificate().subject_public_key_info().to_der().unwrap_or_default()
    }

    pub(crate) fn rsa_public_key(&self) -> Option<rsa::PublicKey> {
        use rsa::pkcs8::DecodePublicKey;
        rsa::PublicKey::from_public_key_der(&self.public_key_der()).ok()
    }

    fn public_key_algorithm(&self) -> String {
        self.inner.tbs_certificate().subject_public_key_info().algorithm.oid.to_string()
    }

    pub(crate) fn is_rsa(&self) -> bool {
        self.public_key_algorithm() == RSA_ENCRYPTION
    }

    /// 密钥用途扩展：`Ok(None)` 没有这个扩展；`Err` 有但读不懂（按不允许处理，不放行）。
    fn key_usage(&self) -> Result<Option<KeyUsage>, ()> {
        self.inner.tbs_certificate().get_extension::<KeyUsage>().map(|e| e.map(|(_, ku)| ku)).map_err(drop)
    }

    pub fn subject_key_identifier(&self) -> Option<Vec<u8>> {
        let (_, ski) = self.inner.tbs_certificate().get_extension::<SubjectKeyIdentifier>().ok().flatten()?;
        Some(ski.0.as_bytes().to_vec())
    }

    /// 主题里的 emailAddress 与 SAN 的 rfc822Name，小写、去重、排序。
    pub fn emails(&self) -> Vec<String> {
        let subject = self.subject_der();
        let mut found: Vec<String> = name_attributes(&subject)
            .iter()
            .filter(|(oid, _)| oid == EMAIL_ADDRESS)
            .filter_map(|(_, v)| string_value(v))
            .map(|e| e.to_lowercase())
            .collect();
        if let Ok(Some((_, san))) = self.inner.tbs_certificate().get_extension::<SubjectAltName>() {
            for name in san.0 {
                if let GeneralName::Rfc822Name(email) = name {
                    found.push(email.as_str().to_lowercase());
                }
            }
        }
        found.sort();
        found.dedup();
        found
    }

    /// RSA、用途允许密钥加密、扩展用途含邮件保护（有这些扩展时），且在有效期内。
    pub fn can_encrypt(&self, now: DateTime<Utc>) -> bool {
        let usage_ok = self.key_usage().is_ok_and(|ku| ku.is_none_or(|ku| ku.key_encipherment()));
        let eku_ok = match self.inner.tbs_certificate().get_extension::<ExtendedKeyUsage>() {
            Ok(Some((_, eku))) => eku.0.iter().any(|oid| oid.to_string() == EMAIL_PROTECTION),
            Ok(None) => true,
            Err(_) => false,
        };
        self.is_rsa() && usage_ok && eku_ok && self.not_before() <= now && now <= self.not_after()
    }

    /// 没有密钥用途扩展时视为可以签名。
    pub fn can_sign(&self) -> bool {
        self.key_usage().is_ok_and(|ku| ku.is_none_or(|ku| ku.digital_signature() || ku.non_repudiation()))
    }

    pub fn describe(&self, trust_status: TrustStatus, now: DateTime<Utc>) -> CertificateInfo {
        CertificateInfo {
            fingerprint: self.fingerprint(),
            subject: self.subject(),
            emails: self.emails(),
            not_before: self.not_before(),
            not_after: self.not_after(),
            can_encrypt: self.can_encrypt(now),
            trust_status,
            certificate_der: self.der.clone(),
        }
    }
}

/// 加密发送前检查收件人证书：在有效期、用途允许、来源可信。
pub fn validate_recipient(info: &CertificateInfo, now: DateTime<Utc>) -> Result<Cert, CryptoError> {
    // 日期以证书本身为准，不信调用方给的描述。
    let cert = Cert::from_der(&info.certificate_der)?;
    if !(cert.not_before() <= now && now <= cert.not_after()) {
        return Err(CryptoError::RecipientCertExpired);
    }
    if !cert.can_encrypt(now) {
        return Err(CryptoError::RecipientCertUsage);
    }
    if info.trust_status == TrustStatus::Untrusted {
        return Err(CryptoError::RecipientCertUntrusted);
    }
    Ok(cert)
}

/// Name 里按顺序的 (OID, 值元素)。
fn name_attributes(name_der: &[u8]) -> Vec<(String, Tlv<'_>)> {
    name_rdns(name_der).into_iter().flatten().collect()
}

fn name_rdns(name_der: &[u8]) -> Vec<Vec<(String, Tlv<'_>)>> {
    let Ok(body) = der::expect(name_der, der::SEQUENCE) else { return Vec::new() };
    der::children(body)
        .unwrap_or_default()
        .into_iter()
        .map(|rdn| {
            der::children(rdn.body)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|atv| {
                    let parts = der::children(atv.body).ok()?;
                    let [oid, value] = parts.as_slice() else { return None };
                    Some((der::decode_oid(oid.body).ok()?, *value))
                })
                .collect()
        })
        .collect()
}

/// 字符串类型的属性值。
fn string_value(tlv: &Tlv<'_>) -> Option<String> {
    match tlv.tag {
        0x0C | 0x13 | 0x16 | 0x14 | 0x1A => Some(String::from_utf8_lossy(tlv.body).into_owned()),
        0x1E => {
            let units: Vec<u16> = tlv.body.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
            Some(String::from_utf16_lossy(&units))
        }
        _ => None,
    }
}

fn escape_dn(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '\\' | '"' | '+' | ',' | ';' | '<' | '>' => {
                out.push('\\');
                out.push(c);
            }
            '\0' => out.push_str("\\00"),
            _ => out.push(c),
        }
    }
    if out.starts_with(['#', ' ']) {
        out.insert(0, '\\');
    }
    if out.ends_with(' ') {
        out.pop();
        out.push_str("\\ ");
    }
    out
}

/// RFC 4514 字符串，RDN 倒序，与原系统显示一致。
pub(crate) fn rfc4514(name_der: &[u8]) -> String {
    name_rdns(name_der)
        .into_iter()
        .rev()
        .map(|rdn| {
            rdn.iter()
                .map(|(oid, value)| {
                    let key = SHORT_NAMES.iter().find(|(o, _)| o == oid).map_or(oid.as_str(), |(_, n)| n);
                    let text = string_value(value).map_or_else(
                        || format!("#{}", value.raw.iter().map(|b| format!("{b:02x}")).collect::<String>()),
                        |s| escape_dn(&s),
                    );
                    format!("{key}={text}")
                })
                .collect::<Vec<_>>()
                .join("+")
        })
        .collect::<Vec<_>>()
        .join(",")
}
