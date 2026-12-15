//! Excel 工作簿（.xlsx / .xlsm）→ HTML 表格列表。

use crate::package::{
    OfficeError, Package, compile_regex, escape_html, format_g, kid, kids, parse_xml, plain_attr, rid,
};
use regex::Regex;
use roxmltree::Node;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::sync::LazyLock;

pub const SHEET_ROWS: usize = 2000;
pub const SHEET_COLS: usize = 100;
pub const SHEET_CELLS: usize = 200_000;

/// 单个可见工作表的预览数据；字段名与界面契约一致。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sheet {
    pub name: String,
    pub html: String,
    pub rows: usize,
    pub cols: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn is_date_id(fid: i32) -> bool {
    matches!(fid, 14..=22 | 27..=36 | 45..=47 | 50..=58)
}

fn builtin_format(fid: i32) -> &'static str {
    match fid {
        1 => "0",
        2 => "0.00",
        3 | 37 | 38 => "#,##0",
        4 | 39 | 40 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        48 => "##0.0E+0",
        49 => "@",
        _ => "",
    }
}

pub(crate) fn column_letters(mut n: usize) -> String {
    let mut out = Vec::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        n = (n - 1) / 26;
        out.push(b'A' + rem as u8);
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn cell_ref(s: Option<&str>) -> Option<(usize, usize)> {
    let bytes = s?.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let col_start = i;
    let mut col = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        col = col * 26 + usize::from(bytes[i].to_ascii_uppercase() - b'A') + 1;
        i += 1;
    }
    let col_len = i - col_start;
    if !(1..=3).contains(&col_len) {
        return None;
    }
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let row_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let row_len = i - row_start;
    if !(1..=7).contains(&row_len) || i != bytes.len() {
        return None;
    }
    let row = std::str::from_utf8(&bytes[row_start..]).ok()?.parse::<usize>().ok()?;
    Some((row, col))
}

/// 去掉格式串里的引号字面量、非 `[h]/[m]/[s]` 的方括号条件和反斜杠转义，并转小写。
/// 等价于 Python `re.sub(r'"[^"]*"|\[(?![hms]\])[^\]]*\]|\\.', '', s).lower()`。
fn strip_date_literals(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                if let Some(rel) = bytes[i + 1..].iter().position(|&b| b == b'"') {
                    i += rel + 2;
                    continue;
                }
            }
            b'[' => {
                let keep_hms =
                    i + 2 < bytes.len() && matches!(bytes[i + 1], b'h' | b'm' | b's') && bytes[i + 2] == b']';
                if !keep_hms && let Some(rel) = bytes[i + 1..].iter().position(|&b| b == b']') {
                    i += rel + 2;
                    continue;
                }
            }
            b'\\' if i + 1 < bytes.len() && bytes[i + 1] != b'\n' => {
                let ch_len = s[i + 1..].chars().next().map_or(1, char::len_utf8);
                i += 1 + ch_len;
                continue;
            }
            _ => {}
        }
        let Some(ch) = s[i..].chars().next() else { break };
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
        i += ch.len_utf8();
    }
    out
}

/// Howard Hinnant 算法：自 1970-01-01 的天数 → 格里高利历 (年, 月, 日)。
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn format_sci_upper(x: f64, decimals: usize) -> String {
    let raw = format!("{x:.decimals$E}");
    let Some((mantissa, exp_str)) = raw.split_once('E') else {
        return raw;
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        return raw;
    };
    let sign = if exp < 0 { '-' } else { '+' };
    format!("{mantissa}E{sign}{:02}", exp.unsigned_abs())
}

