//! 草稿：写信内容的唯一模型、本机草稿库、发送前的校验、回复/转发的收件人与主题。
//!
//! 本机草稿与发件记录的 JSON 字段名和原系统一致（`local_id`、`from_identity`、`attachments[].payload`
//! 为 base64 等），旧文件直接可读。

use crate::records::Records;
use chrono::{DateTime, Local};
use hy_core::address::normalize_recipients;
use hy_core::attachment::{DraftAttachment, validate};
use hy_core::i18n::pick;
use hy_core::{AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// 写信模式。
pub const REPLY_MODES: [&str; 2] = ["reply", "reply_all"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub local_id: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub revision: i64,
    /// new / reply / reply_all / forward
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub mode: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub from_identity: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub to: Vec<String>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub cc: Vec<String>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub bcc: Vec<String>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub subject: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub body: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub reference_headers: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub encryption_required: bool,
    #[serde(default)]
    pub reply_source_id: Option<String>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub attachments: Vec<DraftAttachment>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub is_html: bool,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub signature_required: bool,
    /// 定时发送的 UTC 时刻 `YYYY-MM-DDTHH:MM:SSZ`；`None` 立即发送。
    #[serde(default)]
    pub schedule_at: Option<String>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub request_receipt: bool,
    /// 回复来源所在共享邮箱的 `@id`；自己的邮箱为空。
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub reply_mailbox: String,
    /// 这份草稿编辑的服务器草稿（草稿箱邮件 id）；发送或保存会替换它。
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub server_draft_id: String,
    /// 回复或转发的那封邮件在界面上的 id（发后跟进用）。
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub source_mid: String,
    /// 写这封信的助手草稿计划。
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub assist_plan: String,
}

impl Draft {
    pub fn is_reply(&self) -> bool {
        REPLY_MODES.contains(&self.mode.as_str())
    }

    /// 要加密或签名：只能走本机构建的 S/MIME，绝不进明文写信会话。
    pub fn is_smime(&self) -> bool {
        self.encryption_required || self.signature_required
    }

    /// 主送、抄送、密送合在一起去重后的地址。
    pub fn envelope(&self) -> AppResult<Vec<String>> {
        normalize_recipients(&[self.to.as_slice(), self.cc.as_slice(), self.bcc.as_slice()].concat())
    }

    /// 发件地址（纯地址）。
    pub fn sender(&self) -> AppResult<String> {
        normalize_recipients(std::slice::from_ref(&self.from_identity))?
            .into_iter()
            .next()
            .ok_or_else(|| ErrorCode::InvalidRecipient.into())
    }

    /// 提交前的检查：附件（含正文里的图片）限制、回复来源、主题不含换行。
    pub fn check(&self) -> AppResult<()> {
        let mut all = self.attachments.clone();
        if self.is_html {
            all.extend(hy_mime::outgoing::extract_inline(&self.body)?.1);
        }
        validate(&all)?;
        if self.is_reply() {
            if self.reply_source_id.as_deref().is_none_or(str::is_empty) {
                return Err(ErrorCode::ReplySourceRequired.into());
            }
        } else if !self.reference_headers.is_empty() {
            return Err(ErrorCode::ReplySourceRequired.into());
        }
        if self.subject.contains(['\r', '\n']) {
            return Err(ErrorCode::InvalidSubject.into());
        }
        // 服务器的定时发送收不了本机加密的邮件；绝不退回明文。
        if self.schedule_at.is_some() && self.is_smime() {
            return Err(ErrorCode::ScheduleEncryptedUnsupported.into());
        }
        // 共享邮箱写作 `@id`；回复来源本身不能再带邮箱部分。
        let bad_box =
            !self.reply_mailbox.is_empty() && (self.reply_mailbox.len() < 2 || !self.reply_mailbox.starts_with('@'));
        if bad_box || self.reply_source_id.as_deref().is_some_and(|s| s.contains('@')) {
            return Err(ErrorCode::ReplySourceMismatch.into());
        }
        Ok(())
    }

    /// 定时时间：至少一分钟后、一年零一天内。
    pub fn check_schedule(&self, now: DateTime<chrono::Utc>) -> AppResult<()> {
        let Some(at) = &self.schedule_at else {
            return Ok(());
        };
        let at = chrono::NaiveDateTime::parse_from_str(at, "%Y-%m-%dT%H:%M:%SZ")
            .map_err(|_| ErrorCode::InvalidSchedule)?
            .and_utc();
        if at < now + chrono::Duration::minutes(1) || at > now + chrono::Duration::days(366) {
            return Err(ErrorCode::InvalidSchedule.into());
        }
        Ok(())
    }
}

/// 草稿选择列表的一行（只在内存里生成，不写明文主题索引）。
#[derive(Clone, Debug, Serialize)]
pub struct DraftSummary {
    pub local_id: String,
    pub subject: String,
    pub modified: String,
}

/// 本机草稿（`drafts/<local_id>.bin`）。
#[derive(Debug)]
pub struct DraftStore {
    records: Records,
}

impl DraftStore {
    pub fn new(dir: &Path, protector: Arc<dyn hy_vault::Protector>) -> Self {
        Self { records: Records::new(dir, protector) }
    }

    /// 保存。已有更新的版本，或同版本但内容不同（另一个窗口在改）时 `STALE_REVISION`。
    pub fn save(&self, draft: &Draft) -> AppResult<i64> {
        let _g = self.records.guard();
        if let Some(current) = self.records.read::<Draft>(&draft.local_id)?
            && (current.revision > draft.revision || (current.revision == draft.revision && current != *draft))
        {
            return Err(ErrorCode::StaleRevision.into());
        }
        self.records.write(&draft.local_id, draft)?;
        Ok(draft.revision)
    }

    pub fn load(&self, local_id: &str) -> AppResult<Draft> {
        let _g = self.records.guard();
        self.records.read(local_id)?.ok_or_else(|| ErrorCode::DraftUnavailable.into())
    }

    pub fn delete(&self, local_id: &str) -> AppResult<()> {
        let _g = self.records.guard();
        self.records.remove(local_id)
    }

    /// 最近修改的在前；读不出的那份照样列出（原文件保留）。
    pub fn summaries(&self) -> Vec<DraftSummary> {
        let _g = self.records.guard();
        let mut rows = self.records.list();
        rows.sort_by_key(|r| std::cmp::Reverse(r.1));
        rows.into_iter()
            .map(|(id, modified)| {
                let subject = match self.records.read::<Draft>(&id) {
                    Ok(Some(d)) => d.subject,
                    _ => pick("（无法读取，原草稿已保留）", "(Can't be read; the original draft was kept)").to_owned(),
                };
                let modified = DateTime::<Local>::from(modified).format("%Y-%m-%d %H:%M").to_string();
                DraftSummary { local_id: id, subject, modified }
            })
            .collect()
    }
}

// ---------------------------------------------------------------- 回复与转发

/// 原邮件头（小写名 → 已解码的值）。
pub type Headers = BTreeMap<String, Vec<String>>;

fn header<'a>(h: &'a Headers, name: &str) -> &'a [String] {
    h.get(name).map(Vec::as_slice).unwrap_or_default()
}

