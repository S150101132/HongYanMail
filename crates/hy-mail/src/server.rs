//! 邮件用例需要的服务器操作。实际实现是 `hy_protocol::Coremail`；测试用内存假服务器。

use hy_core::error::AppResult;
use hy_core::model::{Folder, MessagePage};
use hy_core::search::SearchFilters;
use hy_protocol::client::{Coremail, Mailbox, SearchResult, SenderLists, SharedMailbox};
use hy_protocol::delivery::InviteAnswer;
use hy_protocol::settings::{Tag, TagOp};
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
    fn list_tags(&self) -> AppResult<Vec<Tag>>;
    fn manage_tags(&self, op: TagOp, payload: &[Value]) -> AppResult<()>;
    fn update_message_tags(&self, ids: &[String], add: &[String], remove: &[String]) -> AppResult<Vec<String>>;
    fn tagged_messages(&self, tag_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage>;
    fn respond_invitation(&self, message_id: &str, answer: InviteAnswer) -> AppResult<()>;
    /// 公司目录里的证书：地址（小写）→ base64 DER。
    fn public_certificates(&self, emails: &[String]) -> AppResult<std::collections::BTreeMap<String, String>>;
    /// 移动；返回服务器确认的 id。
    fn move_messages(&self, ids: &[String], folder_id: &str, mailbox: &Mailbox) -> AppResult<Vec<String>>;
    /// 举报垃圾邮件 / 这不是垃圾邮件；返回确认的 id。只用于本人邮箱。
    fn report_spam(&self, ids: &[String], spam: bool) -> AppResult<Vec<String>>;
    /// 彻底删除；返回确认的 id。
    fn delete_messages(&self, ids: &[String], mailbox: &Mailbox) -> AppResult<Vec<String>>;
    fn empty_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()>;
    fn unread_ids(&self, folder_id: &str, mailbox: &Mailbox, limit: usize) -> AppResult<Vec<String>>;
    fn create_folder(&self, name: &str, parent: Option<&str>, mailbox: &Mailbox) -> AppResult<String>;
    fn rename_folder(&self, folder_id: &str, name: &str, mailbox: &Mailbox) -> AppResult<()>;
    fn delete_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()>;
    fn sender_lists(&self) -> AppResult<SenderLists>;
    fn set_sender_lists(&self, safelist: Option<&[String]>, refuselist: Option<&[String]>) -> AppResult<()>;
    fn search(&self, pattern: &str, offset: i64, limit: i64, filters: &SearchFilters) -> AppResult<SearchResult>;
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
    fn public_certificates(&self, emails: &[String]) -> AppResult<std::collections::BTreeMap<String, String>> {
        Coremail::public_certificates(self, emails)
    }
    fn list_tags(&self) -> AppResult<Vec<Tag>> {
        Coremail::list_tags(self, &Mailbox::own())
    }
    fn manage_tags(&self, op: TagOp, payload: &[Value]) -> AppResult<()> {
        Coremail::manage_tags(self, op, payload)
    }
    fn update_message_tags(&self, ids: &[String], add: &[String], remove: &[String]) -> AppResult<Vec<String>> {
        Coremail::update_message_tags(self, ids, add, remove, &Mailbox::own())
    }
    fn tagged_messages(&self, tag_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage> {
        Coremail::tagged_messages(self, tag_id, offset, limit)
    }
    fn respond_invitation(&self, message_id: &str, answer: InviteAnswer) -> AppResult<()> {
        Coremail::respond_invitation(self, message_id, answer)
    }
    fn set_flags(&self, ids: &[String], flags: &Map<String, Value>, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        Coremail::set_flags(self, ids, flags, mailbox)
    }
    fn move_messages(&self, ids: &[String], folder_id: &str, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        Coremail::move_messages(self, ids, folder_id, mailbox)
    }
    fn report_spam(&self, ids: &[String], spam: bool) -> AppResult<Vec<String>> {
        Coremail::report_spam(self, ids, spam)
    }
    fn delete_messages(&self, ids: &[String], mailbox: &Mailbox) -> AppResult<Vec<String>> {
        Coremail::delete_messages(self, ids, mailbox)
    }
    fn empty_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()> {
        Coremail::empty_folder(self, folder_id, mailbox)
    }
    fn unread_ids(&self, folder_id: &str, mailbox: &Mailbox, limit: usize) -> AppResult<Vec<String>> {
        Coremail::unread_ids(self, folder_id, mailbox, limit)
    }
    fn create_folder(&self, name: &str, parent: Option<&str>, mailbox: &Mailbox) -> AppResult<String> {
        Coremail::create_folder(self, name, parent, mailbox)
    }
    fn rename_folder(&self, folder_id: &str, name: &str, mailbox: &Mailbox) -> AppResult<()> {
        Coremail::rename_folder(self, folder_id, name, mailbox)
    }
    fn delete_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()> {
        Coremail::delete_folder(self, folder_id, mailbox)
    }
    fn sender_lists(&self) -> AppResult<SenderLists> {
        Coremail::sender_lists(self)
    }
    fn set_sender_lists(&self, safelist: Option<&[String]>, refuselist: Option<&[String]>) -> AppResult<()> {
        Coremail::set_sender_lists(self, safelist, refuselist)
    }
    fn search(&self, pattern: &str, offset: i64, limit: i64, filters: &SearchFilters) -> AppResult<SearchResult> {
        Coremail::search(self, pattern, offset, limit, filters, false)
    }
}
