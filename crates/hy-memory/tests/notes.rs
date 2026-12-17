//! 照搬原系统 tests/test_notes.py 的纯函数部分。
#![allow(clippy::too_many_arguments, clippy::cloned_ref_to_slice_refs)] // 照搬原测试的写法。

use hy_core::ErrorCode;
use hy_memory::notes::{self as n, Author, Fields, Gone, MAIL_LINES, Note, Seen};
use serde_json::{Value, json};

const NOW: f64 = 1_800_000_000.0;
const DAY: f64 = 86400.0;

fn mk(
    title: &str,
    folder: &str,
    about: &str,
    matches: Value,
    lines: &[&str],
    by: &str,
    src: &str,
    mid: &str,
    now: f64,
) -> Note {
    let lines: Vec<String> = lines.iter().map(|s| (*s).to_owned()).collect();
    n::note(&Fields { title, folder, about, matches }, &lines, by, src, mid, now).unwrap_or_else(|e| panic!("{e}"))
}

fn simple(title: &str, matches: Value, lines: &[&str]) -> Note {
    mk(title, "", "", matches, lines, "user", "", "", NOW)
}

fn customer() -> Note {
    mk(
        "客户组织 · NG DCM",
        "客户",
        "客户 DCM 部各模块负责人",
        json!({"domains": ["ngrid.sa"]}),
        &["## Planning", "Division Manager：Ali", "Inventory 签核：Omar"],
        "ai",
        "mail",
        "m0",
        NOW,
    )
}

fn ai<'a>(mid: &'a str, inside: bool, sender: &'a str) -> Author<'a> {
    Author { by: "ai", mid, inside, sender }
}

fn apply(items: &[Note], change: Value, who: &Author<'_>, gone: &[Gone], now: f64) -> (Vec<Note>, n::Applied) {
    n::apply(items, &change, who, &n::refs(items, false), gone, now)
}

#[test]
fn limits() {
    let err = |title: &str, folder: &str, about: &str, matches: Value, lines: &[String]| {
        n::note(&Fields { title, folder, about, matches }, lines, "user", "", "", NOW).err().map(|e| e.code)
    };
    let (t41, f21, a61) = ("x".repeat(41), "f".repeat(21), "a".repeat(61));
    for (t, f, a) in [("", "", ""), (t41.as_str(), "", ""), ("t", f21.as_str(), ""), ("t", "", a61.as_str())] {
        assert_eq!(err(t, f, a, Value::Null, &[]), Some(ErrorCode::NoteInvalid));
    }
    let many: Vec<String> = (0..21).map(|i| format!("d{i}.com")).collect();
    for bad in [
        json!({"domains": ["not a domain"]}),
        json!({"addresses": ["nobody"]}),
        json!({"words": ["ab"]}),
        json!({"domains": many}),
    ] {
        assert!(err("t", "", "", bad, &[]).is_some());
    }
    assert_eq!(err("t", "", "", Value::Null, &vec!["x".repeat(300); 14]), Some(ErrorCode::NoteFull));
    let made =
        simple(" 系统  · IPAM ", json!({"domains": ["@Inspur.com"], "words": "IPAM, 地址池"}), &["  a  b ", "", "c"]);
    assert_eq!(
        (made.title.as_str(), made.matches.domains.clone(), made.matches.words.clone(), made.body()),
        (
            "系统 · IPAM",
            vec!["inspur.com".to_owned()],
            vec!["IPAM".to_owned(), "地址池".to_owned()],
            "a b\nc".to_owned()
        )
    );
    let stored =
        json!([serde_json::to_value(&made).unwrap_or_default(), {"id": 1}, "x", {"id": "y", "title": "", "lines": []}]);
    assert_eq!(n::notes(&stored), vec![made]);
}

fn three() -> (Note, Note, Note) {
    let a = Note { used: NOW - 10.0, ..customer() };
    let b = Note {
        used: NOW,
        ..mk("系统 · IPAM", "系统", "地址管理找谁", json!({"words": ["IPAM"]}), &["找 Bob"], "user", "", "", NOW)
    };
    let c = Note { used: NOW - 99.0, ..simple("一个人", json!({"addresses": ["ali@ngrid.sa"]}), &["x"]) };
    (a, b, c)
}

#[test]
fn order_and_budget() {
    let (a, b, c) = three();
    let addresses = ["Ali@NGRID.sa".to_owned(), "bob@hq.ngrid.sa".to_owned()];
    let seen = Seen { addresses: &addresses, text: "Re: IPAM change" };
    let items = [a.clone(), b.clone(), c.clone()];
    assert_eq!(n::matching(&items, &seen), (vec![c.id.clone(), a.id.clone()], vec![b.id.clone()]));
    let big = Note { lines: (0..11).map(|_| n::line(&"x".repeat(300), "user", "", NOW)).collect(), ..a.clone() };
    assert_eq!(n::matching(&[big.clone(), b.clone()], &seen), (vec![b.id.clone()], vec![big.id]));
    assert_eq!(n::matching(&[Note { state: "archived".into(), ..a }], &seen), (vec![], vec![]));
}