/// 回复的收件人、主题和引用头。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyPlan {
    pub identity: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub reference_headers: BTreeMap<String, String>,
}

/// 回复给谁：Reply-To，否则发件人；自己发出的邮件回复给原收件人。全部回复再加原主送、抄送。
/// 自己的地址和重复地址去掉；去完一个都不剩时仍回复给原目标。
pub fn reply_plan(
    original: &Headers,
    identities: &[String],
    reply_all: bool,
    from: Option<&str>,
) -> AppResult<ReplyPlan> {
    let own: HashSet<String> = identities.iter().map(|i| i.to_lowercase()).collect();
    let identity = match from {
        Some(f) if own.contains(&f.to_lowercase()) => f.to_owned(),
        // 没指定或不是自己的：用第一个身份（账号本身），不按字母挑（可能挑到共享邮箱）。
        _ => identities.first().cloned().unwrap_or_default(),
    };
    let reply_to = normalize_recipients(header(original, "reply-to"))?;
    let mut target =
        if reply_to.is_empty() { normalize_recipients(header(original, "from"))? } else { reply_to.clone() };
    if reply_to.is_empty() && !target.is_empty() && target.iter().all(|a| own.contains(&a.to_lowercase())) {
        let to = normalize_recipients(header(original, "to"))?;
        if !to.is_empty() {
            target = to;
        }
    }
    let mut to = target.clone();
    let mut cc = Vec::new();
    if reply_all {
        to.extend(normalize_recipients(header(original, "to"))?);
        cc.extend(normalize_recipients(header(original, "cc"))?);
    }
    let mut seen = own;
    let mut unique =
        |list: Vec<String>| -> Vec<String> { list.into_iter().filter(|a| seen.insert(a.to_lowercase())).collect() };
    let (mut to, cc) = (unique(to), unique(cc));
    if to.is_empty() && cc.is_empty() {
        to = target;
    }
    let message_id = header(original, "message-id").join(" ");
    let mut reference_headers = BTreeMap::new();
    if !message_id.is_empty() {
        let refs = header(original, "references").join(" ");
        reference_headers.insert("In-Reply-To".to_owned(), message_id.clone());
        reference_headers.insert("References".to_owned(), format!("{refs} {message_id}").trim().to_owned());
    }
    Ok(ReplyPlan { identity, to, cc, subject: prefixed("Re: ", original), reference_headers })
}

/// 主题加前缀（已有同样前缀时不重复加，不区分大小写）。
pub fn prefixed(prefix: &str, original: &Headers) -> String {
    let subject = header(original, "subject").first().cloned().unwrap_or_default();
    if subject.to_lowercase().starts_with(&prefix.trim_end().to_lowercase()) {
        subject
    } else {
        format!("{prefix}{subject}")
    }
}
