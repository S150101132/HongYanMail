//! 照搬原系统 tests/test_memory.py 的 MergeTest。

use hy_core::project::Project;
use hy_memory::facts::{self, Fact, Facts, Item, PROMPT_FACTS, Source};

fn projects() -> Vec<Project> {
    vec![
        Project {
            name: "NG BI".into(),
            role: "own".into(),
            aliases: vec!["BI".into()],
            source: "manual".into(),
            ..Project::default()
        },
        Project { name: "SAP".into(), role: "watch".into(), source: "manual".into(), ..Project::default() },
    ]
}

fn colleague() -> Source {
    Source {
        mid: "m1".into(),
        subject: "周报".into(),
        date: "2026-10-20".into(),
        from: "张三".into(),
        internal: true,
        ..Source::default()
    }
}

fn outsider() -> Source {
    Source {
        mid: "m2".into(),
        subject: "Re: status".into(),
        date: "2026-10-21".into(),
        from: "Vendor".into(),
        internal: false,
        ..Source::default()
    }
}

fn item(project: &str, kind: &str, text: &str, replaces: &str) -> Item {
    Item { project: project.into(), kind: kind.into(), text: text.into(), replaces: replaces.into() }
}

fn apply(facts: &mut Facts, changed: Vec<Fact>) -> Vec<Fact> {
    for f in &changed {
        facts.insert(f.id.clone(), f.clone());
    }
    changed
}

fn refs(facts: &Facts) -> std::collections::BTreeMap<String, Fact> {
    facts::prompt_facts(facts, &projects(), PROMPT_FACTS)
}

#[test]
fn project_list_and_names() {
    let manual = [
        Project { name: "NG BI".into(), role: "own".into(), aliases: vec!["BI".into()], ..Project::default() },
        Project { name: "x".into(), role: "bad".into(), ..Project::default() },
    ];
    let listed = facts::project_list(&manual, &["bi".into(), "SAP".into(), " ".into()]);
    let got: Vec<(&str, &str, &str)> =
        listed.iter().map(|p| (p.name.as_str(), p.role.as_str(), p.source.as_str())).collect();
    assert_eq!(got, [("NG BI", "own", "manual"), ("x", "watch", "manual"), ("SAP", "own", "task")]);
    assert_eq!((facts::resolve(" b i ", &listed), facts::resolve("ERP", &listed)), ("NG BI".into(), String::new()));
}

#[test]
fn replacing_keeps_history_and_respects_the_user_and_colleagues() {
    let (p, mut f) = (projects(), Facts::new());
    let first = facts::merge(
        &f,
        &[item("BI", "status", "设备已到货", ""), item("ERP", "status", "不在名单", "")],
        &colleague(),
        &refs(&f),
        &p,
    );
    let first = apply(&mut f, first);
    assert_eq!(
        first.iter().map(|x| (x.project.as_str(), x.state.as_str())).collect::<Vec<_>>(),
        [("NG BI", "current")]
    );
    let again = facts::merge(
        &f,
        &[item("NG BI", "status", "设备已到货 ", "")],
        &Source { mid: "m3".into(), ..colleague() },
        &Default::default(),
        &p,
    );
    let again = apply(&mut f, again);
    assert_eq!((f.len(), again[0].sources.len()), (1, 2));
    let r = refs(&f);
    assert_eq!(r.keys().collect::<Vec<_>>(), ["F1"]);
    let newer = facts::merge(&f, &[item("NG BI", "status", "10-25 安装", "F1")], &colleague(), &r, &p);
    let newer = apply(&mut f, newer);
    let mut states: Vec<&str> = newer.iter().map(|x| x.state.as_str()).collect();
    states.sort();
    assert_eq!(states, ["current", "superseded"]);
    let line = facts::timeline(&f, "NG BI", &[]);
    assert_eq!((line[0].fact.text.as_str(), line[0].was.as_str()), ("10-25 安装", "设备已到货"));
    // 后读到的更旧的邮件只进历史，不替换新邮件说的。
    let older = facts::merge(
        &f,
        &[item("NG BI", "status", "设备在途", "F1")],
        &Source { date: "2026-10-01".into(), ..colleague() },
        &refs(&f),
        &p,
    );
    assert_eq!(
        older.iter().map(|x| (x.text.as_str(), x.state.as_str())).collect::<Vec<_>>(),
        [("设备在途", "superseded")]
    );
    // 外部邮件不能自己替换同事来的事实：等用户决定。
    let waiting = facts::merge(&f, &[item("NG BI", "status", "推迟到 11 月", "F1")], &outsider(), &refs(&f), &p);
    let waiting = apply(&mut f, waiting);
    assert_eq!(waiting.iter().map(|x| x.state.as_str()).collect::<Vec<_>>(), ["pending"]);
    assert_eq!(facts::search(&f, "NG BI", "", false, &[])[0].text, "10-25 安装");
    let accepted = facts::correct(&f, &waiting[0].id, "accept", "").unwrap_or_default();
    apply(&mut f, accepted);
    assert_eq!(
        facts::search(&f, "NG BI", "", false, &[]).iter().map(|x| x.text.as_str()).collect::<Vec<_>>(),
        ["推迟到 11 月"]
    );
    // 用户自己的事实 AI 也不能直接替换。
    let target = facts::search(&f, "NG BI", "", false, &[])[0].id.clone();
    let edited = facts::correct(&f, &target, "edit", "推迟到 11-10").unwrap_or_default();
    let mine = apply(&mut f, edited)[1].clone();
    let r = refs(&f);
    let ai = facts::merge(
        &f,
        &[item("NG BI", "status", "已完成", "F1")],
        &Source { date: "2026-10-22".into(), ..colleague() },
        &r,
        &p,
    );
    assert_eq!((r["F1"].id.as_str(), mine.actor.as_str(), ai[0].state.as_str()), (mine.id.as_str(), "user", "pending"));
    // 这条不对：同样的话不会再写回来。
    let wrong = facts::correct(&f, &mine.id, "wrong", "").unwrap_or_default();
    apply(&mut f, wrong);
    assert!(
        facts::merge(&f, &[item("NG BI", "status", "推迟到 11-10", "")], &colleague(), &Default::default(), &p)
            .is_empty()
    );
    assert!(facts::correct(&f, "nope", "wrong", "").is_none());
    assert!(!facts::timeline(&f, "NG BI", &[]).iter().any(|x| x.fact.id == mine.id));
}

