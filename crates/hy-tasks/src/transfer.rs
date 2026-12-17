//! 任务库与任务文件夹之间（原系统 `tasks/transfer.py`）：两个工作簿和 `任务数据.json`。
//!
//! `parse_books` 把工作簿读成任务、导入报告（只有数字和编号，从不含单元格文字）和导出用的版式；
//! `build_books` 按那个版式把任务写回。无损的意思：parse(源) 与 parse(build(parse(源))) 的任务相同——
//! 同一工作表、同一顺序、逐格相同（`diff_tasks`），版式相同（`diff_layout`）。

use crate::rules::{
    self, CANCELED, CANCELED_SHEET, COLUMNS, DATE_FIELDS, DONE, DONE_SHEET, OPEN_SHEET, OPEN_STATUSES, Task, When,
};
use crate::xlsx::{self, Cell, Layout, Row, Sheet};
use chrono::{Duration, NaiveDate};
use hy_core::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const OPEN_FILE: &str = "未完成任务.xlsx";
pub const DONE_FILE: &str = "已完成任务.xlsx";
pub const JSON_FILE: &str = "任务数据.json";
pub const BOOKS: [(&str, &[&str]); 2] = [(OPEN_FILE, &[OPEN_SHEET]), (DONE_FILE, &[DONE_SHEET, CANCELED_SHEET])];
pub const SHEETS: [&str; 3] = [OPEN_SHEET, DONE_SHEET, CANCELED_SHEET];
pub const HEADER_ROW: u32 = 4;
pub const FIRST_ROW: u32 = 5;
pub const NOTE: &str = "由鸿雁任务中心导出：请在鸿雁中修改，不要直接编辑本文件。";
pub const FORMAT: &str = "hongyan-tasks/1";
const RETRY_WAITS_MS: [u64; 3] = [200, 500, 1000];

/// 文件名 → 字节。
pub type Books = BTreeMap<String, Vec<u8>>;

fn statuses_of(sheet: &str) -> &'static [&'static str] {
    match sheet {
        DONE_SHEET => &[DONE],
        CANCELED_SHEET => &[CANCELED],
        _ => &OPEN_STATUSES,
    }
}

/// `-?\d+(\.\d+)?([Ee][+-]?\d+)?`（只认 ASCII 数字）。
pub fn is_number(value: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let body = value.strip_prefix('-').unwrap_or(value);
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let mantissa_ok = match mantissa.split_once('.') {
        Some((whole, frac)) => digits(whole) && digits(frac),
        None => digits(mantissa),
    };
    mantissa_ok && exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)))
}

/// 整数值的数字（如 "3"、"3.0"、"3e0"）。
fn whole(value: &str) -> Option<i64> {
    let f: f64 = value.trim().parse().ok()?;
    (f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15).then_some(f as i64)
}

fn excel_day(serial: i64, date1904: bool) -> Option<String> {
    let base = if date1904 { NaiveDate::from_ymd_opt(1904, 1, 1)? } else { NaiveDate::from_ymd_opt(1899, 12, 30)? };
    base.checked_add_signed(Duration::try_days(serial)?).map(|d| d.format("%Y-%m-%d").to_string())
}

fn serial(day: &str) -> Option<String> {
    let base = NaiveDate::from_ymd_opt(1899, 12, 30)?;
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().map(|d| (d - base).num_days().to_string())
}

/// 任务在工作表中的位置。
pub fn order(task: &Task) -> i64 {
    task.extra.get("order").and_then(Value::as_i64).unwrap_or(0)
}

/// 导入时记下的单元格类型（字段 → 类型；编号为 [类型, 原文]）。
pub fn marks(task: &Task) -> Map<String, Value> {
    task.extra.get("cells").and_then(Value::as_object).cloned().unwrap_or_default()
}

// 版式与报告 ------------------------------------------------------------------

/// 表头以上的一行（键为列号文字，与原系统存下的同形）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopRow {
    pub attrs: BTreeMap<String, String>,
    pub cells: BTreeMap<String, Cell>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SheetTemplate {
    pub layout: Layout,
    /// 每列的数据样式。
    pub styles: Vec<String>,
    /// 表头及以上的行。
    pub top: BTreeMap<String, TopRow>,
}

