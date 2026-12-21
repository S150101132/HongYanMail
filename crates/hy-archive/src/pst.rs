//! Outlook 数据文件（.pst），只读，本地存档的又一个来源（原系统用 libpff，这里用微软的 outlook-pst）。
//!
//! 目录行直接由 MAPI 属性描述（纯文本、附件名；不读附件）；打开时重建成 RFC 822 邮件，读信和 S/MIME 照常处理。
//! 只收邮件（IPM.Note*、会议邮件、回执、撤回）；约会、联系人跳过。一封邮件按它在文件夹树里的位置再找到，
//! 并用节点编号和发送时间核对。位置的顺序与 libpff 相同（文件夹深度优先，同级按节点编号），原系统建的目录照样能打开。
//! 只支持 Unicode 格式（Outlook 2003 起）；更老的 ANSI 格式是 `ARCHIVE_UNSUPPORTED`。

use crate::catalog::{ArchiveRow, Catalog, PST_PACK, PstScan, ScanResult, text_fields};
use chrono::{DateTime, Utc};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_mime::outgoing::{Part, encode_word, format_address};
use outlook_pst::UnicodePstFile;
use outlook_pst::ltp::prop_context::PropertyValue;
use outlook_pst::ltp::table_context::TableContext;
use outlook_pst::messaging::attachment::{Attachment, AttachmentData, UnicodeAttachment};
use outlook_pst::messaging::folder::{Folder, UnicodeFolder};
use outlook_pst::messaging::message::{Message, UnicodeMessage};
use outlook_pst::messaging::store::{Store, UnicodeStore};
use outlook_pst::ndb::node_id::{NodeId, NodeIdType};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const MAIL_CLASSES: [&str; 5] =
    ["ipm.note", "ipm.schedule.meeting", "report.ipm.note", "ipm.outlook.recall", "ipm.recall"];
const CLASS: u16 = 0x001A;
const SUBJECT: u16 = 0x0037;
const SENT_NAME: u16 = 0x0042;
const SENT_SMTP: u16 = 0x5D02;
const SENDER_NAME: u16 = 0x0C1A;
const SENDER_SMTP: u16 = 0x5D01;
const SENDER_ADDR: u16 = 0x0C1F;
const MESSAGE_ID: u16 = 0x1035;
const IN_REPLY_TO: u16 = 0x1042;
const REFERENCES: u16 = 0x1039;
const SIZE: u16 = 0x0E08;
const CPID: u16 = 0x3FDE;
const CODEPAGE: u16 = 0x3FFD;
const SUBMITTED: u16 = 0x0039;
const DELIVERED: u16 = 0x0E06;
const PLAIN: u16 = 0x1000;
const HTML: u16 = 0x1013;
const R_TYPE: u16 = 0x0C15;
const R_NAME: u16 = 0x3001;
const R_ADDR: u16 = 0x3003;
const R_SMTP: u16 = 0x39FE;
const A_METHOD: u16 = 0x3705;
const A_LONG: u16 = 0x3707;
const A_SHORT: u16 = 0x3704;
const A_MIME: u16 = 0x370E;
const A_CID: u16 = 0x3712;
const A_SIZE: u16 = 0x0E20;
const BY_VALUE: i32 = 1;
const EMBEDDED: i32 = 5;
const MAX_ATTACHMENT: i64 = 200 * 1024 * 1024;
/// 根文件夹的节点编号（NID_ROOT_FOLDER）。
const ROOT_FOLDER: u32 = 0x122;

fn unsupported() -> AppError {
    AppError::new(ErrorCode::ArchiveUnsupported)
}

fn changed() -> AppError {
    AppError::new(ErrorCode::ArchiveChanged)
}

/// 一个属性集（邮件、附件或表格的一行）。
type Props = BTreeMap<u16, PropertyValue>;

fn codepage_decode(data: &[u8], codepage: Option<i32>) -> String {
    let label = match codepage {
        Some(936 | 54936) => "gb18030",
        Some(65001) | None => "utf-8",
        Some(950) => "big5",
        Some(20127) => "ascii",
        Some(28591) => "latin1",
        Some(other) => return codepage_label(data, other),
    };
    match charset::Charset::for_label(label.as_bytes()) {
        Some(cs) => cs.decode_without_bom_handling(data).0.into_owned(),
        None => String::from_utf8_lossy(data).into_owned(),
    }
}

fn codepage_label(data: &[u8], codepage: i32) -> String {
    match charset::Charset::for_label(format!("cp{codepage}").as_bytes())
        .or_else(|| charset::Charset::for_label(format!("windows-{codepage}").as_bytes()))
    {
        Some(cs) => cs.decode_without_bom_handling(data).0.into_owned(),
        None => String::from_utf8_lossy(data).into_owned(),
    }
}

