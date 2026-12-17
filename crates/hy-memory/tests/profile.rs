//! 照搬原系统 tests/test_about_me.py 的 ProfileTest / PendingTest。

use hy_core::ErrorCode;
use hy_core::project::Project;
use hy_memory::profile::{self, CURRENT, Entry, Idea};
use serde_json::json;

fn e(group: &str, text: &str, by: &str, src: &str, email: &str) -> Entry {
    profile::entry(group, text, by, src, email, "", "current").unwrap_or_else(|e| panic!("{e}"))
}

fn idea(group: &str, text: &str, replaces: &str) -> Idea {
    Idea { group: group.into(), text: text.into(), replaces: replaces.into() }
}

fn proj(name: &str, role: &str, parent: &str) -> Project {
    Project::new(name, role, parent)
}

#[test]
fn entries_are_checked() {
    assert_eq!(e("people", " 张三：  上级 ", "user", "", "ZS@corp.example").email, "zs@corp.example");
    let long = "x".repeat(121);
    for (g, t, by, src, email) in [
        ("nope", "文字", "user", "", ""),
        ("role", "", "user", "", ""),
        ("role", long.as_str(), "user", "", ""),
        ("role", "有邮箱", "user", "", "a@b.c"),
        ("people", "坏邮箱", "user", "", "not-an-address"),
        ("role", "来源不对", "user", "web", ""),
    ] {
        let err = profile::entry(g, t, by, src, email, "", "current").err().map(|e| e.code);
        assert_eq!(err, Some(ErrorCode::ProfileInvalid), "{g} {t}");
    }
    let stored = json!([{"id": "x", "group": "bad", "text": "t"}, "junk", {"id": "y", "group": "ways", "text": " "}]);
    assert!(profile::entries(&stored).is_empty());
    let kept = profile::entries(&json!([{"id": "z", "group": "ways", "text": "t", "future": 1}]));
    assert_eq!(kept[0].extra["future"], json!(1), "unknown fields survive a round trip");
}

