//! 通讯录：部门汇总、员工卡片缓存、补全与个人通讯录。

mod common;

use common::{Fake, Scratch, folder, mail, ok, summary};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::FolderRole;
use hy_mail::contacts::{Contacts, DirectoryServer};
use hy_mail::manage::Own;
use hy_protocol::directory::{Candidate, Department, Person, PersonDetails};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct FakeDirectory {
    details: AtomicUsize,
    member_calls: AtomicUsize,
}

fn dept(id: &str, name: &str, children: Vec<Department>) -> Department {
    Department { id: id.into(), name: name.into(), children }
}

fn person(name: &str, email: &str) -> Person {
    Person { name: name.into(), email: email.into(), ..Person::default() }
}

impl DirectoryServer for FakeDirectory {
    fn match_contacts(&self, keyword: &str, _limit: usize) -> AppResult<Vec<Candidate>> {
        Ok(vec![Candidate { name: format!("{keyword} 目录"), email: "dir@example.com".into() }])
    }
    fn directory_tree(&self) -> AppResult<Vec<Department>> {
        Ok(vec![dept(
            "root",
            "集团",
            vec![dept("root/a", "研发", vec![dept("root/a/1", "一组", vec![]), dept("root/a/2", "二组", vec![])])],
        )])
    }
    fn directory_members(&self, dn: &str) -> AppResult<(Vec<Person>, usize)> {
        self.member_calls.fetch_add(1, Ordering::SeqCst);
        match dn {
            "root/a" => Ok((vec![person("头", "head@example.com")], 1)),
            "root/a/1" => Ok((vec![person("甲", "a1@example.com"), person("头", "HEAD@example.com")], 2)),
            "root/a/2" => Err(AppError::new(ErrorCode::InvalidResponse)),
            _ => Ok((Vec::new(), 0)),
        }
    }
    fn person_details(&self, email: &str) -> AppResult<Option<PersonDetails>> {
        self.details.fetch_add(1, Ordering::SeqCst);
        Ok((email == "li@example.com").then(|| PersonDetails {
            name: "李".into(),
            email: email.into(),
            ..PersonDetails::default()
        }))
    }
    fn head_image(&self, _uid: &str) -> AppResult<Option<Vec<u8>>> {
        Ok(None)
    }
    fn personal_contacts(&self) -> AppResult<Vec<Candidate>> {
        Ok(vec![Candidate { name: "客户".into(), email: "buyer@client.example".into() }])
    }
}

fn setup(scratch: &Scratch) -> (Contacts, Arc<FakeDirectory>) {
    let mut fake = Fake::default();
    fake.folders.insert(
        String::new(),
        vec![folder("1", "收件箱", Some(FolderRole::Inbox), 0), folder("3", "已发送", Some(FolderRole::Sent), 0)],
    );
    let mut got = summary("r1", "1", Some(1));
    got.sender = "\"王五\" <wang@partner.example>".into();
    let mut sent = summary("s1", "3", Some(1));
    sent.recipients = "Zhao <zhao@gmail.com>, me@example.com".into();
    let mut bot = summary("r2", "1", Some(1));
    bot.sender = "noreply@partner.example".into();
    let mut colleague = summary("r3", "1", Some(1));
    colleague.sender = "同事 <tong@example.com>".into();
    fake.pages.insert("1".into(), vec![got, bot, colleague]);
    fake.pages.insert("3".into(), vec![sent]);
    let (mail, _, _) = mail(scratch, fake);
    let mail = Arc::new(mail);
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    ok(mail.messages("3", 0, 50, false));
    let dir = Arc::new(FakeDirectory::default());
    (Contacts::new(dir.clone(), mail), dir)
}

#[test]
fn a_department_shows_everyone_beneath_it() {
    let scratch = Scratch::new("members");
    let (contacts, dir) = setup(&scratch);
    ok(contacts.directory(true));
    let members = ok(contacts.members("root/a", false));
    assert_eq!(members.rows.len(), 2, "head once, a1 from the sub-department");
    assert_eq!(members.rows[1].unit.as_deref(), Some("一组"));
    assert!(members.partial, "二组 failed, the page says some are missing");
    let calls = dir.member_calls.load(Ordering::SeqCst);
    ok(contacts.members("root/a", false));
    assert_eq!(
        dir.member_calls.load(Ordering::SeqCst),
        calls + 1,
        "cached departments are not fetched again; the failed one is"
    );
}

#[test]
fn person_cards_are_cached_for_a_day() {
    let scratch = Scratch::new("person");
    let (contacts, dir) = setup(&scratch);
    let card = ok(contacts.person("li@example.com", false));
    assert_eq!(card.get("found"), Some(&serde_json::json!(true)));
    assert_eq!(card.get("employeeNo"), Some(&serde_json::json!("")));
    ok(contacts.person("li@example.com", false));
    assert_eq!(dir.details.load(Ordering::SeqCst), 1);
    assert_eq!(ok(contacts.person("nobody@example.com", false)).get("found"), Some(&serde_json::json!(false)));
    assert_eq!(contacts.person("bad", false).err().map(|e| e.code), Some(ErrorCode::InvalidContact));
}

#[test]
fn suggestions_and_personal_contacts() {
    let scratch = Scratch::new("suggest");
    let (contacts, _) = setup(&scratch);
    let me = vec!["me@example.com".to_owned()];
    let domains = vec!["example.com".to_owned()];
    let own = Own { addresses: &me, internal_domains: &domains };
    let s = contacts.suggest("zhao", 8, &own);
    assert_eq!(s.first().map(|s| (s.email.as_str(), s.source)), Some(("zhao@gmail.com", "recent")));
    assert_eq!(s.get(1).map(|s| s.source), Some("directory"));
    let list = contacts.personal_contacts(true, &own);
    let emails: Vec<&str> = list.rows.iter().map(|r| r.email.as_str()).collect();
    assert!(emails.contains(&"wang@partner.example") && emails.contains(&"buyer@client.example"));
    assert!(!emails.iter().any(|e| e.starts_with("noreply") || e.ends_with("@example.com")), "{emails:?}");
    assert_eq!(list.rows.iter().find(|r| r.email == "zhao@gmail.com").map(|r| r.company.as_str()), Some("个人邮箱"));
    assert_eq!(list.unknown, ["client.example", "partner.example"]);
    let after = ok(contacts.set_hidden("wang@partner.example", true, &own));
    assert!(!after.rows.iter().any(|r| r.email == "wang@partner.example"));
    let renamed = ok(contacts.rename_company(&["client.example".into()], "  客户  公司 ", &own));
    assert_eq!(
        renamed.rows.iter().find(|r| r.email == "buyer@client.example").map(|r| r.company.as_str()),
        Some("客户 公司")
    );
}
