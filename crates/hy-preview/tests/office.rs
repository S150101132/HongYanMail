//! Office 与 SVG 预览基线（对应原 tests/test_attachment_viewer.py::OfficeReaderTest）。

use hy_preview::xlsx::format_number;
use hy_preview::{OfficeError, Package, SHEET_ROWS, docx_html, pptx_html, sanitize_svg, xlsx_sheets};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

const TINY_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\rIDATx\x9cc\xf8\xcf\xc0\xf0\x1f\x00\x05\x00\x01\xff\xa7\xc1\x9b\xb7\x00\x00\x00\x00IEND\xaeB`\x82";

fn make_zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for &(name, data) in parts {
        writer.start_file(name, opts).unwrap_or_else(|e| panic!("{e}"));
        writer.write_all(data).unwrap_or_else(|e| panic!("{e}"));
    }
    writer.finish().unwrap_or_else(|e| panic!("{e}")).into_inner()
}

fn make_package(parts: &[(&str, &[u8])], types: &[(&str, &str)], main: &str) -> Vec<u8> {
    let mut ct = format!(
        r#"{XML}<Types xmlns="{CT}"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/>"#
    );
    for &(name, kind) in types {
        let _ = write!(ct, r#"<Override PartName="/{name}" ContentType="{kind}"/>"#);
    }
    ct.push_str("</Types>");
    let root_rels = format!(
        r#"{XML}<Relationships xmlns="{REL}"><Relationship Id="rId1" Type="{R}/officeDocument" Target="{main}"/></Relationships>"#
    );
    let mut all: Vec<(&str, &[u8])> = Vec::with_capacity(parts.len() + 2);
    all.push(("[Content_Types].xml", ct.as_bytes()));
    all.push(("_rels/.rels", root_rels.as_bytes()));
    all.extend_from_slice(parts);
    make_zip(&all)
}

fn make_rels(items: &[(&str, &str, &str, bool)]) -> String {
    let mut out = format!(r#"{XML}<Relationships xmlns="{REL}">"#);
    for &(rid, kind, target, external) in items {
        let ext = if external { r#" TargetMode="External""# } else { "" };
        let _ = write!(out, r#"<Relationship Id="{rid}" Type="{R}/{kind}" Target="{target}"{ext}/>"#);
    }
    out.push_str("</Relationships>");
    out
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn demo_xlsx() -> Vec<u8> {
    const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let strings = [
        "支持需求清单（合成演示数据）",
        "序号",
        "需求",
        "负责人",
        "截止日期",
        "工时",
        "完成度",
        "服务器迁移",
        "张晓明",
        "邮件归档",
        "李华",
        "证书更新",
        "王芳",
        "合计",
        "汇总",
        "项目",
        "状态",
        "进行中",
    ];
    let idx: HashMap<&str, usize> = strings.iter().enumerate().map(|(i, &t)| (t, i)).collect();
    let cs = |r: &str, text: &str, style: usize| -> String {
        let s_attr = if style > 0 { format!(r#" s="{style}""#) } else { String::new() };
        format!(r#"<c r="{r}" t="s"{s_attr}><v>{}</v></c>"#, idx[text])
    };
    let cn = |r: &str, val: &str, style: usize| -> String {
        let s_attr = if style > 0 { format!(r#" s="{style}""#) } else { String::new() };
        format!(r#"<c r="{r}"{s_attr}><v>{val}</v></c>"#)
    };
    let mut rows = vec![
        vec![cs("A1", "支持需求清单（合成演示数据）", 0)],
        vec![
            cs("A2", "序号", 0),
            cs("B2", "需求", 0),
            cs("C2", "负责人", 0),
            cs("D2", "截止日期", 0),
            cs("E2", "工时", 0),
            cs("F2", "完成度", 0),
        ],
    ];
    let data = [
        ("服务器迁移", "张晓明", "46315", "32.5", "0.8"),
        ("邮件归档", "李华", "46322", "12", "0.35"),
        ("证书更新", "王芳", "46330", "6.25", "1"),
    ];
    for (i, &(need, who, day, hours, done)) in data.iter().enumerate() {
        let r = i + 3;
        rows.push(vec![
            cn(&format!("A{r}"), &(i + 1).to_string(), 0),
            cs(&format!("B{r}"), need, 0),
            cs(&format!("C{r}"), who, 0),
            cn(&format!("D{r}"), day, 1),
            cn(&format!("E{r}"), hours, 2),
            cn(&format!("F{r}"), done, 3),
        ]);
    }
    rows.push(vec![cs("D6", "合计", 0), r#"<c r="E6" s="2"><f>SUM(E3:E5)</f><v>50.75</v></c>"#.to_owned()]);
    let mut sheet1 = format!(
        r#"{XML}<worksheet xmlns="{S}"><cols><col min="2" max="2" width="18" customWidth="1"/><col min="4" max="4" width="12" customWidth="1"/></cols><sheetData>"#
    );
    for (i, row) in rows.iter().enumerate() {
        let _ = write!(sheet1, r#"<row r="{}">{}</row>"#, i + 1, row.concat());
    }
    sheet1.push_str(r#"</sheetData><mergeCells count="1"><mergeCell ref="A1:F1"/></mergeCells></worksheet>"#);

    let sheet2 = format!(
        r#"{XML}<worksheet xmlns="{S}"><sheetData><row r="1">{}{}</row><row r="2">{}<c r="B2" t="inlineStr"><is><t>进行中</t></is></c></row><row r="3"><c r="A3" t="b"><v>1</v></c><c r="B3" t="e"><v>#DIV/0!</v></c></row></sheetData></worksheet>"#,
        cs("A1", "项目", 0),
        cs("B1", "状态", 0),
        cs("A2", "服务器迁移", 0),
    );
    let styles = format!(
        r#"{XML}<styleSheet xmlns="{S}"><numFmts count="1"><numFmt numFmtId="164" formatCode="yyyy/m/d"/></numFmts><cellXfs count="4"><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="2"/><xf numFmtId="9"/></cellXfs></styleSheet>"#
    );
    let mut shared = format!(r#"{XML}<sst xmlns="{S}" count="{}" uniqueCount="{}">"#, strings.len(), strings.len());
    for t in &strings {
        let _ = write!(shared, "<si><t>{}</t></si>", xml_escape(t));
    }
    shared.push_str("</sst>");
    let book = format!(
        r#"{XML}<workbook xmlns="{S}" xmlns:r="{R}"><sheets><sheet name="需求" sheetId="1" r:id="rId1"/><sheet name="隐藏" sheetId="3" state="hidden" r:id="rId4"/><sheet name="汇总" sheetId="2" r:id="rId2"/></sheets></workbook>"#
    );
    let rels = make_rels(&[
        ("rId1", "worksheet", "worksheets/sheet1.xml", false),
        ("rId2", "worksheet", "worksheets/sheet2.xml", false),
        ("rId4", "worksheet", "worksheets/sheet3.xml", false),
        ("rId3", "styles", "styles.xml", false),
        ("rId5", "sharedStrings", "sharedStrings.xml", false),
    ]);
    let ml = "application/vnd.openxmlformats-officedocument.spreadsheetml.";
    let (ct_main, ct_ws, ct_st, ct_ss) = (
        format!("{ml}sheet.main+xml"),
        format!("{ml}worksheet+xml"),
        format!("{ml}styles+xml"),
        format!("{ml}sharedStrings+xml"),
    );
    make_package(
        &[
            ("xl/workbook.xml", book.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet1.as_bytes()),
            ("xl/worksheets/sheet2.xml", sheet2.as_bytes()),
            ("xl/worksheets/sheet3.xml", sheet2.as_bytes()),
            ("xl/styles.xml", styles.as_bytes()),
            ("xl/sharedStrings.xml", shared.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ],
        &[
            ("xl/workbook.xml", &ct_main),
            ("xl/worksheets/sheet1.xml", &ct_ws),
            ("xl/worksheets/sheet2.xml", &ct_ws),
            ("xl/worksheets/sheet3.xml", &ct_ws),
            ("xl/styles.xml", &ct_st),
            ("xl/sharedStrings.xml", &ct_ss),
        ],
        "xl/workbook.xml",
    )
}

fn big_workbook(rows: usize, cols: usize) -> Vec<u8> {
    const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let mut sheet = format!(r#"{XML}<worksheet xmlns="{S}"><sheetData>"#);
    for r in 1..=rows {
        let _ = write!(sheet, r#"<row r="{r}">"#);
        for c in 0..cols {
            let col_ch = char::from(b'A' + c as u8);
            if c.is_multiple_of(3) {
                let _ = write!(sheet, r#"<c r="{col_ch}{r}" t="s"><v>{}</v></c>"#, (r + c) % 200);
            } else {
                let _ = write!(sheet, r#"<c r="{col_ch}{r}"><v>{}</v></c>"#, r as f64 * 1.5 + c as f64);
            }
        }
        sheet.push_str("</row>");
    }
    sheet.push_str("</sheetData></worksheet>");
    let mut shared = format!(r#"{XML}<sst xmlns="{S}">"#);
    for i in 0..200 {
        let _ = write!(shared, "<si><t>项目{i}</t></si>");
    }
    shared.push_str("</sst>");
    let book = format!(
        r#"{XML}<workbook xmlns="{S}" xmlns:r="{R}"><sheets><sheet name="大表" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = make_rels(&[
        ("rId1", "worksheet", "worksheets/sheet1.xml", false),
        ("rId2", "sharedStrings", "sharedStrings.xml", false),
    ]);
    make_package(
        &[
            ("xl/workbook.xml", book.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            ("xl/sharedStrings.xml", shared.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ],
        &[("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml")],
        "xl/workbook.xml",
    )
}

fn demo_docx(picture: Option<&[u8]>) -> Vec<u8> {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
    const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";

    let p = |body: &str, ppr: &str| -> String {
        if ppr.is_empty() { format!("<w:p>{body}</w:p>") } else { format!("<w:p><w:pPr>{ppr}</w:pPr>{body}</w:p>") }
    };
    let r = |text: &str, rpr: &str| -> String {
        let esc = xml_escape(text);
        if rpr.is_empty() {
            format!(r#"<w:r><w:t xml:space="preserve">{esc}</w:t></w:r>"#)
        } else {
            format!(r#"<w:r><w:rPr>{rpr}</w:rPr><w:t xml:space="preserve">{esc}</w:t></w:r>"#)
        }
    };
    let item = |text: &str| p(&r(text, ""), r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#);
    let cell = |text: &str, pr: &str| -> String {
        let inner = p(&r(text, ""), "");
        if pr.is_empty() {
            format!("<w:tc>{inner}</w:tc>")
        } else {
            format!("<w:tc><w:tcPr>{pr}</w:tcPr>{inner}</w:tc>")
        }
    };
    let drawing = format!(
        r#"<w:r><w:drawing><wp:inline><wp:extent cx="1905000" cy="1190625"/><a:graphic><a:graphicData uri="{PIC}"><pic:pic><pic:blipFill><a:blip r:embed="rId9"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    );
    let body = [
        p(&r("设计评审纪要（合成演示数据）", ""), r#"<w:pStyle w:val="1"/>"#),
        p(&[r("会议时间：", ""), r("2026 年 10 月 20 日", "<w:b/>"), r("，地点：研发中心。", "")].concat(), ""),
        p(
            &[
                r("结论：", r#"<w:b/><w:color w:val="C00000"/>"#),
                r("方案通过，", "<w:i/>"),
                r("细节见下表。", r#"<w:u w:val="single"/>"#),
            ]
            .concat(),
            "",
        ),
        p(&r("待办事项", ""), r#"<w:pStyle w:val="2"/>"#),
        item("完成服务器迁移"),
        item("更新签名证书"),
        item("整理邮件归档"),
        p(
            &format!(
                r#"<w:hyperlink r:id="rId8">{}</w:hyperlink>"#,
                r("项目说明（外部链接）", r#"<w:color w:val="0563C1"/><w:u w:val="single"/>"#)
            ),
            "",
        ),
        format!(
            "<w:tbl><w:tblGrid><w:gridCol/><w:gridCol/><w:gridCol/></w:tblGrid><w:tr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr><w:tr>{}</w:tr></w:tbl>",
            cell("事项", ""),
            cell("负责人", ""),
            cell("状态", ""),
            cell("服务器迁移", r#"<w:vMerge w:val="restart"/>"#),
            cell("张晓明", ""),
            cell("进行中", ""),
            cell("", "<w:vMerge/>"),
            cell("李华", ""),
            cell("待开始", ""),
            cell("合计 3 项", r#"<w:gridSpan w:val="3"/>"#),
        ),
        if picture.is_some() { p(&drawing, r#"<w:jc w:val="center"/>"#) } else { String::new() },
        p(
            &[
                r("H", ""),
                r("2", r#"<w:vertAlign w:val="subscript"/>"#),
                r("O 与 E=mc", ""),
                r("2", r#"<w:vertAlign w:val="superscript"/>"#),
            ]
            .concat(),
            "",
        ),
    ]
    .concat();

    let document = format!(
        r#"{XML}<w:document xmlns:w="{W}" xmlns:r="{R}" xmlns:a="{A}" xmlns:wp="{WP}" xmlns:pic="{PIC}"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    let styles = format!(
        r#"{XML}<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:styleId="1"><w:name w:val="heading 1"/></w:style><w:style w:type="paragraph" w:styleId="2"><w:name w:val="heading 2"/><w:basedOn w:val="1"/></w:style></w:styles>"#
    );
    let numbering = format!(
        r#"{XML}<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let mut rel_items = vec![
        ("rId1", "styles", "styles.xml", false),
        ("rId2", "numbering", "numbering.xml", false),
        ("rId8", "hyperlink", "https://example.invalid/project", true),
    ];
    if picture.is_some() {
        rel_items.push(("rId9", "image", "media/image1.png", false));
    }
    let rels = make_rels(&rel_items);
    let mut parts: Vec<(&str, &[u8])> = vec![
        ("word/document.xml", document.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
        ("word/numbering.xml", numbering.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ];
    if let Some(pic) = picture {
        parts.push(("word/media/image1.png", pic));
    }
    let wml = "application/vnd.openxmlformats-officedocument.wordprocessingml.";
    let (ct_doc, ct_st, ct_num) =
        (format!("{wml}document.main+xml"), format!("{wml}styles+xml"), format!("{wml}numbering+xml"));
    make_package(
        &parts,
        &[("word/document.xml", &ct_doc), ("word/styles.xml", &ct_st), ("word/numbering.xml", &ct_num)],
        "word/document.xml",
    )
}

fn demo_pptx() -> Vec<u8> {
    const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
    const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

    let para = |text: &str, lvl: usize| -> String {
        let ppr = if lvl > 0 { format!(r#"<a:pPr lvl="{lvl}"/>"#) } else { String::new() };
        format!("<a:p>{ppr}<a:r><a:t>{}</a:t></a:r></a:p>", xml_escape(text))
    };
    let shape = |paras: &[String], ph: &str| -> String {
        let ph_el = if ph.is_empty() { String::new() } else { format!(r#"<p:ph type="{ph}"/>"#) };
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="s"/><p:cNvSpPr/><p:nvPr>{ph_el}</p:nvPr></p:nvSpPr><p:txBody>{}</p:txBody></p:sp>"#,
            paras.concat()
        )
    };
    let slide = |shapes: &str| -> String {
        format!(
            r#"{XML}<p:sld xmlns:p="{P}" xmlns:a="{A}" xmlns:r="{R}"><p:cSld><p:spTree>{shapes}</p:spTree></p:cSld></p:sld>"#
        )
    };
    let table = format!(
        "<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody>{}</a:txBody></a:tc><a:tc><a:txBody>{}</a:txBody></a:tc></a:tr><a:tr><a:tc><a:txBody>{}</a:txBody></a:tc><a:tc><a:txBody>{}</a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>",
        para("阶段", 0),
        para("时间", 0),
        para("联调", 0),
        para("11 月", 0),
    );
    let s1 = slide(&format!(
        "{}{}",
        shape(&[para("鸿雁项目周报", 0)], "ctrTitle"),
        shape(&[para("合成演示数据 · 2026 年 10 月", 0)], ""),
    ));
    let s2 = slide(&format!(
        "{}{}{table}",
        shape(&[para("本周进展", 0)], "title"),
        shape(&[para("完成附件预览", 0), para("Word、Excel、PPT", 1), para("准备打包测试", 0)], ""),
    ));
    let pres = format!(
        r#"{XML}<p:presentation xmlns:p="{P}" xmlns:r="{R}"><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId3"/></p:sldIdLst></p:presentation>"#
    );
    let rels =
        make_rels(&[("rId2", "slide", "slides/slide1.xml", false), ("rId3", "slide", "slides/slide2.xml", false)]);
    let pml = "application/vnd.openxmlformats-officedocument.presentationml.";
    let (ct_pres, ct_sld) = (format!("{pml}presentation.main+xml"), format!("{pml}slide+xml"));
    make_package(
        &[
            ("ppt/presentation.xml", pres.as_bytes()),
            ("ppt/slides/slide1.xml", s1.as_bytes()),
            ("ppt/slides/slide2.xml", s2.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", rels.as_bytes()),
        ],
        &[("ppt/presentation.xml", &ct_pres), ("ppt/slides/slide1.xml", &ct_sld), ("ppt/slides/slide2.xml", &ct_sld)],
        "ppt/presentation.xml",
    )
}

fn demo_svg() -> &'static [u8] {
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="120" viewBox="0 0 240 120" onload="alert(1)"><script>alert(2)</script><rect width="240" height="120" rx="12" fill="#2563eb"/><circle cx="60" cy="60" r="36" fill="#fff"/><image href="https://example.invalid/x.png" width="10" height="10"/><rect x="120" y="36" width="90" height="48" rx="8" fill="#93c5fd"/></svg>"##
}

#[test]
fn workbook_sheets() {
    let sheets = xlsx_sheets(&demo_xlsx()).unwrap_or_else(|e| panic!("{e}"));
    let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["需求", "汇总"]);
    let first = &sheets[0];
    assert_eq!((first.rows, first.cols, first.truncated), (6, 6, false));
    for text in [r#"colspan="6">支持需求清单"#, "2026-10-20", "32.50", "80%", "100%", "50.75", "<th>F</th>"] {
        assert!(first.html.contains(text), "missing {text} in {}", first.html);
    }
    assert!(sheets[1].html.contains("TRUE"));
    assert!(sheets[1].html.contains("#DIV/0!"));
    assert!(sheets[1].html.contains("进行中"));

    // 确认序列化后的 JSON 字段名与前端契约一致（无 note 时省略）。
    let json = serde_json::to_value(first).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(json["name"], "需求");
    assert_eq!(json["rows"], 6);
    assert_eq!(json["cols"], 6);
    assert_eq!(json["truncated"], false);
    assert!(json.get("note").is_none());
}

#[test]
fn big_sheets_are_cut() {
    let sheets = xlsx_sheets(&big_workbook(SHEET_ROWS + 5, 3)).unwrap_or_else(|e| panic!("{e}"));
    let sheet = &sheets[0];
    assert_eq!((sheet.rows, sheet.cols, sheet.truncated), (SHEET_ROWS, 3, true));
    assert!(sheet.html.contains(&format!("<th>{SHEET_ROWS}</th>")));
}

#[test]
fn number_formats() {
    assert_eq!(format_number("45123.5", "yyyy/m/d h:mm", true, false), "2023-07-16 12:00");
    assert_eq!(format_number("0.75", "h:mm", true, false), "18:00");
    assert_eq!(format_number("1", "yyyy-mm-dd", true, true), "1904-01-02");
    assert_eq!(format_number("1234567.891", "#,##0.00", false, false), "1,234,567.89");
    assert_eq!(format_number("0.30000000000000004", "", false, false), "0.3");
    assert_eq!(format_number("12", "\"¥\"#,##0", false, false), "¥12");
    assert_eq!(format_number("abc", "", false, false), "abc");
}

#[test]
fn sheet_text_is_escaped() {
    const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let wb = format!(r#"<workbook xmlns="{S}" xmlns:r="r"><sheets><sheet name="a" r:id="rId1"/></sheets></workbook>"#);
    let rels = r#"<Relationships><Relationship Id="rId1" Type="x/worksheet" Target="s.xml"/></Relationships>"#;
    let ws = format!(
        r#"<worksheet xmlns="{S}"><sheetData><row><c t="inlineStr"><is><t>&lt;script&gt;x&lt;/script&gt;</t></is></c><c t="str"><v>&lt;b&gt;</v></c></row></sheetData></worksheet>"#
    );
    let book = make_zip(&[
        ("xl/workbook.xml", wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/s.xml", ws.as_bytes()),
    ]);
    let html = &xlsx_sheets(&book).unwrap_or_else(|e| panic!("{e}"))[0].html;
    assert!(!html.contains("<script>"));
    assert!(html.contains("&lt;script&gt;"));
    assert!(html.contains("<th>B</th>"));
}

#[test]
fn word_document() {
    let doc = docx_html(&demo_docx(Some(TINY_PNG))).unwrap_or_else(|e| panic!("{e}"));
    assert!(!doc.truncated);
    for text in [
        "<h1>设计评审纪要",
        "<h2>待办事项",
        "1.\u{2002}完成服务器迁移",
        "3.\u{2002}整理邮件归档",
        "<b>2026 年 10 月 20 日</b>",
        "color:#C00000",
        r#"rowspan="2""#,
        r#"colspan="3""#,
        r#"href="https://example.invalid/project""#,
        "<sub>2</sub>",
        "text-align:center",
    ] {
        assert!(doc.html.contains(text), "missing {text} in {}", doc.html);
    }
    assert_eq!(doc.images.len(), 1);
    let first_kind = doc.images.values().next().map(|(k, _)| k.as_str());
    assert_eq!(first_kind, Some("image/png"));
}

#[test]
fn slides() {
    let doc = pptx_html(&demo_pptx()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(doc.html.matches(r#"<section class="slide">"#).count(), 2);
    let pos_title = doc.html.find("鸿雁项目周报").unwrap_or_else(|| panic!("missing slide 1 title"));
    let pos_second = doc.html.find("本周进展").unwrap_or_else(|| panic!("missing slide 2 title"));
    assert!(pos_title < pos_second);
    assert!(doc.html.contains("<h2>本周进展</h2>"));
    assert!(doc.html.contains("margin-left:1.5em"));
    assert!(doc.html.contains("<td><p>联调</p></td>"));
}

#[test]
fn bad_packages_are_refused() {
    let other_zip = make_zip(&[("other.xml", b"<x/>")]);
    let broken_xml = make_zip(&[("word/document.xml", b"<w:document")]);
    let samples: [&[u8]; 4] = [b"PK\x03\x04 broken", b"\xd0\xcf\x11\xe0 encrypted or legacy", &other_zip, &broken_xml];
    for data in samples {
        assert!(xlsx_sheets(data).is_err());
        assert!(docx_html(data).is_err());
        assert!(pptx_html(data).is_err());
    }
    let big = make_zip(&[("big.xml", &[b'x'; 100])]);
    let mut pkg = Package::open(&big).unwrap_or_else(|e| panic!("{e}"));
    pkg.set_budget(50);
    assert_eq!(pkg.read("big.xml"), Err(OfficeError::TooLarge));
}

#[test]
fn svg_is_sanitised() {
    let svg = sanitize_svg(demo_svg()).unwrap_or_else(|e| panic!("{e}"));
    for bad in ["script", "onload", "alert", "example.invalid"] {
        assert!(!svg.contains(bad), "unexpected {bad} in {svg}");
    }
    assert!(svg.contains("<rect"));
    assert_eq!(sanitize_svg(b"<html>not svg</html>"), Err(OfficeError::NotSvg));

    // DTD 实体声明被 roxmltree 拒绝，外部 url() 与 @import 被清除，片段引用 url(#g) 保留。
    assert_eq!(sanitize_svg(br#"<!DOCTYPE svg [<!ENTITY x "y">]><svg/>"#), Err(OfficeError::Damaged));
    let styled = sanitize_svg(
        br##"<svg xmlns="http://www.w3.org/2000/svg"><style>@import url(https://evil.invalid/a.css);</style><rect fill="url(#g)" filter="url(https://evil.invalid/f.svg#x)"/></svg>"##,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(!styled.contains("evil.invalid"));
    assert!(styled.contains("url(#g)"));

    // 评审给出的绕过：CSS 转义/注释、SMIL 改写 href、外来命名空间的元素。
    for hostile in [
        br##"<svg xmlns="http://www.w3.org/2000/svg"><style>svg{background:\75rl(https://evil.invalid/p)}</style></svg>"##.as_slice(),
        br##"<svg xmlns="http://www.w3.org/2000/svg"><style>svg{background:u/**/rl(https://evil.invalid/p)}</style></svg>"##,
        br##"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:image-set('https://evil.invalid/p' 1x)"/></svg>"##,
        br##"<svg xmlns="http://www.w3.org/2000/svg"><a href="#x"><set attributeName="href" to="javascript:evil()"/></a></svg>"##,
        br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:h="http://www.w3.org/1999/xhtml"><h:img src="https://evil.invalid/p"/></svg>"##,
        br##"<svg xmlns="http://www.w3.org/2000/svg"><style>.a{content:"/*"}svg{background:url(https://evil.invalid/p)}.b{content:"*/"}</style></svg>"##,
        br##"<svg xmlns="http://www.w3.org/2000/svg"><rect style='--a:"/*";background:url(https://evil.invalid/p);--b:"*/"'/></svg>"##,
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><style>.a{content:\"\n}.b{content:\"/*\"}svg{background:url(https://evil.invalid/p)}.c{content:\"*/\"}</style></svg>",
        br##"<svg xmlns="http://www.w3.org/2000/svg"><style>@\Import "https://evil.invalid/a.css";</style></svg>"##,
        br##"<svg xmlns="http://www.w3.org/2000/svg"><style>@\49mport "https://evil.invalid/a.css";</style></svg>"##,
        br##"<svg xmlns="http://www.w3.org/2000/svg"><rect style="background:\Image-set('https://evil.invalid/p' 1x)"/></svg>"##,
    ] {
        let clean = sanitize_svg(hostile).unwrap_or_else(|e| panic!("{e}"));
        assert!(!clean.contains("evil"), "kept in {clean}");
    }
}