#[test]
fn catalog_and_read() {
    let (a, b, c) = three();
    let items = vec![a.clone(), b.clone(), c.clone()];
    let numbered = n::refs(&items, false);
    assert_eq!(
        numbered.iter().map(|(_, id)| id.clone()).collect::<Vec<_>>(),
        [b.id.clone(), a.id.clone(), c.id.clone()]
    );
    let text = n::prompt(&items, &[a.id.clone()], &[c.id.clone()], false, true);
    assert!(text.contains("- N2 客户组织 · NG DCM — 客户 DCM 部各模块负责人（已附上）"));
    assert!(text.contains("- N3 一个人（相关，未附上）"));
    assert!(text.contains("【资料：客户组织 · NG DCM】\n## Planning\nDivision Manager：Ali"));
    assert!(!text.contains("找 Bob"));
    assert_eq!(n::prompt(&[], &[], &[], false, true), "");
    let say = "说".repeat(50);
    let many: Vec<Note> = (0..40)
        .map(|i| Note {
            used: NOW - f64::from(i),
            ..mk(&format!("资料{i:02}"), "", &say, Value::Null, &[], "user", "", "", NOW)
        })
        .collect();
    let cut = n::prompt(&many, &[], &[], false, true);
    assert!(cut.contains("份没列出"));
    assert!(cut.split("\n- ……").next().unwrap_or_default().chars().count() <= 1500);
    let (found, read) = n::read(&items, "N2", &numbered).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(found.id, a.id);
    assert!(read.starts_with("《客户组织 · NG DCM》（客户）\n## Planning"));
    for r in ["N9", ""] {
        assert!(n::read(&items, r, &numbered).is_err());
    }
    assert_eq!(n::touch(&items, &[c.id.clone()], NOW + 5.0)[2].used, NOW + 5.0);
}

#[test]
fn ai_lines_change_user_lines_and_locked_notes_only_get_marked() {
    let mut first = customer();
    first.lines[2].by = "user".into();
    let id = first.id.clone();
    let change = json!({"note": "N1", "add": ["Network 焦点人：Sara"], "replace": [{"line": "Division Manager: Ali", "with": "Division Manager：Khalid"},
        {"line": "Inventory 签核：Omar", "with": "Inventory 签核：Fahad"}], "remove": ["不存在的一行"]});
    let (items, r) = apply(&[first], change, &ai("m1", false, "x@ngrid.sa"), &[], NOW + 1.0);
    assert_eq!((r.added, r.replaced, r.stale, r.dropped), (1, 1, 1, 1));
    assert_eq!(items[0].body(), "## Planning\nDivision Manager：Khalid\nInventory 签核：Omar\nNetwork 焦点人：Sara");
    assert_eq!(items[0].stale[0].fix.as_deref(), Some("Inventory 签核：Fahad"));
    assert_eq!(items[0].checked, NOW + 1.0);
    let locked = n::lock(&items, &id, true).unwrap_or_else(|e| panic!("{e}"));
    let (after, r) = apply(
        &locked,
        json!({"note": "N1", "add": ["新的一行"], "remove": ["Network 焦点人：Sara"]}),
        &ai("m2", true, ""),
        &[],
        NOW + 2.0,
    );
    assert_eq!((r.added, r.removed, r.stale), (0, 0, 1));
    assert_eq!(after[0].body(), items[0].body());
    let stale = items[0].stale[0].id.clone();
    let fixed = n::stale_fix(&items, &id, &stale, NOW + 3.0).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        (fixed[0].lines[2].text.as_str(), fixed[0].lines[2].by.as_str(), fixed[0].stale.len()),
        ("Inventory 签核：Fahad", "user", 0)
    );
    assert!(n::stale_drop(&items, &id, &stale).unwrap_or_else(|e| panic!("{e}"))[0].stale.is_empty());
}

