//! 任务工作簿的读写（原系统 `tasks/xlsx.py`）。
//!
//! 读：每个单元格的（类型，值，样式）和任务表要紧的版式（列宽、冻结窗格、条件格式、数据验证、表名和样式）；
//! 读包用 hy-preview 的 `Package`（有字节预算，防 zip 炸弹）。写：由行和版式生成工作簿，输出确定——
//! 同样的行得到同样的字节（固定的部件顺序和时间戳），任务没变时 git 没有可提交的。
//! 字节与原系统不同（压缩实现不同），迁移后第一次导出会有一次差异。

use hy_core::{AppError, AppResult, ErrorCode};
use hy_preview::package::{Package, parse_xml};
use roxmltree::Node;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};

const M: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const P: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
pub const MAX_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_ROWS: usize = 10000;

/// 属性（按名排序写出：输出确定；XML 属性顺序没有含义）。与原系统存下的版式 JSON 同形。
pub type Attrs = BTreeMap<String, String>;

/// 一个单元格。kind：s 文字、n 数字（原文）、d ISO 日期、b 布尔、e 错误、空串为有样式的空格。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "(String, String, String)", into = "(String, String, String)")]
pub struct Cell {
    pub kind: String,
    pub value: String,
    pub style: String,
}

impl From<(String, String, String)> for Cell {
    fn from((kind, value, style): (String, String, String)) -> Self {
        Self { kind, value, style }
    }
}

impl From<Cell> for (String, String, String) {
    fn from(c: Cell) -> Self {
        (c.kind, c.value, c.style)
    }
}

