#![allow(clippy::field_reassign_with_default)] // 假服务器按测试逐项填写，更好读。
//! 邮件操作、搜索与会话用例。

mod common;

use common::{Fake, Scratch, folder, mail, ok, summary};
use hy_core::error::ErrorCode;
use hy_core::model::FolderRole;
use hy_core::search::SearchFilters;
use hy_mail::manage::{Own, SenderList};
use hy_protocol::client::SharedMailbox;

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn standard() -> Fake {
    let mut fake = Fake::default();
    fake.folders.insert(
        String::new(),
        vec![
            folder("1", "收件箱", Some(FolderRole::Inbox), 2),
            folder("4", "已删除", Some(FolderRole::Trash), 0),
            folder("5", "垃圾邮件", Some(FolderRole::Spam), 0),
            folder("100", "项目", None, 0),
        ],
    );
    let mut a = summary("a", "1", Some(1));
    a.subject = "Re: Budget review Q4".into();
    a.flags.insert("read".into(), false.into());
    let mut b = summary("b", "1", Some(1));
    b.subject = "Budget review Q4".into();
    b.flags.insert("read".into(), true.into());
    fake.pages.insert("1".into(), vec![a, b]);
    fake
}

#[test]
fn flags_update_counts_and_cache() {
    let scratch = Scratch::new("flags");
    let (mail, _, _) = mail(&scratch, standard());
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    let outcome = ok(mail.set_flags(&ids(&["a", "b"]), Some(true), None));
    assert_eq!(outcome.done, ["a", "b"]);
    assert_eq!(outcome.folders.iter().find(|f| f.id == "1").map(|f| f.unread), Some(1), "only a was unread");
    assert!(mail.cache().summary("a").is_some_and(|r| r.flag("read")));
}

#[test]
fn unconfirmed_ids_are_retried_and_reported() {
    let scratch = Scratch::new("partial");
    let mut fake = standard();
    fake.refuse = ids(&["b"]);
    let (mail, fake, _) = mail(&scratch, fake);
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    let outcome = ok(mail.move_to(&ids(&["a", "b"]), "100"));
    assert_eq!((outcome.done, outcome.failed), (ids(&["a"]), ids(&["b"])));
    assert!(fake.calls().contains(&"move b 100".to_owned()), "b retried alone");
    assert_eq!(mail.cache().known_ids("100"), ["a"]);
    assert_eq!(mail.move_to(&ids(&["b"]), "100").err().map(|e| e.code), Some(ErrorCode::MailUpdateUnconfirmed));
}

#[test]
fn delete_moves_to_trash_and_purge_is_trash_only() {
    let scratch = Scratch::new("delete");
    let (mail, _, _) = mail(&scratch, standard());
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    assert_eq!(mail.purge(&ids(&["a"])).err().map(|e| e.code), Some(ErrorCode::PurgeNotAllowed), "not in trash yet");
    ok(mail.delete(&ids(&["a"])));
    assert_eq!(mail.cache().known_ids("4"), ["a"]);
    assert_eq!(
        mail.delete(&ids(&["a"])).err().map(|e| e.code),
        Some(ErrorCode::OperationNotAllowed),
        "already in trash"
    );
    let purged = ok(mail.purge(&ids(&["a"])));
    assert_eq!(purged.done, ["a"]);
    assert!(mail.cache().summary("a").is_none());
}

#[test]
fn shared_mail_needs_write_access_and_stays_in_its_mailbox() {
    let scratch = Scratch::new("sharedops");
    let mut fake = standard();
    fake.shared = std::sync::Mutex::new(vec![
        SharedMailbox {
            id: "ro".into(),
            email: "ro@example.invalid".into(),
            name: "RO".into(),
            send: false,
            rw: false,
            recallable: false,
        },
        SharedMailbox {
            id: "rw".into(),
            email: "rw@example.invalid".into(),
            name: "RW".into(),
            send: true,
            rw: true,
            recallable: false,
        },
    ]);
    let (mail, fake, _) = mail(&scratch, fake);
    ok(mail.shared_mailboxes(true));
    let code = |r: Result<hy_mail::manage::Outcome, hy_core::error::AppError>| r.err().map(|e| e.code);
    assert_eq!(code(mail.set_flags(&ids(&["9@ro"]), Some(true), None)), Some(ErrorCode::SharedReadOnly));
    assert_eq!(code(mail.set_flags(&ids(&["9@rw", "a"]), Some(true), None)), Some(ErrorCode::OperationNotAllowed));
    assert_eq!(code(mail.move_to(&ids(&["9@rw"]), "100")), Some(ErrorCode::SharedMoveOutside));
    ok(mail.set_flags(&ids(&["9@rw"]), Some(true), None));
    assert!(fake.calls().iter().any(|c| c.starts_with("flags 9 ") && c.ends_with("@rw")), "bare id plus mboxa");
    let own = Own::default();
    assert_eq!(
        mail.report_spam(&ids(&["9@rw"]), true, false, &own).err().map(|e| e.code),
        Some(ErrorCode::SpamNotAllowed)
    );
}

