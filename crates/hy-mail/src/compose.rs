//! 写信窗口的数据（原 backend 的 compose / _draft / restore_draft / edit_server_draft）：
//! 页面值（camelCase JSON）与草稿之间的唯一转换，以及新信、回复、转发、作为附件转发的初始内容。

use crate::Mail;
use crate::draft::{Draft, Headers, prefixed, reply_plan};
use crate::read::{Document, lock};
use crate::view::cid_to_data;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hy_core::address::parse_list;
use hy_core::attachment::{DraftAttachment, validate};
use hy_core::consent::EncryptionState;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::i18n::{self, Lang, pick};
use hy_core::say;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// 和 Python `html.escape(s, quote=True)` 相同。
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

fn plain_div(text: &str) -> String {
    format!("<div style=\"white-space:pre-wrap\">{}</div>", escape(text))
}

/// 页面的毫秒时间 → UTC `YYYY-MM-DDTHH:MM:SSZ`；空、0 表示立即发送。
pub fn schedule_iso(value: Option<&Value>) -> AppResult<Option<String>> {
    let ms = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s.is_empty() => return Ok(None),
        Some(Value::Number(n)) => n.as_f64().ok_or(ErrorCode::InvalidSchedule)?,
        _ => return Err(ErrorCode::InvalidSchedule.into()),
    };
    if ms == 0.0 {
        return Ok(None);
    }
    let secs = (ms / 1000.0).floor();
    if !secs.is_finite() || secs.abs() > 253_402_300_799.0 {
        return Err(ErrorCode::InvalidSchedule.into());
    }
    #[allow(clippy::cast_possible_truncation)]
    let moment = chrono::DateTime::from_timestamp(secs as i64, 0).ok_or(ErrorCode::InvalidSchedule)?;
    Ok(Some(moment.format("%Y-%m-%dT%H:%M:%SZ").to_string()))
}

pub fn schedule_ms(iso: Option<&str>) -> Option<i64> {
    let moment = chrono::NaiveDateTime::parse_from_str(iso?, "%Y-%m-%dT%H:%M:%SZ").ok()?;
    Some(moment.and_utc().timestamp() * 1000)
}

fn short(value: Option<&Value>, limit: usize) -> String {
    value.and_then(Value::as_str).map(|s| s.chars().take(limit).collect()).unwrap_or_default()
}

fn text_of(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

fn truthy(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Bool(true) => true,
    })
}

fn header(doc: &Headers, key: &str) -> Vec<String> {
    doc.get(key).map(|v| v.iter().filter(|s| !s.is_empty()).cloned().collect()).unwrap_or_default()
}

fn attachment_value(name: &str, media_type: &str, payload: &[u8]) -> Value {
    json!({"name": name, "type": media_type, "size": payload.len(), "data": STANDARD.encode(payload)})
}

fn document_attachments(doc: &Document) -> Vec<Value> {
    doc.doc
        .attachments
        .iter()
        .filter_map(|a| {
            doc.doc.attachment_payloads.get(&a.part_id).map(|p| attachment_value(&a.name, &a.media_type, p))
        })
        .collect()
}

fn body_html(doc: &Document) -> String {
    doc.doc.html.as_ref().map_or_else(|| plain_div(&doc.doc.text), |h| cid_to_data(h, &doc.doc.cid_resources))
}

/// 回复、转发时附在下面的原文（图片保留，发送时作为内嵌部分）。
pub fn quote_html(doc: &Document) -> String {
    quote_in(doc, i18n::current())
}