/// 导出用的版式（存在任务库 `template` 里，与原系统同形）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Template {
    pub sheets: BTreeMap<String, SheetTemplate>,
    pub styles: BTreeMap<String, Option<String>>,
    pub themes: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetInfo {
    pub count: usize,
    #[serde(rename = "minId")]
    pub min_id: Option<i64>,
    #[serde(rename = "maxId")]
    pub max_id: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoEnd {
    #[serde(rename = "已完成")]
    pub done: Vec<i64>,
    #[serde(rename = "已取消")]
    pub canceled: usize,
}

/// 导入报告：只有数字和编号。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub sheets: BTreeMap<String, SheetInfo>,
    pub total: usize,
    pub duplicates: Vec<i64>,
    pub mismatch: Vec<i64>,
    #[serde(rename = "badRows")]
    pub bad_rows: Vec<String>,
    pub placeholders: Vec<i64>,
    /// 表头 → 空格数（列序）。
    pub empty: Map<String, Value>,
    #[serde(rename = "isoDates")]
    pub iso_dates: usize,
    #[serde(rename = "textDates")]
    pub text_dates: Vec<i64>,
    pub typed: usize,
    pub spaces: usize,
    #[serde(rename = "dateOrder")]
    pub date_order: Vec<i64>,
    #[serde(rename = "noEnd")]
    pub no_end: NoEnd,
    pub blocking: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    pub tasks: Vec<Task>,
    pub template: Template,
    pub report: Report,
}

/// 两份任务列表或版式的一处差异：只有编号和字段名，从不含值。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    pub id: Option<i64>,
    pub field: String,
}

impl Diff {
    fn new(id: Option<i64>, field: impl Into<String>) -> Self {
        Self { id, field: field.into() }
    }
}

// 读 ------------------------------------------------------------------------

fn layout_error() -> AppError {
    AppError::new(ErrorCode::TaskImportLayout)
}

