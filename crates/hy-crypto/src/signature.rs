//! S/MIME 签名：生成（不透明 / 分离）、验证、剥掉一层签名。
//!
//! 验证只说明“这段内容确实由这张证书的私钥签过”，不做证书链和吊销检查；界面按这个含义显示。

use crate::cert::{Cert, RSA_ENCRYPTION};
use crate::der::{self, Tlv};
use crate::envelope::{AES128_CBC, AES192_CBC, AES256_CBC, DATA, SIGNED_DATA, looks_like_signed_data};
use crate::error::{CryptoError, CryptoResult};
use chrono::{DateTime, NaiveDateTime, Utc};
use rsa::PrivateKey;
use serde::ser::{Serialize, SerializeStruct, Serializer};
use sha2::Digest;

pub const MAX_SIGNED: usize = 64 * 1024 * 1024;
const SIGNED_MIME_TYPES: [&str; 2] = ["application/pkcs7-mime", "application/x-pkcs7-mime"];
const SIGNATURE_MIME_TYPES: [&str; 2] = ["application/pkcs7-signature", "application/x-pkcs7-signature"];
const SHA256: &str = "2.16.840.1.101.3.4.2.1";
const CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
const MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
const SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
const SMIME_CAPABILITIES: &str = "1.2.840.113549.1.9.15";
const RSA_SIGNATURES: [&str; 6] = [
    RSA_ENCRYPTION,
    "1.2.840.113549.1.1.5",
    "1.2.840.113549.1.1.14",
    "1.2.840.113549.1.1.11",
    "1.2.840.113549.1.1.12",
    "1.2.840.113549.1.1.13",
];
const ECDSA_SIGNATURES: [&str; 6] = [
    "1.2.840.10045.2.1",
    "1.2.840.10045.4.1",
    "1.2.840.10045.4.3.1",
    "1.2.840.10045.4.3.2",
    "1.2.840.10045.4.3.3",
    "1.2.840.10045.4.3.4",
];
const P256: &str = "1.2.840.10045.3.1.7";
const P384: &str = "1.3.132.0.34";

/// 摘要算法。有的客户端把 RSA 签名 OID 写在 digestAlgorithm 里（见过 sha512WithRSAEncryption），一并认。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hash {
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    fn from_oid(oid: &str) -> Option<Self> {
        Some(match oid {
            "1.3.14.3.2.26" | "1.2.840.113549.1.1.5" => Self::Sha1,
            "2.16.840.1.101.3.4.2.4" | "1.2.840.113549.1.1.14" => Self::Sha224,
            SHA256 | "1.2.840.113549.1.1.11" => Self::Sha256,
            "2.16.840.1.101.3.4.2.2" | "1.2.840.113549.1.1.12" => Self::Sha384,
            "2.16.840.1.101.3.4.2.3" | "1.2.840.113549.1.1.13" => Self::Sha512,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha224 => "sha224",
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
        }
    }

    fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => sha1::Sha1::digest(data).to_vec(),
            Self::Sha224 => sha2::Sha224::digest(data).to_vec(),
            Self::Sha256 => sha2::Sha256::digest(data).to_vec(),
            Self::Sha384 => sha2::Sha384::digest(data).to_vec(),
            Self::Sha512 => sha2::Sha512::digest(data).to_vec(),
        }
    }

    fn rsa_verify(self, key: &rsa::PublicKey, hash: &[u8], signature: &[u8]) -> bool {
        match self {
            Self::Sha1 => key.pkcs1v15_verify_prehash::<sha1::Sha1>(hash, signature),
            Self::Sha224 => key.pkcs1v15_verify_prehash::<sha2::Sha224>(hash, signature),
            Self::Sha256 => key.pkcs1v15_verify_prehash::<sha2::Sha256>(hash, signature),
            Self::Sha384 => key.pkcs1v15_verify_prehash::<sha2::Sha384>(hash, signature),
            Self::Sha512 => key.pkcs1v15_verify_prehash::<sha2::Sha512>(hash, signature),
        }
        .is_ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureStatus {
    /// 签名对这段内容成立。
    Valid,
    /// 内容或签名被改过。
    Invalid,
    /// 无法验证，`code` 说明原因。
    Unverifiable,
}

impl SignatureStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Invalid => "invalid",
            Self::Unverifiable => "unverifiable",
        }
    }
}

