//! 把一份草稿交给服务器：明文走写信会话（附件与正文图片逐个上传），S/MIME 走预编码提交，
//! 也可以存进服务器草稿箱。每个函数只做一次提交，从不重试（是否已发出由发件箱记录判断）。

use crate::Mail;
use crate::draft::Draft;
use crate::folders::mailbox_arg;
use hy_core::address::normalize_recipients;
use hy_core::attachment::DraftAttachment;
use hy_core::{AppResult, ErrorCode};
use hy_mime::outgoing::{extract_inline, fill_inline};
use hy_protocol::compose::{ComposeAction, ReplyKind};
use hy_protocol::{Coremail, Mailbox};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// 发信需要的服务器操作（hy-protocol 的写信原语）。
pub trait ComposeServer: Send + Sync {
    fn compose_continue(&self, attrs: &Map<String, Value>) -> AppResult<String>;
    /// 服务器的回复会话；返回会话 id。
    fn prepare_reply(&self, source_id: &str, kind: ReplyKind, is_html: bool, mailbox: &Mailbox) -> AppResult<String>;
    fn upload_attachment(&self, compose_id: &str, attachment: &DraftAttachment, inlined: bool) -> AppResult<Value>;
    fn compose_data_url(&self, compose_id: &str, attachment_id: &str) -> AppResult<String>;
    fn compose_submit(&self, action: ComposeAction, compose_id: &str, attrs: &Map<String, Value>) -> AppResult<Value>;
    fn deliver_preencoded(&self, compose_id: &str, fields: &[(&str, &str)], letter: &str) -> AppResult<Value>;
    fn account_zone(&self) -> AppResult<chrono::FixedOffset>;
}

impl ComposeServer for Coremail {
    fn compose_continue(&self, attrs: &Map<String, Value>) -> AppResult<String> {
        Coremail::compose_continue(self, attrs)
    }
    fn prepare_reply(&self, source_id: &str, kind: ReplyKind, is_html: bool, mailbox: &Mailbox) -> AppResult<String> {
        let var = Coremail::prepare_reply(self, source_id, kind, is_html, mailbox)?;
        var.get("id").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| ErrorCode::InvalidResponse.into())
    }
    fn upload_attachment(&self, compose_id: &str, attachment: &DraftAttachment, inlined: bool) -> AppResult<Value> {
        Coremail::upload_attachment(self, compose_id, attachment, inlined)
    }
    fn compose_data_url(&self, compose_id: &str, attachment_id: &str) -> AppResult<String> {
        Coremail::compose_data_url(self, compose_id, attachment_id)
    }
    fn compose_submit(&self, action: ComposeAction, compose_id: &str, attrs: &Map<String, Value>) -> AppResult<Value> {
        Coremail::compose_submit(self, action, compose_id, attrs)
    }
    fn deliver_preencoded(&self, compose_id: &str, fields: &[(&str, &str)], letter: &str) -> AppResult<Value> {
        Coremail::deliver_preencoded(self, compose_id, fields, letter)
    }
    fn account_zone(&self) -> AppResult<chrono::FixedOffset> {
        Coremail::account_zone(self)
    }
}

/// 开好的写信会话：附件已上传，attrs 指向它们。只对生成它的那份草稿有效。
#[derive(Clone, Debug)]
pub struct Prepared {
    pub compose_id: String,
    attrs: Map<String, Value>,
}

impl Prepared {
    /// 只有会话 id、没有附件（测试与恢复用）。
    pub fn new(compose_id: &str) -> Self {
        Self { compose_id: compose_id.to_owned(), attrs: Map::new() }
    }
}

pub struct Submitter {
    server: Arc<dyn ComposeServer>,
    mail: Arc<Mail>,
}

impl std::fmt::Debug for Submitter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Submitter").finish_non_exhaustive()
    }
}

const TRASH: &str = "4";

/// 预编码提交只收 ASCII 的邮件。
pub fn ascii_letter(payload: &[u8]) -> AppResult<&str> {
    match std::str::from_utf8(payload) {
        Ok(letter) if !letter.is_empty() && letter.is_ascii() => Ok(letter),
        _ => Err(ErrorCode::InvalidEncryptedPayload.into()),
    }
}