fn group_thousands(s: &str) -> String {
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let mut out = String::with_capacity(s.len() + int_part.len() / 3);
    if neg {
        out.push('-');
    }
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (int_part.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if let Some(f) = frac_part {
        out.push('.');
        out.push_str(f);
    }
    out
}

/// 按 Excel 数字/日期格式码格式化单元格原始数值。
pub fn format_number(text: &str, code: &str, is_date: bool, date1904: bool) -> String {
    static SECTION_STRIP: LazyLock<Regex> = LazyLock::new(|| compile_regex(r#""[^"]*"|\[[^\]]*\]|\\.|_.|\*."#));

    let Ok(x) = text.trim().parse::<f64>() else {
        return text.to_owned();
    };
    if !x.is_finite() {
        return text.to_owned();
    }
    let first_section = code.split(';').next().unwrap_or("");
    if is_date {
        let secs_f = (x * 86_400.0).round_ties_even();
        if !secs_f.is_finite() || !(-3.0e11..=3.0e11).contains(&secs_f) {
            return text.to_owned();
        }
        let total_secs = secs_f as i64;
        // 1904-01-01 为 -24107，1899-12-30（Excel 1900 序列基准）为 -25569。
        let base_days: i64 = if date1904 { -24_107 } else { -25_569 };
        let day_offset = total_secs.div_euclid(86_400);
        let sec_of_day = total_secs.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(base_days + day_offset);
        if !(1..=9999).contains(&year) {
            return text.to_owned();
        }
        let hour = sec_of_day / 3600;
        let minute = (sec_of_day % 3600) / 60;
        let second = sec_of_day % 60;
        let plain = strip_date_literals(first_section);
        let (has_date, has_time) = if !plain.is_empty() {
            // m 紧邻 h 或 s 时表示分钟，否则表示月份。
            let has_time = plain.contains('h') || plain.contains('s');
            let has_date = plain.contains('y') || plain.contains('d') || (plain.contains('m') && !has_time);
            (has_date, has_time)
        } else {
            (x >= 1.0, x.fract() != 0.0)
        };
        if has_date && has_time {
            return format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}");
        }
        if has_time {
            return if plain.contains('s') {
                format!("{hour:02}:{minute:02}:{second:02}")
            } else {
                format!("{hour:02}:{minute:02}")
            };
        }
        return format!("{year:04}-{month:02}-{day:02}");
    }
    let section = SECTION_STRIP.replace_all(first_section, "");
    if section.is_empty() || section.eq_ignore_ascii_case("general") || section == "@" {
        if x.fract() == 0.0 && x.abs() < 1e15 {
            return (x as i64).to_string();
        }
        return format_g(x, 10);
    }
    let decimals = section
        .find('.')
        .map(|i| section[i + 1..].bytes().take_while(|b| matches!(b, b'0' | b'#' | b'?')).count())
        .unwrap_or(0);
    if section.to_ascii_uppercase().contains("E+") {
        return format_sci_upper(x, decimals);
    }
    if section.contains('%') {
        return format!("{:.decimals$}%", x * 100.0);
    }
    let grouped = section.split('.').next().unwrap_or("").contains(',');
    let raw_val = format!("{x:.decimals$}");
    let value = if grouped { group_thousands(&raw_val) } else { raw_val };
    match first_section.chars().find(|&ch| matches!(ch, '¥' | '$' | '€' | '£' | '￥')) {
        Some(currency) => format!("{currency}{value}"),
        None => value,
    }
}

fn shared_strings(root: Node<'_, '_>) -> Vec<String> {
    let mut strings = Vec::new();
    for si in kids(root, "si") {
        let mut text = String::new();
        for child in si.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "t" => text.push_str(child.text().unwrap_or("")),
                "r" => {
                    for t in kids(child, "t") {
                        text.push_str(t.text().unwrap_or(""));
                    }
                }
                _ => {}
            }
        }
        strings.push(text);
    }
    strings
}

fn number_formats(root: Node<'_, '_>) -> Vec<(String, bool)> {
    let mut custom = HashMap::new();
    for fmts in kids(root, "numFmts") {
        for f in kids(fmts, "numFmt") {
            let Some(fid) = plain_attr(f, "numFmtId").and_then(|s| s.parse::<i32>().ok()) else {
                continue;
            };
            custom.insert(fid, plain_attr(f, "formatCode").unwrap_or("").to_owned());
        }
    }
    let mut styles = Vec::new();
    for xfs in kids(root, "cellXfs") {
        for xf in kids(xfs, "xf") {
            let fid = plain_attr(xf, "numFmtId").and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let (code, is_custom) = match custom.get(&fid) {
                Some(c) => (c.clone(), true),
                None => (builtin_format(fid).to_owned(), false),
            };
            let plain = strip_date_literals(&code);
            let is_date = is_date_id(fid)
                || (is_custom
                    && plain.chars().any(|c| matches!(c, 'y' | 'm' | 'd' | 'h' | 's'))
                    && !plain.contains("general"));
            styles.push((code, is_date));
        }
    }
    styles
}

type CellMap = HashMap<(usize, usize), (String, bool)>;
type MergeRange = ((usize, usize), (usize, usize));

struct SheetData {
    cells: CellMap,
    merges: Vec<MergeRange>,
    widths: HashMap<usize, usize>,
    rows: usize,
    cols: usize,
    truncated: bool,
}