/// 引用抬头按界面语言写（用户 2026-12-21 定）：对方会看到它。
pub fn quote_in(doc: &Document, lang: Lang) -> String {
    let (title, colon, labels) = match lang {
        Lang::Zh => ("原始邮件", "：", ["发件人", "发送时间", "收件人", "抄送", "主题"]),
        Lang::En => ("Original message", ": ", ["From", "Sent", "To", "Cc", "Subject"]),
    };
    let joined = |key: &str| doc.doc.headers.get(key).map(|v| v.join(", ")).unwrap_or_default();
    let rows: String = labels
        .iter()
        .zip(["from", "date", "to", "cc", "subject"])
        .filter(|(_, k)| !joined(k).is_empty())
        .map(|(label, k)| format!("<div><b>{label}{colon}</b>{}</div>", escape(&joined(k))))
        .collect();
    let original = doc
        .doc
        .html
        .as_ref()
        .map(|h| cid_to_data(h, &doc.doc.cid_resources))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| plain_div(&doc.doc.text));
    format!(
        "<br><div class=\"hy-quote\" style=\"border-top:1px solid #d0d5dd;padding-top:8px;margin-top:12px;color:#475467\">\
<div style=\"font-size:12px;margin-bottom:8px\">------------------ {title} ------------------{rows}</div>\
<blockquote style=\"margin:0 0 0 4px;padding-left:12px;border-left:3px solid #d0d5dd\">{original}</blockquote></div>"
    )
}

/// 存邮件时的文件名：主题去掉路径字符，最多 80 个字符。
pub fn file_stem(subject: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in subject.chars() {
        if "\\/:*?\"<>|".contains(c) || u32::from(c) < 0x20 {
            gap = true;
        } else {
            if gap {
                out.push(' ');
                gap = false;
            }
            out.push(c);
        }
    }
    if gap {
        out.push(' ');
    }
    let stem: String = out.trim_matches(|c| c == ' ' || c == '.').chars().take(80).collect();
    if stem.is_empty() { pick("邮件", "Message").into() } else { stem }
}

/// 写信需要的账号信息。
#[derive(Clone, Debug, Default)]
pub struct Sender<'a> {
    pub account: &'a str,
    pub identities: &'a [String],
    /// 偏好里的签名 HTML（空 = 不加）。
    pub signature: &'a str,
    /// 往来邮件里认识的人：小写地址 → 名字。
    pub names: HashMap<String, String>,
}

impl Mail {
    /// 这个地址所属的共享邮箱（自己的地址为 None）。
    fn shared_sender(&self, address: &str) -> Option<crate::folders::SharedView> {
        let key = parse_list(address).first().map(|m| m.address.to_lowercase()).unwrap_or_default();
        lock(&self.shared).iter().find(|b| b.email.to_lowercase() == key).cloned()
    }

    /// 可选的发件地址：自己的，再加有发信权限的共享邮箱。
    pub fn from_choices(&self, who: &Sender<'_>) -> Vec<String> {
        let mut own: Vec<String> = who.identities.iter().filter(|i| self.shared_sender(i).is_none()).cloned().collect();
        if own.is_empty() {
            own.push(who.account.to_owned());
        }
        let known: HashSet<String> = own.iter().map(|o| o.to_lowercase()).collect();
        let shared: Vec<String> = lock(&self.shared).iter().filter(|b| b.send).map(|b| b.email.clone()).collect();
        own.extend(shared.into_iter().filter(|a| !known.contains(&a.to_lowercase())));
        own
    }

    fn signature_html(who: &Sender<'_>) -> String {
        if who.signature.is_empty() {
            String::new()
        } else {
            format!("<br><br><div class=\"hy-signature\">{}</div>", who.signature)
        }
    }

    /// 导入的 .eml 和归档邮件不在服务器上。
    pub fn local_only(mid: &str) -> bool {
        mid.starts_with("arc:") || mid.starts_with("eml:")
    }

