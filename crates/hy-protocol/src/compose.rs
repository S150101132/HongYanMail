//! 服务器写信会话的原语：开会话、上传附件、提交（发送/定时/保存）、预编码提交（S/MIME）。
//!
//! 草稿校验、回复来源核对、内嵌图片替换等编排在 hy-mail。这里每个函数恰好对应一次服务器交互，
//! 且都是写请求：从不重试。

use crate::client::{Coremail, Mailbox};
use crate::transport::Func;
use hy_core::attachment::DraftAttachment;
use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::{Map, Value, json};

/// 上传分块大小。
const CHUNK: usize = 2 * 1024 * 1024;

/// `mbox:compose` 的提交动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposeAction {
    /// 立即发送。
    Deliver,
    /// 定时发送：邮件留在草稿箱（`flags.scheduleDelivery`），服务器到时发出（2026-10-17 实测）。
    Schedule,
    /// 存到服务器草稿箱。
    Save,
}

impl ComposeAction {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Deliver => "deliver",
            Self::Schedule => "schedule",
            Self::Save => "save",
        }
    }
}

/// 回复或全部回复。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyKind {
    Reply,
    ReplyAll,
}

/// `mbox:compose continue` 的 var：id 字符串，或 `{id}`。
fn compose_id(value: Option<&Value>) -> AppResult<String> {
    let id = match value {
        Some(Value::Object(m)) => m.get("id"),
        other => other,
    };
    id.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ErrorCode::InvalidResponse.into())
}

/// 随机分隔符；万一出现在内容里就换一个。
fn multipart_boundary(parts: &[&[u8]]) -> String {
    loop {
        let b = format!("Hongyan{:016x}{:016x}", fastrand::u64(..), fastrand::u64(..));
        if !parts.iter().any(|p| p.windows(b.len()).any(|w| w == b.as_bytes())) {
            return b;
        }
    }
}

/// multipart 表单字段名：只允许 ASCII 字母数字和 `_-.`。
fn field_name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

impl Coremail {
    /// 开一个新写信会话（`action:continue`）；返回会话 id。加密邮件的 attrs 里 content 必须为空。
    pub fn compose_continue(&self, attrs: &Map<String, Value>) -> AppResult<String> {
        let response = self
            .session()
            .call(Func::ComposeJsp, &json!({"action": "continue", "returnInfo": true, "attrs": attrs}))?;
        compose_id(response.get("var"))
    }

    /// 以服务器的回复会话开始（`XT/jsp/compose.jsp ctype=reply|replyall`），服务器据原邮件填好引用头。
    pub fn prepare_reply(
        &self,
        source_id: &str,
        kind: ReplyKind,
        is_html: bool,
        mailbox: &Mailbox,
    ) -> AppResult<Map<String, Value>> {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("ctype", if kind == ReplyKind::ReplyAll { "replyall" } else { "reply" })
            .append_pair("mid", source_id)
            .append_pair("isHtml", if is_html { "true" } else { "false" });
        if !mailbox.is_own() {
            form.append_pair("mboxa", mailbox.as_str());
        }
        self.compose_jsp(form.finish())
    }

    /// 把服务器草稿重新打开成写信会话（`ctype=draft`；定时草稿带 scheduleDate，2026-10-17 实测）。
    pub fn open_draft(&self, message_id: &str) -> AppResult<Map<String, Value>> {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("ctype", "draft")
            .append_pair("mid", message_id)
            .append_pair("stringifyScheduleDate", "true")
            .finish();
        self.compose_jsp(form)
    }

