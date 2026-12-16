//! 跨层共享的领域值：服务器、缓存、存档和界面之间传递的邮件摘要与文件夹。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 文件夹角色。服务器不返回角色，只有经过验证的固定 id 才被归类（不按名称猜测）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderRole {
    Inbox,
    Drafts,
    Sent,
    Trash,
    Spam,
    Virus,
}

impl FolderRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Drafts => "drafts",
            Self::Sent => "sent",
            Self::Trash => "trash",
            Self::Spam => "spam",
            Self::Virus => "virus",
        }
    }

    /// Coremail 系统文件夹的固定 id（1 收件箱 … 6 病毒）。
    pub fn system(id: &str) -> Option<Self> {
        Some(match id {
            "1" => Self::Inbox,
            "2" => Self::Drafts,
            "3" => Self::Sent,
            "4" => Self::Trash,
            "5" => Self::Spam,
            "6" => Self::Virus,
            _ => return None,
        })
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "inbox" => Self::Inbox,
            "drafts" => Self::Drafts,
            "sent" => Self::Sent,
            "trash" => Self::Trash,
            "spam" => Self::Spam,
            "virus" => Self::Virus,
            _ => return None,
        })
    }

    /// 会话不跨入的文件夹（`conversation::THREAD_SKIP`）。
    pub fn outside_conversations(self) -> bool {
        crate::conversation::is_skipped_role(Some(self.as_str()))
    }
}

/// Coremail 的系统文件夹 id（部署实测）。名称总是用服务器给的；这里只决定图标与排序。
pub const SYSTEM_FOLDERS: &[(&str, FolderRole)] = &[
    ("1", FolderRole::Inbox),
    ("2", FolderRole::Drafts),
    ("3", FolderRole::Sent),
    ("4", FolderRole::Trash),
    ("5", FolderRole::Spam),
    ("6", FolderRole::Virus),
];

/// 一个文件夹。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub remote_id: String,
    pub name: String,
    pub role: Option<FolderRole>,
    /// 服务器统计，例如 `messageCount`、`unreadMessageCount`。
    pub counts: Map<String, Value>,
    /// 子文件夹的上级 id；顶层为 `None`。
    pub parent: Option<String>,
    /// 服务器系统文件夹：不能改名或删除。
    pub system: bool,
}

impl Folder {
    pub fn message_count(&self) -> i64 {
        self.counts.get("messageCount").and_then(Value::as_i64).unwrap_or(0)
    }
}

/// 列表中的一封邮件。时间是存储时区文本（见 `mail_time`）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageSummary {
    pub remote_id: String,
    pub folder_id: String,
    pub subject: String,
    pub sender: String,
    pub date_text: String,
    /// 服务器标记原样保留（`read`、`flagged`、`attached`、`scheduleDelivery` …）。
    pub flags: Map<String, Value>,
    pub preview: String,
    pub recipients: String,
    pub size: Option<i64>,
    /// 定时邮件的 UTC 时刻 `YYYY-MM-DDTHH:MM:SSZ`。
    pub schedule_at: Option<String>,
    /// 标签 id。
    pub tags: Vec<String>,
}

impl MessageSummary {
    /// 服务器标记是否为真：`true`、`1`、`"1"`、`"true"`。
    pub fn flag(&self, name: &str) -> bool {
        is_true_flag(self.flags.get(name))
    }
}

/// 服务器的布尔标记写法不统一，这里是唯一的解释。
pub fn is_true_flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => s == "1" || s == "true",
        _ => false,
    }
}

/// 一页列表；`total` 是同一响应中的文件夹邮件总数（服务器没说时为 `None`）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MessagePage {
    pub items: Vec<MessageSummary>,
    pub total: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flags_and_roles() {
        assert!(is_true_flag(Some(&json!(1))));
        assert!(is_true_flag(Some(&json!("true"))));
        assert!(!is_true_flag(Some(&json!(0))));
        assert!(!is_true_flag(None));
        assert!(FolderRole::Trash.outside_conversations());
        assert!(!FolderRole::Sent.outside_conversations());
        assert_eq!(FolderRole::parse("spam"), Some(FolderRole::Spam));
    }
}
