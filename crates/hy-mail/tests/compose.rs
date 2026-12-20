//! 写信的引用原文和文件名与原系统逐字一致（fixtures/compose.json 由原 Python 代码生成）。

use hy_mail::compose::{file_stem, quote_html};
use hy_mail::read::Document;
use serde_json::Value;

#[test]
fn quotes_and_file_stems_match_the_original() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/compose.json"))
        .unwrap_or_else(|e| panic!("{e}"));
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    for case in cases {
        let raw: Vec<u8> = case["raw"].as_str().unwrap_or_default().chars().map(|c| c as u8).collect();
        let doc = Document { doc: hy_mime::parse_mime(&raw, "m1", true), signature: None };
        assert_eq!(quote_html(&doc), case["quote"].as_str().unwrap_or_default());
        let subject = doc.doc.headers.get("subject").map(|v| v.join(", ")).unwrap_or_default();
        assert_eq!(file_stem(&subject), case["stem"].as_str().unwrap_or_default());
    }
}