#[test]
fn spam_report_can_block_senders_but_never_self() {
    let scratch = Scratch::new("spam");
    let (mail, fake, _) = mail(&scratch, standard());
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    let me = ids(&["me@example.invalid"]);
    let domains = ids(&["example.com"]);
    let own = Own { addresses: &me, internal_domains: &domains };
    let result = ok(mail.report_spam(&ids(&["a"]), true, true, &own));
    assert_eq!(mail.cache().known_ids("5"), ["a"]);
    assert_eq!(result.lists.map(|l| l.refuselist), Some(ids(&["li@example.invalid"])));
    assert_eq!(mail.add_senders(SenderList::Refuse, &me, &own).err().map(|e| e.code), Some(ErrorCode::SenderIsSelf));
    assert_eq!(
        mail.add_senders(SenderList::Refuse, &ids(&["@example.com"]), &own).err().map(|e| e.code),
        Some(ErrorCode::SenderIsSelf)
    );
    // 加进白名单会从黑名单移过来。
    let lists = ok(mail.add_senders(SenderList::Safe, &ids(&["LI@example.invalid"]), &own));
    assert_eq!((lists.safelist, lists.refuselist), (ids(&["li@example.invalid"]), Vec::<String>::new()));
    assert_eq!(fake.lists.lock().unwrap_or_else(|e| e.into_inner()).refuselist, Vec::<String>::new());
    assert_eq!(
        mail.add_senders(SenderList::Safe, &ids(&["not an address"]), &own).err().map(|e| e.code),
        Some(ErrorCode::InvalidSender)
    );
}

#[test]
fn folder_rules() {
    let scratch = Scratch::new("folderops");
    let (mail, fake, _) = mail(&scratch, standard());
    assert_eq!(mail.rename_folder("1", "x").err().map(|e| e.code), Some(ErrorCode::SystemFolder));
    assert_eq!(mail.create_folder("项目", None).err().map(|e| e.code), Some(ErrorCode::FolderExists));
    assert_eq!(ok(mail.create_folder("新的", Some("100"))), "200");
    assert_eq!(
        mail.delete_folder("100", None).err().map(|e| e.code),
        Some(ErrorCode::FolderNotEmpty),
        "folder has 10 messages"
    );
    assert!(!fake.calls().iter().any(|c| c.starts_with("rmdir")));
}

#[test]
fn threads_and_search() {
    let scratch = Scratch::new("thread");
    let mut fake = standard();
    let mut sent = summary("s", "3", Some(1));
    sent.subject = "回复: Budget review Q4".into();
    fake.found = vec![sent];
    let (mail, fake, _) = mail(&scratch, fake);
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    assert_eq!(mail.thread_counts(&ids(&["a", "b"])).get("a"), Some(&2));
    let thread = ok(mail.thread("a"));
    assert_eq!(thread.rows.len(), 3, "sent reply found on the server and cached");
    assert!(fake.calls().iter().any(|c| c == "search Budget review Q4 subject=true"));
    assert_eq!(mail.search_local("budget", &SearchFilters::default()).len(), 3);
    assert_eq!(
        mail.search_server("", 0, &SearchFilters::default()).err().map(|e| e.code),
        Some(ErrorCode::InvalidSearch)
    );
}

#[test]
fn a_folder_with_unknown_count_is_never_deleted_with_its_mail() {
    let scratch = Scratch::new("unknowncount");
    let mut fake = standard();
    let mut project = folder("100", "项目", None, 0);
    project.counts.remove("messageCount");
    fake.folders.insert(String::new(), vec![folder("1", "收件箱", Some(FolderRole::Inbox), 0), project]);
    fake.pages.insert("100".into(), vec![summary("p", "100", Some(1))]);
    let (mail, fake, _) = mail(&scratch, fake);
    assert_eq!(mail.delete_folder("100", None).err().map(|e| e.code), Some(ErrorCode::FolderNotEmpty));
    assert!(!fake.calls().iter().any(|c| c.starts_with("rmdir")));
}