/// 读两个工作簿。不是 15 列任务表的版式时报错（不猜列）。
pub fn parse_books(books: &Books) -> AppResult<Parsed> {
    let mut report =
        Report { empty: COLUMNS.iter().map(|(_, h)| ((*h).to_owned(), json!(0))).collect(), ..Report::default() };
    let (mut tasks, mut template, mut seen, mut next_order) =
        (Vec::new(), Template::default(), std::collections::HashSet::new(), 0i64);
    for (name, sheet_names) in BOOKS {
        let data = books.get(name).ok_or_else(|| AppError::new(ErrorCode::TaskFolderInvalid))?;
        let book = xlsx::read(data)?;
        if book.sheets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>() != sheet_names {
            return Err(layout_error());
        }
        let text = |b: &Option<Vec<u8>>| b.as_ref().map(|b| String::from_utf8_lossy(b).into_owned());
        template.styles.insert(name.into(), text(&book.styles));
        template.themes.insert(name.into(), text(&book.theme));
        for sheet in &book.sheets {
            let header = sheet.rows.get(&HEADER_ROW).map(|r| &r.cells);
            let found: Vec<&str> =
                (0..COLUMNS.len()).map(|i| header.and_then(|h| h.get(&i)).map_or("", |c| c.value.as_str())).collect();
            if found != COLUMNS.iter().map(|(_, h)| *h).collect::<Vec<_>>() {
                return Err(layout_error());
            }
            let data_rows: Vec<u32> = sheet.rows.keys().copied().filter(|r| *r >= FIRST_ROW).collect();
            let mut styles: BTreeMap<usize, String> = BTreeMap::new();
            for r in &data_rows {
                // 每列的数据样式：第一个有样式的行。
                for (col, c) in &sheet.rows[r].cells {
                    styles.entry(*col).or_insert_with(|| c.style.clone());
                }
            }
            let top = sheet
                .rows
                .iter()
                .filter(|(r, _)| **r <= HEADER_ROW)
                .map(|(r, row)| {
                    let cells = row.cells.iter().map(|(c, v)| (c.to_string(), v.clone())).collect();
                    (r.to_string(), TopRow { attrs: row.attrs.clone(), cells })
                })
                .collect();
            let column_styles =
                (0..COLUMNS.len()).map(|i| styles.get(&i).cloned().unwrap_or_else(|| "0".into())).collect();
            template
                .sheets
                .insert(sheet.name.clone(), SheetTemplate { layout: sheet.layout.clone(), styles: column_styles, top });
            let mut info = SheetInfo::default();
            for r in data_rows {
                let cells = &sheet.rows[&r].cells;
                if cells.values().all(|c| c.value.is_empty()) {
                    continue;
                }
                let Some(mut task) = read_task(cells, book.date1904, &mut report)? else {
                    report.bad_rows.push(format!("{}!{r}", sheet.name));
                    continue;
                };
                if COLUMNS.iter().skip(1).all(|(f, _)| task.get(f).unwrap_or_default().is_empty()) {
                    report.placeholders.push(task.id);
                    continue;
                }
                if !seen.insert(task.id) {
                    report.duplicates.push(task.id);
                    continue;
                }
                if !statuses_of(&sheet.name).contains(&task.status.as_str()) {
                    report.mismatch.push(task.id);
                }
                task.extra.insert("order".into(), json!(next_order));
                next_order += 1;
                note(&task, &mut report);
                info.count += 1;
                info.min_id = Some(info.min_id.map_or(task.id, |m| m.min(task.id)));
                info.max_id = Some(info.max_id.map_or(task.id, |m| m.max(task.id)));
                tasks.push(task);
            }
            report.sheets.insert(sheet.name.clone(), info);
        }
    }
    report.total = tasks.len();
    report.blocking = [
        ("duplicates", report.duplicates.is_empty()),
        ("mismatch", report.mismatch.is_empty()),
        ("badRows", report.bad_rows.is_empty()),
    ]
    .iter()
    .filter(|(_, none)| !none)
    .map(|(k, _)| (*k).to_owned())
    .collect();
    Ok(Parsed { tasks, template, report })
}

/// 一行 → 任务；编号认不出时 None。
fn read_task(cells: &BTreeMap<usize, Cell>, date1904: bool, report: &mut Report) -> AppResult<Option<Task>> {
    let mut task = Task::default();
    let (mut marks, mut has_id) = (Map::new(), false);
    for (i, (field, _)) in COLUMNS.iter().enumerate() {
        let blank = Cell::default();
        let c = cells.get(&i).unwrap_or(&blank);
        if c.kind.is_empty() {
            continue;
        }
        let (kind, value) = (c.kind.as_str(), c.value.as_str());
        if *field == "id" {
            let Some(id) = (matches!(kind, "n" | "s") && is_number(value.trim()))
                .then(|| whole(value))
                .flatten()
                .filter(|i| *i > 0)
            else {
                return Ok(None);
            };
            task.id = id;
            has_id = true;
            if kind != "n" || value.trim() != id.to_string() {
                marks.insert("id".into(), json!([kind, value]));
            }
        } else if DATE_FIELDS.contains(field) {
            let iso_tail = |t: &str| matches!(t, "" | "T00:00:00" | "T00:00:00Z" | "T00:00:00.000Z");
            let when = if kind == "n" && is_number(value) && whole(value).is_some() {
                let day = whole(value)
                    .and_then(|s| excel_day(s, date1904))
                    .ok_or_else(|| AppError::new(ErrorCode::TaskImportInvalid))?;
                When::day(day)
            } else if kind == "d"
                && value.get(..10).is_some_and(rules::is_day)
                && iso_tail(value.get(10..).unwrap_or_default())
            {
                report.iso_dates += 1;
                When::day(&value[..10])
            } else {
                marks.insert((*field).into(), json!(kind));
                When::text(value)
            };
            set_when(&mut task, field, when);
        } else {
            task.set(field, value.to_owned());
            if kind != "s" {
                marks.insert((*field).into(), json!(kind));
            }
        }
    }
    if !has_id {
        return Ok(None);
    }
    report.typed += marks.keys().filter(|f| !DATE_FIELDS.contains(&f.as_str())).count();
    task.extra.insert("cells".into(), Value::Object(marks));
    Ok(Some(task))
}