fn read_sheet(
    pkg: &mut Package<'_>,
    part: &str,
    strings: &[String],
    styles: &[(String, bool)],
    date1904: bool,
    budget: &mut usize,
) -> Result<SheetData, OfficeError> {
    let xml = pkg.xml_text(part)?;
    let doc = parse_xml(&xml)?;
    let mut cells: CellMap = HashMap::new();
    let mut merges: Vec<MergeRange> = Vec::new();
    let mut widths: HashMap<usize, usize> = HashMap::new();
    let mut truncated = false;
    let mut max_row = 0usize;
    let mut max_col = 0usize;
    let mut row_no = 0usize;
    let cell_limit = SHEET_CELLS.min(*budget);

    // 按文档顺序遍历，行号或单元格数触顶后提前停止（与 Python iterparse 一致）。
    for el in doc.root_element().descendants().filter(Node::is_element) {
        match el.tag_name().name() {
            "col" => {
                let (Some(low), Some(high)) = (
                    plain_attr(el, "min").and_then(|s| s.parse::<usize>().ok()),
                    plain_attr(el, "max").and_then(|s| s.parse::<usize>().ok()),
                ) else {
                    continue;
                };
                let width = plain_attr(el, "width").unwrap_or("0").parse::<f64>().unwrap_or(0.0);
                if !width.is_finite() {
                    continue;
                }
                let px = ((width * 7.0 + 5.0) as i64).clamp(24, 600) as usize;
                for c in low..=high.min(SHEET_COLS) {
                    widths.insert(c, px);
                }
            }
            "row" => {
                row_no = plain_attr(el, "r").and_then(|s| s.parse::<usize>().ok()).unwrap_or(row_no + 1);
                let mut last_col = 0usize;
                if row_no > SHEET_ROWS {
                    truncated = true;
                    break;
                }
                for c_el in kids(el, "c") {
                    let (row, col) = cell_ref(plain_attr(c_el, "r")).unwrap_or((row_no.max(1), last_col + 1));
                    last_col = col;
                    let kind = plain_attr(c_el, "t").unwrap_or("n");
                    let mut text: Option<String> = None;
                    let mut numeric = false;
                    if kind == "inlineStr" {
                        let mut buf = String::new();
                        for t in c_el.descendants().filter(|n| n.is_element() && n.tag_name().name() == "t") {
                            buf.push_str(t.text().unwrap_or(""));
                        }
                        text = Some(buf);
                    } else if let Some(raw) = kid(c_el, "v").and_then(|v| v.text()) {
                        match kind {
                            "s" => {
                                let resolved = raw
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|i| strings.get(i))
                                    .cloned()
                                    .unwrap_or_default();
                                text = Some(resolved);
                            }
                            "b" => text = Some(if raw.trim() == "1" { "TRUE" } else { "FALSE" }.to_owned()),
                            "str" | "e" => text = Some(raw.to_owned()),
                            _ => {
                                let sid = plain_attr(c_el, "s").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                                let (code, is_date) =
                                    styles.get(sid).map(|(c, d)| (c.as_str(), *d)).unwrap_or(("", false));
                                text = Some(format_number(raw, code, is_date, date1904));
                                numeric = true;
                            }
                        }
                    }
                    if let Some(t) = text
                        && !t.is_empty()
                    {
                        if row <= SHEET_ROWS && col <= SHEET_COLS {
                            cells.insert((row, col), (t, numeric));
                            max_row = max_row.max(row);
                            max_col = max_col.max(col);
                        } else {
                            truncated = true;
                        }
                    }
                }
                if cells.len() >= cell_limit {
                    truncated = true;
                    break;
                }
            }
            "mergeCell" => {
                let raw = plain_attr(el, "ref").unwrap_or("");
                let mut parts = raw.split(':');
                let first_s = parts.next();
                let last_s = parts.next_back().or(first_s);
                if let (Some(first), Some(last)) = (cell_ref(first_s), cell_ref(last_s))
                    && last.0 >= first.0
                    && last.1 >= first.1
                {
                    merges.push((first, last));
                }
            }
            _ => {}
        }
    }

    for &(first, last) in &merges {
        if first.0 <= SHEET_ROWS && first.1 <= SHEET_COLS {
            max_row = max_row.max(last.0.min(SHEET_ROWS));
            max_col = max_col.max(last.1.min(SHEET_COLS));
        }
    }
    *budget = budget.saturating_sub(cells.len());
    Ok(SheetData { cells, merges, widths, rows: max_row, cols: max_col, truncated })
}