#[test]
fn week_groups_the_facts_of_the_week() {
    let (p, mut f) = (projects(), Facts::new());
    let none = Default::default();
    let m = facts::merge(&f, &[item("SAP", "decision", "采用方案 B", "")], &colleague(), &none, &p);
    apply(&mut f, m);
    let m = facts::merge(
        &f,
        &[item("SAP", "date", "月底上线", "")],
        &Source { date: "2026-10-01".into(), ..colleague() },
        &none,
        &p,
    );
    apply(&mut f, m);
    let groups = facts::week(&f, "2026-10-18", "2026-10-24", &[]);
    let got: Vec<(&str, Vec<&str>)> =
        groups.iter().map(|g| (g.project.as_str(), g.facts.iter().map(|r| r.fact.text.as_str()).collect())).collect();
    assert_eq!(got, [("SAP", vec!["采用方案 B"])]);
    for (kind, text) in [("status", "联调中"), ("date", "11-05 上线")] {
        let m = facts::merge(&f, &[item("SAP", kind, text, "")], &colleague(), &none, &p);
        apply(&mut f, m);
    }
    let m = facts::merge(&f, &[item("SAP", "status", "联调完成", "F2")], &colleague(), &refs(&f), &p);
    apply(&mut f, m);
    let group = &facts::week(&f, "2026-10-18", "2026-10-24", &[])[0];
    let text =
        |id: &String| group.facts.iter().find(|r| &r.fact.id == id).map(|r| r.fact.text.clone()).unwrap_or_default();
    assert_eq!(group.key.iter().map(text).collect::<Vec<_>>(), ["采用方案 B", "11-05 上线", "联调完成"]);
}

#[test]
fn stored_facts_round_trip_with_the_original_field_names() {
    let raw = serde_json::json!({"id": "f-1", "project": "SAP", "type": "date", "text": "t", "date": "2026-10-20",
        "sources": [{"mid": "m1", "messageId": "<a@b>", "internal": true, "extra": 1}], "state": "current", "replaces": "", "actor": "ai", "seq": 1.5});
    let fact: Fact = serde_json::from_value(raw.clone()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((fact.kind.as_str(), fact.sources[0].message_id.as_str()), ("date", "<a@b>"));
    let back = serde_json::to_value(&fact).unwrap_or_default();
    assert_eq!(
        (back["type"].clone(), back["sources"][0]["extra"].clone()),
        (raw["type"].clone(), serde_json::json!(1))
    );
}