fn set_when(task: &mut Task, field: &str, when: When) {
    match field {
        "start" => task.start = when,
        "due" => task.due = when,
        "end" => task.end = when,
        _ => task.updated = when,
    }
}

fn when_of<'a>(task: &'a Task, field: &str) -> Option<&'a When> {
    match field {
        "start" => Some(&task.start),
        "due" => Some(&task.due),
        "end" => Some(&task.end),
        "updated" => Some(&task.updated),
        _ => None,
    }
}

fn note(task: &Task, report: &mut Report) {
    for (field, label) in COLUMNS.iter().skip(1) {
        let value = task.get(field).unwrap_or_default();
        if value.is_empty() {
            if let Some(n) = report.empty.get_mut(*label) {
                *n = json!(n.as_u64().unwrap_or(0) + 1);
            }
        } else if when_of(task, field).is_some_and(|w| w.text) {
            report.text_dates.push(task.id);
        } else if value != value.trim() {
            report.spaces += 1;
        }
    }
    if let Some(start) = task.start.as_day()
        && [&task.due, &task.end].iter().any(|w| w.as_day().is_some_and(|d| d < start))
    {
        report.date_order.push(task.id);
    }
    if task.end.is_empty() {
        if task.status == DONE {
            report.no_end.done.push(task.id);
        } else if task.status == CANCELED {
            report.no_end.canceled += 1;
        }
    }
}

// 写 ------------------------------------------------------------------------

fn units(text: &str) -> usize {
    text.chars().map(|ch| if u32::from(ch) > 0x2E7F { 2 } else { 1 }).sum()
}

/// 行高：按列宽估算的行数 × 15 + 3，不低于默认行高，不超过 409（与原系统写出的文字相同）。
fn height(values: &[&str], widths: &[f64], base: f64) -> String {
    let mut lines = 1usize;
    for (value, width) in values.iter().zip(widths) {
        if !value.is_empty() && *width != 0.0 {
            let per = (width * 0.95).max(1.0);
            lines = lines.max(value.split('\n').map(|line| ((units(line) as f64 / per).ceil() as usize).max(1)).sum());
        }
    }
    let rows = (lines * 15 + 3) as f64;
    if base >= rows {
        // Python 的 max(float, int) 取到 float 时写成 "20.0"。
        let shown = if base.fract() == 0.0 { format!("{base:.1}") } else { base.to_string() };
        return if base > 409.0 { "409".into() } else { shown };
    }
    (rows as usize).min(409).to_string()
}

fn cell(task: &Task, field: &str, style: &str, marks: &Map<String, Value>) -> Cell {
    let mark = marks.get(field);
    if field == "id" {
        if let Some([k, v]) = mark.and_then(Value::as_array).map(Vec::as_slice) {
            return Cell::new(k.as_str().unwrap_or("n"), v.as_str().unwrap_or_default(), style);
        }
        return Cell::new("n", &task.id.to_string(), style);
    }
    let value = task.get(field).unwrap_or_default();
    if value.is_empty() {
        return Cell::new("", "", style);
    }
    let kind = mark.and_then(Value::as_str).unwrap_or("s");
    if let Some(when) = when_of(task, field) {
        if when.text {
            return Cell::new(if kind != "n" || is_number(value) { kind } else { "s" }, value, style);
        }
        // 日期写成 Excel 序号；不是日期的（不该出现）按文字写，读回时会报出差异。
        return match serial(value) {
            Some(n) => Cell::new("n", &n, style),
            None => Cell::new("s", value, style),
        };
    }
    // 导入后改过：留下的单元格类型不再适合这个值。
    let kind = if kind == "n" && !is_number(value) || kind == "b" && !matches!(value, "0" | "1") { "s" } else { kind };
    Cell::new(kind, value, style)
}

