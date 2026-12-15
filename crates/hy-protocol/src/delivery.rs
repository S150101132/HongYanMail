//! 发出之后：投递状态、撤回、定时邮件、会议邀请答复、收件人证书目录。

use crate::client::{Coremail, DRAFTS, Mailbox};
use crate::transport::{Func, Outcome};
use hy_core::model::MessageSummary;
use hy_core::{AppError, AppResult, ErrorCode, address};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// 一个收件人的投递记录（`user:listDeliveryHistory`，2026-10-17 实测）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DeliveryRecord {
    pub to: String,
    pub name: String,
    /// 投递结果码（100 已投递；x % 100 == 9 表示已读）。
    pub result: Option<i64>,
    pub recall: Option<i64>,
    pub recallable: bool,
    pub time: String,
}

/// 撤回结果：投递前取消成功，或每个收件人的撤回状态码。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RecallResult {
    pub cancelled: bool,
    pub states: BTreeMap<String, Value>,
}

/// 会议邀请答复。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteAnswer {
    Tentative,
    Accept,
    Decline,
}

impl InviteAnswer {
    pub fn parse(s: &str) -> AppResult<Self> {
        match s {
            "tentative" => Ok(Self::Tentative),
            "accept" => Ok(Self::Accept),
            "decline" => Ok(Self::Decline),
            _ => Err(ErrorCode::InvalidMailAction.into()),
        }
    }

    /// `cal:respond` 的 type。
    pub const fn code(self) -> i64 {
        match self {
            Self::Tentative => 2,
            Self::Accept => 3,
            Self::Decline => 4,
        }
    }
}

/// 撤回相关的服务器代码 → 固定错误码。
fn recall_error(code: &str) -> AppError {
    AppError::new(match code {
        "FA_UNSUPPORT_RECALL" => ErrorCode::RecallUnsupported,
        "FA_MAIL_EXPIRED" => ErrorCode::RecallExpired,
        "FA_MAIL_NOT_FOUND" => ErrorCode::RecallNotFound,
        "FS_MTA7504" | "FS_DA0106" | "FS_MTA_N11" => ErrorCode::RecallLater,
        _ => ErrorCode::RecallUnconfirmed,
    })
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::InvalidResponse)
}

fn non_empty(id: &str) -> AppResult<()> {
    if id.is_empty() { Err(ErrorCode::InvalidMailAction.into()) } else { Ok(()) }
}

/// `unschedule` 重新保存时保留的字段。
const KEEP_ON_UNSCHEDULE: &[&str] = &[
    "account",
    "to",
    "cc",
    "bcc",
    "subject",
    "content",
    "isHtml",
    "saveSentCopy",
    "priority",
    "requestReadReceipt",
    "attachments",
    "charset",
];