impl Submitter {
    pub fn new(server: Arc<dyn ComposeServer>, mail: Arc<Mail>) -> Self {
        Self { server, mail }
    }

    /// 写信会话的 attrs。加密/签名的草稿只能走预编码提交（`encrypted`），绝不进明文会话。
    fn attrs(&self, draft: &Draft, encrypted: bool) -> AppResult<Map<String, Value>> {
        draft.check()?;
        if draft.is_smime() && !encrypted {
            return Err(ErrorCode::EncryptedSubmissionUnverified.into());
        }
        let mut attrs = json!({
            "account": draft.sender()?,
            "to": normalize_recipients(&draft.to)?,
            "cc": normalize_recipients(&draft.cc)?,
            "bcc": normalize_recipients(&draft.bcc)?,
            "subject": draft.subject,
            "content": if encrypted { "" } else { draft.body.as_str() },
            "isHtml": draft.is_html,
            "saveSentCopy": true,
            "attachments": [],
        });
        if draft.request_receipt
            && let Some(m) = attrs.as_object_mut()
        {
            // 2026-10-17 实测：continue 和 deliver 都带上时，邮件带 Disposition-Notification-To。
            m.insert("requestReadReceipt".into(), Value::Bool(true));
        }
        attrs.as_object().cloned().ok_or_else(|| ErrorCode::InvalidRequest.into())
    }

    /// 开会话。回复：先核对原邮件的 Message-ID 与草稿的 In-Reply-To 一致（换了会话恢复的草稿
    /// 不能挂到无关邮件上），再用服务器的回复会话。
    fn session(&self, draft: &Draft, attrs: &Map<String, Value>) -> AppResult<String> {
        if !draft.is_reply() {
            return self.server.compose_continue(attrs);
        }
        let source = draft.reply_source_id.as_deref().ok_or(ErrorCode::ReplySourceRequired)?;
        let box_id = draft.reply_mailbox.strip_prefix('@').filter(|b| !b.is_empty());
        let key = box_id.map_or_else(|| source.to_owned(), |b| format!("{source}@{b}"));
        let raw = self.mail.raw(&key)?;
        let (headers, _) = mailparse::parse_headers(&raw).map_err(|_| ErrorCode::ReplySourceMismatch)?;
        let expected: Vec<String> = headers
            .iter()
            .filter(|h| h.get_key_ref().eq_ignore_ascii_case("message-id"))
            .map(|h| h.get_value())
            .collect();
        let expected = expected.join(" ");
        if expected.is_empty() || draft.reference_headers.get("In-Reply-To").is_none_or(|v| *v != expected) {
            return Err(ErrorCode::ReplySourceMismatch.into());
        }
        let kind = if draft.mode == "reply_all" { ReplyKind::ReplyAll } else { ReplyKind::Reply };
        self.server.prepare_reply(source, kind, draft.is_html, &mailbox_arg(box_id)?)
    }

    /// 明文提交的准备：开会话，附件和正文图片一个一个上传（同一会话并行上传未验证过）。
    pub fn prepare(&self, draft: &Draft) -> AppResult<Prepared> {
        let mut attrs = self.attrs(draft, false)?;
        let (template, images) =
            if draft.is_html { extract_inline(&draft.body)? } else { (draft.body.clone(), Vec::new()) };
        let compose_id = self.session(draft, &attrs)?;
        if draft.is_html {
            // 不支持的 data: 图片已从模板里去掉：正文一律用模板。
            attrs.insert("content".into(), Value::String(template.clone()));
        }
        if !draft.attachments.is_empty() || !images.is_empty() {
            let mut items = Vec::new();
            for a in &draft.attachments {
                items.push(self.server.upload_attachment(&compose_id, a, false)?);
            }
            let mut sources = Vec::new();
            for image in &images {
                let item = self.server.upload_attachment(&compose_id, image, true)?;
                let id = item.get("id").map(|v| v.to_string().trim_matches('"').to_owned()).unwrap_or_default();
                sources.push(self.server.compose_data_url(&compose_id, &id)?);
                items.push(item);
            }
            attrs.insert("attachments".into(), Value::Array(items));
            attrs.insert("content".into(), Value::String(fill_inline(&template, &sources)));
        }
        Ok(Prepared { compose_id, attrs })
    }