/// 两个工作簿的字节；note 替换标题下那一行（None 时不动）。
pub fn build_books(tasks: &[Task], template: &Template, note: Option<&str>) -> AppResult<Books> {
    let mut sorted: Vec<&Task> = tasks.iter().collect();
    sorted.sort_by_key(|t| (order(t), t.id));
    let mut by_sheet: BTreeMap<&str, Vec<&Task>> = BTreeMap::new();
    for t in sorted {
        by_sheet.entry(rules::sheet_of(&t.status)).or_default().push(t);
    }
    let mut out = Books::new();
    for (name, sheet_names) in BOOKS {
        let mut sheets = Vec::new();
        for sheet_name in sheet_names {
            let tpl = template.sheets.get(*sheet_name).ok_or_else(layout_error)?;
            let (layout, styles) = (&tpl.layout, &tpl.styles);
            let style = |i: usize| styles.get(i).cloned().unwrap_or_else(|| "0".into());
            let mut widths = vec![0.0f64; COLUMNS.len()];
            for col in &layout.cols {
                let num = |k: &str| col.get(k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                for w in widths.iter_mut().take(num("max").min(COLUMNS.len())).skip(num("min").saturating_sub(1)) {
                    *w = col.get("width").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                }
            }
            let mut rows: BTreeMap<u32, Row> = BTreeMap::new();
            for (r, top) in &tpl.top {
                let r: u32 = r.parse().map_err(|_| layout_error())?;
                let mut cells: BTreeMap<usize, Cell> =
                    top.cells.iter().filter_map(|(c, v)| Some((c.parse().ok()?, v.clone()))).collect();
                if let (2, Some(text), Some(first)) = (r, note, cells.get(&0).cloned()) {
                    cells.insert(0, Cell::new("s", text, &first.style));
                }
                rows.insert(r, Row { attrs: top.attrs.clone(), cells });
            }
            let base = layout.row_height.parse::<f64>().ok().filter(|b| *b != 0.0).unwrap_or(15.0);
            let items = by_sheet.get(sheet_name).cloned().unwrap_or_default();
            for (offset, task) in items.iter().enumerate() {
                let marks = marks(task);
                let cells: BTreeMap<usize, Cell> =
                    COLUMNS.iter().enumerate().map(|(i, (f, _))| (i, cell(task, f, &style(i), &marks))).collect();
                let values: Vec<&str> = cells.values().map(|c| c.value.as_str()).collect();
                let attrs = BTreeMap::from([
                    ("ht".to_owned(), height(&values, &widths, base)),
                    ("customHeight".to_owned(), "1".to_owned()),
                ]);
                rows.insert(FIRST_ROW + offset as u32, Row { attrs, cells });
            }
            if items.is_empty() {
                // Excel 的表至少要一行数据：放一个空行，读回时不算任务。
                let cells = (0..COLUMNS.len()).map(|i| (i, Cell::new("", "", &style(i)))).collect();
                rows.insert(FIRST_ROW, Row { attrs: BTreeMap::new(), cells });
            }
            let last = FIRST_ROW + items.len().max(1) as u32 - 1;
            sheets.push(Sheet { name: (*sheet_name).into(), layout: layout.clone(), rows, first: FIRST_ROW, last });
        }
        let styles = template.styles.get(name).cloned().flatten().ok_or_else(layout_error)?;
        let theme = template.themes.get(name).cloned().flatten();
        out.insert(
            name.into(),
            xlsx::write(&sheets, styles.as_bytes(), theme.as_ref().map(String::as_bytes), HEADER_ROW)?,
        );
    }
    Ok(out)
}

// 比较 ------------------------------------------------------------------------

/// 两份任务列表的差异：值、留下的单元格类型、所在工作表、在表中的位置。只给字段名。
pub fn diff_tasks(left: &[Task], right: &[Task]) -> Vec<Diff> {
    let a: BTreeMap<i64, &Task> = left.iter().map(|t| (t.id, t)).collect();
    let b: BTreeMap<i64, &Task> = right.iter().map(|t| (t.id, t)).collect();
    let mut found: Vec<Diff> =
        a.keys().filter(|i| !b.contains_key(i)).map(|i| Diff::new(Some(*i), "missing")).collect();
    found.extend(b.keys().filter(|i| !a.contains_key(i)).map(|i| Diff::new(Some(*i), "extra")));
    for (id, x) in &a {
        let Some(y) = b.get(id) else { continue };
        for (f, _) in COLUMNS.iter().skip(1) {
            if x.get(f) != y.get(f) || when_of(x, f) != when_of(y, f) {
                found.push(Diff::new(Some(*id), *f));
            }
        }
        if marks(x) != marks(y) {
            found.push(Diff::new(Some(*id), "cells"));
        }
    }
    let rank = |tasks: &[Task], sheet: &str| {
        let mut ids: Vec<&Task> = tasks.iter().filter(|t| rules::sheet_of(&t.status) == sheet).collect();
        ids.sort_by_key(|t| (order(t), t.id));
        ids.iter().map(|t| t.id).collect::<Vec<_>>()
    };
    for sheet in SHEETS {
        if rank(left, sheet) != rank(right, sheet) && found.is_empty() {
            found.push(Diff::new(None, format!("order:{sheet}")));
        }
    }
    found
}

/// 版式中要保持的部分（标题、表头、列宽、冻结、验证、条件格式、表名和样式、每列样式）。
fn layout_key(tpl: &SheetTemplate) -> [(&'static str, Value); 8] {
    let l = &tpl.layout;
    let top_cell =
        |r: &str, c: &str| tpl.top.get(r).and_then(|row| row.cells.get(c)).map_or("", |c| c.value.as_str()).to_owned();
    let header: Vec<String> = (0..COLUMNS.len()).map(|i| top_cell(&HEADER_ROW.to_string(), &i.to_string())).collect();
    let cols: Vec<Value> = l.cols.iter().map(|c| json!([c.get("min"), c.get("max"), c.get("width")])).collect();
    let cf: Vec<Value> =
        l.cf.iter()
            .map(|cf| {
                json!([
                    cf.col,
                    cf.rules
                        .iter()
                        .map(|r| json!([r.get("type"), r.get("operator"), r.get("text"), r.get("dxfId")]))
                        .collect::<Vec<_>>()
                ])
            })
            .collect();
    let table = l.table.as_ref().map_or(
        json!({"name": null, "columns": null, "style": null}),
        |t| json!({"name": t.name, "columns": t.columns, "style": t.style}),
    );
    [
        ("title", json!(top_cell("1", "0"))),
        ("header", json!(header)),
        ("cols", json!(cols)),
        ("pane", json!(l.pane)),
        ("dv", json!(l.dv.iter().map(|d| json!([d.col, d.formula])).collect::<Vec<_>>())),
        ("cf", json!(cf)),
        ("table", table),
        ("styles", json!(tpl.styles)),
    ]
}

pub fn diff_layout(left: &Template, right: &Template) -> Vec<Diff> {
    let blank = SheetTemplate::default();
    let mut found = Vec::new();
    for sheet in SHEETS {
        let a = layout_key(left.sheets.get(sheet).unwrap_or(&blank));
        let b = layout_key(right.sheets.get(sheet).unwrap_or(&blank));
        for ((key, x), (_, y)) in a.iter().zip(&b) {
            if x != y {
                found.push(Diff::new(None, format!("layout:{sheet}:{key}")));
            }
        }
    }
    found
}

/// 导出、读回、比较：（工作簿，差异）。
pub fn roundtrip(tasks: &[Task], template: &Template, note: Option<&str>) -> AppResult<(Books, Vec<Diff>)> {
    let books = build_books(tasks, template, note)?;
    let again = parse_books(&books)?;
    if !again.report.blocking.is_empty() {
        return Ok((books, vec![Diff::new(None, "blocking")]));
    }
    let mut diffs = diff_tasks(tasks, &again.tasks);
    diffs.extend(diff_layout(template, &again.template));
    Ok((books, diffs))
}

// JSON ------------------------------------------------------------------------

/// 字段名与表头互换（不认识的原样）。
fn relabel(changes: Option<&Value>, to_label: bool) -> Map<String, Value> {
    let swap = |k: &str| {
        COLUMNS
            .iter()
            .find(|(f, l)| if to_label { *f == k } else { *l == k })
            .map_or(k, |(f, l)| if to_label { l } else { f })
            .to_owned()
    };
    changes
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (swap(k), v.clone())).collect())
        .unwrap_or_default()
}