#[test]
fn outside_mail_reaches_only_its_own_domain() {
    let items = vec![customer(), simple("系统 · IPAM", Value::Null, &["找 Bob"])];
    let (same, r) =
        apply(&items, json!({"note": "N2", "add": ["外来的一行"]}), &ai("m1", false, "eve@evil.com"), &[], NOW);
    assert_eq!((same[1].body().as_str(), r.dropped), ("找 Bob", 1));
    let (made, r) = apply(
        &items,
        json!({"title": "供应商 · Evil", "domains": ["inspur.com"], "add": ["a", "b"]}),
        &ai("m1", false, "eve@evil.com"),
        &[],
        NOW,
    );
    assert!(r.created);
    let last = made.last().cloned().unwrap_or_default();
    assert_eq!(
        (last.matches.domains, last.src.as_str(), last.lines.iter().map(|x| x.by.as_str()).collect::<Vec<_>>()),
        (vec!["evil.com".to_owned()], "mail", vec!["ai", "ai"])
    );
    let (inside, _) =
        apply(&items, json!({"note": "N2", "add": ["同事说的"]}), &ai("m1", true, "a@inspur.com"), &[], NOW);
    assert!(inside[1].body().contains("同事说的"));
    let (reused, r) = apply(
        &items,
        json!({"title": "客户组织 · ng dcm", "add": ["同名就改这一份"]}),
        &ai("m1", false, "x@ngrid.sa"),
        &[],
        NOW,
    );
    assert_eq!((reused.len(), r.created, r.added), (2, false, 1));
}

#[test]
fn limits_archived_full_and_gone() {
    let items = vec![customer()];
    let adds: Vec<String> = (0..20).map(|i| format!("行{i}")).collect();
    let (_, r) = apply(&items, json!({"note": "N1", "add": adds}), &ai("m1", true, ""), &[], NOW);
    assert_eq!((r.added, r.dropped), (MAIL_LINES, 8));
    let archived = n::archive(&items, &items[0].id).unwrap_or_else(|e| panic!("{e}"));
    let (same, _) =
        apply(&archived, json!({"title": "客户组织 · NG DCM", "add": ["x"]}), &ai("m1", true, ""), &[], NOW);
    assert_eq!(same.len(), 2);
    let full =
        vec![Note { lines: (0..13).map(|_| n::line(&"x".repeat(300), "ai", "", NOW)).collect(), ..items[0].clone() }];
    let (_, r) = apply(&full, json!({"note": "N1", "add": ["y".repeat(200)]}), &ai("m1", true, ""), &[], NOW);
    assert_eq!(r.full, 1);
    let gone = [Gone { title: "供应商 · Evil".into(), domain: "evil.com".into(), at: NOW - 5.0 * DAY }];
    let (_, r) =
        apply(&[], json!({"title": "供应商 · evil", "add": ["a"]}), &ai("m9", false, "x@evil.com"), &gone, NOW);
    assert!(!r.created);
    let (_, r) = apply(
        &[],
        json!({"title": "供应商 · evil", "add": ["a"]}),
        &ai("m9", false, "x@evil.com"),
        &gone,
        NOW + 40.0 * DAY,
    );
    assert!(r.created);
}

#[test]
fn undo_each_kind_and_the_same_mail_does_not_redo_it() {
    let change = json!({"note": "N1", "add": ["新行"], "replace": [{"line": "Division Manager：Ali", "with": "Division Manager：K"}], "remove": ["## Planning"]});
    let (mut items, _) = apply(&[customer()], change, &ai("m1", true, ""), &[], NOW);
    let log = |op: &str| items[0].log.iter().find(|e| e.op == op).map(|e| e.id.clone()).unwrap_or_default();
    let ids: Vec<String> = ["add", "replace", "remove"].iter().map(|op| log(op)).collect();
    let mut ops: Vec<String> =
        n::recent(&items, 7.0, NOW + 1.0).iter().map(|e| e["op"].as_str().unwrap_or_default().to_owned()).collect();
    ops.sort();
    assert_eq!(ops, ["add", "remove", "replace"]);
    assert!(n::recent(&items, 7.0, NOW + 8.0 * DAY).is_empty());
    let id = items[0].id.clone();
    for log_id in &ids {
        let (next, gone) = n::undo(&items, &id, log_id, NOW + 2.0).unwrap_or_else(|e| panic!("{e}"));
        assert!(gone.is_none());
        items = next;
    }
    let sorted = |s: String| {
        let mut v: Vec<String> = s.split('\n').map(str::to_owned).collect();
        v.sort();
        v
    };
    assert_eq!(sorted(items[0].body()), sorted(customer().body()));
    assert!(n::recent(&items, 7.0, NOW + 3.0).is_empty());
    assert!(n::undo(&items, &id, &ids[0], NOW).is_err());
    let again_change = json!({"note": "N1", "add": ["新行"], "replace": [{"line": "Division Manager：Ali", "with": "Division Manager：K"}]});
    let (again, r) = apply(&items, again_change, &ai("m1", true, ""), &[], NOW);
    assert_eq!((r.added, r.replaced, again[0].body()), (0, 0, items[0].body()));
    let (_, r) = apply(&items, json!({"note": "N1", "add": ["新行"]}), &ai("m2", true, ""), &[], NOW);
    assert_eq!(r.added, 1);
    let (made, _) = apply(&[], json!({"title": "新客户", "add": ["a"]}), &ai("m3", false, "x@new.sa"), &[], NOW);
    let create = made[0].log.iter().find(|e| e.op == "create").map(|e| e.id.clone()).unwrap_or_default();
    let (left, gone) = n::undo(&made, &made[0].id, &create, NOW).unwrap_or_else(|e| panic!("{e}"));
    assert!(left.is_empty());
    assert_eq!(gone, Some(Gone { title: "新客户".into(), domain: "new.sa".into(), at: NOW }));
}