impl Cell {
    pub fn new(kind: &str, value: &str, style: &str) -> Self {
        Self { kind: kind.into(), value: value.into(), style: style.into() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// 只保留 ht、customHeight。
    pub attrs: Attrs,
    pub cells: BTreeMap<usize, Cell>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Table {
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub name: String,
    #[serde(rename = "displayName", deserialize_with = "hy_core::stored::null_default")]
    pub display_name: String,
    #[serde(rename = "ref", deserialize_with = "hy_core::stored::null_default")]
    pub reference: String,
    pub columns: Vec<String>,
    pub filter: bool,
    pub style: Option<Attrs>,
}

/// 一条条件格式（整列）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conditional {
    pub col: String,
    pub rules: Vec<Attrs>,
}

/// 一条数据验证（整列）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Validation {
    pub col: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub formula: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub cols: Vec<Attrs>,
    /// 只保留 showGridLines、zoomScale。
    pub view: Attrs,
    pub pane: Option<Attrs>,
    #[serde(rename = "rowHeight", deserialize_with = "hy_core::stored::null_default")]
    pub row_height: String,
    pub cf: Vec<Conditional>,
    pub dv: Vec<Validation>,
    pub margins: Option<Attrs>,
    pub table: Option<Table>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sheet {
    pub name: String,
    pub rows: BTreeMap<u32, Row>,
    pub layout: Layout,
    /// 写入时：第一和最后一个数据行（条件格式、验证和表的范围）。
    pub first: u32,
    pub last: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Book {
    pub date1904: bool,
    pub styles: Option<Vec<u8>>,
    pub theme: Option<Vec<u8>>,
    pub sheets: Vec<Sheet>,
}

fn invalid<E>(_: E) -> AppError {
    AppError::new(ErrorCode::TaskImportInvalid)
}

/// 0 → "A"。
pub fn col_name(index: usize) -> String {
    let (mut name, mut n) = (Vec::new(), index + 1);
    while n > 0 {
        let rest = (n - 1) % 26;
        name.push(b'A' + rest as u8);
        n = (n - 1) / 26;
    }
    name.reverse();
    String::from_utf8(name).unwrap_or_default()
}

/// "B12" → 1；不以大写字母开头时 None。
pub fn col_index(reference: &str) -> Option<usize> {
    let letters: Vec<u8> = reference.bytes().take_while(u8::is_ascii_uppercase).collect();
    if letters.is_empty() || letters.len() > 4 {
        return None;
    }
    Some(letters.iter().fold(0usize, |v, c| v * 26 + usize::from(c - b'A' + 1)) - 1)
}

fn is_m(node: &Node<'_, '_>, tag: &str) -> bool {
    node.is_element() && node.tag_name().name() == tag && node.tag_name().namespace() == Some(M)
}

fn child<'a, 'i>(node: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| is_m(n, tag))
}

fn all<'a, 'i>(node: Node<'a, 'i>, tag: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.descendants().filter(move |n| is_m(n, tag))
}

fn attrs(node: Node<'_, '_>) -> Attrs {
    node.attributes().filter(|a| a.namespace().is_none()).map(|a| (a.name().to_owned(), a.value().to_owned())).collect()
}

fn rid<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attribute((R, "id"))
}

/// <si> / <is> 的文字：直接的 <t>，或每个富文本段的 <t>（不要注音）。
fn string(node: Node<'_, '_>) -> String {
    node.children()
        .filter_map(|c| {
            if is_m(&c, "t") {
                Some(c.text().unwrap_or_default().to_owned())
            } else if is_m(&c, "r") {
                Some(child(c, "t").and_then(|t| t.text()).unwrap_or_default().to_owned())
            } else {
                None
            }
        })
        .collect()
}

fn xml(pkg: &mut Package<'_>, part: &str) -> AppResult<String> {
    pkg.xml_text(part).map_err(invalid)
}

/// 读工作簿。坏包、坏 XML、超限：`TASK_IMPORT_INVALID`；工作表部件缺失：`TASK_IMPORT_LAYOUT`。
pub fn read(data: &[u8]) -> AppResult<Book> {
    let mut pkg = Package::open(data).map_err(invalid)?;
    pkg.set_budget(MAX_BYTES);
    let book_xml = xml(&mut pkg, "xl/workbook.xml")?;
    let book = parse_xml(&book_xml).map_err(invalid)?;
    let rels: BTreeMap<String, String> =
        pkg.rels("xl/workbook.xml").map_err(invalid)?.into_iter().map(|(id, (target, _))| (id, target)).collect();
    let mut shared = Vec::new();
    if let Some(sst) = rels.values().find(|t| t.ends_with("sharedStrings.xml"))
        && let Some(text) = pkg.xml_text_opt(sst).map_err(invalid)?
    {
        let doc = parse_xml(&text).map_err(invalid)?;
        shared = all(doc.root_element(), "si").map(string).collect();
    }
    let date1904 = child(book.root_element(), "workbookPr")
        .and_then(|p| p.attribute("date1904"))
        .is_some_and(|v| v == "1" || v == "true");
    let styles = match rels.values().find(|t| t.ends_with("styles.xml")) {
        Some(p) => pkg.read_opt(p).map_err(invalid)?,
        None => None,
    };
    let theme = match rels.values().find(|t| t.contains("theme")) {
        Some(p) => pkg.read_opt(p).map_err(invalid)?,
        None => None,
    };
    let mut sheets = Vec::new();
    for sheet in all(book.root_element(), "sheet") {
        let path = rid(sheet).and_then(|r| rels.get(r)).ok_or_else(|| AppError::new(ErrorCode::TaskImportLayout))?;
        let Some(text) = pkg.xml_text_opt(path).map_err(invalid)? else {
            return Err(AppError::new(ErrorCode::TaskImportLayout));
        };
        sheets.push(read_sheet(&mut pkg, path, &text, sheet.attribute("name").unwrap_or_default(), &shared)?);
    }
    Ok(Book { date1904, styles, theme, sheets })
}

fn read_sheet(pkg: &mut Package<'_>, path: &str, text: &str, name: &str, shared: &[String]) -> AppResult<Sheet> {
    let doc = parse_xml(text).map_err(invalid)?;
    let root = doc.root_element();
    let (mut rows, mut count, mut last_row) = (BTreeMap::new(), 0, 0u32);
    for row in child(root, "sheetData").into_iter().flat_map(|d| d.children()).filter(|n| is_m(n, "row")) {
        count += 1;
        if count > MAX_ROWS {
            return Err(invalid(()));
        }
        let r = match row.attribute("r") {
            Some(v) if !v.is_empty() => v.parse::<u32>().map_err(invalid)?,
            _ => last_row.saturating_add(1),
        };
        last_row = r;
        let (mut cells, mut last_col) = (BTreeMap::new(), None::<usize>);
        for c in row.children().filter(|n| is_m(n, "c")) {
            let col = match c.attribute("r").filter(|v| !v.is_empty()) {
                Some(reference) => col_index(reference).ok_or_else(|| invalid(()))?,
                None => last_col.map_or(0, |l| l + 1),
            };
            last_col = Some(col);
            let style = c.attribute("s").filter(|s| !s.is_empty()).unwrap_or("0");
            let raw = child(c, "v").map(|v| v.text().unwrap_or_default().to_owned());
            let (kind, value) = match c.attribute("t").unwrap_or("n") {
                "s" => match raw {
                    Some(i) => (
                        "s",
                        Some(
                            shared
                                .get(i.trim().parse::<usize>().map_err(invalid)?)
                                .cloned()
                                .ok_or_else(|| invalid(()))?,
                        ),
                    ),
                    None => ("s", None),
                },
                "inlineStr" => ("s", child(c, "is").map(string)),
                "str" => ("s", raw),
                k @ ("n" | "d" | "b" | "e") => (k, raw),
                _ => return Err(invalid(())),
            };
            let cell = match value.filter(|v| !v.is_empty()) {
                Some(v) => Cell::new(kind, &v, style),
                None => Cell::new("", "", style), // 有样式的空格。
            };
            cells.insert(col, cell);
        }
        let attrs = attrs(row).into_iter().filter(|(k, _)| k == "ht" || k == "customHeight").collect();
        rows.insert(r, Row { attrs, cells });
    }
    Ok(Sheet { name: name.into(), rows, layout: layout(pkg, path, root)?, first: 0, last: 0 })
}

fn sqref_col(node: Node<'_, '_>) -> AppResult<String> {
    col_index(node.attribute("sqref").unwrap_or_default()).map(col_name).ok_or_else(|| invalid(()))
}

fn layout(pkg: &mut Package<'_>, path: &str, root: Node<'_, '_>) -> AppResult<Layout> {
    let view = child(root, "sheetViews").and_then(|v| child(v, "sheetView"));
    let mut out = Layout {
        cols: all(root, "col").map(attrs).collect(),
        view: view
            .map(attrs)
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| k == "showGridLines" || k == "zoomScale")
            .collect(),
        pane: view.and_then(|v| child(v, "pane")).map(attrs),
        row_height: child(root, "sheetFormatPr")
            .map_or(Some("15"), |f| f.attribute("defaultRowHeight"))
            .unwrap_or_default()
            .to_owned(),
        cf: Vec::new(),
        dv: Vec::new(),
        margins: child(root, "pageMargins").map(attrs),
        table: None,
    };
    for cf in all(root, "conditionalFormatting") {
        out.cf.push(Conditional { col: sqref_col(cf)?, rules: all(cf, "cfRule").map(attrs).collect() });
    }
    for dv in all(root, "dataValidation") {
        let formula = child(dv, "formula1").and_then(|f| f.text()).unwrap_or_default().to_owned();
        out.dv.push(Validation {
            col: sqref_col(dv)?,
            kind: dv.attribute("type").filter(|t| !t.is_empty()).unwrap_or("list").to_owned(),
            formula,
        });
    }
    let rels = pkg.rels(path).map_err(invalid)?;
    for part in all(root, "tablePart") {
        let Some((target, _)) = rid(part).and_then(|r| rels.get(r)) else { continue };
        let Some(text) = pkg.xml_text_opt(target).map_err(invalid)? else { continue };
        let doc = parse_xml(&text).map_err(invalid)?;
        let t = doc.root_element();
        out.table = Some(Table {
            name: t.attribute("name").unwrap_or_default().into(),
            display_name: t.attribute("displayName").unwrap_or_default().into(),
            reference: t.attribute("ref").unwrap_or_default().into(),
            columns: all(t, "tableColumn").map(|c| c.attribute("name").unwrap_or_default().to_owned()).collect(),
            filter: child(t, "autoFilter").is_some(),
            style: child(t, "tableStyleInfo").map(attrs),
        });
        break;
    }
    Ok(out)
}

