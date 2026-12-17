//! 演进图的环节（原系统 tests/test_tasks.py 的演进图用例，加上撤销与关联邮件）。

use hy_tasks::rules::Task;
use hy_tasks::story::{self, Event, Step};
use serde_json::json;

#[test]
fn history_lines_become_steps_and_keys_match_the_original() {
    assert_eq!(
        story::history_steps("无日期\n2026-01-02：甲\n续行"),
        vec![
            (String::new(), "无日期".into(), "无日期".into()),
            ("2026-01-02".into(), "甲\n续行".into(), "2026-01-02：甲".into())
        ]
    );
    // Python: story.key_of('2026-01-02', '甲\n续行')
    assert_eq!(story::key_of("2026-01-02", "甲\n续行"), "8c2025f8037462542a60");
    let step = Step {
        source: "history".into(),
        text: "用户确认：网络已开通，待复测".into(),
        kind: "progress".into(),
        ..Step::default()
    };
    assert_eq!(story::fallback(&step).title, "网络已开通");
}

#[test]
fn an_undone_change_and_the_undo_are_left_out() {
    let task = Task {
        history: "2026-01-01：开始\n2026-01-02：错的一条\n2026-01-03：撤销记录进展：错的一条".into(),
        ..Task::blank(9)
    };
    let events: Vec<Event> = vec![
        (
            1,
            "confirmed".into(),
            json!({"kind": "progress", "date": "2026-01-02", "changes": {"history": ["2026-01-01：开始", "2026-01-01：开始\n2026-01-02：错的一条"]}, "mails": [{"mid": "m1"}]}),
        ),
        (
            2,
            "confirmed".into(),
            json!({"kind": "undone", "undoes": 1, "date": "2026-01-03", "changes": {"history": ["…", "…\n2026-01-03：撤销记录进展：错的一条"]}}),
        ),
        (
            3,
            "confirmed".into(),
            json!({"kind": "edited", "date": "2026-01-04", "changes": {"owner": ["", "甲"], "updated": ["", "2026-01-04"]}}),
        ),
        (4, "pending".into(), json!({"kind": "external", "date": "2026-01-05", "changes": {"owner": ["甲", "乙"]}})),
    ];
    let links = vec![json!({"mid": "m2", "subject": null, "date": "2026-01-06 10:00", "at": 5})];
    // 与原系统 story.build 对同样输入的结果相同（撤销行也不显示，它仍留在历史记录列里）。
    let steps = story::build(&task, &events, &links);
    let shown: Vec<(&str, &str)> = steps.iter().map(|s| (s.day.as_str(), s.text.as_str())).collect();
    assert_eq!(
        shown,
        vec![
            ("2026-01-06", "关联邮件：（无主题）"),
            ("2026-01-04", "修改了负责人"),
            ("2026-01-03", "撤销记录进展：错的一条"),
            ("2026-01-01", "开始")
        ]
    );
    assert_eq!(story::undone_seqs(&events).into_iter().collect::<Vec<_>>(), vec![1, 2]);
}