    /// 写信窗口的初始内容。`mode`：new / reply / reply_all / forward / forward_attach。
    pub fn compose(
        &self,
        who: &Sender<'_>,
        mode: &str,
        mid: Option<&str>,
        mailbox: Option<&str>,
        mids: &[String],
    ) -> AppResult<Value> {
        let mid = if mode == "forward_attach" && !mids.is_empty() { Some(mids[0].as_str()) } else { mid };
        let shared = lock(&self.shared).clone();
        let box_id = match mid {
            Some(m) => self.locate(m).1,
            None => mailbox.filter(|b| shared.iter().any(|s| s.id == *b)).map(str::to_owned),
        };
        let info = box_id.as_ref().and_then(|b| shared.iter().find(|s| &s.id == b));
        let choices = self.from_choices(who);
        let identity = match info {
            Some(i) if i.send => i.email.clone(),
            _ => choices.first().cloned().unwrap_or_default(),
        };
        let signature = Self::signature_html(who);
        let mut base = json!({
            "localId": hy_core::id::random_hex(16), "revision": 0, "mode": mode, "from": identity,
            "to": [], "cc": [], "bcc": [], "subject": "", "html": format!("<p><br></p>{signature}"),
            "replySourceId": null, "referenceHeaders": {}, "attachments": [], "encrypt": null, "sign": null,
            "scheduleAt": null, "receipt": false, "fromChoices": choices,
        });
        let Some(mid) = mid.filter(|_| mode != "new") else { return Ok(base) };
        let doc = self.document(mid)?;
        let encrypted = doc.doc.encryption_state != EncryptionState::None;
        match mode {
            "reply" | "reply_all" => {
                let mut ids = who.identities.to_vec();
                if let Some(i) = info {
                    ids.push(i.email.clone());
                }
                let plan = reply_plan(&doc.doc.headers, &ids, mode == "reply_all", Some(&identity))?;
                let named = named_addresses(&doc.doc.headers, &who.names);
                let value = base.as_object_mut().ok_or(ErrorCode::Internal)?;
                value.insert("to".into(), json!(named(&plan.to)));
                value.insert("cc".into(), json!(named(&plan.cc)));
                value.insert("subject".into(), json!(plan.subject));
                value.insert("html".into(), json!(format!("<p><br></p>{signature}{}", quote_html(&doc))));
                value.insert("replySourceId".into(), json!(doc.doc.remote_id));
                value.insert("referenceHeaders".into(), json!(plan.reference_headers));
                value.insert("encrypt".into(), if encrypted { json!(true) } else { Value::Null });
                if Self::local_only(mid) {
                    // 不在服务器上的邮件不能在服务器上接成会话：作为新邮件带引用发出。
                    value.insert("title".into(), json!(mode));
                    value.insert("mode".into(), json!("new"));
                    value.insert("replySourceId".into(), Value::Null);
                    value.insert("referenceHeaders".into(), json!({}));
                }
                Ok(base)
            }
            "forward_attach" => {
                // 作为附件转发：原样（加密的仍是加密的）。
                let mut ids: Vec<String> = Vec::new();
                for m in if mids.is_empty() { std::slice::from_ref(&mid.to_owned()).to_vec() } else { mids.to_vec() } {
                    if !ids.contains(&m) {
                        ids.push(m);
                    }
                }
                let (mut attachments, mut names, mut any_encrypted) = (Vec::new(), HashSet::new(), false);
                for one in &ids {
                    let raw = self.raw(one)?;
                    let stem = self.subject_stem(one)?;
                    let (mut name, mut k) = (format!("{stem}.eml"), 2);
                    while names.contains(&name.to_lowercase()) {
                        name = format!("{stem} ({k}).eml");
                        k += 1;
                    }
                    names.insert(name.to_lowercase());
                    attachments.push(attachment_value(&name, "message/rfc822", &raw));
                    let state =
                        if one == mid { doc.doc.encryption_state } else { self.document(one)?.doc.encryption_state };
                    any_encrypted |= state != EncryptionState::None;
                }
                let subject = header(&doc.doc.headers, "subject").first().cloned().unwrap_or_default();
                let more = if ids.len() > 1 {
                    say!(" 等 {} 封", " and more ({} messages)", ids.len())
                } else {
                    String::new()
                };
                let prefix = if subject.to_lowercase().starts_with("fwd:") { "" } else { "Fwd: " };
                let value = base.as_object_mut().ok_or(ErrorCode::Internal)?;
                value.insert("mode".into(), json!("forward"));
                value.insert("title".into(), json!("forward_attach"));
                value.insert("subject".into(), json!(format!("{prefix}{subject}{more}")));
                value.insert("attachments".into(), Value::Array(attachments));
                value.insert("encryptedOriginal".into(), json!(any_encrypted));
                Ok(base)
            }
            "forward" => {
                let value = base.as_object_mut().ok_or(ErrorCode::Internal)?;
                value.insert("subject".into(), json!(prefixed("Fwd: ", &doc.doc.headers)));
                value.insert("html".into(), json!(format!("<p><br></p>{signature}{}", quote_html(&doc))));
                value.insert("attachments".into(), Value::Array(document_attachments(&doc)));
                value.insert("encrypt".into(), if encrypted { json!(true) } else { Value::Null });
                Ok(base)
            }
            _ => Err(ErrorCode::InvalidMailAction.into()),
        }
    }