fn int(props: &Props, tag: u16) -> Option<i64> {
    match props.get(&tag)? {
        PropertyValue::Integer16(v) => Some(i64::from(*v)),
        PropertyValue::Integer32(v) => Some(i64::from(*v)),
        PropertyValue::Integer64(v) => Some(*v),
        _ => None,
    }
}

fn text(props: &Props, tag: u16) -> String {
    let value = match props.get(&tag) {
        Some(PropertyValue::Unicode(v)) => v.to_string(),
        Some(PropertyValue::String8(v)) => {
            codepage_decode(v.buffer(), int(props, CODEPAGE).map(|c| c as i32).or(Some(1252)))
        }
        _ => return String::new(),
    };
    value.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned()
}

fn bytes(props: &Props, tag: u16) -> Option<Vec<u8>> {
    match props.get(&tag)? {
        PropertyValue::Binary(v) => Some(v.buffer().to_vec()),
        PropertyValue::String8(v) => Some(v.buffer().to_vec()),
        PropertyValue::Unicode(v) => Some(String::from_utf16_lossy(v.buffer()).into_bytes()),
        _ => None,
    }
}

/// FILETIME（1601 起的 100 纳秒）→ UTC，到微秒（与 libpff 相同）。
fn filetime(value: i64) -> Option<DateTime<Utc>> {
    let micros = value / 10 - 11_644_473_600_000_000;
    DateTime::from_timestamp_micros(micros)
}

/// 发送时间，否则投递时间（UTC）。
fn when(props: &Props) -> Option<DateTime<Utc>> {
    [SUBMITTED, DELIVERED].iter().find_map(|tag| match props.get(tag) {
        Some(PropertyValue::Time(t)) if *t > 0 => filetime(*t),
        _ => None,
    })
}

/// Python `datetime.isoformat()` 的样子（没有时区；微秒为 0 时不写）。
fn iso(t: DateTime<Utc>) -> String {
    let base = t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let micros = t.timestamp_subsec_micros();
    if micros == 0 { base } else { format!("{base}.{micros:06}") }
}

/// 一封邮件在它的位置上的身份：节点编号和发送时间。
fn check(nid: u32, props: &Props) -> String {
    format!("{nid}:{}", when(props).map(iso).unwrap_or_default())
}