/// 验证结论的原因码（页面契约中的字符串）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureCode {
    SignerCertMissing,
    SignatureAlgorithmUnsupported,
    ContentDigestMismatch,
    SignatureMismatch,
    SignedContentMissing,
    InvalidSignedMessage,
}

impl SignatureCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignerCertMissing => "SIGNER_CERT_MISSING",
            Self::SignatureAlgorithmUnsupported => "SIGNATURE_ALGORITHM_UNSUPPORTED",
            Self::ContentDigestMismatch => "CONTENT_DIGEST_MISMATCH",
            Self::SignatureMismatch => "SIGNATURE_MISMATCH",
            Self::SignedContentMissing => "SIGNED_CONTENT_MISSING",
            Self::InvalidSignedMessage => "INVALID_SIGNED_MESSAGE",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureReport {
    pub status: SignatureStatus,
    pub code: Option<SignatureCode>,
    pub issuer: String,
    pub subject: String,
    pub emails: Vec<String>,
    pub email_match: Option<bool>,
    pub time_valid: Option<bool>,
    pub signed_at: Option<DateTime<Utc>>,
    pub digest: String,
    pub fingerprint: String,
    pub certificate_der: Vec<u8>,
}

impl SignatureReport {
    fn bare(status: SignatureStatus, code: SignatureCode) -> Self {
        Self {
            status,
            code: Some(code),
            issuer: String::new(),
            subject: String::new(),
            emails: Vec::new(),
            email_match: None,
            time_valid: None,
            signed_at: None,
            digest: String::new(),
            fingerprint: String::new(),
            certificate_der: Vec::new(),
        }
    }

    fn unverifiable(code: SignatureCode) -> Self {
        Self::bare(SignatureStatus::Unverifiable, code)
    }
}

/// 页面看到的形状（不含证书字节和指纹）。
impl Serialize for SignatureReport {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut st = s.serialize_struct("SignatureReport", 9)?;
        st.serialize_field("status", self.status.as_str())?;
        st.serialize_field("code", self.code.map_or("", SignatureCode::as_str))?;
        st.serialize_field("issuer", &self.issuer)?;
        st.serialize_field("subject", &self.subject)?;
        st.serialize_field("emails", &self.emails)?;
        st.serialize_field("emailMatch", &self.email_match)?;
        st.serialize_field("timeValid", &self.time_valid)?;
        st.serialize_field("signedAt", &self.signed_at.map(|t| t.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()))?;
        st.serialize_field("digest", &self.digest)?;
        st.end()
    }
}

// ---------------------------------------------------------------- 生成