    fn subject_stem(&self, mid: &str) -> AppResult<String> {
        let subject = match self.cache.summary(mid).map(|r| r.subject).filter(|s| !s.is_empty()) {
            Some(s) => s,
            None => self.document(mid)?.doc.headers.get("subject").map(|v| v.join(", ")).unwrap_or_default(),
        };
        Ok(file_stem(&subject))
    }

    /// 页面值 → 草稿（检查附件和正文图片的大小，定时时间，服务器草稿 id）。
    pub fn draft_from_value(&self, value: &Map<String, Value>, identities: &[String]) -> AppResult<Draft> {
        let mut attachments = Vec::new();
        for a in value.get("attachments").and_then(Value::as_array).into_iter().flatten() {
            let field = |k: &str| a.get(k).filter(|v| !v.is_null());
            let data = field("data").and_then(Value::as_str).ok_or(ErrorCode::InvalidAttachment)?;
            let payload = STANDARD.decode(data).map_err(|_| AppError::new(ErrorCode::InvalidAttachment))?;
            let media_type = truthy(field("type")).map_or_else(|| "application/octet-stream".to_owned(), text_of);
            attachments.push(DraftAttachment {
                name: field("name").map(text_of).unwrap_or_default(),
                media_type,
                payload,
            });
        }
        let body = value.get("html").map(text_of).unwrap_or_default();
        let mut sized = attachments.clone();
        sized.extend(hy_mime::outgoing::extract_inline(&body)?.1);
        validate(&sized)?;
        let server_draft_id = match value.get("serverDraftId") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) if s.chars().count() <= 300 => s.clone(),
            _ => return Err(ErrorCode::DraftUnavailable.into()),
        };
        let list = |k: &str| -> Vec<String> {
            value
                .get(k)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|v| text_of(v).trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let mode = value.get("mode").map_or_else(|| "new".to_owned(), text_of);
        let (source, box_id) = match truthy(value.get("replySourceId")) {
            Some(id) if mode == "reply" || mode == "reply_all" => {
                let (s, b) = self.locate(&text_of(id));
                (Some(s), b)
            }
            _ => (None, None),
        };
        let local_id = value.get("localId").map(text_of).ok_or(ErrorCode::InvalidRequest)?;
        let revision = match value.get("revision") {
            None => 0,
            Some(v) => v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                .ok_or(ErrorCode::InvalidRequest)?,
        };
        let from = truthy(value.get("from")).map(text_of).or_else(|| identities.first().cloned()).unwrap_or_default();
        let reference_headers: BTreeMap<String, String> = value
            .get("referenceHeaders")
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), text_of(v))).collect())
            .unwrap_or_default();
        let source_mid = truthy(value.get("sourceMid")).or_else(|| truthy(value.get("replySourceId")));
        Ok(Draft {
            local_id,
            revision,
            mode,
            from_identity: from,
            to: list("to"),
            cc: list("cc"),
            bcc: list("bcc"),
            subject: value.get("subject").map(text_of).unwrap_or_default(),
            body,
            reference_headers,
            encryption_required: value.get("encrypt") == Some(&Value::Bool(true)),
            reply_source_id: source,
            attachments,
            is_html: true,
            signature_required: value.get("sign") == Some(&Value::Bool(true)),
            schedule_at: schedule_iso(value.get("scheduleAt"))?,
            request_receipt: value.get("receipt") == Some(&Value::Bool(true)),
            reply_mailbox: box_id.map(|b| format!("@{b}")).unwrap_or_default(),
            server_draft_id,
            source_mid: short(source_mid, 300),
            assist_plan: short(value.get("assistPlan"), 64),
        })
    }

    /// 回复来源在界面上的 id：共享邮箱的带 `@邮箱`。
    pub fn reply_id(draft: &Draft) -> Option<String> {
        let source = draft.reply_source_id.clone().filter(|s| !s.is_empty())?;
        let b = draft.reply_mailbox.strip_prefix('@').unwrap_or_default();
        Some(if b.is_empty() { source } else { format!("{source}@{b}") })
    }

    /// 草稿 → 页面值（打开本机草稿、撤销发送后回到写信窗口）。
    pub fn draft_view(&self, draft: &Draft, who: &Sender<'_>) -> Value {
        let body = if draft.is_html { draft.body.clone() } else { plain_div(&draft.body) };
        let sign = if draft.signature_required {
            json!(true)
        } else if draft.encryption_required {
            json!(false) // 签名跟着加密，除非用户自己改过。
        } else {
            Value::Null
        };
        let some = |s: &str| if s.is_empty() { Value::Null } else { json!(s) };
        json!({
            "localId": draft.local_id, "revision": draft.revision, "mode": draft.mode, "from": draft.from_identity,
            "to": draft.to, "cc": draft.cc, "bcc": draft.bcc, "subject": draft.subject, "html": body,
            "replySourceId": Self::reply_id(draft), "referenceHeaders": draft.reference_headers,
            "fromChoices": self.from_choices(who),
            "encrypt": if draft.encryption_required { json!(true) } else { Value::Null },
            "sign": sign, "scheduleAt": schedule_ms(draft.schedule_at.as_deref()), "receipt": draft.request_receipt,
            "serverDraftId": some(&draft.server_draft_id), "sourceMid": some(&draft.source_mid),
            "assistPlan": some(&draft.assist_plan),
            "attachments": draft.attachments.iter().map(|a| attachment_value(&a.name, &a.media_type, &a.payload)).collect::<Vec<_>>(),
        })
    }

    /// 编辑服务器草稿箱里的草稿：做一份本机工作副本，记着它对应的服务器草稿。
    pub fn edit_server_draft(&self, who: &Sender<'_>, mid: &str) -> AppResult<Value> {
        if self.locate(mid).1.is_some() || Self::local_only(mid) {
            return Err(ErrorCode::DraftUnavailable.into()); // 共享邮箱的草稿留在网页版。
        }
        let row = self.cache.summary(mid);
        if row.as_ref().is_some_and(|r| r.flag("scheduleDelivery")) {
            return Err(ErrorCode::DraftScheduled.into());
        }
        if !row.as_ref().is_some_and(|r| self.is_server_draft(r)) {
            return Err(ErrorCode::DraftUnavailable.into());
        }
        self.draft_from_document(who, &*self.document(mid)?, mid)
    }

    /// 一封已有邮件做成草稿的页面值（服务器草稿、定时邮件）。加密邮件证书没解锁时读不到。
    pub fn draft_from_document(&self, who: &Sender<'_>, doc: &Document, server_draft_id: &str) -> AppResult<Value> {
        if doc.doc.encryption_state == EncryptionState::Locked {
            return Err(ErrorCode::CertLocked.into());
        }
        let addresses = |key: &str| -> Vec<String> {
            parse_list(&header(&doc.doc.headers, key).join(", "))
                .into_iter()
                .filter(|m| !m.address.is_empty())
                .map(|m| if m.name.is_empty() { m.address } else { format!("\"{}\" <{}>", m.name, m.address) })
                .collect()
        };
        let mut base = self.compose(who, "new", None, None, &[])?;
        let from = parse_list(&header(&doc.doc.headers, "from").join(", ")).into_iter().find(|m| !m.address.is_empty());
        let value = base.as_object_mut().ok_or(ErrorCode::Internal)?;
        if let Some(f) = from
            && let Some(identity) = who
                .identities
                .iter()
                .find(|i| parse_list(i).first().is_some_and(|m| m.address.eq_ignore_ascii_case(&f.address)))
        {
            value.insert("from".into(), json!(identity));
        }
        value.insert("to".into(), json!(addresses("to")));
        value.insert("cc".into(), json!(addresses("cc")));
        value.insert("bcc".into(), json!(addresses("bcc")));
        value.insert("subject".into(), json!(header(&doc.doc.headers, "subject").join(", ")));
        value.insert("html".into(), json!(body_html(doc)));
        value.insert("attachments".into(), Value::Array(document_attachments(doc)));
        value.insert("serverDraftId".into(), json!(server_draft_id));
        value.insert("receipt".into(), json!(!header(&doc.doc.headers, "disposition-notification-to").is_empty()));
        Ok(base)
    }
}