// 写 ------------------------------------------------------------------------
fn x(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\r', "&#13;")
}

fn a(value: &str) -> String {
    x(value).replace('"', "&quot;").replace('\n', "&#10;").replace('\t', "&#9;")
}

fn attr_text(attrs: &Attrs) -> String {
    attrs.iter().map(|(k, v)| format!(" {k}=\"{}\"", a(v))).collect()
}

fn cell(reference: &str, c: &Cell) -> String {
    let s = if c.style.is_empty() || c.style == "0" { String::new() } else { format!(" s=\"{}\"", c.style) };
    match c.kind.as_str() {
        "s" => {
            let space =
                if c.value != c.value.trim() || c.value.contains('\n') { " xml:space=\"preserve\"" } else { "" };
            format!("<c r=\"{reference}\"{s} t=\"inlineStr\"><is><t{space}>{}</t></is></c>", x(&c.value))
        }
        "n" | "b" | "e" | "d" => {
            let t = if c.kind == "n" { String::new() } else { format!(" t=\"{}\"", c.kind) };
            format!("<c r=\"{reference}\"{s}{t}><v>{}</v></c>", x(&c.value))
        }
        _ => format!("<c r=\"{reference}\"{s}/>"),
    }
}

fn row(r: u32, row: &Row) -> String {
    let body: String = row.cells.iter().map(|(c, v)| cell(&format!("{}{r}", col_name(*c)), v)).collect();
    format!("<row r=\"{r}\"{}>{body}</row>", attr_text(&row.attrs))
}