/// 生成 SignedData（RSA PKCS#1 v1.5 + SHA-256）。`detached` 时不带内容（application/pkcs7-signature）。
fn build_signed_data(
    data: &[u8],
    cert: &Cert,
    key: &PrivateKey,
    chain: &[Cert],
    detached: bool,
    now: DateTime<Utc>,
) -> CryptoResult<Vec<u8>> {
    if data.len() > MAX_SIGNED {
        return Err(CryptoError::MessageTooLarge);
    }
    if !cert.is_rsa() {
        return Err(CryptoError::CertAlgorithmUnsupported);
    }
    let digest_alg = der::algorithm(SHA256, None);
    let attribute = |oid: &str, value: Vec<u8>| der::seq(&[&der::oid(oid), &der::set_of(vec![value])]);
    let capabilities = der::seq(&[
        &der::algorithm(AES256_CBC, None),
        &der::algorithm(AES192_CBC, None),
        &der::algorithm(AES128_CBC, None),
    ]);
    let signed_attrs = der::set_of(vec![
        attribute(CONTENT_TYPE, der::oid(DATA)),
        attribute(SIGNING_TIME, der::tlv(der::UTC_TIME, now.format("%y%m%d%H%M%SZ").to_string().as_bytes())),
        attribute(MESSAGE_DIGEST, der::octets(&sha2::Sha256::digest(data))),
        attribute(SMIME_CAPABILITIES, capabilities),
    ]);
    // 签名覆盖的是 SET 形式的属性；放进 SignerInfo 时换成隐式 [0]。
    let signature = key.pkcs1v15_sign::<sha2::Sha256>(&signed_attrs).map_err(|_| CryptoError::SignFailed)?;
    let mut implicit_attrs = signed_attrs;
    implicit_attrs[0] = der::CONTEXT_0;
    let signer_info = der::seq(&[
        &der::uint(&[1]),
        &der::seq(&[&cert.issuer_der(), &der::uint(&cert.serial())]),
        &digest_alg,
        &implicit_attrs,
        &der::algorithm(RSA_ENCRYPTION, Some(&der::null())),
        &der::octets(&signature),
    ]);
    let encap = if detached {
        der::seq(&[&der::oid(DATA)])
    } else {
        der::seq(&[&der::oid(DATA), &der::tlv(der::CONTEXT_0, &der::octets(data))])
    };
    let mut certificates = cert.der().to_vec();
    for extra in chain.iter().filter(|c| c.der() != cert.der()) {
        certificates.extend_from_slice(extra.der());
    }
    let signed = der::seq(&[
        &der::uint(&[1]),
        &der::set_of(vec![digest_alg.clone()]),
        &encap,
        &der::tlv(der::CONTEXT_0, &certificates),
        &der::set_of(vec![signer_info]),
    ]);
    Ok(der::seq(&[&der::oid(SIGNED_DATA), &der::tlv(der::CONTEXT_0, &signed)]))
}

/// 内容封装在内的 SignedData（官方客户端放进信封里的就是这种）。
pub fn sign_opaque(
    data: &[u8],
    cert: &Cert,
    key: &PrivateKey,
    chain: &[Cert],
    now: DateTime<Utc>,
) -> CryptoResult<Vec<u8>> {
    build_signed_data(data, cert, key, chain, false, now)
}

/// 不带内容的 SignedData，用于 multipart/signed。
pub fn sign_detached(
    data: &[u8],
    cert: &Cert,
    key: &PrivateKey,
    chain: &[Cert],
    now: DateTime<Utc>,
) -> CryptoResult<Vec<u8>> {
    build_signed_data(data, cert, key, chain, true, now)
}

// ---------------------------------------------------------------- 验证

struct SignedParts<'a> {
    content: Option<Vec<u8>>,
    certificates: Vec<&'a [u8]>,
    signers: Vec<&'a [u8]>,
}

fn signed_parts(der_bytes: &[u8]) -> CryptoResult<SignedParts<'_>> {
    let bad = |_| CryptoError::InvalidSignedMessage;
    let (top, _) = der::element(der_bytes, 0).map_err(bad)?;
    let fields = der::children(top.body).map_err(bad)?;
    let is_signed = top.tag == der::SEQUENCE
        && fields.len() >= 2
        && fields[0].tag == der::OID
        && der::decode_oid(fields[0].body).is_ok_and(|o| o == SIGNED_DATA)
        && fields[1].tag == der::CONTEXT_0;
    if !is_signed {
        return Err(CryptoError::InvalidSignedMessage);
    }
    let signed = der::children(der::unwrap_explicit(fields[1].body)).map_err(bad)?;
    let last = signed.last().ok_or(CryptoError::InvalidSignedMessage)?;
    if signed.len() < 4 || signed[2].tag != der::SEQUENCE || last.tag != der::SET {
        return Err(CryptoError::InvalidSignedMessage);
    }
    let mut content = None;
    for field in der::children(signed[2].body).map_err(bad)?.into_iter().skip(1) {
        if field.tag == der::OCTET_STRING {
            content = Some(field.body.to_vec());
        } else if field.tag == der::CONTEXT_0 {
            // [0] EXPLICIT OCTET STRING，可能是构造型（BER 式分段）。
            content =
                Some(der::children(field.body).map_err(bad)?.iter().flat_map(|t| t.body.iter().copied()).collect());
        }
    }
    let mut certificates = Vec::new();
    for field in &signed[3..signed.len() - 1] {
        if field.tag == der::CONTEXT_0 {
            certificates.extend(
                der::children(field.body).map_err(bad)?.into_iter().filter(|t| t.tag == der::SEQUENCE).map(|t| t.raw),
            );
        }
    }
    let signers: Vec<&[u8]> =
        der::children(last.body).map_err(bad)?.into_iter().filter(|t| t.tag == der::SEQUENCE).map(|t| t.body).collect();
    if signers.is_empty() {
        return Err(CryptoError::InvalidSignedMessage);
    }
    Ok(SignedParts { content, certificates, signers })
}

