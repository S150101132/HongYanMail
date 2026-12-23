//! 阅读窗格看到的一封邮件（不含 AI、归档、自动保存等应用层附加项，那些由 hy-app 补上）。

use crate::folders::SharedView;
use crate::read::{Mail, lock, stored};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hy_core::consent::EncryptionState;
use hy_core::error::AppResult;
use hy_core::i18n::pick;
use hy_core::mail_time;
use hy_core::model::FolderRole;
use hy_mime::icalendar::Invitation;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// 发件人 Date 与服务器收到时间相差这么多才显示“发送时间”（邮件在路上被扣过）。
pub const SENT_GAP_SECONDS: i64 = 30 * 60;
/// 签名者与公司目录证书的比对结果复用这么久。
pub const SIGNER_DAYS: i64 = 7;
const SIGNER_KEEP: usize = 500;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Person {
    pub name: String,
    pub email: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AttachmentView {
    pub part: String,
    pub name: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub size: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BoxView {
    pub id: String,
    pub email: String,
    pub name: String,
    pub send: bool,
    pub rw: bool,
}

impl From<&SharedView> for BoxView {
    fn from(s: &SharedView) -> Self {
        Self { id: s.id.clone(), email: s.email.clone(), name: s.name.clone(), send: s.send, rw: s.rw }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub id: String,
    pub fid: Option<String>,
    pub subject: String,
    pub from: Vec<Person>,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    pub reply_to: Vec<Person>,
    pub date: String,
    pub sent_date: String,
    pub html: Option<String>,
    pub text: String,
    pub has_remote_images: bool,
    pub encryption: EncryptionState,
    pub signature: Option<Value>,
    pub flags: BTreeMap<String, bool>,
    pub scheduled: bool,
    pub schedule_at: Option<i64>,
    pub attachments: Vec<AttachmentView>,
    pub mailbox: Option<BoxView>,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub server_draft: bool,
    /// 只在这台电脑上的邮件（本地存档）：只读，不在服务器上。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invitation: Option<InvitationView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationView {
    #[serde(flatten)]
    pub card: Invitation,
    pub answer: Option<String>,
    pub can_answer: bool,
}

/// 地址头 → 人（名字去掉引号；只有名字或只有地址的也保留）。
pub fn people(header: &str) -> Vec<Person> {
    hy_core::address::parse_list(header)
        .into_iter()
        .filter(|m| !m.name.is_empty() || !m.address.is_empty())
        .map(|m| Person { name: m.name.trim_matches(['"', '\'', ' ']).to_owned(), email: m.address })
        .collect()
}

/// 发件人 Date 头（按存储时区的文本），与服务器收到时间相差 `SENT_GAP_SECONDS` 以上时才有值。
pub fn sent_date(header_date: &str, received: &str) -> String {
    // mailparse 把看不懂的日期当作 0（1970 年），不能当真。
    let Some(sent) = mailparse::dateparse(header_date).ok().filter(|t| *t > 0) else { return String::new() };
    let Some(sent) = chrono::DateTime::from_timestamp(sent, 0) else { return String::new() };
    let sent = sent.with_timezone(&mail_time::store_zone());
    match mail_time::moment(received) {
        Some(got) if (got.timestamp() - sent.timestamp()).abs() >= SENT_GAP_SECONDS => {
            sent.format("%Y-%m-%d %H:%M:%S").to_string()
        }
        _ => String::new(),
    }
}

/// 正文里的 `src="cid:..."` 换成邮件自带图片的 data: URI；找不到的保持原样。
pub fn cid_to_data(html: &str, resources: &HashMap<String, (String, Vec<u8>)>) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find("src=") {
        out.push_str(&rest[..i + 4]);
        let after = &rest[i + 4..];
        let quote = after.chars().next().filter(|q| *q == '"' || *q == '\'');
        let found = quote.and_then(|q| {
            let inner = after.get(1..5).filter(|p| p.eq_ignore_ascii_case("cid:")).map(|_| &after[5..])?;
            let end = inner.find(q)?;
            let (kind, bytes) = resources.get(&hy_mime::normalize_cid(&inner[..end]))?;
            Some((format!("{q}data:{kind};base64,{}{q}", STANDARD.encode(bytes)), 1 + 4 + end + 1))
        });
        match found {
            Some((value, used)) => {
                out.push_str(&value);
                rest = &after[used..];
            }
            None => rest = after,
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn has_remote_images(html: &str) -> bool {
    let lower = html.to_lowercase();
    lower.match_indices("<img").any(|(i, _)| {
        let tag = &lower[i..lower[i..].find('>').map_or(lower.len(), |e| i + e)];
        ["src=\"http://", "src=\"https://", "src='http://", "src='https://"].iter().any(|p| tag.contains(p))
    })
}

fn now_seconds() -> i64 {
    chrono::Utc::now().timestamp()
}

impl Mail {
    fn folder_role(&self, fid: &str) -> Option<FolderRole> {
        lock(&self.folders).iter().find(|f| f.id == fid).and_then(|f| f.role).or_else(|| FolderRole::system(fid))
    }

    /// 草稿箱里的邮件（定时发送的除外）是服务器草稿。
    pub fn is_server_draft(&self, row: &crate::Row) -> bool {
        self.folder_role(&row.fid) == Some(FolderRole::Drafts) && !row.flag("scheduleDelivery")
    }

    /// 定时发送还没发出：服务器只对已发出的保留 scheduleDelivery，所以以所在文件夹为准。
    pub fn schedule_pending(&self, row: &crate::Row) -> bool {
        row.flag("scheduleDelivery") && self.folder_role(&row.fid) == Some(FolderRole::Drafts)
    }

    fn box_view(&self, mailbox: Option<&str>) -> Option<BoxView> {
        let b = mailbox?;
        lock(&self.shared).iter().find(|s| s.id == b).map(BoxView::from)
    }

    /// 签名徽标。签名有效且地址相符时，再与发件人的公司目录证书比对（结果缓存 7 天，离线用上次的）。
    pub(crate) fn signature_view(&self, document: &crate::Document) -> AppResult<Option<Value>> {
        let Some(report) = &document.signature else { return Ok(None) };
        let mut view = serde_json::to_value(report).unwrap_or(Value::Null);
        let from = document.doc.headers.get("from").map(|v| v.join(", ")).unwrap_or_default();
        let sender = people(&from).into_iter().next().map(|p| p.email.to_lowercase()).unwrap_or_default();
        if report.status == hy_crypto::SignatureStatus::Valid && report.email_match == Some(true) && !sender.is_empty()
        {
            let key = format!("{sender}|{}", report.fingerprint);
            let mut directory: BTreeMap<String, (bool, i64)> = self.cache.get("signerDirectory").unwrap_or_default();
            let mut known = directory.get(&key).copied();
            if known.is_none_or(|(_, at)| now_seconds() - at > SIGNER_DAYS * 86400)
                && let Ok(found) = self.server.public_certificates(std::slice::from_ref(&sender))
            {
                let same = found
                    .get(&sender)
                    .and_then(|b| STANDARD.decode(b).ok())
                    .is_some_and(|der| der == report.certificate_der);
                known = Some((same, now_seconds()));
                if directory.len() >= SIGNER_KEEP
                    && let Some(oldest) = directory.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone())
                {
                    directory.remove(&oldest);
                }
                directory.insert(key, (same, now_seconds()));
                self.cache.set("signerDirectory", &directory).map_err(stored)?;
            }
            if let Value::Object(map) = &mut view {
                map.insert("directory".into(), known.map_or(Value::Null, |(same, _)| Value::Bool(same)));
            }
        }
        Ok(Some(view))
    }

    /// 阅读窗格的视图。不改变已读状态（由调用方按偏好决定是否 `set_flags`）。
    pub fn message_view(&self, mid: &str) -> AppResult<MessageView> {
        let document = self.document(mid)?;
        let doc = &document.doc;
        let header = |key: &str| doc.headers.get(key).map(|v| v.join(", ")).unwrap_or_default();
        let html = doc.html.as_ref().map(|h| cid_to_data(h, &doc.cid_resources));
        let row = self.summary(mid);
        let mailbox = self.box_view(self.locate(mid).1.as_deref());
        let date = row.as_ref().map(|r| r.date.clone()).filter(|d| !d.is_empty()).unwrap_or_else(|| header("date"));
        let invitation = if doc.encryption_state == EncryptionState::None {
            self.cache.get_body(mid).ok().flatten().and_then(|raw| hy_mime::icalendar::find_invitation(&raw))
        } else {
            None
        };
        let answers: serde_json::Map<String, Value> = self.cache.get("inviteAnswers").unwrap_or_default();
        Ok(MessageView {
            id: mid.to_owned(),
            fid: row.as_ref().map(|r| r.fid.clone()),
            subject: Some(header("subject"))
                .filter(|s| !s.is_empty())
                .or_else(|| row.as_ref().map(|r| r.subject.clone()))
                .unwrap_or_default(),
            from: people(&header("from")),
            to: people(&header("to")),
            cc: people(&header("cc")),
            reply_to: people(&header("reply-to")),
            sent_date: row
                .as_ref()
                .filter(|r| !r.date.is_empty())
                .map(|r| sent_date(&header("date"), &r.date))
                .unwrap_or_default(),
            date,
            has_remote_images: html.as_deref().is_some_and(has_remote_images),
            html,
            text: doc.text.clone(),
            encryption: doc.encryption_state,
            signature: self.signature_view(&document)?,
            flags: row.as_ref().map(|r| r.flags.clone()).unwrap_or_default(),
            scheduled: row.as_ref().is_some_and(|r| self.schedule_pending(r)),
            schedule_at: row.as_ref().and_then(|r| r.schedule_at),
            attachments: doc
                .attachments
                .iter()
                .map(|a| AttachmentView {
                    part: a.part_id.clone(),
                    name: a.name.clone(),
                    media_type: a.media_type.clone(),
                    size: a.size,
                })
                .collect(),
            server_draft: !Self::local_only(mid) && row.as_ref().is_some_and(|r| self.is_server_draft(r)),
            imported: Self::local_only(mid),
            archived: mid.starts_with("arc:"),
            tags: row.as_ref().map(|r| r.tags.clone()).unwrap_or_default(),
            invitation: invitation.map(|card| InvitationView {
                card,
                answer: answers.get(mid).and_then(Value::as_str).map(str::to_owned),
                can_answer: mailbox.is_none(),
            }),
            mailbox,
        })
    }

    /// 打开这封要不要标已读：未读的才要；共享邮箱只读时不改。
    pub fn marks_read_on_open(&self, mid: &str) -> bool {
        let (_, mailbox) = self.locate(mid);
        (mailbox.is_none() || self.box_view(mailbox.as_deref()).is_some_and(|b| b.rw))
            && self.cache.summary(mid).is_some_and(|row| !row.flag("read"))
    }

    /// 打开之后标已读；这封现在是不是已读（很快地又打开一次时，前一次可能已经标好）。
    pub fn settle_read(&self, mid: &str) -> bool {
        self.mark_read_on_open(mid) || self.cache.summary(mid).is_some_and(|row| row.flag("read"))
    }

    /// 打开时标已读；已读的不再发。成功返回 true。
    pub fn mark_read_on_open(&self, mid: &str) -> bool {
        self.marks_read_on_open(mid)
            && self.set_flags(&[mid.to_owned()], Some(true), None).is_ok_and(|o| !o.done.is_empty())
    }
}

impl Mail {
    /// 打印或导出 PDF 用的独立文档：信头、附件名和清理过的正文。策略不允许脚本；远程图片只在用户为这封允许时加载。
    pub fn print_html(&self, mid: &str, remote_images: bool) -> AppResult<String> {
        use crate::compose::escape;
        let view = self.message_view(mid)?;
        let names = |people: &[Person]| {
            people
                .iter()
                .map(|p| if p.name.is_empty() { p.email.clone() } else { format!("{} <{}>", p.name, p.email) })
                .collect::<Vec<_>>()
                .join(pick("、", ", "))
        };
        let mut rows: Vec<(&str, String)> = [
            (pick("发件人", "From"), names(&view.from)),
            (pick("收件人", "To"), names(&view.to)),
            (pick("抄送", "Cc"), names(&view.cc)),
            (pick("时间", "Date"), view.date.clone()),
        ]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .collect();
        if !view.attachments.is_empty() {
            rows.push((
                pick("附件", "Attachments"),
                view.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(pick("、", ", ")),
            ));
        }
        let body = if view.encryption == EncryptionState::Locked {
            pick(
                "<p>（加密邮件：解锁个人证书后才能打印正文）</p>",
                "<p>(Encrypted message: unlock your certificate to print its text)</p>",
            )
            .to_owned()
        } else {
            view.html
                .clone()
                .unwrap_or_else(|| format!("<div style=\"white-space:pre-wrap\">{}</div>", escape(&view.text)))
        };
        let csp = format!(
            "default-src 'none'; style-src 'unsafe-inline'; img-src data:{}; font-src data:",
            if remote_images { " https: http:" } else { "" }
        );
        let head: String = rows.iter().map(|(l, v)| format!("<tr><td>{l}</td><td>{}</td></tr>", escape(v))).collect();
        let title =
            if view.subject.is_empty() { pick("（无主题）", "(No subject)") } else { view.subject.as_str() };
        Ok(format!(
            "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\"><title>{}</title>\
<style>body{{margin:0;color:#101828;font:13.5px/1.6 \"Segoe UI\",\"Microsoft YaHei UI\",\"Microsoft YaHei\",sans-serif}}\
h1{{font-size:19px;margin:0 0 10px}}table.hy-head{{border-collapse:collapse;margin-bottom:14px;width:100%}}\
table.hy-head td{{padding:2px 0;vertical-align:top;font-size:12.5px}}\
table.hy-head td:first-child{{color:#667085;width:4.5em;white-space:nowrap}}\
hr{{border:0;border-top:1px solid #d0d5dd;margin:0 0 14px}}img{{max-width:100%;height:auto}}\
.hy-body{{overflow-wrap:anywhere}}blockquote{{margin:0 0 0 4px;padding-left:12px;border-left:3px solid #d0d5dd;color:#475467}}\
</style></head><body><h1>{}</h1><table class=\"hy-head\">{head}</table><hr><div class=\"hy-body\">{body}</div></body></html>",
            escape(&view.subject),
            escape(title),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_and_dates() {
        let list = people("\"Wang, Biao\" <a@example.invalid>; b@example.invalid, 'Li'");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], Person { name: "Wang, Biao".into(), email: "a@example.invalid".into() });
        // 存储时区 UTC+3：12:00 UTC 发、13:00 当地（10:00 UTC）收 → 相差 2 小时，显示发送时间。
        assert_eq!(sent_date("Mon, 14 Dec 2026 12:00:00 +0000", "2026-12-14 13:00:00"), "2026-12-14 15:00:00");
        assert_eq!(sent_date("Mon, 14 Dec 2026 12:00:00 +0000", "2026-12-14 15:10:00"), "");
        assert_eq!(sent_date("garbage", "2026-12-14 15:10:00"), "");
    }

    #[test]
    fn cid_images_become_data_uris() {
        let res = HashMap::from([("logo".to_owned(), ("image/png".to_owned(), vec![1, 2]))]);
        assert_eq!(
            cid_to_data("<img src=\"cid:logo\"><img src='cid:x'>", &res),
            "<img src=\"data:image/png;base64,AQI=\"><img src='cid:x'>"
        );
        assert!(has_remote_images("<IMG alt=x SRC=\"https://t.example/p.gif\">"));
        assert!(!has_remote_images("<img src=\"data:image/png;base64,AA\">"));
    }
}