/// `任务数据.json`：每个任务、它的时间线和关联邮件；可读、可比较。events：（序号，审核状态，事件）。
pub fn build_json(tasks: &[Task], events: &[(i64, String, Value)], links: &[Value]) -> AppResult<Vec<u8>> {
    let mut timeline: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
    for (seq, review, event) in events {
        let mut item = Map::new();
        item.insert("序号".into(), json!(seq));
        item.insert("审核".into(), json!(review));
        for (k, v) in event.as_object().into_iter().flatten().filter(|(k, _)| *k != "task" && *k != "changes") {
            item.insert(k.clone(), v.clone());
        }
        item.insert("变更".into(), Value::Object(relabel(event.get("changes"), true)));
        timeline.entry(event.get("task").and_then(Value::as_i64).unwrap_or(0)).or_default().push(Value::Object(item));
    }
    let mut linked: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
    for link in links {
        let rest: Map<String, Value> = link
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| *k != "task")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        linked.entry(link.get("task").and_then(Value::as_i64).unwrap_or(0)).or_default().push(Value::Object(rest));
    }
    let mut sorted: Vec<&Task> = tasks.iter().collect();
    sorted.sort_by_key(|t| t.id);
    let mut rows = Vec::new();
    for task in sorted {
        let whole_task = serde_json::to_value(task).map_err(|_| AppError::new(ErrorCode::TaskExportFailed))?;
        let mut row: Map<String, Value> = COLUMNS
            .iter()
            .map(|(f, l)| ((*l).to_owned(), whole_task.get(*f).cloned().unwrap_or(Value::Null)))
            .collect();
        row.insert("_内部".into(), json!({"order": order(task), "cells": marks(task)}));
        row.insert("时间线".into(), json!(timeline.remove(&task.id).unwrap_or_default()));
        row.insert("关联邮件".into(), json!(linked.remove(&task.id).unwrap_or_default()));
        rows.push(Value::Object(row));
    }
    let count = |s: &str| tasks.iter().filter(|t| t.status == s).count();
    let open: usize = OPEN_STATUSES.iter().map(|s| count(s)).sum();
    let body = json!({"format": FORMAT, "counts": {"未完成": open, DONE: count(DONE), CANCELED: count(CANCELED), "合计": tasks.len()}, "tasks": rows});
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b" "));
    body.serialize(&mut ser).map_err(|_| AppError::new(ErrorCode::TaskExportFailed))?;
    out.push(b'\n');
    Ok(out)
}