fn worksheet(sheet: &Sheet, table_rid: Option<&str>) -> String {
    let (l, first, last) = (&sheet.layout, sheet.first, sheet.last);
    let width = l.table.as_ref().map_or(1, |t| t.columns.len().max(1));
    let bottom = last.max(sheet.rows.keys().next_back().copied().unwrap_or(1));
    let mut out = vec![
        HEAD.to_owned(),
        format!("<worksheet xmlns=\"{M}\" xmlns:r=\"{R}\">"),
        format!("<dimension ref=\"A1:{}{bottom}\"/>", col_name(width - 1)),
    ];
    let pane = l.pane.as_ref().map(|p| format!("<pane{}/>", attr_text(p))).unwrap_or_default();
    out.push(format!(
        "<sheetViews><sheetView{} workbookViewId=\"0\">{pane}</sheetView></sheetViews>",
        attr_text(&l.view)
    ));
    out.push(format!(
        "<sheetFormatPr defaultRowHeight=\"{}\"/>",
        a(if l.row_height.is_empty() { "15" } else { &l.row_height })
    ));
    if !l.cols.is_empty() {
        out.push(format!(
            "<cols>{}</cols>",
            l.cols.iter().map(|c| format!("<col{}/>", attr_text(c))).collect::<String>()
        ));
    }
    out.push(format!("<sheetData>{}</sheetData>", sheet.rows.iter().map(|(r, v)| row(*r, v)).collect::<String>()));
    for cf in &l.cf {
        let rules: String = cf
            .rules
            .iter()
            .map(|rule| {
                let text = rule.get("text");
                let contains = rule.get("type").is_some_and(|v| v == "containsText");
                let formula = match text.filter(|_| contains) {
                    Some(t) => format!("<formula>NOT(ISERROR(SEARCH(\"{}\",{}{first})))</formula>", x(t), cf.col),
                    None => String::new(),
                };
                format!("<cfRule{}>{formula}</cfRule>", attr_text(rule))
            })
            .collect();
        out.push(format!(
            "<conditionalFormatting sqref=\"{c}{first}:{c}{last}\">{rules}</conditionalFormatting>",
            c = cf.col
        ));
    }
    if !l.dv.is_empty() {
        let items: String = l
            .dv
            .iter()
            .map(|dv| {
                format!(
                    "<dataValidation type=\"{}\" allowBlank=\"1\" sqref=\"{c}{first}:{c}{last}\"><formula1>{}</formula1></dataValidation>",
                    a(&dv.kind),
                    x(&dv.formula),
                    c = dv.col
                )
            })
            .collect();
        out.push(format!("<dataValidations count=\"{}\">{items}</dataValidations>", l.dv.len()));
    }
    if let Some(m) = &l.margins {
        out.push(format!("<pageMargins{}/>", attr_text(m)));
    }
    if let Some(rid) = table_rid {
        out.push(format!("<tableParts count=\"1\"><tablePart r:id=\"{rid}\"/></tableParts>"));
    }
    out.push("</worksheet>".into());
    out.concat()
}