/// 收件人显示成 `"名字" <地址>`：名字先取原邮件头，再取往来记录；都没有就只写地址。
fn named_addresses(headers: &Headers, known: &HashMap<String, String>) -> impl Fn(&[String]) -> Vec<String> {
    let mut names: HashMap<String, String> = HashMap::new();
    for key in ["reply-to", "from", "to", "cc"] {
        for m in parse_list(&headers.get(key).map(|v| v.join(", ")).unwrap_or_default()) {
            let name = m.name.trim().trim_matches(|c| c == '"' || c == '\'').to_owned();
            if !name.is_empty() && !m.address.is_empty() && !name.eq_ignore_ascii_case(&m.address) {
                names.entry(m.address.to_lowercase()).or_insert(name);
            }
        }
    }
    let known = known.clone();
    move |addresses: &[String]| {
        addresses
            .iter()
            .map(|addr| {
                let key = addr.to_lowercase();
                let name = names.get(&key).or_else(|| known.get(&key)).cloned().unwrap_or_default();
                let name = name.replace(['"', '<', '>'], "");
                let name = name.trim();
                if name.is_empty() { addr.clone() } else { format!("\"{name}\" <{addr}>") }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_round_trip_and_rejects() {
        assert_eq!(
            schedule_iso(Some(&json!(1_767_225_600_500_i64))).ok().flatten().as_deref(),
            Some("2026-01-01T00:00:00Z")
        );
        assert_eq!(schedule_ms(Some("2026-01-01T00:00:00Z")), Some(1_767_225_600_000));
        assert!(schedule_iso(Some(&json!(true))).is_err() && schedule_iso(Some(&json!("x"))).is_err());
        assert_eq!(schedule_iso(Some(&json!(0))).ok().flatten(), None);
    }

    #[test]
    fn file_stems_drop_path_characters() {
        assert_eq!(file_stem("Re: a/b\\c?.."), "Re  a b c");
        assert_eq!(file_stem(" .. "), pick("邮件", "Message"));
        assert_eq!(escape("<a href='x'>&\"</a>"), "&lt;a href=&#x27;x&#x27;&gt;&amp;&quot;&lt;/a&gt;");
    }
}
