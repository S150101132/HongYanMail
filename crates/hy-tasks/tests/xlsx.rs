//! 工作簿读写：读原系统写的工作簿、写出再读回不变、输出确定、坏包报固定错误码。

use hy_core::ErrorCode;
use hy_tasks::xlsx::{self, Book, Cell};
use serde_json::Value;

const PYTHON: &[u8] = include_bytes!("fixtures/python.xlsx");
const PYTHON_READ: &str = include_str!("fixtures/python.xlsx.json");

fn book() -> Book {
    xlsx::read(PYTHON).unwrap_or_else(|e| panic!("{e}"))
}

fn pairs(v: &Value) -> Vec<(String, String)> {
    v.as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned())).collect())
        .unwrap_or_default()
}

#[test]
fn reads_a_workbook_written_by_the_original_system_as_it_did() {
    let want: Value = serde_json::from_str(PYTHON_READ).unwrap_or_else(|e| panic!("{e}"));
    let got = book();
    let sheet = &got.sheets[0];
    assert_eq!(sheet.name, want["name"]);
    let rows = want["rows"].as_object().cloned().unwrap_or_default();
    assert_eq!(sheet.rows.len(), rows.len());
    for (r, row) in rows {
        let mine = &sheet.rows[&r.parse::<u32>().unwrap_or_else(|e| panic!("{e}"))];
        let mut attrs = mine.attrs.clone();
        let mut theirs = pairs(&row["attrs"]);
        attrs.sort();
        theirs.sort();
        assert_eq!(attrs, sorted(theirs), "row {r}");
        for (c, cell) in row["cells"].as_object().cloned().unwrap_or_default() {
            let s = |i: usize| cell[i].as_str().unwrap_or_default().to_owned();
            let col = c.parse::<usize>().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(mine.cells[&col], Cell { kind: s(0), value: s(1), style: s(2) }, "row {r} col {c}");
        }
    }
    let (l, w) = (&sheet.layout, &want["layout"]);
    assert_eq!(l.row_height, w["rowHeight"]);
    assert_eq!(sorted(l.pane.clone().unwrap_or_default()), sorted(pairs(&w["pane"])));
    assert_eq!(sorted(l.view.clone()), sorted(pairs(&w["view"])));
    assert_eq!((l.cf[0].col.as_str(), l.cf[0].rules[0].len()), ("E", pairs(&w["cf"][0]["rules"][0]).len()));
    assert_eq!(
        (l.dv[0].col.as_str(), l.dv[0].formula.as_str()),
        ("E", w["dv"][0]["formula"].as_str().unwrap_or_default())
    );
    let t = l.table.clone().unwrap_or_default();
    assert_eq!((t.name.as_str(), t.reference.as_str(), t.filter), ("T1", "A4:C6", true));
    assert_eq!(t.columns, vec!["编号", "内容", "优先级"]);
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

/// 属性集合按名排序后比较（JSON 不保序）。
fn sorted(mut v: Vec<(String, String)>) -> Vec<(String, String)> {
    v.sort();
    v
}