/// 恢复用的事件：（任务编号，审核状态，事件）。
pub type Restored = (Vec<Task>, Vec<(i64, String, Value)>, Vec<Value>);

/// `任务数据.json` → 完整恢复用的（任务，事件，关联）。
pub fn parse_json(data: &[u8]) -> AppResult<Restored> {
    let invalid = || AppError::new(ErrorCode::TaskImportInvalid);
    let body: Value = serde_json::from_slice(data).map_err(|_| invalid())?;
    if body.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(invalid());
    }
    let (mut tasks, mut events, mut links) = (Vec::new(), Vec::new(), Vec::new());
    for row in body.get("tasks").and_then(Value::as_array).ok_or_else(invalid)? {
        let row = row.as_object().ok_or_else(invalid)?;
        let mut fields = Map::new();
        for (f, l) in COLUMNS {
            fields.insert(f.into(), row.get(l).cloned().ok_or_else(invalid)?);
        }
        let inner = row.get("_内部").and_then(Value::as_object).ok_or_else(invalid)?;
        fields.insert("order".into(), inner.get("order").cloned().ok_or_else(invalid)?);
        fields.insert("cells".into(), inner.get("cells").cloned().ok_or_else(invalid)?);
        if !fields["id"].is_i64() {
            return Err(invalid());
        }
        let task: Task = serde_json::from_value(Value::Object(fields)).map_err(|_| invalid())?;
        if !rules::is_status(&task.status) {
            return Err(invalid());
        }
        for item in row.get("时间线").and_then(Value::as_array).into_iter().flatten() {
            let item = item.as_object().ok_or_else(invalid)?;
            let mut event: Map<String, Value> = item
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "序号" | "审核" | "变更"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            event.insert("changes".into(), Value::Object(relabel(item.get("变更"), false)));
            let review = item.get("审核").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("confirmed");
            events.push((task.id, review.to_owned(), Value::Object(event)));
        }
        for link in row.get("关联邮件").and_then(Value::as_array).into_iter().flatten() {
            let mut link = link.as_object().cloned().ok_or_else(invalid)?;
            link.insert("task".into(), json!(task.id));
            links.push(Value::Object(link));
        }
        tasks.push(task);
    }
    Ok((tasks, events, links))
}