fn find_certificate(sid: &Tlv<'_>, certificates: &[&[u8]]) -> Option<Cert> {
    let loaded: Vec<Cert> = certificates.iter().filter_map(|d| Cert::from_der(d).ok()).collect();
    if sid.tag == der::SEQUENCE {
        let parts = der::children(sid.body).ok()?;
        let [issuer, serial] = parts.as_slice() else { return None };
        let serial = der::magnitude(serial.body);
        let by_serial: Vec<&Cert> = loaded.iter().filter(|c| c.serial() == serial).collect();
        // 名称重新编码可能改变字符串类型；序列号唯一时仍可认定。
        let exact = by_serial.iter().find(|c| c.issuer_der() == issuer.raw);
        return exact.or(if by_serial.len() == 1 { by_serial.first() } else { None }).map(|c| (*c).clone());
    }
    if matches!(sid.tag, der::CONTEXT_PRIMITIVE_0 | der::CONTEXT_0) {
        return loaded.into_iter().find(|c| c.subject_key_identifier().as_deref() == Some(sid.body));
    }
    None
}

fn parse_time(tlv: &Tlv<'_>) -> Option<DateTime<Utc>> {
    let text = std::str::from_utf8(tlv.body).ok()?.trim_end_matches('Z');
    let full = if tlv.tag == der::UTC_TIME {
        let year: u32 = text.get(..2)?.parse().ok()?;
        format!("{}{text}", if year >= 50 { "19" } else { "20" })
    } else {
        text.to_owned()
    };
    NaiveDateTime::parse_from_str(full.get(..14)?, "%Y%m%d%H%M%S").ok().map(|t| t.and_utc())
}

fn ecdsa_verify(cert: &Cert, hash: &[u8], signature: &[u8]) -> Option<bool> {
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    let spki = cert.inner.tbs_certificate().subject_public_key_info();
    if spki.algorithm.oid.to_string() != ECDSA_SIGNATURES[0] {
        return None;
    }
    let curve = spki
        .algorithm
        .parameters
        .as_ref()
        .and_then(|p| p.decode_as::<der_crate::asn1::ObjectIdentifier>().ok())?
        .to_string();
    let point = spki.subject_public_key.raw_bytes();
    match curve.as_str() {
        P256 => {
            let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(point).ok()?;
            // 签名字节读不懂 = 签名不成立（与原系统一致），不是“算法不支持”。
            Some(p256::ecdsa::Signature::from_der(signature).is_ok_and(|sig| key.verify_prehash(hash, &sig).is_ok()))
        }
        P384 => {
            let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(point).ok()?;
            Some(p384::ecdsa::Signature::from_der(signature).is_ok_and(|sig| key.verify_prehash(hash, &sig).is_ok()))
        }
        _ => None,
    }
}