#[test]
fn same_lines_are_kept_once_and_the_list_has_a_limit() {
    let (items, added) = profile::merged(
        &[],
        vec![e("ways", "客户邮件用英文。", "ai", "mail", ""), e("ways", "客户邮件 用英文", "user", "", "")],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((items.len(), added), (1, 1));
    let full: Vec<Entry> = (0..CURRENT).map(|i| e("ways", &format!("第 {i} 条"), "user", "", "")).collect();
    let err = profile::merged(&full, vec![e("ways", "再多一条", "user", "", "")]).err().map(|e| e.code);
    assert_eq!(err, Some(ErrorCode::ProfileFull));
}

#[test]
fn prompt_groups_have_their_usage_and_their_own_limit() {
    assert_eq!(profile::prompt(&[], &[], false), "");
    let mut items: Vec<Entry> =
        (0..10).map(|i| e("role", &format!("{i:02}{}", "岗位说明".repeat(20)), "user", "", "")).collect();
    items.push(e("people", "张三：直接领导", "user", "", "zs@corp.example"));
    items.push(e("projects", "NG BI：报表归我；源系统故障不归我修", "ai", "ref", ""));
    let text =
        profile::prompt(&items, &[proj("NG", "own", ""), proj("BI", "own", "NG"), proj("SAP", "watch", "")], false);
    assert!(text.starts_with("关于用户（") && text.contains("不要猜"));
    assert!(text.contains("「不归我」「未确认」的部分不要写成要用户本人去做的事"));
    assert!(text.contains("- 我负责的项目：NG（系统：BI）\n- 我关注的项目：SAP\n- NG BI：报表归我"), "{text}");
    assert!(text.contains("- 张三：直接领导（zs@corp.example）"));
    let fitted = profile::cut(&items, false);
    let role = &fitted[0];
    assert!(role.2 > 0 && role.1.iter().map(|l| l.chars().count() + 1).sum::<usize>() <= 601);
    assert!(!text.contains("【工作方式】"));
}

#[test]
fn proposals_wait_and_skip_what_is_known_or_refused() {
    let items = vec![e("ways", "客户邮件用英文", "user", "", ""), e("projects", "NG BI：报表归我", "ai", "ref", "")];
    let ideas = [
        idea("ways", "客户邮件 用英文。", ""),
        idea("role", "升任项目经理", ""),
        idea("projects", "IPAM：我是接口人", "A2"),
        idea("people", "张三：新上级", ""),
        idea("nope", "x", ""),
        idea("ways", "不用过的一句", ""),
    ];
    let (got, added) = profile::propose(&items, &ideas, "m1", false, &["不用过的 一句".into()], None)
        .unwrap_or_else(|e| panic!("{e}"));
    let waiting: Vec<&Entry> = got.iter().filter(|e| e.state() == "pending").collect();
    assert_eq!(waiting.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["IPAM：我是接口人", "张三：新上级"]);
    assert_eq!(added, 2);
    assert_eq!(
        (waiting[0].replaces.as_ref(), waiting[0].mid.as_deref(), waiting[0].by.as_str()),
        (Some(&items[1].id), Some("m1"), "ai")
    );
    let (_, again) = profile::propose(&got, &[idea("people", "张三：新上级", "")], "m2", true, &[], None)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(again, 0);
    let many_ideas: Vec<Idea> = (0..23).map(|i| idea("ways", &format!("习惯 {i}"), "")).collect();
    let (many, _) = profile::propose(&[], &many_ideas, "m3", true, &[], None).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((many.len(), many[0].text.as_str()), (20, "习惯 3"));
    assert!(!profile::prompt(&got, &[], false).contains("IPAM"));
}

#[test]
fn a_replacement_names_the_entry_the_model_was_shown() {
    let items = vec![e("ways", "甲", "user", "", ""), e("ways", "乙", "user", "", ""), e("ways", "丙", "user", "", "")];
    let shown = profile::refs(&items);
    let now = &items[1..]; // 调用期间用户删了「甲」。
    let (got, _) = profile::propose(now, &[idea("ways", "乙改", "A2")], "m", true, &[], Some(&shown))
        .unwrap_or_else(|e| panic!("{e}"));
    let waiting = got.iter().find(|x| x.state() == "pending").cloned().unwrap_or_default();
    assert_eq!(waiting.replaces.as_ref(), Some(&items[1].id), "A2 is still 乙, not 丙");
}

#[test]
fn kept_proposal_keeps_what_it_replaced_as_past() {
    let items = vec![e("projects", "NG BI：报表归我", "ai", "ref", "")];
    let (items, _) =
        profile::propose(&items, &[idea("projects", "NG BI：报表和大屏都归我", "A1")], "m1", true, &[], None)
            .unwrap_or_else(|e| panic!("{e}"));
    let new = items.iter().find(|e| e.state() == "pending").map(|e| e.id.clone()).unwrap_or_default();
    let items = profile::keep_one(&items, &new, "ai").unwrap_or_else(|e| panic!("{e}"));
    let mut states: Vec<(&str, &str)> = items.iter().map(|e| (e.text.as_str(), e.state())).collect();
    states.sort();
    assert_eq!(states, [("NG BI：报表和大屏都归我", "current"), ("NG BI：报表归我", "past")]);
    assert_eq!(profile::prompt(&items, &[], false).matches("NG BI").count(), 1);
    let old = items.iter().find(|e| e.state() == "past").cloned().unwrap_or_default();
    assert!(old.until.is_some());
    let items = profile::restore(&items, &old.id).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(profile::current(&items).len(), 2);
    assert!(profile::keep_one(&items, &old.id, "ai").is_err() && profile::restore(&items, &new).is_err());
    assert!(profile::prompt(&items, &[], true).contains("- A1 NG BI"));
    assert_eq!(profile::refs(&items).keys().collect::<Vec<_>>(), ["A1", "A2"]);
}