fn table(t: &Table, number: usize, header_row: u32, last: u32) -> String {
    let reference = format!("A{header_row}:{}{last}", col_name(t.columns.len().max(1) - 1));
    let columns: String = t
        .columns
        .iter()
        .enumerate()
        .map(|(i, name)| format!("<tableColumn id=\"{}\" name=\"{}\"/>", i + 1, a(name)))
        .collect();
    let style = t.style.as_ref().map(|s| format!("<tableStyleInfo{}/>", attr_text(s))).unwrap_or_default();
    let filter = if t.filter { format!("<autoFilter ref=\"{reference}\"/>") } else { String::new() };
    let display = if t.display_name.is_empty() { &t.name } else { &t.display_name };
    format!(
        "{HEAD}<table xmlns=\"{M}\" id=\"{number}\" name=\"{}\" displayName=\"{}\" ref=\"{reference}\" headerRowCount=\"1\" totalsRowShown=\"0\">{filter}<tableColumns count=\"{}\">{columns}</tableColumns>{style}</table>",
        a(&t.name),
        a(display),
        t.columns.len()
    )
}

/// 由工作表、样式和主题生成 xlsx 字节（确定的输出）。
pub fn write(sheets: &[Sheet], styles: &[u8], theme: Option<&[u8]>, header_row: u32) -> AppResult<Vec<u8>> {
    let mut parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut ct = vec![
        HEAD.to_owned(),
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>".to_owned(),
    ];
    let mut book_rels = vec![HEAD.to_owned(), format!("<Relationships xmlns=\"{P}\">")];
    let (mut entries, mut table_number) = (Vec::new(), 0);
    for (i, sheet) in sheets.iter().enumerate().map(|(i, s)| (i + 1, s)) {
        let mut rid = None;
        if let Some(t) = &sheet.layout.table {
            table_number += 1;
            rid = Some("rId1");
            parts.insert(
                format!("xl/tables/table{table_number}.xml"),
                table(t, table_number, header_row, sheet.last).into_bytes(),
            );
            parts.insert(
                format!("xl/worksheets/_rels/sheet{i}.xml.rels"),
                format!("{HEAD}<Relationships xmlns=\"{P}\"><Relationship Id=\"rId1\" Type=\"{R}/table\" Target=\"../tables/table{table_number}.xml\"/></Relationships>").into_bytes(),
            );
            ct.push(format!("<Override PartName=\"/xl/tables/table{table_number}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml\"/>"));
        }
        parts.insert(format!("xl/worksheets/sheet{i}.xml"), worksheet(sheet, rid).into_bytes());
        ct.push(format!("<Override PartName=\"/xl/worksheets/sheet{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"));
        book_rels
            .push(format!("<Relationship Id=\"rId{i}\" Type=\"{R}/worksheet\" Target=\"worksheets/sheet{i}.xml\"/>"));
        entries.push(format!("<sheet name=\"{}\" sheetId=\"{i}\" r:id=\"rId{i}\"/>", a(&sheet.name)));
    }
    let n = sheets.len();
    book_rels.push(format!("<Relationship Id=\"rId{}\" Type=\"{R}/styles\" Target=\"styles.xml\"/>", n + 1));
    if let Some(theme) = theme {
        book_rels.push(format!("<Relationship Id=\"rId{}\" Type=\"{R}/theme\" Target=\"theme/theme1.xml\"/>", n + 2));
        ct.push("<Override PartName=\"/xl/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>".into());
        parts.insert("xl/theme/theme1.xml".into(), theme.to_vec());
    }
    book_rels.push("</Relationships>".into());
    ct.push("</Types>".into());
    let fixed: [(&str, Vec<u8>); 5] = [
        ("[Content_Types].xml", ct.concat().into_bytes()),
        ("_rels/.rels", format!("{HEAD}<Relationships xmlns=\"{P}\"><Relationship Id=\"rId1\" Type=\"{R}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>").into_bytes()),
        ("xl/workbook.xml", format!("{HEAD}<workbook xmlns=\"{M}\" xmlns:r=\"{R}\"><sheets>{}</sheets></workbook>", entries.concat()).into_bytes()),
        ("xl/_rels/workbook.xml.rels", book_rels.concat().into_bytes()),
        ("xl/styles.xml", styles.to_vec()),
    ];
    let failed = |_| AppError::new(ErrorCode::TaskRoundtripFailed);
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default());
    for (name, data) in fixed.iter().map(|(n, d)| (*n, d)).chain(parts.iter().map(|(n, d)| (n.as_str(), d))) {
        zip.start_file(name, options).map_err(failed)?;
        zip.write_all(data).map_err(|_| AppError::new(ErrorCode::TaskRoundtripFailed))?;
    }
    Ok(zip.finish().map_err(failed)?.into_inner())
}