    /// 发送（或定时：邮件留在草稿箱，服务器到时发出，以回执里的 scheduledSent 为准）。
    pub fn deliver(&self, prepared: &Prepared, draft: &Draft) -> AppResult<Value> {
        if draft.is_smime() {
            return Err(ErrorCode::EncryptedSubmissionUnverified.into());
        }
        let mut attrs = prepared.attrs.clone();
        let action = match &draft.schedule_at {
            Some(at) => {
                let moment = chrono::NaiveDateTime::parse_from_str(at, "%Y-%m-%dT%H:%M:%SZ")
                    .map_err(|_| ErrorCode::InvalidSchedule)?
                    .and_utc();
                let local = moment.with_timezone(&self.server.account_zone()?);
                attrs.insert("scheduleDate".into(), Value::String(local.format("%Y-%m-%d %H:%M:%S").to_string()));
                ComposeAction::Schedule
            }
            None => ComposeAction::Deliver,
        };
        let response = self.server.compose_submit(action, &prepared.compose_id, &attrs)?;
        if action == ComposeAction::Schedule && !response.get("scheduledSent").is_some_and(Value::is_object) {
            return Err(ErrorCode::InvalidResponse.into());
        }
        self.retire(draft);
        Ok(response)
    }

    /// S/MIME 提交的准备：检查草稿、核对回复来源、开会话（正文为空）。这一步还没有提交任何东西。
    pub fn prepare_encrypted(&self, draft: &Draft) -> AppResult<Prepared> {
        if !draft.is_smime() {
            return Err(ErrorCode::EncryptionRequired.into());
        }
        let attrs = self.attrs(draft, true)?;
        let compose_id = self.session(draft, &attrs)?;
        Ok(Prepared { compose_id, attrs })
    }

    /// 以 lettercontent 提交本机构建好的 S/MIME 邮件（只允许 ASCII）。
    pub fn submit_encrypted(&self, prepared: &Prepared, payload: &[u8], draft: &Draft) -> AppResult<Value> {
        if !draft.is_smime() {
            return Err(ErrorCode::EncryptionRequired.into());
        }
        let letter = ascii_letter(payload)?;
        let attrs = &prepared.attrs;
        let list = |k: &str| {
            attrs
                .get(k)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","))
                .unwrap_or_default()
        };
        let (to, cc, bcc) = (list("to"), list("cc"), list("bcc"));
        let account = draft.sender()?;
        let fields = [
            ("returnInfo", "true"),
            ("account", account.as_str()),
            ("to", to.as_str()),
            ("cc", cc.as_str()),
            ("bcc", bcc.as_str()),
            ("subject", draft.subject.as_str()),
            ("isHtml", "false"),
            ("saveSentCopy", "true"),
        ];
        let response = self.server.deliver_preencoded(&prepared.compose_id, &fields, letter)?;
        self.retire(draft);
        Ok(response)
    }

    /// 存进服务器草稿箱（只有明文草稿）。返回新的草稿 id。
    pub fn save_server_draft(&self, draft: &Draft) -> AppResult<String> {
        if draft.is_smime() {
            return Err(ErrorCode::DraftEncryptedLocal.into());
        }
        let prepared = self.prepare(draft)?;
        let response = self.server.compose_submit(ComposeAction::Save, &prepared.compose_id, &prepared.attrs)?;
        let id = response.get("draftId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let id = id.ok_or(ErrorCode::DraftSaveUnconfirmed)?;
        self.retire(draft);
        Ok(id)
    }

    /// 编辑过的服务器草稿已保存或发出后，把它替换掉的旧草稿移到已删除（是移动，可以恢复）。
    /// 失败不影响结果：新副本已经安全，最多旧的留着。
    fn retire(&self, draft: &Draft) {
        if !draft.server_draft_id.is_empty() {
            let _ = self.mail.move_to(std::slice::from_ref(&draft.server_draft_id), TRASH);
        }
    }
}
