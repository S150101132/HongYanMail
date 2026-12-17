//! 演进图标题：给模型的文字与原系统相同；回答的校验。

use hy_ai::story;

#[test]
fn the_request_is_the_original_text() {
    let m = story::title_messages(("任务", "CRM", "进行中"), &[("k1".into(), "2026-01-02".into(), "甲".into())]);
    // Python: story.title_messages({...}, [{'key': 'k1', 'day': '2026-01-02', 'text': '甲'}])[1]['content']
    assert_eq!(
        m[1]["content"],
        r#"{"任务": {"task": "任务", "system": "CRM", "status": "进行中"}, "环节": [{"id": "k1", "date": "2026-01-02", "text": "甲"}]}"#
    );
    assert!(m[0]["content"].as_str().is_some_and(|s| s.starts_with("你为工作任务的演进图") && s.ends_with("}]}")));
}

#[test]
fn answers_are_checked() {
    let keys = vec!["a".to_owned(), "b".to_owned()];
    let got = story::parse_titles(r#"好的 {"items":[{"id":"a","title":"  完成 NGINX 升级  ","kind":"weird"},{"id":"zz","title":"x"},{"id":"b","title":""}]}"#, &keys)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got["a"]["title"].as_str(), got["a"]["kind"].as_str(), got["a"]["v"].as_i64()),
        (Some("完成 NGINX 升级"), Some("progress"), Some(2))
    );
    assert!(story::parse_titles("没有 JSON", &keys).is_err());
}