fn verify_signer(
    info: &[u8],
    content: &[u8],
    certificates: &[&[u8]],
    sender: &str,
    now: DateTime<Utc>,
) -> CryptoResult<SignatureReport> {
    let bad = |_| CryptoError::InvalidSignedMessage;
    let parts = der::children(info).map_err(bad)?;
    if parts.len() < 5 {
        return Err(CryptoError::InvalidSignedMessage);
    }
    let digest_oid = der::decode_oid(der::expect(parts[2].body, der::OID).map_err(bad)?).map_err(bad)?;
    let mut index = 3;
    let signed_attrs = (parts[index].tag == der::CONTEXT_0).then(|| parts[index]);
    if signed_attrs.is_some() {
        index += 1;
    }
    let algorithm_field = parts.get(index).ok_or(CryptoError::InvalidSignedMessage)?;
    let signature_oid = der::decode_oid(der::expect(algorithm_field.body, der::OID).map_err(bad)?).map_err(bad)?;
    let signature =
        parts.get(index + 1).filter(|p| p.tag == der::OCTET_STRING).ok_or(CryptoError::InvalidSignedMessage)?.body;

    let Some(cert) = find_certificate(&parts[1], certificates) else {
        return Ok(SignatureReport::unverifiable(SignatureCode::SignerCertMissing));
    };
    let emails = cert.emails();
    let mut report = SignatureReport {
        status: SignatureStatus::Unverifiable,
        code: Some(SignatureCode::SignatureAlgorithmUnsupported),
        issuer: cert.issuer_name(),
        subject: cert.subject(),
        email_match: (!sender.is_empty()).then(|| emails.contains(&sender.to_lowercase())),
        emails,
        time_valid: None,
        signed_at: None,
        digest: String::new(),
        fingerprint: cert.fingerprint(),
        certificate_der: cert.der().to_vec(),
    };
    let Some(hash) = Hash::from_oid(&digest_oid) else { return Ok(report) };
    report.digest = hash.name().into();

    let signed_bytes: Vec<u8> = match signed_attrs {
        Some(attrs) => {
            let mut message_digest = None;
            for attribute in der::children(attrs.body).map_err(bad)? {
                let items = der::children(attribute.body).map_err(bad)?;
                if let [oid, values] = items.as_slice()
                    && attribute.tag == der::SEQUENCE
                    && oid.tag == der::OID
                    && values.tag == der::SET
                    && let Some(first) = der::children(values.body).map_err(bad)?.first().copied()
                {
                    match der::decode_oid(oid.body).map_err(bad)?.as_str() {
                        // 摘要属性必须唯一、单值、是 OCTET STRING，否则整个签名按格式错误处理。
                        MESSAGE_DIGEST => {
                            let single = der::children(values.body).map_err(bad)?.len() == 1;
                            if message_digest.is_some() || !single || first.tag != der::OCTET_STRING {
                                return Err(CryptoError::InvalidSignedMessage);
                            }
                            message_digest = Some(first);
                        }
                        SIGNING_TIME if matches!(first.tag, der::UTC_TIME | der::GENERALIZED_TIME) => {
                            report.signed_at = parse_time(&first);
                        }
                        _ => {}
                    }
                }
            }
            let expected = message_digest.ok_or(CryptoError::InvalidSignedMessage)?;
            if expected.body != hash.digest(content).as_slice() {
                report.status = SignatureStatus::Invalid;
                report.code = Some(SignatureCode::ContentDigestMismatch);
                report.signed_at = None;
                return Ok(report);
            }
            // 签名覆盖的是重新编码为通用 SET 的属性。
            let mut set = attrs.raw.to_vec();
            set[0] = der::SET;
            set
        }
        None => content.to_vec(),
    };
    let prehash = hash.digest(&signed_bytes);
    let verified = if RSA_SIGNATURES.contains(&signature_oid.as_str()) && cert.is_rsa() {
        cert.rsa_public_key().map(|k| hash.rsa_verify(&k, &prehash, signature))
    } else if ECDSA_SIGNATURES.contains(&signature_oid.as_str()) {
        ecdsa_verify(&cert, &prehash, signature)
    } else {
        None // SM2、RSA-PSS 等：如实报告，不猜。
    };
    match verified {
        None => {
            report.signed_at = None;
            Ok(report)
        }
        Some(false) => {
            report.status = SignatureStatus::Invalid;
            report.code = Some(SignatureCode::SignatureMismatch);
            report.signed_at = None;
            Ok(report)
        }
        Some(true) => {
            let moment = report.signed_at.filter(|t| *t <= now).unwrap_or(now);
            report.status = SignatureStatus::Valid;
            report.code = None;
            report.time_valid = Some(cert.not_before() <= moment && moment <= cert.not_after());
            Ok(report)
        }
    }
}

