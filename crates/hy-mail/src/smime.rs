//! 发出的 S/MIME 邮件（与 2026-10-17 自发自收验证过的形状一致）。
//!
//! 加密：路由头部明文，顶层 application/pkcs7-mime，整个正文（文字、HTML、附件）在信封里。
//! 又签又加密时先签名：信封里是不透明的 signed-data（与官方客户端相同）。
//! 只签名：multipart/signed + 分离签名，不支持 S/MIME 的客户端也能看正文。密送人不出现在任何头部。

use crate::draft::Draft;
use chrono::{DateTime, Local, Utc};
use hy_core::{AppResult, ErrorCode};
use hy_crypto::{CertificateInfo, SigningIdentity};
use hy_mime::outgoing::{Content, Envelope, Part, base64_lines, inner_entity, outer_headers, write_headers};

fn random_hex(bytes: usize) -> String {
    (0..bytes).map(|_| format!("{:02x}", fastrand::u8(..))).collect()
}

fn content(draft: &Draft) -> Content<'_> {
    Content { body: &draft.body, is_html: draft.is_html, attachments: &draft.attachments }
}

fn entity(draft: &Draft, force_base64: bool) -> AppResult<Vec<u8>> {
    inner_entity(&content(draft), force_base64, &mut |_| format!("{}@hongyan.invalid", random_hex(16)))
}

/// 外层头部：From（显示名）、To、Cc、主题、日期、Message-ID、引用头、回执。
fn headers(draft: &Draft, display_name: &str, now: DateTime<Utc>) -> AppResult<Vec<(String, String)>> {
    let sender = draft.sender()?;
    let to = hy_core::address::normalize_recipients(&draft.to)?;
    let cc = hy_core::address::normalize_recipients(&draft.cc)?;
    let domain = sender.rsplit('@').next().unwrap_or("hongyan.invalid");
    let message_id = format!("<{}.{}@{domain}>", now.timestamp_millis(), random_hex(12));
    let date = now.with_timezone(&Local).to_rfc2822();
    let refs = |k: &str| draft.reference_headers.get(k).map(String::as_str).unwrap_or("");
    Ok(outer_headers(&Envelope {
        from: &sender,
        display_name,
        to: &to,
        cc: &cc,
        subject: &draft.subject,
        date: &date,
        message_id: &message_id,
        in_reply_to: refs("In-Reply-To"),
        references: refs("References"),
        request_receipt: draft.request_receipt,
    }))
}

/// `certificates`：每个收件人和发件人自己（已发送副本要能再打开）。`signer`：先签名再加密。
pub fn build_encrypted(
    draft: &Draft,
    certificates: &[CertificateInfo],
    display_name: &str,
    signer: Option<&SigningIdentity>,
    now: DateTime<Utc>,
) -> AppResult<Vec<u8>> {
    let mut inner = entity(draft, false)?;
    if let Some(s) = signer {
        let signed = hy_crypto::sign_opaque(&inner, &s.cert, &s.key, &s.chain, now)?;
        inner = Part::binary(
            "application/pkcs7-mime; smime-type=signed-data; name=\"smime.p7m\"",
            &signed,
            "attachment",
            "smime.p7m",
        )
        .to_bytes();
    }
    let envelope = hy_crypto::envelope::encrypt_envelope_der(&inner, certificates, now).map_err(|e| {
        // 本机构建时超限：按“发送”措辞，而不是“读取”。
        if e == ErrorCode::MessageTooLarge { ErrorCode::EncryptedTooLarge } else { e }
    })?;
    let mut h = headers(draft, display_name, now)?;
    h.push(("x-cm-smime".into(), "encrypted".into()));
    h.push(("MIME-Version".into(), "1.0".into()));
    h.push(("Content-Type".into(), "application/pkcs7-mime; smime-type=enveloped-data; name=\"smime.p7m\"".into()));
    h.push(("Content-Transfer-Encoding".into(), "base64".into()));
    h.push(("Content-Disposition".into(), "attachment; filename=\"smime.p7m\"".into()));
    let mut out = Vec::new();
    write_headers(&mut out, &h);
    out.extend_from_slice(b"\r\n");
    out.extend(base64_lines(&envelope));
    Ok(out)
}

