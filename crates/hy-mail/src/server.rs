//! 邮件用例需要的服务器操作。实际实现是 `hy_protocol::Coremail`；测试用内存假服务器。

use hy_core::error::AppResult;
use hy_core::model::{Folder, MessagePage};
use hy_protocol::client::{Coremail, Mailbox, SharedMailbox};
use serde_json::{Map, Value};

pub trait MailServer: Send + Sync {
    fn list_folders(&self, mailbox: &Mailbox) -> AppResult<Vec<Folder>>;
    fn list_messages(&self, folder_id: &str, offset: i64, limit: i64, mailbox: &Mailbox) -> AppResult<MessagePage>;
    /// 原始邮件（加密的仍是加密的）。超过传输上限时报 `RESPONSE_TOO_LARGE`。
    fn fetch_mime(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>>;
    /// 正文与附件的结构（按部分读取超大邮件用）。
    fn read_structure(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Map<String, Value>>;
    fn fetch_part(&self, message_id: &str, part: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>>;
    fn shared_mailboxes(&self) -> AppResult<Vec<SharedMailbox>>;
    /// 改标记；返回服务器确认的 id。
    fn set_flags(&self, ids: &[String], flags: &Map<String, Value>, mailbox: &Mailbox) -> AppResult<Vec<String>>;
}

impl MailServer for Coremail {
    fn list_folders(&self, mailbox: &Mailbox) -> AppResult<Vec<Folder>> {
        Coremail::list_folders(self, mailbox)
    }
    fn list_messages(&self, folder_id: &str, offset: i64, limit: i64, mailbox: &Mailbox) -> AppResult<MessagePage> {
        Coremail::list_messages(self, folder_id, offset, limit, mailbox)
    }
    fn fetch_mime(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>> {
        Coremail::fetch_mime(self, message_id, mailbox)
    }
    fn read_structure(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Map<String, Value>> {
        Coremail::read_structure(self, message_id, mailbox)
    }
    fn fetch_part(&self, message_id: &str, part: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>> {
        Coremail::fetch_part(self, message_id, part, mailbox)
    }
    fn shared_mailboxes(&self) -> AppResult<Vec<SharedMailbox>> {
        Coremail::shared_mailboxes(self)
    }
    fn set_flags(&self, ids: &[String], flags: &Map<String, Value>, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        Coremail::set_flags(self, ids, flags, mailbox)
    }
}
