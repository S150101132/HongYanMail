//! 收件人组：去重规则、重名、套用不重复加人。

mod common;

use common::{Fake, Scratch, mail, ok};
use hy_core::ErrorCode;
use hy_mail::groups::MemberInput;

fn m(email: &str, field: &str) -> MemberInput {
    MemberInput { name: String::new(), email: email.into(), field: Some(field.into()) }
}

#[test]
fn groups_are_checked_and_applied_without_duplicates() {
    let scratch = Scratch::new("groups");
    let (mail, _, _) = mail(&scratch, Fake::default());
    let g = ok(mail.save_recipient_group(
        None,
        "项目组",
        &[m("\"Li\" <li@x.com>", "cc"), m("LI@x.com", "to"), m("wang@x.com", "cc")],
    ));
    assert_eq!(g.members.len(), 2);
    assert_eq!((g.members[0].field.as_str(), g.members[0].name.as_str()), ("to", "Li"), "主送 wins, the name is kept");
    assert_eq!(
        mail.save_recipient_group(None, "项目组", &[m("a@x.com", "to")]).err().map(|e| e.code),
        Some(ErrorCode::GroupExists)
    );
    assert_eq!(
        mail.save_recipient_group(None, "x", &[m("not an address", "to")]).err().map(|e| e.code),
        Some(ErrorCode::InvalidGroup)
    );
    let renamed = ok(mail.save_recipient_group(Some(&g.id), "项目组", &[m("wang@x.com", "cc")]));
    assert_eq!(renamed.id, g.id);
    let g2 = ok(mail.save_recipient_group(None, "B", &[m("li@x.com", "to"), m("wang@x.com", "to")]));
    let applied =
        ok(mail.apply_recipient_groups(&[g.id.clone(), g2.id.clone()], &[], &[], &["Wang <WANG@x.com>".into()]));
    assert_eq!((applied.to.as_slice(), applied.cc.len(), applied.added), (&["li@x.com".to_owned()][..], 0, 1));
    assert_eq!(
        mail.apply_recipient_groups(&["nope".into()], &[], &[], &[]).err().map(|e| e.code),
        Some(ErrorCode::GroupNotFound)
    );
    assert_eq!(ok(mail.delete_recipient_group(&g.id)).len(), 1);
}