#[test]
fn save_note_from_chat_is_the_users_word() {
    let mut first = customer();
    first.lines[2].by = "user".into();
    let locked = n::lock(&[first.clone()], &first.id, true).unwrap_or_else(|e| panic!("{e}"));
    let user = Author { by: "user", ..Author::default() };
    let change = json!({"note": "N1", "replace": [{"line": "Inventory 签核：Omar", "with": "Inventory 签核：Fahad"}], "add": ["x"]});
    let (items, r) = apply(&locked, change, &user, &[], NOW);
    let last_by = items[0].log.last().map(|e| e.by.clone()).unwrap_or_default();
    assert_eq!((r.replaced, r.added, items[0].lines[2].by.as_str(), last_by.as_str()), (1, 1, "user", "user"));
    let (made, _) = apply(&[], json!({"title": "流程 · 报销", "add": ["先找财务"]}), &user, &[], NOW);
    assert_eq!((made[0].src.as_str(), made[0].lines[0].by.as_str()), ("chat", "user"));
}

#[test]
fn editor_keeps_who_wrote_each_line() {
    let mut first = customer();
    first.stale = serde_json::from_value(
        json!([{"id": "s1", "line": "Inventory 签核：Omar", "why": "x", "mid": "m", "at": NOW, "fix": null}]),
    )
    .unwrap_or_default();
    let fields =
        Fields {
            title: "客户组织 · NG DCM", folder: "客户", about: "说明", matches: json!({"domains": "ngrid.sa"})
        };
    let (items, saved) = n::save(
        &[first.clone()],
        &first.id,
        &fields,
        "## Planning\nDivision Manager：Ali（经理）\n新加的一行",
        NOW + 1.0,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(saved.lines.iter().map(|x| x.by.as_str()).collect::<Vec<_>>(), ["ai", "user", "user"]);
    assert_eq!((saved.lines[0].mid.as_str(), saved.stale.len(), saved.checked), ("m0", 0, NOW + 1.0));
    let (items, made) = n::save(&items, "", &Fields { title: "新的", ..Fields::default() }, "a\nb", NOW)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((items.len(), made.lines[1].by.as_str()), (2, "user"));
    assert!(n::save(&items, "nope", &Fields { title: "t", ..Fields::default() }, "", NOW).is_err());
}

#[test]
fn archive_remove_and_marks() {
    let first = customer();
    let items = n::archive(&[first.clone()], &first.id).unwrap_or_else(|e| panic!("{e}"));
    assert!(n::current(&items).is_empty() && n::refs(&items, false).is_empty());
    let items = n::unarchive(&items, &first.id).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(n::current(&items).len(), 1);
    assert!(n::remove(&items, &first.id).unwrap_or_else(|e| panic!("{e}")).0.is_empty());
    assert_eq!(n::marks(&first, NOW + 91.0 * DAY), (true, false));
    assert_eq!(n::marks(&Note { used: NOW + 100.0 * DAY, ..first.clone() }, NOW + 181.0 * DAY), (false, true));
    let checked = n::check(&[first.clone()], &first.id, NOW + 180.0 * DAY).unwrap_or_else(|e| panic!("{e}"));
    assert!(!n::marks(&checked[0], NOW + 181.0 * DAY).1);
    assert!(n::view(&first, NOW).get("log").is_none());
}

#[test]
fn markdown_round_trip() {
    let m = json!({"domains": ["inspur.com"], "addresses": ["bob@inspur.com"], "words": ["IPAM"]});
    let made = mk("系统 · IPAM", "系统", "地址管理找谁", m, &["## 联系人", "- Bob：地址分配"], "ai", "", "", NOW);
    let back = n::from_md(&n::to_md(&made), NOW).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        (&back.title, &back.folder, &back.about, &back.matches, back.src.as_str()),
        (&made.title, &made.folder, &made.about, &made.matches, "import")
    );
    assert_eq!(back.body(), made.body());
    assert!(back.lines.iter().all(|x| x.by == "user"));
    let plain = n::from_md("随手记\r\n第一行\r\n\r\n第二行", NOW).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((plain.title.as_str(), plain.body().as_str()), ("随手记", "第一行\n第二行"));
    assert!(n::from_md("  \n ", NOW).is_err());
}
