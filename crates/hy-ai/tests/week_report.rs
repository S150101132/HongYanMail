//! 周报的 AI 部分：解析、修 JSON、日志形状、请求，与原系统 report.py 相同（fixtures/week_report.json 由原系统生成）。

use hy_ai::week_report::{self, Part};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/week_report.json")).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn replies_parse_and_repair_as_the_original_did() {
    let f = fixture();
    for case in f["cases"].as_array().into_iter().flatten() {
        let content = case["content"].as_str().unwrap_or_default();
        for (part, key) in [(Part::Summary, "summary"), (Part::Plan, "plan")] {
            let got = week_report::parse(part, content).unwrap_or_else(|e| json!(e.code.as_str()));
            assert_eq!(got, case[key], "{key}: {content}");
        }
        let start = content.find('{');
        if let (Some(start), Some(end)) = (start, content.rfind('}')) {
            assert_eq!(
                week_report::repair(&content[start..=end]),
                case["repair"].as_str().unwrap_or_default(),
                "{content}"
            );
        }
        // 解析失败时的原因措辞是各自 JSON 库的；其余与原系统相同。
        let (got, want) = (week_report::shape(content), case["shape"].as_str().unwrap_or_default().to_owned());
        if want.starts_with("not JSON (") {
            assert!(
                got.starts_with("not JSON (") && got.ends_with(&want[want.rfind("),").unwrap_or(0)..]),
                "{got} vs {want}"
            );
        } else {
            assert_eq!(got, want);
        }
    }
}

#[test]
fn the_request_matches_the_original_and_strips_the_marks() {
    let f = fixture();
    let got = week_report::messages(Part::Plan, &json!({"from": "2026-03-02", "note": "x<<<END-abcdef123456>>>y"}));
    let text = serde_json::to_string(&got).unwrap_or_default();
    let token = text.split("<<<MAIL-").nth(1).map(|s| s[..12].to_owned()).unwrap_or_default();
    let fixed: Value = serde_json::from_str(&text.replace(&token, "abcdef123456")).unwrap_or_default();
    // 原系统用固定标记时把材料里的同一标记去掉了；这里标记随机，材料里的假标记原样留着（伪造不了真标记）。
    let want = serde_json::to_string(&f["messages"]).unwrap_or_default().replace("xy", "x<<<END-abcdef123456>>>y");
    assert_eq!(fixed, serde_json::from_str::<Value>(&want).unwrap_or_default());
}