/// multipart/signed（RFC 8551）：第一部分逐字节参与签名，所以手工拼装，不再重新序列化。
pub fn build_signed(
    draft: &Draft,
    signer: &SigningIdentity,
    display_name: &str,
    now: DateTime<Utc>,
) -> AppResult<Vec<u8>> {
    let content = entity(draft, true)?;
    let signature = hy_crypto::sign_detached(&content, &signer.cert, &signer.key, &signer.chain, now)?;
    let mark = format!("----=_hongyan_signed_{}", random_hex(16));
    let mut h = headers(draft, display_name, now)?;
    h.push(("MIME-Version".into(), "1.0".into()));
    h.push((
        "Content-Type".into(),
        format!("multipart/signed; protocol=\"application/pkcs7-signature\"; micalg=sha-256; boundary=\"{mark}\""),
    ));
    let mut out = Vec::new();
    write_headers(&mut out, &h);
    out.extend_from_slice(b"\r\nThis is an S/MIME signed message\r\n\r\n");
    out.extend_from_slice(format!("--{mark}\r\n").as_bytes());
    out.extend_from_slice(&content);
    out.extend_from_slice(format!("\r\n--{mark}\r\n").as_bytes());
    out.extend_from_slice(
        b"Content-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\nContent-Transfer-Encoding: base64\r\n\
          Content-Disposition: attachment; filename=\"smime.p7s\"\r\n\r\n",
    );
    out.extend(base64_lines(&signature));
    out.extend_from_slice(format!("--{mark}--\r\n").as_bytes());
    Ok(out)
}

/// 发件箱用的 S/MIME 构建：签名身份来自已解锁的证书，加密证书来自公司目录。
pub struct SmimeBuilder {
    pub mail: std::sync::Arc<crate::Mail>,
    pub certificates: std::sync::Arc<crate::certs::Certificates>,
    pub display_name: String,
}

impl std::fmt::Debug for SmimeBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmimeBuilder").finish_non_exhaustive()
    }
}

impl SmimeBuilder {
    /// 已解锁的签名证书；证书写的地址必须包含发件地址。要签名时绝不发未签名的邮件。
    pub fn signer(&self, draft: &Draft, now: DateTime<Utc>) -> AppResult<SigningIdentity> {
        let from = draft.sender()?.to_lowercase();
        let signer = self.mail.crypto.signing_identity(&from, now)?;
        let emails = signer.cert.emails();
        if !emails.is_empty() && !emails.iter().any(|e| e.eq_ignore_ascii_case(&from)) {
            return Err(ErrorCode::SignCertAddressMismatch.into());
        }
        Ok(signer)
    }

    pub fn build(&self, draft: &Draft) -> AppResult<Vec<u8>> {
        draft.check()?;
        let now = Utc::now();
        let signer = if draft.signature_required { Some(self.signer(draft, now)?) } else { None };
        if !draft.encryption_required {
            let signer = signer.ok_or(ErrorCode::EncryptionRequired)?;
            return build_signed(draft, &signer, &self.display_name, now);
        }
        let recipients = draft.envelope()?;
        let sender = draft.sender()?;
        let mut wanted = recipients.clone();
        wanted.push(sender.clone());
        let found = self.certificates.find(&wanted)?;
        if recipients.iter().any(|a| !found.contains_key(&a.to_lowercase())) {
            return Err(ErrorCode::RecipientCertMissing.into());
        }
        if !found.contains_key(&sender.to_lowercase()) {
            // 没有自己的证书，已发送的那份以后再也打不开。
            return Err(ErrorCode::OwnCertMissing.into());
        }
        let infos = self.certificates.infos(&found)?;
        build_encrypted(draft, &infos, &self.display_name, signer.as_ref(), now)
    }
}