impl Coremail {
    /// 已发邮件的逐个收件人投递记录。
    pub fn delivery_history(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<DeliveryRecord>> {
        non_empty(message_id)?;
        let mut payload = json!({"mid": message_id});
        if !mailbox.is_own()
            && let Some(m) = payload.as_object_mut()
        {
            m.insert("mboxa".into(), Value::from(mailbox.as_str()));
        }
        let response = self.read_call(Func::ListDeliveryHistory, &payload)?;
        let rows = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                let text = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                Some(DeliveryRecord {
                    to: r.get("to")?.as_str()?.to_owned(),
                    name: text("to_name"),
                    result: r.get("result").and_then(Value::as_i64),
                    recall: r.get("rclResult").and_then(Value::as_i64),
                    recallable: r.get("recallable") == Some(&Value::Bool(true)),
                    time: Some(text("modtime")).filter(|s| !s.is_empty()).unwrap_or_else(|| text("rectime")),
                })
            })
            .collect())
    }

    /// 草稿箱里等待定时发送的邮件。
    pub fn scheduled_messages(&self, limit: i64) -> AppResult<Vec<MessageSummary>> {
        let page = self.list_messages(DRAFTS, 0, limit.clamp(1, 100), &Mailbox::own())?;
        Ok(page.items.into_iter().filter(|m| m.flag("scheduleDelivery")).collect())
    }

    /// 取消定时发送：重新打开草稿并不带定时保存（webmail 的做法，2026-10-17 实测）。
    /// 只有新列表里它不再是定时邮件才算成功。返回新草稿 id。
    pub fn unschedule(&self, message_id: &str) -> AppResult<String> {
        non_empty(message_id)?;
        if !self.scheduled_messages(100)?.iter().any(|m| m.remote_id == message_id) {
            return Err(ErrorCode::NotScheduled.into());
        }
        let draft = self.open_draft(message_id)?;
        let mut attrs: Map<String, Value> = draft
            .iter()
            .filter(|(k, _)| KEEP_ON_UNSCHEDULE.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        attrs.insert("scheduleDate".into(), Value::Null);
        let id = draft.get("id").and_then(Value::as_str).unwrap_or_default();
        let response = self.compose_submit(crate::compose::ComposeAction::Save, id, &attrs)?;
        let unconfirmed = || AppError::new(ErrorCode::ScheduleUnconfirmed);
        let draft_id =
            response.get("draftId").and_then(Value::as_str).filter(|d| !d.is_empty()).ok_or_else(unconfirmed)?;
        // 原邮件和新草稿都不能再是定时邮件。
        let scheduled = self.scheduled_messages(100)?;
        if scheduled.iter().any(|m| m.remote_id == message_id || m.remote_id == draft_id) {
            return Err(unconfirmed());
        }
        Ok(draft_id.to_owned())
    }

    /// 撤回已发邮件（webmail 的顺序）：先 `cancelDeliver` 取消还在队列里的投递；服务器说找不到时
    /// 再 `recallMessage2`，按收件人返回撤回状态。没有服务器逐人回答就不报告为已撤回。
    pub fn recall(&self, message_id: &str) -> AppResult<RecallResult> {
        non_empty(message_id)?;
        let infos = self.read_call(Func::GetMessageInfos, &json!({"ids": [message_id]}))?;
        let info = infos
            .get("var")
            .and_then(Value::as_array)
            .and_then(|rows| rows.iter().find(|i| i.get("id").and_then(Value::as_str) == Some(message_id)))
            .ok_or_else(|| AppError::new(ErrorCode::RecallNotFound))?;
        let tinfo = info.get("tinfo").and_then(Value::as_str).filter(|t| !t.is_empty());
        let mut params = json!({"mid": message_id});
        if let Some(t) = tinfo {
            match self.write_outcome(Func::CancelDeliver, &json!({"tinfo": t, "mid": message_id}))? {
                Outcome::Ok(_) => return Ok(RecallResult { cancelled: true, states: BTreeMap::new() }),
                Outcome::Refused(code) if code == "FA_MAIL_NOT_FOUND" => {}
                Outcome::Refused(code) => return Err(recall_error(&code)),
            }
            if let Some(m) = params.as_object_mut() {
                m.insert("tid".into(), Value::from(t.rsplit(':').next().unwrap_or(t)));
            }
        }
        let response = match self.write_outcome(Func::RecallMessage, &params)? {
            Outcome::Ok(v) => v,
            Outcome::Refused(code) => return Err(recall_error(&code)),
        };
        // 只有服务器逐个收件人回答了才算撤回请求已受理。
        let states: BTreeMap<String, Value> = response
            .get("var")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter(|(k, _)| k.contains('@')).map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        if states.is_empty() {
            return Err(ErrorCode::RecallUnconfirmed.into());
        }
        Ok(RecallResult { cancelled: false, states })
    }

    /// 邀请邮件对应的服务器日程记录（`readMessage` 的 var.calendar，2026-10-18 只读实测）。
    pub fn invitation_meta(&self, message_id: &str) -> AppResult<Option<Map<String, Value>>> {
        let response = self.read_call(Func::ReadMessage, &json!({"id": message_id}))?;
        Ok(response.get("var").and_then(|v| v.get("calendar")).and_then(Value::as_object).cloned())
    }

    /// 答复会议邀请（服务器会给组织者发信），然后给邮件打上 partStat 标记（标记失败不影响答复）。
    pub fn respond_invitation(&self, message_id: &str, answer: InviteAnswer) -> AppResult<()> {
        let meta = self.invitation_meta(message_id)?.ok_or_else(|| AppError::new(ErrorCode::InviteUnavailable))?;
        let uid = meta.get("calUid").filter(|v| !v.is_null() && v.as_str() != Some(""));
        let uid = uid.cloned().ok_or_else(|| AppError::new(ErrorCode::InviteUnavailable))?;
        let mut params = json!({"eventId": uid, "type": answer.code(), "inform": true});
        let p = params.as_object_mut().ok_or_else(invalid)?;
        if let Some(fid) = meta.get("calFid").filter(|v| !v.is_null() && v.as_str() != Some("")) {
            p.insert("fid".into(), fid.clone());
        }
        if let Some(exception) = meta
            .get("meetingRequest")
            .and_then(|m| m.get("exceptionDate"))
            .filter(|v| !v.is_null() && v.as_str() != Some("") && v != &&Value::Bool(false))
        {
            p.insert("exceptionDate".into(), exception.clone());
        }
        self.session().call(Func::CalendarRespond, &params)?;
        let marker = json!({"ids": [message_id], "attrs": {"partStat": answer.code()}});
        let _ = self.session().call(Func::UpdateMessageInfos, &marker);
        Ok(())
    }

    /// 收件人证书（公司目录 `cert:listPublicKey`，2026-10-17 只读实测）：地址（小写）→ base64 DER。
    /// 证书是否真的属于该地址由 hy-crypto 核对（这一层不解析证书）。
    pub fn public_certificates(&self, emails: &[String]) -> AppResult<BTreeMap<String, String>> {
        let wanted = address::normalize_recipients(emails)?;
        if wanted.is_empty() {
            return Ok(BTreeMap::new());
        }
        let response = self.read_call(Func::CertListPublicKey, &json!({"userList": wanted}))?;
        let entries = response.get("var").and_then(Value::as_object).ok_or_else(invalid)?;
        Ok(entries
            .iter()
            .filter_map(|(k, e)| {
                let key = e.get("publicKey").and_then(Value::as_str).filter(|s| !s.is_empty())?;
                Some((k.to_lowercase(), key.to_owned()))
            })
            .collect())
    }

    /// 账号时区的当前时间（服务器写时间的方式）。
    pub fn account_now(&self) -> AppResult<String> {
        let zone = self.account_zone()?;
        Ok(chrono::Utc::now().with_timezone(&zone).format("%Y-%m-%d %H:%M:%S").to_string())
    }
}