/// 重新扫描、文件移动后都不变：Message-ID，否则身份、时间和主题。
fn message_key(nid: u32, props: &Props) -> String {
    let id = text(props, MESSAGE_ID);
    let basis = if id.is_empty() { format!("{}|{}", check(nid, props), text(props, SUBJECT)) } else { id };
    hex(&Sha256::digest(format!("pst|{basis}").as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn props_of(map: impl Iterator<Item = (u16, PropertyValue)>) -> Props {
    map.collect()
}

fn message_props(message: &dyn Message) -> Props {
    props_of(message.properties().iter().map(|(k, v)| (*k, v.clone())))
}

/// 表格每一行的属性（收件人、附件），连同行号。
fn rows(table: Option<&Rc<dyn TableContext>>) -> Vec<(u32, Props)> {
    let Some(table) = table else { return Vec::new() };
    let context = table.context();
    table
        .rows_matrix()
        .map(|row| {
            let mut props = Props::new();
            if let Ok(values) = row.columns(context) {
                for (column, value) in context.columns().iter().zip(values) {
                    if let Some(value) = value
                        && let Ok(v) = table.read_column(&value, column.prop_type())
                    {
                        props.insert(column.prop_id(), v);
                    }
                }
            }
            (u32::from(row.id()), props)
        })
        .collect()
}

/// 文件夹的（子文件夹，（邮件，类别））。
type Children = (Vec<u32>, Vec<(u32, String)>);

/// 打开的 .pst。
struct Pst {
    store: Rc<UnicodeStore>,
}

impl Pst {
    fn open(path: &Path) -> AppResult<Self> {
        if !path.is_file() {
            return Err(AppError::new(ErrorCode::ArchiveNotFound));
        }
        let file = UnicodePstFile::open(path).map_err(|_| unsupported())?;
        let store = UnicodeStore::read(Rc::new(file)).map_err(|_| unsupported())?;
        Ok(Self { store })
    }

    fn folder(&self, nid: u32) -> AppResult<Rc<UnicodeFolder>> {
        let entry = self.store.properties().make_entry_id(NodeId::from(nid)).map_err(|_| unsupported())?;
        UnicodeFolder::read(self.store.clone(), &entry).map_err(|_| unsupported())
    }

    /// 文件夹的（子文件夹，邮件）节点编号，按编号排（libpff 的顺序）；邮件带内容表里的类别（不打开邮件就能跳过约会、联系人）。
    fn children(&self, nid: u32) -> AppResult<Children> {
        let folder = self.folder(nid)?;
        let mut subs: Vec<u32> =
            folder.hierarchy_table().map(|t| t.rows_matrix().map(|r| u32::from(r.id())).collect()).unwrap_or_default();
        subs.sort_unstable();
        let mut messages: Vec<(u32, String)> = rows(folder.contents_table())
            .into_iter()
            .filter(|(n, _)| NodeId::from(*n).id_type().is_ok_and(|t| t == NodeIdType::NormalMessage))
            .map(|(n, props)| (n, text(&props, CLASS)))
            .collect();
        messages.sort_unstable_by_key(|m| m.0);
        Ok((subs, messages))
    }

    /// 每一项：（位置，节点编号，类别）。位置是从根开始的文件夹序号，再加邮件序号。
    fn walk(&self) -> AppResult<Vec<(Vec<u64>, u32, String)>> {
        let mut out = Vec::new();
        let mut stack: Vec<(u32, Vec<u64>)> = vec![(ROOT_FOLDER, Vec::new())];
        while let Some((nid, place)) = stack.pop() {
            let (subs, messages) = self.children(nid)?;
            for (i, (m, class)) in messages.into_iter().enumerate() {
                let mut at = place.clone();
                at.push(i as u64);
                out.push((at, m, class));
            }
            // 深度优先：先进后出，所以倒着压栈。
            for (i, s) in subs.into_iter().enumerate().rev() {
                let mut at = place.clone();
                at.push(i as u64);
                stack.push((s, at));
            }
        }
        Ok(out)
    }

    fn message(&self, nid: u32) -> AppResult<Rc<UnicodeMessage>> {
        let entry = self.store.properties().make_entry_id(NodeId::from(nid)).map_err(|_| changed())?;
        UnicodeMessage::read(self.store.clone(), &entry, None).map_err(|_| changed())
    }

    /// 按位置找回一封邮件（文件夹序号……，邮件序号）。
    fn at(&self, place: &[u64]) -> AppResult<(u32, Rc<UnicodeMessage>)> {
        let (last, folders) = place.split_last().ok_or_else(changed)?;
        let mut nid = ROOT_FOLDER;
        for step in folders {
            let (subs, _) = self.children(nid).map_err(|_| changed())?;
            nid = *subs.get(usize::try_from(*step).map_err(|_| changed())?).ok_or_else(changed)?;
        }
        let (_, messages) = self.children(nid).map_err(|_| changed())?;
        let m = messages.get(usize::try_from(*last).map_err(|_| changed())?).ok_or_else(changed)?.0;
        Ok((m, self.message(m)?))
    }
}

// ---------------------------------------------------------------- 信封、正文、附件

type Person = (String, String);

/// 只要 SMTP 地址（Exchange 的 /O=… 丢掉）。
fn smtp(address: String) -> String {
    if address.contains('@') && address.is_ascii() && !address.contains(' ') { address } else { String::new() }
}

/// （发件人，主送，抄送，密送）。
fn people(message: &dyn Message, props: &Props) -> (Person, [Vec<Person>; 3]) {
    let first = |tags: &[u16]| tags.iter().map(|t| text(props, *t)).find(|v| !v.is_empty()).unwrap_or_default();
    let from = (first(&[SENT_NAME, SENDER_NAME]), smtp(first(&[SENT_SMTP, SENDER_SMTP, SENDER_ADDR])));
    let mut lists: [Vec<Person>; 3] = Default::default();
    for (_, row) in rows(message.recipient_table()) {
        if let Some(kind @ 1..=3) = int(&row, R_TYPE) {
            let address = Some(text(&row, R_SMTP)).filter(|a| !a.is_empty()).unwrap_or_else(|| text(&row, R_ADDR));
            lists[(kind - 1) as usize].push((text(&row, R_NAME), smtp(address)));
        }
    }
    (from, lists)
}

fn shown(people: &[Person]) -> String {
    let parts: Vec<String> = people
        .iter()
        .filter(|(n, a)| !n.is_empty() || !a.is_empty())
        .map(|(n, a)| {
            if !n.is_empty() && !a.is_empty() {
                format!("{n} <{a}>")
            } else if a.is_empty() {
                n.clone()
            } else {
                a.clone()
            }
        })
        .collect();
    parts.join(", ")
}

/// （纯文本，HTML）。
fn bodies(props: &Props) -> (String, String) {
    let plain = match props.get(&PLAIN) {
        Some(PropertyValue::Unicode(v)) => v.to_string(),
        Some(PropertyValue::String8(v)) => codepage_decode(v.buffer(), Some(65001)),
        _ => String::new(),
    };
    let html = match props.get(&HTML) {
        Some(PropertyValue::Unicode(v)) => v.to_string(),
        _ => bytes(props, HTML).map(|b| codepage_decode(&b, int(props, CPID).map(|c| c as i32))).unwrap_or_default(),
    };
    (plain.trim_end_matches('\0').to_owned(), html.trim_end_matches('\0').to_owned())
}

/// 一个附件：（属性，主类型，子类型，是否正文里的图片）。
struct Attached {
    props: Props,
    data: Option<AttachmentDataOwned>,
    main: String,
    sub: String,
    inline: bool,
}

enum AttachmentDataOwned {
    Binary(Vec<u8>),
    Message(Rc<dyn Message>),
}

fn attachments(message: &Rc<UnicodeMessage>, html: &str, with_data: bool) -> Vec<Attached> {
    let mut found = Vec::new();
    for (sub_node, _) in rows(message.attachment_table()) {
        let Ok(a) = UnicodeAttachment::read(message.clone(), NodeId::from(sub_node), None) else { continue };
        let props: Props = props_of(a.properties().iter().map(|(k, v)| (*k, v.clone())));
        let mime = Some(text(&props, A_MIME).to_lowercase())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "application/octet-stream".into());
        let (main, sub) =
            mime.split_once('/').map_or((mime.clone(), String::new()), |(m, s)| (m.to_owned(), s.to_owned()));
        let inline = !html.is_empty() && !text(&props, A_CID).is_empty() && main == "image";
        let data = if with_data {
            match a.data() {
                Some(AttachmentData::Binary(b)) => Some(AttachmentDataOwned::Binary(b.buffer().to_vec())),
                Some(AttachmentData::Message(m)) => Some(AttachmentDataOwned::Message(m.clone())),
                None => None,
            }
        } else {
            None
        };
        found.push(Attached { props, data, main, sub, inline });
    }
    found
}

fn name_of(a: &Props) -> String {
    Some(text(a, A_LONG)).filter(|n| !n.is_empty()).unwrap_or_else(|| text(a, A_SHORT))
}

/// 目录行（与目录对存档包邮件的描述同样的字段），直接由属性得来。
fn describe(nid: u32, message: &Rc<UnicodeMessage>, props: &Props, mid: &str) -> AppResult<ArchiveRow> {
    let kind = text(props, CLASS).to_lowercase();
    let size = int(props, SIZE).and_then(|s| u64::try_from(s).ok()).unwrap_or(0);
    if kind.starts_with("ipm.note.smime.multipartsigned") {
        // 正文在签名的实体里。
        let mut row = crate::catalog::describe(&to_eml(message.as_ref(), Some(message), false, 0)?, mid);
        if size > 0 {
            row.size = size;
        }
        return Ok(row);
    }
    let (from, lists) = people(message.as_ref(), props);
    let local = when(props).map(|t| t.with_timezone(&hy_core::mail_time::store_zone()));
    let mut row = ArchiveRow {
        id: mid.to_owned(),
        subject: text(props, SUBJECT),
        from: shown(std::slice::from_ref(&from)),
        to: shown(&lists[0]),
        cc: shown(&lists[1]),
        date: local.map(|l| l.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default(),
        ts: local.map_or(0.0, |l| l.timestamp() as f64 + f64::from(l.timestamp_subsec_micros()) / 1e6),
        message_id: text(props, MESSAGE_ID).trim_matches(['<', '>', ' ']).to_owned(),
        size,
        encrypted: kind.starts_with("ipm.note.smime"),
        ..ArchiveRow::default()
    };
    let _ = nid;
    if row.encrypted {
        return Ok(row);
    }
    let (plain, html) = bodies(props);
    let body = if plain.is_empty() { hy_mime::html_to_text(&html) } else { plain };
    (row.text, row.preview) = text_fields(&body);
    row.attachments = attachments(message, &html, false)
        .iter()
        .filter(|a| !a.inline)
        .map(|a| name_of(&a.props))
        .filter(|n| !n.is_empty())
        .take(50)
        .collect();
    Ok(row)
}

fn header_address((name, address): &Person) -> String {
    if !address.is_empty() {
        format_address(name, address)
    } else if name.is_empty() {
        String::new()
    } else {
        encode_word(&format!("\"{name}\""))
    }
}

fn headers(message: &dyn Message, props: &Props) -> Vec<(String, String)> {
    let (from, lists) = people(message, props);
    let mut out = vec![("Subject".to_owned(), encode_word(&text(props, SUBJECT).replace(['\r', '\n'], " ")))];
    if !from.0.is_empty() || !from.1.is_empty() {
        out.push(("From".into(), header_address(&from)));
    }
    for (list, name) in lists.iter().zip(["To", "Cc", "Bcc"]) {
        let shown: Vec<String> = list.iter().map(header_address).filter(|h| !h.is_empty()).collect();
        if !shown.is_empty() {
            out.push((name.into(), shown.join(", ")));
        }
    }
    if let Some(t) = when(props) {
        out.push(("Date".into(), t.to_rfc2822()));
    }
    for (tag, name) in [(MESSAGE_ID, "Message-ID"), (IN_REPLY_TO, "In-Reply-To"), (REFERENCES, "References")] {
        let value = text(props, tag);
        if !value.is_empty() {
            out.push((name.into(), value.replace(['\r', '\n'], " ")));
        }
    }
    out
}

fn too_big(a: &Props) -> bool {
    int(a, A_SIZE).is_some_and(|s| s > MAX_ATTACHMENT)
}

/// 邮件写成 RFC 822。不要内容时附件只有名字、没有数据。`full` 是能读附件的那一层（内嵌的邮件不再展开它的附件）。
fn to_eml(message: &dyn Message, full: Option<&Rc<UnicodeMessage>>, content: bool, depth: usize) -> AppResult<Vec<u8>> {
    let props = message_props(message);
    let kind = text(&props, CLASS).to_lowercase();
    let mut head = headers(message, &props);
    head.push(("MIME-Version".into(), "1.0".into()));
    let (plain, html) = bodies(&props);
    let list = full.map(|m| attachments(m, &html, true)).unwrap_or_default();
    if kind.starts_with("ipm.note.smime") {
        // 原来的 S/MIME 实体就是唯一的附件：不透明的 p7m，或带自己头部的整个 multipart/signed。
        let signed = kind.ends_with("multipartsigned");
        let blob = match list.first() {
            Some(a) if too_big(&a.props) => return Err(unsupported()),
            Some(Attached { data: Some(AttachmentDataOwned::Binary(b)), .. }) if content || signed => b.clone(),
            _ => Vec::new(),
        };
        if signed && !blob.is_empty() {
            let mut out = Vec::new();
            hy_mime::outgoing::write_headers(&mut out, &head);
            out.extend_from_slice(&blob);
            return Ok(out);
        }
        let part = Part::binary(
            "application/pkcs7-mime; smime-type=enveloped-data; name=\"smime.p7m\"",
            &blob,
            "attachment",
            "smime.p7m",
        );
        return Ok(with_headers(part, head));
    }
    let body = if html.is_empty() { Part::text(&plain, "plain", true) } else { Part::text(&html, "html", true) };
    let (inline, rest): (Vec<&Attached>, Vec<&Attached>) = list.iter().partition(|a| a.inline);
    let mut related = Vec::new();
    if content {
        for a in &inline {
            if too_big(&a.props) {
                return Err(unsupported());
            }
            if let Some(AttachmentDataOwned::Binary(data)) = &a.data {
                let cid = text(&a.props, A_CID);
                let cid = cid.trim_matches(['<', '>']);
                related.push(
                    Part::binary(&format!("{}/{}", a.main, a.sub), data, "inline", &name_of(&a.props))
                        .with_header("Content-ID", &format!("<{cid}>")),
                );
            }
        }
    }
    let body =
        if related.is_empty() { body } else { Part::multi("related", std::iter::once(body).chain(related).collect()) };
    let mut mixed = Vec::new();
    for a in rest {
        let name = name_of(&a.props);
        if int(&a.props, A_METHOD) == Some(i64::from(EMBEDDED)) && depth < 3 {
            let filename = if name.is_empty() { "message.eml" } else { name.as_str() };
            let inner = match (&a.data, content) {
                (Some(AttachmentDataOwned::Message(m)), true) => {
                    to_eml(m.as_ref(), None, true, depth + 1).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            mixed.push(if inner.is_empty() {
                Part::binary("application/octet-stream", b"", "attachment", filename)
            } else {
                Part::message(&inner, filename)
            });
            continue;
        }
        if content && too_big(&a.props) {
            return Err(unsupported());
        }
        let data = match (&a.data, content && int(&a.props, A_METHOD) == Some(i64::from(BY_VALUE))) {
            (Some(AttachmentDataOwned::Binary(b)), true) => b.as_slice(),
            _ => &[],
        };
        let media = if a.sub.is_empty() || ["multipart", "message", "text"].contains(&a.main.as_str()) {
            "application/octet-stream".to_owned()
        } else {
            format!("{}/{}", a.main, a.sub)
        };
        mixed.push(Part::binary(&media, data, "attachment", if name.is_empty() { "attachment" } else { &name }));
    }
    let top = if mixed.is_empty() { body } else { Part::multi("mixed", std::iter::once(body).chain(mixed).collect()) };
    Ok(with_headers(top, head))
}

fn with_headers(part: Part, head: Vec<(String, String)>) -> Vec<u8> {
    let mut part = part;
    let own = std::mem::take(&mut part.headers);
    part.headers = head.into_iter().chain(own).collect();
    part.to_bytes()
}

// ---------------------------------------------------------------- 目录接口

/// 一个 .pst 文件作为本地存档的来源。
#[derive(Debug, Clone)]
pub struct PstSource {
    path: PathBuf,
}

impl PstSource {
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_owned() }
    }

    /// [大小, 修改时间纳秒, 路径]（与原系统相同，路径用反斜杠）。
    fn stamp(&self) -> std::io::Result<Value> {
        let (size, modified) = crate::reader::stamp(&self.path)?;
        let shown = self.path.to_string_lossy();
        let shown = if cfg!(windows) { shown.replace('/', "\\") } else { shown.into_owned() };
        Ok(json!([size, modified as u64, shown]))
    }

    fn known(&self, catalog: &Catalog) -> Option<Value> {
        catalog.pack_info(PST_PACK).map(|i| i["stamp"].clone())
    }

    fn rows(&self, result: &mut ScanResult, step: &dyn Fn(usize)) -> AppResult<(Vec<ArchiveRow>, Vec<Value>, usize)> {
        let pst = Pst::open(&self.path)?;
        let (mut rows, mut failed, mut other) = (Vec::new(), Vec::new(), 0);
        for (done, (place, nid, class)) in pst.walk()?.into_iter().enumerate() {
            if done % 25 == 0 {
                step(done);
            }
            let listed = class.to_lowercase();
            if !MAIL_CLASSES.iter().any(|c| listed.starts_with(c)) {
                other += 1; // 约会、联系人之类。
                continue;
            }
            let record: Vec<String> = place.iter().map(u64::to_string).collect();
            let made = pst.message(nid).and_then(|m| {
                let props = message_props(m.as_ref());
                let mid = format!("arc:{}", &message_key(nid, &props)[..24]);
                let mut row = describe(nid, &m, &props, &mid)?;
                (row.pack, row.check) = (PST_PACK.to_owned(), Some(check(nid, &props)));
                row.place = Some(place.clone());
                Ok(row)
            });
            match made {
                Ok(row) => rows.push(row),
                Err(e) => {
                    let reason = if e.code == ErrorCode::ArchiveChanged { "parse" } else { e.code.as_str() };
                    failed.push(json!({"pack": PST_PACK, "record": record.join("/"), "reason": reason}));
                }
            }
        }
        let _ = result;
        Ok((rows, failed, other))
    }
}

impl PstScan for PstSource {
    fn units(&self, catalog: &Catalog) -> usize {
        if self.stamp().ok().is_some_and(|s| self.known(catalog).as_ref() == Some(&s)) {
            return 1;
        }
        Pst::open(&self.path).and_then(|p| p.walk()).map_or(1, |w| w.len().max(1))
    }

    fn scan(&self, catalog: &Catalog, result: &mut ScanResult, step: &dyn Fn(usize)) {
        let failure = |reason: &str| json!({"pack": PST_PACK, "record": "", "reason": reason});
        let Ok(stamp) = self.stamp() else {
            result.failed.push(failure(ErrorCode::ArchiveNotFound.as_str()));
            return;
        };
        if self.known(catalog).as_ref() == Some(&stamp) {
            result.skipped += 1;
            return;
        }
        match self.rows(result, step) {
            Ok((rows, failed, other)) => {
                let info = json!({"stamp": stamp, "count": rows.len(), "failed": failed.len(), "other": other});
                if let Err(e) = catalog.replace_pack(PST_PACK, Some(info), rows) {
                    result.failed.push(failure(e.code.as_str()));
                    return;
                }
                result.failed.extend(failed);
                result.scanned += 1;
            }
            Err(e) => result.failed.push(failure(e.code.as_str())),
        }
    }

    fn raw(&self, catalog: &Catalog, row: &ArchiveRow) -> AppResult<Vec<u8>> {
        let now = self.stamp().map_err(|_| AppError::new(ErrorCode::ArchiveNotFound))?;
        if self.known(catalog).as_ref() != Some(&now) {
            return Err(changed());
        }
        let pst = Pst::open(&self.path)?;
        let (nid, message) = pst.at(row.place.as_deref().unwrap_or_default())?;
        if Some(check(nid, &message_props(message.as_ref()))) != row.check {
            return Err(changed());
        }
        to_eml(message.as_ref(), Some(&message), true, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 真实 .pst 的形状（只读，只有数量和摘要）：HY_PST=路径 cargo test -p hy-archive pst_shape -- --ignored --nocapture
    #[test]
    #[ignore = "needs a real .pst"]
    fn pst_shape() {
        let Ok(path) = std::env::var("HY_PST") else { return };
        let start = std::time::Instant::now();
        let pst = Pst::open(Path::new(&path)).unwrap_or_else(|e| panic!("{e}"));
        let items = pst.walk().unwrap_or_else(|e| panic!("{e}"));
        let (mut rows, mut classes, mut broken, mut encrypted) = (Vec::new(), BTreeMap::<String, u64>::new(), 0, 0);
        let mut other = 0;
        for (place, nid, class) in &items {
            let listed = class.to_lowercase();
            if !MAIL_CLASSES.iter().any(|c| listed.starts_with(c)) {
                other += 1;
                continue;
            }
            let Ok(m) = pst.message(*nid) else {
                broken += 1;
                continue;
            };
            let p = message_props(m.as_ref());
            let class = text(&p, CLASS).to_lowercase();
            *classes.entry(class.split('.').take(3).collect::<Vec<_>>().join(".")).or_default() += 1;
            encrypted += usize::from(class.starts_with("ipm.note.smime"));
            let place: Vec<String> = place.iter().map(u64::to_string).collect();
            rows.push((message_key(*nid, &p), check(*nid, &p), place.join("/")));
        }
        rows.sort();
        let digest = |f: &dyn Fn(&(String, String, String)) -> &str| {
            let mut h = Sha256::new();
            for r in &rows {
                h.update(f(r).as_bytes());
            }
            hex(&h.finalize())
        };
        let shape = json!({"items": items.len(), "mails": rows.len(), "encrypted": encrypted, "broken": broken, "other": other, "classes": classes,
            "keysDigest": digest(&|r| &r.0), "checksDigest": digest(&|r| &r.1), "placesDigest": digest(&|r| &r.2),
            "seconds": start.elapsed().as_secs()});
        let _ = writeln!(std::io::stderr(), "{shape:#}");
    }

    /// Python `json.dumps(v, ensure_ascii=False)` 的哈希前 12 位（对照用，从不比内容本身）。
    fn h(v: &Value) -> String {
        fn dumps(v: &Value) -> String {
            match v {
                Value::Array(a) => format!("[{}]", a.iter().map(dumps).collect::<Vec<_>>().join(", ")),
                Value::Number(n) if n.is_f64() => {
                    let f = n.as_f64().unwrap_or_default();
                    if f.fract() == 0.0 { format!("{f:.1}") } else { format!("{f}") }
                }
                other => other.to_string(),
            }
        }
        hex(&Sha256::digest(dumps(v).as_bytes()))[..12].to_owned()
    }

    fn squashed(t: &str) -> String {
        t.chars().filter(|c| !c.is_whitespace()).collect()
    }

    /// 与原系统逐行逐字段对照：HY_PST=… HY_PST_ROWS=python-rows.json cargo test -p hy-archive --release pst_rows -- --ignored --nocapture
    #[test]
    #[ignore = "needs a real .pst and the original's row hashes"]
    fn pst_rows() {
        let (Ok(path), Ok(rows_path)) = (std::env::var("HY_PST"), std::env::var("HY_PST_ROWS")) else { return };
        let expected: BTreeMap<String, Value> =
            serde_json::from_slice(&std::fs::read(rows_path).unwrap_or_default()).unwrap_or_default();
        let start = std::time::Instant::now();
        let pst = Pst::open(Path::new(&path)).unwrap_or_else(|e| panic!("{e}"));
        let (mut diff, mut eml_diff, mut seen, mut opened, mut errors) =
            (BTreeMap::<String, u64>::new(), BTreeMap::<String, u64>::new(), 0, 0, 0);
        for (_, nid, class) in pst.walk().unwrap_or_else(|e| panic!("{e}")) {
            let listed = class.to_lowercase();
            if !MAIL_CLASSES.iter().any(|c| listed.starts_with(c)) {
                continue;
            }
            let Ok(m) = pst.message(nid) else {
                errors += 1;
                continue;
            };
            let props = message_props(m.as_ref());
            let mid = format!("arc:{}", &message_key(nid, &props)[..24]);
            let Some(want) = expected.get(&mid) else {
                *diff.entry("missing".into()).or_default() += 1;
                continue;
            };
            seen += 1;
            let Ok(row) = describe(nid, &m, &props, &mid) else {
                errors += 1;
                continue;
            };
            let got = json!({"subject": h(&json!(row.subject)), "from": h(&json!(row.from)), "to": h(&json!(row.to)),
                "cc": h(&json!(row.cc)), "date": h(&json!(row.date)), "messageId": h(&json!(row.message_id)),
                "size": h(&json!(row.size)), "encrypted": h(&json!(row.encrypted)), "attachments": h(&json!(row.attachments)),
                "preview": h(&json!(row.preview)), "ts": h(&json!((row.ts * 1000.0).round() / 1000.0)),
                "text": h(&json!(squashed(&row.text)))});
            for (k, v) in got.as_object().into_iter().flatten() {
                if want.get(k) != Some(v) {
                    *diff.entry(k.clone()).or_default() += 1;
                }
            }
            if let Some(eml) = want.get("eml").filter(|e| e.get("error").is_none()) {
                opened += 1;
                let raw = to_eml(m.as_ref(), Some(&m), true, 0).unwrap_or_default();
                let again = crate::catalog::describe(&raw, &mid);
                let got = json!({"subject": h(&json!(again.subject)), "from": h(&json!(again.from)), "to": h(&json!(again.to)),
                    "cc": h(&json!(again.cc)), "date": h(&json!(again.date)), "messageId": h(&json!(again.message_id)),
                    "attachments": h(&json!(again.attachments)), "text": h(&json!(squashed(&again.text)))});
                for (k, v) in got.as_object().into_iter().flatten() {
                    if eml.get(k) != Some(v) {
                        *eml_diff.entry(k.clone()).or_default() += 1;
                    }
                }
            }
        }
        let shape = json!({"expected": expected.len(), "compared": seen, "errors": errors, "fieldDiffs": diff,
            "opened": opened, "openedDiffs": eml_diff, "seconds": start.elapsed().as_secs()});
        let _ = writeln!(std::io::stderr(), "{shape:#}");
    }

    struct Plain;
    impl hy_vault::Protector for Plain {
        fn protect(&self, data: &[u8]) -> hy_vault::VaultResult<Vec<u8>> {
            Ok(data.to_vec())
        }
        fn unprotect(&self, data: &[u8]) -> hy_vault::VaultResult<Vec<u8>> {
            Ok(data.to_vec())
        }
    }

    /// 目录扫一遍真实 .pst，再按位置打开一部分：HY_PST=… cargo test -p hy-archive --release pst_catalog -- --ignored --nocapture
    #[test]
    #[ignore = "needs a real .pst"]
    fn pst_catalog() {
        let Ok(path) = std::env::var("HY_PST") else { return };
        let dir = std::env::current_dir().unwrap_or_else(|e| panic!("{e}")).join("../../target/pst/catalog");
        let _ = std::fs::remove_dir_all(&dir);
        let catalog = Catalog::open(&dir.join("x.archive.db"), &Plain).unwrap_or_else(|e| panic!("{e}"));
        let source = PstSource::new(Path::new(&path));
        let start = std::time::Instant::now();
        let first = catalog.scan(None, Some(&source), &|_, _| {}, &|| false).unwrap_or_else(|e| panic!("{e}"));
        let scan_seconds = start.elapsed().as_secs();
        let again = catalog.scan(None, Some(&source), &|_, _| {}, &|| false).unwrap_or_else(|e| panic!("{e}"));
        let (rows, total) = catalog.listing(0, 5000);
        let (mut opened, mut failed, mut encrypted) = (0, BTreeMap::<String, u64>::new(), 0);
        for row in rows.iter().step_by(10) {
            let mid = row["id"].as_str().unwrap_or_default();
            match catalog.raw(None, mid, Some(&source)) {
                Ok(raw) => {
                    opened += 1;
                    encrypted += usize::from(crate::catalog::describe(&raw, mid).encrypted);
                }
                Err(e) => *failed.entry(e.code.as_str().to_owned()).or_default() += 1,
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        let shape = json!({"total": total, "first": {"scanned": first.scanned, "messages": first.messages, "failed": first.failed.len()},
            "again": {"skipped": again.skipped, "scanned": again.scanned}, "opened": opened, "openedEncrypted": encrypted,
            "openFailed": failed, "scanSeconds": scan_seconds, "seconds": start.elapsed().as_secs()});
        let _ = writeln!(std::io::stderr(), "{shape:#}");
    }
}