    fn compose_jsp(&self, form: String) -> AppResult<Map<String, Value>> {
        let response =
            self.session().post("XT/jsp/compose.jsp", &[], "application/x-www-form-urlencoded", form.into_bytes())?;
        let var = response.get("var").and_then(Value::as_object).cloned().ok_or(ErrorCode::InvalidResponse)?;
        if !var.get("id").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            return Err(ErrorCode::InvalidResponse.into());
        }
        Ok(var)
    }

    /// 上传一个附件到写信会话（`upload:prepare` + 分块 `directData`），每块核对服务器回报的大小。
    /// `inlined`：正文里显示的图片。返回 `mbox:compose` attrs.attachments 中的一项。
    pub fn upload_attachment(&self, compose_id: &str, attachment: &DraftAttachment, inlined: bool) -> AppResult<Value> {
        // 文件名和类型会写进 multipart 头：先按统一规则校验（不含引号、换行）。
        hy_core::attachment::validate(std::slice::from_ref(attachment))?;
        let failed = || AppError::new(ErrorCode::AttachmentUploadFailed);
        let size = attachment.payload.len();
        let mut prepare = json!({
            "composeId": compose_id, "attachmentId": -1, "fileName": attachment.name, "displayName": attachment.name,
            "contentType": attachment.media_type, "size": size,
        });
        if inlined && let Some(m) = prepare.as_object_mut() {
            m.insert("inlined".into(), Value::Bool(true));
        }
        let response = self.session().call(Func::UploadPrepare, &prepare)?;
        let attachment_id = response.get("var").and_then(|v| v.get("attachmentId")).and_then(Value::as_i64);
        let attachment_id = attachment_id.filter(|id| *id >= 0).ok_or_else(failed)?;
        let mut offset = 0;
        loop {
            let chunk = &attachment.payload[offset..(offset + CHUNK).min(size)];
            let boundary = multipart_boundary(&[chunk]);
            let mut data = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                attachment.name, attachment.media_type
            )
            .into_bytes();
            data.extend_from_slice(chunk);
            data.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            let (id, off) = (attachment_id.to_string(), offset.to_string());
            let mut query =
                vec![("func", "directData"), ("composeId", compose_id), ("attachmentId", &id), ("offset", &off)];
            if inlined {
                query.push(("inlined", "1"));
            }
            let uploaded = self.session().post(
                "XT/jsp/upload.jsp",
                &query,
                &format!("multipart/form-data; boundary={boundary}"),
                data,
            )?;
            let var = uploaded.get("var").ok_or_else(failed)?;
            let ok = var.get("attachmentId").and_then(Value::as_i64) == Some(attachment_id)
                && var.get("size").and_then(Value::as_u64) == Some(size as u64)
                && var.get("actualSize").and_then(Value::as_u64) == Some((offset + chunk.len()) as u64);
            if !ok {
                return Err(failed());
            }
            offset += chunk.len();
            if offset >= size {
                break;
            }
        }
        let mut item = json!({"id": attachment_id, "type": "upload", "name": attachment.name, "size": size});
        if inlined && let Some(m) = item.as_object_mut() {
            m.insert("inlined".into(), Value::Bool(true));
        }
        Ok(item)
    }

    /// 提交写信会话。返回服务器完整响应（发送回执、`draftId`、`scheduledSent` 等由调用方核对）。
    pub fn compose_submit(
        &self,
        action: ComposeAction,
        compose_id: &str,
        attrs: &Map<String, Value>,
    ) -> AppResult<Value> {
        let mut payload = json!({"action": action.as_str(), "id": compose_id, "returnInfo": true, "attrs": attrs});
        if action != ComposeAction::Save
            && let Some(m) = payload.as_object_mut()
        {
            m.insert("autosaveHitCounter".into(), Value::Bool(true));
        }
        self.session().call(Func::ComposeJsp, &payload)
    }

    /// 提交已完整构建的 MIME（webmail 的 lettercontent 路径）。S/MIME 自发自收 2026-10-17 实测：
    /// 邮件按原样到达，而通过 `mbox:compose` 的 extraHeaders 会被忽略。
    pub fn deliver_preencoded(&self, compose_id: &str, fields: &[(&str, &str)], letter: &str) -> AppResult<Value> {
        if fields.iter().any(|(name, _)| !field_name_ok(name) || *name == "lettercontent") {
            return Err(ErrorCode::InvalidRequest.into());
        }
        let contents: Vec<&[u8]> =
            fields.iter().map(|(_, v)| v.as_bytes()).chain(std::iter::once(letter.as_bytes())).collect();
        let boundary = multipart_boundary(&contents);
        let mut data = Vec::new();
        for (name, value) in fields.iter().chain(std::iter::once(&("lettercontent", letter))) {
            data.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                    .as_bytes(),
            );
        }
        data.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let query = [
            ("func", "mbox:composeF"),
            ("uploadMode", "preEncodedData"),
            ("id", compose_id),
            ("action", "deliver"),
            ("returnInfo", "true"),
            ("autosaveHitCounter", "true"),
        ];
        self.session().post("XT/jsp/mformdata.jsp", &query, &format!("multipart/form-data; boundary={boundary}"), data)
    }

    /// 编辑器里显示内嵌上传图片的地址。
    pub fn compose_data_url(&self, compose_id: &str, attachment_id: &str) -> AppResult<String> {
        self.session().compose_data_url(compose_id, attachment_id)
    }
}