#[test]
fn own_domain_cannot_be_blocked_and_duplicates_count_once() {
    let scratch = Scratch::new("owndomain");
    let (mail, fake, _) = mail(&scratch, standard());
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    let me = ids(&["Me@Example.Invalid"]);
    let own = Own { addresses: &me, internal_domains: &[] };
    assert_eq!(
        mail.add_senders(SenderList::Refuse, &ids(&["@example.invalid"]), &own).err().map(|e| e.code),
        Some(ErrorCode::SenderIsSelf)
    );
    let outcome = ok(mail.set_flags(&ids(&["a", "a"]), Some(true), None));
    assert_eq!(outcome.done, ["a"]);
    assert_eq!(outcome.folders.iter().find(|f| f.id == "1").map(|f| f.unread), Some(1));
    // 服务器一封都没确认：报错，不当作成功。
    drop(fake);
}

#[test]
fn spam_report_retries_unconfirmed_and_reports_failure() {
    let scratch = Scratch::new("spamretry");
    let mut fake = standard();
    fake.refuse = ids(&["a"]);
    let (mail, _, _) = mail(&scratch, fake);
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    assert_eq!(
        mail.report_spam(&ids(&["a"]), true, false, &Own::default()).err().map(|e| e.code),
        Some(ErrorCode::MailUpdateUnconfirmed)
    );
    let both = ok(mail.report_spam(&ids(&["a", "b"]), true, false, &Own::default()));
    assert_eq!((both.outcome.done, both.outcome.failed), (ids(&["b"]), ids(&["a"])));
}

#[test]
fn tags_are_created_checked_and_applied() {
    let scratch = Scratch::new("tags");
    let (mail, fake, _) = mail(&scratch, standard());
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    let (tags, id) = ok(mail.save_tag("客户", "#e64545", None));
    assert_eq!(tags.tags.len(), 1);
    assert_eq!(mail.save_tag("客户", "#e64545", None).err().map(|e| e.code), Some(ErrorCode::TagExists));
    assert_eq!(
        mail.tag_messages(&ids(&["a"]), &ids(&["nope"]), &[]).err().map(|e| e.code),
        Some(ErrorCode::InvalidTag)
    );
    ok(mail.tag_messages(&ids(&["a"]), std::slice::from_ref(&id), &[]));
    assert_eq!(mail.cache().summary("a").map(|r| r.tags), Some(vec![id.clone()]));
    assert!(ok(mail.delete_tag(&id)).tags.is_empty());
    assert!(fake.calls().iter().any(|c| c.starts_with("tagmail a +")));
}

#[test]
fn only_real_invitations_can_be_answered() {
    let scratch = Scratch::new("invite");
    let mut fake = standard();
    fake.mime.insert("a".into(), b"Subject: plain\r\nContent-Type: text/plain\r\n\r\nno invite\r\n".to_vec());
    let (mail, fake, _) = mail(&scratch, fake);
    assert_eq!(mail.respond_invitation("a", "accept").err().map(|e| e.code), Some(ErrorCode::InviteUnavailable));
    assert_eq!(mail.respond_invitation("a", "maybe").err().map(|e| e.code), Some(ErrorCode::InvalidMailAction));
    assert!(!fake.calls().iter().any(|c| c.starts_with("respond")));
}

#[test]
fn a_later_batch_failing_keeps_the_earlier_batch() {
    let scratch = Scratch::new("laterbatch");
    let mut fake = standard();
    let many: Vec<_> = (0..150).map(|i| summary(&format!("m{i}"), "1", Some(1))).collect();
    fake.pages.insert("1".into(), many);
    fake.moves_before_offline = 1;
    let (mail, fake, _) = mail(&scratch, fake);
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 200, false));
    let all: Vec<String> = (0..150).map(|i| format!("m{i}")).collect();
    let outcome = ok(mail.move_to(&all, "100"));
    assert_eq!((outcome.done.len(), outcome.failed.len()), (100, 50));
    assert_eq!(mail.cache().known_ids("100").len(), 100, "the moved batch is booked locally");
    assert_eq!(fake.calls().iter().filter(|c| c.starts_with("move")).count(), 2, "no one-by-one retries while offline");
}