// 文件 ------------------------------------------------------------------------

/// Excel 打开文件时留下的 `~$文件名`。
pub fn locked(folder: &Path, names: &[&str]) -> bool {
    names.iter().any(|n| folder.join(format!("~${n}")).exists())
}

/// 杀毒软件、索引或资源管理器预览会短暂占用文件：权限错误时稍等重试。
fn retry<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for wait in RETRY_WAITS_MS {
        match action() {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(wait))
            }
            other => return other,
        }
    }
    action()
}

fn write_synced(path: &Path, data: &[u8], in_place: bool) -> io::Result<()> {
    let mut f = if in_place { OpenOptions::new().write(true).open(path)? } else { File::create(path)? };
    f.write_all(data)?;
    f.set_len(data.len() as u64)?;
    f.sync_all()
}

/// 把写好的副本换到目标上；别的程序开着目标（但允许别人写）时就地写入。
fn put(temp: &Path, target: &Path, data: &[u8]) -> io::Result<()> {
    match retry(|| fs::rename(temp, target)) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied && target.exists() => {
            retry(|| write_synced(target, data, true))?;
            let _ = fs::remove_file(temp);
            Ok(())
        }
        other => other,
    }
}

/// 一起替换文件夹里的文件：先都写在目标旁边；后面的替换失败时把前面已换的放回去。
/// 错误的 category 说明哪一步失败（步骤:错误类型:系统错误号），供导出日志用。
pub fn write_files(folder: &Path, files: &BTreeMap<String, Vec<u8>>) -> AppResult<()> {
    let mut staged: Vec<(&str, PathBuf)> = Vec::new();
    let mut done: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let mut step = "write";
    let result = (|| -> io::Result<()> {
        for (name, data) in files {
            let temp = folder.join(format!("{name}.hongyan-tmp"));
            staged.push((name, temp.clone()));
            retry(|| write_synced(&temp, data, false))?;
        }
        step = "replace";
        for (name, temp) in &staged {
            let target = folder.join(name);
            let before = if target.exists() { Some(fs::read(&target)?) } else { None };
            // 先记下：就地写入中途失败时，这个文件也要放回去。
            done.push((target.clone(), before));
            put(temp, &target, &files[*name])?;
        }
        Ok(())
    })();
    let Err(error) = result else { return Ok(()) };
    for (target, before) in done.iter().rev() {
        let _ = match before {
            None => fs::remove_file(target),
            Some(data) => write_synced(target, data, false),
        };
    }
    for (_, temp) in &staged {
        let _ = fs::remove_file(temp);
    }
    let detail = format!("{step}:{:?}:{}", error.kind(), error.raw_os_error().unwrap_or(0));
    // 文件夹不让新建文件：没有权限（或安全软件）；替换不了：别的程序开着文件。
    let code = match (error.kind(), step) {
        (io::ErrorKind::PermissionDenied, "replace") => ErrorCode::TaskExportInUse,
        (io::ErrorKind::PermissionDenied, _) => ErrorCode::TaskExportDenied,
        _ => ErrorCode::TaskExportFailed,
    };
    Err(AppError::with_category(code, detail))
}