fn sheet_table(data: &SheetData) -> String {
    let mut span: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
    let mut covered: HashSet<(usize, usize)> = HashSet::new();
    for &((r1, c1), (r2, c2)) in &data.merges {
        let (r2, c2) = (r2.min(data.rows), c2.min(data.cols));
        if r1 > data.rows || c1 > data.cols {
            continue;
        }
        span.insert((r1, c1), (r2 - r1 + 1, c2 - c1 + 1));
        for r in r1..=r2 {
            for c in c1..=c2 {
                if (r, c) != (r1, c1) {
                    covered.insert((r, c));
                }
            }
        }
    }
    let mut out = String::from(r#"<table class="xl"><colgroup><col class="xh">"#);
    for c in 1..=data.cols {
        let w = data.widths.get(&c).copied().unwrap_or(72);
        let _ = write!(out, r#"<col style="width:{w}px">"#);
    }
    out.push_str(r#"</colgroup><thead><tr><th class="xc"></th>"#);
    for c in 1..=data.cols {
        let _ = write!(out, "<th>{}</th>", column_letters(c));
    }
    out.push_str("</tr></thead><tbody>");
    for r in 1..=data.rows {
        let _ = write!(out, "<tr><th>{r}</th>");
        for c in 1..=data.cols {
            if covered.contains(&(r, c)) {
                continue;
            }
            let (text, numeric) = data.cells.get(&(r, c)).map(|(t, n)| (t.as_str(), *n)).unwrap_or(("", false));
            out.push_str("<td");
            if numeric {
                out.push_str(r#" class="n""#);
            }
            if let Some(&(rs, cs)) = span.get(&(r, c)) {
                if rs > 1 {
                    let _ = write!(out, r#" rowspan="{rs}""#);
                }
                if cs > 1 {
                    let _ = write!(out, r#" colspan="{cs}""#);
                }
            }
            out.push('>');
            out.push_str(&escape_html(text));
            out.push_str("</td>");
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
    out
}

/// 按顺序读取所有可见工作表。
pub fn xlsx_sheets(data: &[u8]) -> Result<Vec<Sheet>, OfficeError> {
    let mut pkg = Package::open(data)?;
    let book_part = pkg.main_part("xl/workbook.xml")?;
    let book_xml = pkg.xml_text(&book_part)?;
    let book = parse_xml(&book_xml)?;
    let rels = pkg.rels(&book_part)?;
    let date1904 = book.root_element().descendants().any(|pr| {
        pr.is_element()
            && pr.tag_name().name() == "workbookPr"
            && plain_attr(pr, "date1904").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    });
    let mut strings = Vec::new();
    let mut styles = Vec::new();
    for (target, kind) in rels.values() {
        if kind == "sharedStrings"
            && let Some(xml) = pkg.xml_text_opt(target)?
        {
            strings = shared_strings(parse_xml(&xml)?.root_element());
        } else if kind == "styles"
            && let Some(xml) = pkg.xml_text_opt(target)?
        {
            styles = number_formats(parse_xml(&xml)?.root_element());
        }
    }
    let mut sheets = Vec::new();
    let mut budget = SHEET_CELLS;
    for sheet in book.root_element().descendants().filter(|s| s.is_element() && s.tag_name().name() == "sheet") {
        if plain_attr(sheet, "state").unwrap_or("visible") != "visible" {
            continue;
        }
        let name = plain_attr(sheet, "name")
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Sheet{}", sheets.len() + 1));
        let rel = rid(sheet, "id").and_then(|id| rels.get(id));
        let Some((target, _)) = rel.filter(|(t, k)| k == "worksheet" && !t.is_empty()) else {
            sheets.push(Sheet {
                name,
                html: String::new(),
                rows: 0,
                cols: 0,
                truncated: false,
                note: Some("chart".to_owned()),
            });
            continue;
        };
        if budget == 0 {
            sheets.push(Sheet { name, html: String::new(), rows: 0, cols: 0, truncated: true, note: None });
            continue;
        }
        let sheet_data = read_sheet(&mut pkg, target, &strings, &styles, date1904, &mut budget)?;
        let html = if sheet_data.rows > 0 { sheet_table(&sheet_data) } else { String::new() };
        sheets.push(Sheet {
            name,
            html,
            rows: sheet_data.rows,
            cols: sheet_data.cols,
            truncated: sheet_data.truncated,
            note: None,
        });
    }
    if sheets.is_empty() {
        return Err(OfficeError::Empty);
    }
    Ok(sheets)
}