/// 验证 SignedData。`content` 是 multipart/signed 的分离内容；None 表示内容封装在内。
/// 多个签名者时全部成立才算成立。返回 (结论, 内容)。
pub fn verify_signed_data(
    der_bytes: &[u8],
    content: Option<&[u8]>,
    sender: &str,
    now: DateTime<Utc>,
) -> (SignatureReport, Vec<u8>) {
    let parts = match signed_parts(der_bytes) {
        Ok(p) => p,
        Err(_) => {
            return (
                SignatureReport::unverifiable(SignatureCode::InvalidSignedMessage),
                content.unwrap_or_default().to_vec(),
            );
        }
    };
    let content = match content.map(<[u8]>::to_vec).or(parts.content) {
        Some(c) => c,
        None => return (SignatureReport::unverifiable(SignatureCode::SignedContentMissing), Vec::new()),
    };
    let mut reports = Vec::new();
    for info in &parts.signers {
        match verify_signer(info, &content, &parts.certificates, sender, now) {
            Ok(r) => reports.push(r),
            Err(_) => return (SignatureReport::unverifiable(SignatureCode::InvalidSignedMessage), content),
        }
    }
    for status in [SignatureStatus::Invalid, SignatureStatus::Unverifiable] {
        if let Some(r) = reports.iter().find(|r| r.status == status) {
            return (r.clone(), content);
        }
    }
    let first = reports
        .into_iter()
        .next()
        .unwrap_or_else(|| SignatureReport::unverifiable(SignatureCode::InvalidSignedMessage));
    (first, content)
}

fn crlf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for (i, b) in data.iter().enumerate() {
        if *b == b'\n' && (i == 0 || data[i - 1] != b'\r') {
            out.push(b'\r');
        }
        out.push(*b);
    }
    out
}

/// 剥掉一层 S/MIME 签名：multipart/signed 或不透明 signed-data 返回 (内层 MIME, 结论)，没签名返回 None。
/// 签名不成立也返回内容，由阅读界面在警告下显示。
pub fn unwrap_signed(raw: &[u8], sender: &str, now: DateTime<Utc>) -> CryptoResult<Option<(Vec<u8>, SignatureReport)>> {
    if raw.len() > MAX_SIGNED {
        return Err(CryptoError::MessageTooLarge);
    }
    if hy_core::text::too_many_multiparts(raw) {
        return Ok(None); // 读信那边同样不解析，会说明原因。
    }
    let Ok(message) = mailparse::parse_mail(raw) else { return Ok(None) };
    let kind = message.ctype.mimetype.as_str();
    let param = |name: &str| message.ctype.params.get(name).map(|v| v.to_lowercase()).unwrap_or_default();
    if kind == "multipart/signed" {
        if !SIGNATURE_MIME_TYPES.contains(&param("protocol").as_str()) || message.subparts.len() != 2 {
            return Ok(None);
        }
        let content = message.subparts[0].raw_bytes;
        let signature = message.subparts[1].get_body_raw().unwrap_or_default();
        if signature.is_empty() {
            return Ok(Some((content.to_vec(), SignatureReport::unverifiable(SignatureCode::InvalidSignedMessage))));
        }
        let (mut report, _) = verify_signed_data(&signature, Some(content), sender, now);
        let canonical = crlf(content);
        if report.status == SignatureStatus::Invalid && canonical != content {
            // 规范的 S/MIME 内容是 CRLF；有的存储交回的是裸 LF。
            let (retry, _) = verify_signed_data(&signature, Some(&canonical), sender, now);
            if retry.status == SignatureStatus::Valid {
                report = retry;
            }
        }
        return Ok(Some((content.to_vec(), report)));
    }
    if SIGNED_MIME_TYPES.contains(&kind) {
        if !matches!(param("smime-type").as_str(), "signed-data" | "") {
            return Ok(None);
        }
        let der_bytes = message.get_body_raw().unwrap_or_default();
        if der_bytes.is_empty() || !looks_like_signed_data(&der_bytes) {
            return Ok(None);
        }
        let (report, content) = verify_signed_data(&der_bytes, None, sender, now);
        return Ok(Some((content, report)));
    }
    Ok(None)
}
