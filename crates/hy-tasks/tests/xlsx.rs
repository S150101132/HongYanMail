//! 工作簿读写：读原系统写的工作簿、写出再读回不变、输出确定、坏包报固定错误码。

use hy_core::ErrorCode;
use hy_tasks::xlsx::{self, Book, Layout, Row};
use serde_json::Value;
use std::collections::BTreeMap;

const PYTHON: &[u8] = include_bytes!("fixtures/python.xlsx");
const PYTHON_READ: &str = include_str!("fixtures/python.xlsx.json");

fn book() -> Book {
    xlsx::read(PYTHON).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn reads_a_workbook_written_by_the_original_system_as_it_did() {
    // 原系统读同一个文件得到的结果（版式 JSON 与原系统存进任务库的同形）。
    let want: Value = serde_json::from_str(PYTHON_READ).unwrap_or_else(|e| panic!("{e}"));
    let got = book();
    let sheet = &got.sheets[0];
    assert_eq!(sheet.name, want["name"]);
    let rows: BTreeMap<u32, Row> = serde_json::from_value(want["rows"].clone()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(sheet.rows, rows);
    let layout: Layout = serde_json::from_value(want["layout"].clone()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(sheet.layout, layout);
    assert_eq!(
        serde_json::to_value(&sheet.layout).unwrap_or_else(|e| panic!("{e}")),
        want["layout"],
        "stored back in the same shape"
    );
    assert!(got.styles.is_some() && got.theme.is_none() && !got.date1904);
}

#[test]
fn writing_then_reading_gives_the_same_sheet_and_the_same_bytes_every_time() {
    let original = book();
    let mut sheet = original.sheets[0].clone();
    (sheet.first, sheet.last) = (5, 6);
    let styles = original.styles.clone().unwrap_or_default();
    let once = xlsx::write(std::slice::from_ref(&sheet), &styles, None, 4).unwrap_or_else(|e| panic!("{e}"));
    let twice = xlsx::write(std::slice::from_ref(&sheet), &styles, None, 4).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(once, twice, "an unchanged task list must give git nothing to commit");
    let back = xlsx::read(&once).unwrap_or_else(|e| panic!("{e}"));
    let mut again = back.sheets[0].clone();
    (again.first, again.last) = (5, 6);
    assert_eq!(again, sheet);
    assert_eq!(back.styles.as_deref(), Some(styles.as_slice()));
}

#[test]
fn bad_packages_give_fixed_codes() {
    let code = |data: &[u8]| xlsx::read(data).err().map(|e| e.code);
    assert_eq!(code(b"not a zip"), Some(ErrorCode::TaskImportInvalid));
    // 工作表部件缺失：拿原文件，删掉 sheet1。
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(PYTHON)).unwrap_or_else(|e| panic!("{e}"));
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..zip.len() {
        let file = zip.by_index_raw(i).unwrap_or_else(|e| panic!("{e}"));
        if file.name().ok().as_deref() != Some("xl/worksheets/sheet1.xml") {
            out.raw_copy_file(file).unwrap_or_else(|e| panic!("{e}"));
        }
    }
    let broken = out.finish().unwrap_or_else(|e| panic!("{e}")).into_inner();
    assert_eq!(code(&broken), Some(ErrorCode::TaskImportLayout));
}

#[test]
fn column_names_round_trip() {
    for (i, name) in [(0, "A"), (25, "Z"), (26, "AA"), (701, "ZZ"), (702, "AAA")] {
        assert_eq!(xlsx::col_name(i), name);
        assert_eq!(xlsx::col_index(&format!("{name}12")), Some(i));
    }
    assert_eq!(xlsx::col_index("12"), None);
}
