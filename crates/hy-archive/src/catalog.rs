//! 本地存档的加密目录：每封存档邮件一行（信封、附件名、供搜索的纯文本、原文所在位置）。
//!
//! 与邮件缓存一样，SQLite 里只有 AES-GCM 密文（`hy-vault`），行放在内存里供搜索（几千封）。原文从不复制：
//! 读一封回到它的存档包（`reader::read_record`）并按 sha256 核对。大小和修改时间都没变的存档包下次扫描跳过，变了的重做。
//! 库文件与原系统 `archive/catalog.py` 互读：同样的表、AAD 和 JSON 字段。

use crate::reader::{self, Entry};
use hy_core::consent::EncryptionState;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_mime::MessageDocument;
use hy_vault::{Durability, Protector, Store};
use regex::Regex;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

pub const TEXT_CHARS: usize = 12000;
pub const PREVIEW_CHARS: usize = 200;
/// Outlook .pst 在目录里算一个存档包，行按位置找。
pub const PST_PACK: &str = "outlook.pst";
const SMIME_TYPES: [&str; 2] = ["application/pkcs7-mime", "application/x-pkcs7-mime"];
const NO_BODY: &str = "此邮件没有可显示的正文。";
static PACK_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9A-Za-z_-]{1,40}\.cmpack$").unwrap_or_else(|_| unreachable!()));
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS packs(name TEXT PRIMARY KEY, blob BLOB);
    CREATE TABLE IF NOT EXISTS mails(mid TEXT PRIMARY KEY, pack TEXT, blob BLOB);";

/// 用户选的账号文件夹，或它的 archmails 文件夹本身。
pub fn archive_dir(folder: &Path) -> PathBuf {
    let is_archmails = folder.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("archmails"));
    if is_archmails { folder.to_owned() } else { folder.join("archmails") }
}

/// 目录里的一行（JSON 与原系统同形）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchiveRow {
    pub id: String,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub date: String,
    pub ts: f64,
    #[serde(rename = "messageId")]
    pub message_id: String,
    pub size: u64,
    pub encrypted: bool,
    pub attachments: Vec<String>,
    pub text: String,
    pub preview: String,
    pub pack: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// 存档包：[大小, 修改时间纳秒]。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Value>,
    /// .pst：文件夹序号……，邮件序号。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Vec<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
}

fn header(doc: &MessageDocument, name: &str) -> String {
    doc.headers.get(name).map(|v| v.join(", ")).unwrap_or_default()
}

/// 地址头写成原系统（Python email 默认策略）显示的样子：名字只在含特殊字符时加引号。
fn addresses(doc: &MessageDocument, name: &str) -> String {
    let raw = header(doc, name);
    let list = hy_core::address::parse_list(&raw);
    if list.is_empty() {
        return raw;
    }
    let shown: Vec<String> = list
        .into_iter()
        .map(|m| {
            if m.name.is_empty() {
                m.address
            } else if m.name.chars().any(|c| "()<>@,;:\\\".[]".contains(c)) {
                format!("\"{}\" <{}>", m.name.replace('\\', "\\\\").replace('"', "\\\""), m.address)
            } else {
                format!("{} <{}>", m.name, m.address)
            }
        })
        .collect();
    shown.join(", ")
}

fn content_type(doc: &MessageDocument) -> String {
    let value = header(doc, "content-type");
    value.split(';').next().unwrap_or_default().trim().to_lowercase()
}

/// 邮件的 Date → 存储文本（利雅得）和 Unix 秒；没有时区的按存储时区读。
fn mail_date(text: &str) -> (String, f64) {
    let text = text.trim();
    let parsed = chrono::DateTime::parse_from_rfc2822(text)
        .or_else(|_| chrono::DateTime::parse_from_rfc2822(&format!("{text} +0300")));
    match parsed {
        Ok(moment) => {
            let local = moment.with_timezone(&hy_core::mail_time::store_zone());
            (local.format("%Y-%m-%d %H:%M:%S").to_string(), local.timestamp() as f64)
        }
        Err(_) => (String::new(), 0.0),
    }
}

/// 纯文本的目录字段：全文最多 TEXT_CHARS 字，摘要最多 PREVIEW_CHARS 字。
pub fn text_fields(text: &str) -> (String, String) {
    let text = hy_core::text::tidy(text);
    let head: String = text.chars().take(PREVIEW_CHARS * 2).collect();
    (text.chars().take(TEXT_CHARS).collect(), hy_core::text::squash(&head, PREVIEW_CHARS))
}

/// 一封原文的信封、附件名和纯文本。S/MIME 加密邮件只记信封（目录不解密它的正文）。
pub fn describe(raw: &[u8], mid: &str) -> ArchiveRow {
    let doc = hy_mime::parse_mime(raw, mid, false);
    let (date, ts) = mail_date(&header(&doc, "date"));
    let sender = hy_core::address::parse_list(&header(&doc, "from")).into_iter().next();
    let mut row = ArchiveRow {
        id: mid.to_owned(),
        subject: header(&doc, "subject"),
        from: addresses(&doc, "from"),
        to: addresses(&doc, "to"),
        cc: addresses(&doc, "cc"),
        date,
        ts,
        message_id: header(&doc, "message-id").trim_matches(['<', '>', ' ']).to_owned(),
        size: raw.len() as u64,
        ..ArchiveRow::default()
    };
    let mut doc = doc;
    if SMIME_TYPES.contains(&content_type(&doc).as_str()) {
        // 不透明签名或加密：签名的拆开读里面；加密的只记信封。
        let address = sender.map(|m| m.address).unwrap_or_default();
        let inner = match hy_crypto::unwrap_signed(raw, &address, chrono::Utc::now()) {
            Ok(Some((content, _))) if !content.is_empty() => Some(hy_mime::parse_mime(&content, mid, false)),
            _ => None,
        };
        match inner {
            Some(inner)
                if !SMIME_TYPES.contains(&content_type(&inner).as_str())
                    && content_type(&inner) != "multipart/encrypted" =>
            {
                doc = inner;
            }
            _ => {
                row.encrypted = true;
                return row;
            }
        }
    }
    if matches!(doc.encryption_state, EncryptionState::Locked | EncryptionState::Unsupported) {
        row.encrypted = true;
        return row;
    }
    let text = if doc.html.is_none() && doc.text == NO_BODY { "" } else { doc.text.as_str() };
    (row.text, row.preview) = text_fields(text);
    row.attachments = doc.attachments.iter().map(|a| a.name.clone()).filter(|n| !n.is_empty()).take(50).collect();
    row
}

/// 一次扫描的结果：数量和失败（存档包、记录名和固定原因，从不含内容）。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ScanResult {
    pub packs: usize,
    pub scanned: usize,
    pub skipped: usize,
    pub failed: Vec<Value>,
    pub messages: usize,
    pub at: String,
}

#[derive(Default)]
struct State {
    rows: BTreeMap<String, ArchiveRow>,
    /// 收进来的先后（同一时间的邮件按它排，与原系统一样）。
    seq: BTreeMap<String, u64>,
    next: u64,
    packs: BTreeMap<String, Value>,
}

impl State {
    fn add(&mut self, row: ArchiveRow) {
        if !self.rows.contains_key(&row.id) {
            self.seq.insert(row.id.clone(), self.next);
            self.next += 1;
            self.rows.insert(row.id.clone(), row);
        }
    }

    fn order(&self, id: &str) -> u64 {
        self.seq.get(id).copied().unwrap_or(u64::MAX)
    }
}

/// 目录。
pub struct Catalog {
    store: Store,
    state: Mutex<State>,
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Catalog").field("store", &self.store).finish_non_exhaustive()
    }
}

fn failure(pack: &str, record: &str, reason: &str) -> Value {
    json!({"pack": pack, "record": record, "reason": reason})
}

fn stored(_: hy_vault::VaultError) -> AppError {
    AppError::new(ErrorCode::LocalStorageUnavailable)
}

impl Catalog {
    /// 打开（或建）`path` 处的目录库；解不开的行丢掉，它的存档包下次重扫。
    pub fn open(path: &Path, protector: &dyn Protector) -> AppResult<Self> {
        let store = Store::open(path, protector, Durability::Normal, SCHEMA)
            .map_err(|e| AppError::new(e.code(ErrorCode::LocalStorageUnavailable)))?;
        let mut state = State::default();
        {
            let db = store.db();
            let read = |sql: &str| -> AppResult<Vec<(String, String, Vec<u8>)>> {
                let mut stmt = db.prepare(sql).map_err(|_| AppError::new(ErrorCode::LocalStorageUnavailable))?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(|_| AppError::new(ErrorCode::LocalStorageUnavailable))?;
                Ok(rows.filter_map(Result::ok).collect())
            };
            for (name, _, blob) in read("SELECT name, '', blob FROM packs")? {
                if let Ok(info) = store.sealer().open_json::<Value>(&format!("pack:{name}"), &blob) {
                    state.packs.insert(name, info);
                }
            }
            for (mid, pack, blob) in read("SELECT mid, coalesce(pack, ''), blob FROM mails")? {
                match store.sealer().open_json::<ArchiveRow>(&mid, &blob) {
                    Ok(row) => state.add(ArchiveRow { id: mid, ..row }),
                    Err(_) => {
                        state.packs.remove(&pack); // 下次重扫。
                    }
                }
            }
        }
        Ok(Self { store, state: Mutex::new(state) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.store.kv_get(key).ok().flatten()
    }

    pub fn set(&self, key: &str, value: &Value) -> AppResult<()> {
        self.store.kv_set(key, value).map_err(stored)
    }

    pub fn len(&self) -> usize {
        self.state().rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 换掉一个存档包的全部行（info 为 None：删掉这个包）。
    pub fn replace_pack(&self, name: &str, info: Option<Value>, rows: Vec<ArchiveRow>) -> AppResult<()> {
        let sealer = self.store.sealer();
        let mut sealed = Vec::new();
        for row in &rows {
            sealed.push((row.id.clone(), sealer.seal_json(&row.id, row).map_err(stored)?));
        }
        let pack_blob =
            info.as_ref().map(|i| sealer.seal_json(&format!("pack:{name}"), i)).transpose().map_err(stored)?;
        {
            let mut db = self.store.db();
            let tx = db.transaction().map_err(|_| AppError::new(ErrorCode::LocalStorageUnavailable))?;
            let run = || -> rusqlite::Result<()> {
                tx.execute("DELETE FROM mails WHERE pack=?1", params![name])?;
                match &pack_blob {
                    None => {
                        tx.execute("DELETE FROM packs WHERE name=?1", params![name])?;
                    }
                    Some(blob) => {
                        for (mid, blob) in &sealed {
                            tx.execute("INSERT OR REPLACE INTO mails VALUES (?1, ?2, ?3)", params![mid, name, blob])?;
                        }
                        tx.execute("INSERT OR REPLACE INTO packs VALUES (?1, ?2)", params![name, blob])?;
                    }
                }
                Ok(())
            };
            run().map_err(|_| AppError::new(ErrorCode::LocalStorageUnavailable))?;
            tx.commit().map_err(|_| AppError::new(ErrorCode::LocalStorageUnavailable))?;
        }
        let mut state = self.state();
        state.rows.retain(|_, r| r.pack != name);
        let State { rows: kept, seq, .. } = &mut *state;
        seq.retain(|id, _| kept.contains_key(id));
        match info {
            None => {
                state.packs.remove(name);
            }
            Some(info) => {
                state.packs.insert(name.to_owned(), info);
                for row in rows {
                    state.add(row); // 同一封在两个包里：先到的留下。
                }
            }
        }
        Ok(())
    }

    pub fn pack_info(&self, name: &str) -> Option<Value> {
        self.state().packs.get(name).cloned()
    }

    /// 让目录跟上存档文件夹（可没有）。`pst`：.pst 的扫描（由调用方提供，可没有）。
    pub fn scan(
        &self,
        folder: Option<&Path>,
        pst: Option<&dyn PstScan>,
        progress: &dyn Fn(usize, usize),
        cancelled: &dyn Fn() -> bool,
    ) -> AppResult<ScanResult> {
        let directory = folder.map(archive_dir);
        let mut names: Vec<String> = Vec::new();
        if let Some(dir) = &directory {
            let listing = std::fs::read_dir(dir).map_err(|_| AppError::new(ErrorCode::ArchiveNotFound))?;
            names = listing
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| PACK_NAME.is_match(n))
                .collect();
            names.sort();
        }
        let pst_units = pst.map_or(0, |p| p.units(self));
        let total = names.len() + pst_units;
        let gone: Vec<String> = self
            .state()
            .packs
            .keys()
            .filter(|n| !names.contains(n) && !(pst.is_some() && n.as_str() == PST_PACK))
            .cloned()
            .collect();
        for name in gone {
            self.replace_pack(&name, None, Vec::new())?;
        }
        let mut result = ScanResult { packs: total, ..ScanResult::default() };
        for (index, name) in names.iter().enumerate() {
            if cancelled() {
                break;
            }
            progress(index, total);
            if let Some(dir) = &directory {
                self.scan_pack(&dir.join(name), name, &mut result);
            }
        }
        if let Some(p) = pst
            && !cancelled()
        {
            let base = names.len();
            p.scan(self, &mut result, &|done| progress(base + done.min(pst_units), total));
        }
        progress(total, total);
        let (failed_packs, stale) = {
            let state = self.state();
            let failed_packs: Vec<&str> = result.failed.iter().filter_map(|f| f["pack"].as_str()).collect();
            // 跳过的包里仍读不出的记录也算，不只是这一次的。
            let stale: u64 = state
                .packs
                .iter()
                .filter(|(n, _)| !failed_packs.contains(&n.as_str()))
                .map(|(_, i)| i["failed"].as_u64().unwrap_or(0))
                .sum();
            (state.rows.len(), stale)
        };
        result.messages = failed_packs;
        result.at = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        let last = json!({"packs": result.packs, "scanned": result.scanned, "skipped": result.skipped,
            "messages": result.messages, "at": result.at, "failedCount": result.failed.len() as u64 + stale});
        self.set("lastScan", &last)?;
        Ok(result)
    }

    fn scan_pack(&self, path: &Path, name: &str, result: &mut ScanResult) {
        let outcome = (|| -> AppResult<()> {
            let stamp = reader::stamp(path).map_err(|_| AppError::new(ErrorCode::ArchiveNotFound))?;
            let stamp_json = json!([stamp.0, stamp.1 as u64]);
            // 没变：跳过，连同它读不出的记录（还会一样失败）。
            if self.pack_info(name).is_some_and(|i| i["stamp"] == stamp_json) {
                result.skipped += 1;
                return Ok(());
            }
            let (data, stamp) = reader::read_pack(path)?;
            let stamp_json = json!([stamp.0, stamp.1 as u64]);
            let (mut rows, mut failed) = (Vec::new(), Vec::new());
            for entry in reader::entries(&data)? {
                match entry {
                    Entry::Broken { name: record, .. } => failed.push(failure(name, &record, "directory")),
                    Entry::Record { name: record, offset, length } => {
                        match reader::decode(&data[offset..offset + length]) {
                            Ok(raw) => {
                                let digest = hex(&Sha256::digest(&raw));
                                let mut row = describe(&raw, &format!("arc:{}", &digest[..24]));
                                row.pack = name.to_owned();
                                (row.offset, row.length) = (Some(offset as u64), Some(length as u64));
                                (row.sha256, row.stamp) = (Some(digest), Some(stamp_json.clone()));
                                rows.push(row);
                            }
                            Err(e) => failed.push(failure(name, &record, e.code.as_str())),
                        }
                    }
                }
            }
            let info = json!({"stamp": stamp_json, "count": rows.len(), "failed": failed.len()});
            self.replace_pack(name, Some(info), rows)?;
            result.failed.extend(failed);
            result.scanned += 1;
            Ok(())
        })();
        if let Err(e) = outcome {
            result.failed.push(failure(name, "", e.code.as_str()));
        }
    }

    pub fn row(&self, mid: &str) -> Option<ArchiveRow> {
        self.state().rows.get(mid).cloned()
    }

    /// 原文：回到存档包重读，并与目录核对。.pst 里的由 `pst` 读。
    pub fn raw(&self, folder: Option<&Path>, mid: &str, pst: Option<&dyn PstScan>) -> AppResult<Vec<u8>> {
        let row = self.row(mid).ok_or_else(|| AppError::new(ErrorCode::MessageUnavailable))?;
        if row.pack == PST_PACK {
            return pst.ok_or_else(|| AppError::new(ErrorCode::ArchiveNotFound))?.raw(self, &row);
        }
        let folder = folder.ok_or_else(|| AppError::new(ErrorCode::ArchiveNotFound))?;
        let changed = || AppError::new(ErrorCode::ArchiveChanged);
        let stamp = row.stamp.as_ref().and_then(Value::as_array).ok_or_else(changed)?;
        let expected = (
            stamp.first().and_then(Value::as_u64).unwrap_or(0),
            u128::from(stamp.get(1).and_then(Value::as_u64).unwrap_or(0)),
        );
        let (offset, length) =
            (row.offset.unwrap_or(0), usize::try_from(row.length.unwrap_or(0)).map_err(|_| changed())?);
        let raw = reader::read_record(&archive_dir(folder).join(&row.pack), offset, length, expected)?;
        if row.sha256.as_deref() != Some(hex(&Sha256::digest(&raw)).as_str()) {
            return Err(changed());
        }
        Ok(raw)
    }

    /// 邮件列表里显示的样子（不带正文）。
    pub fn summary(&self, mid: &str) -> Option<Value> {
        self.row(mid).map(|r| summary_of(&r))
    }

    /// 新的在前。
    pub fn listing(&self, offset: usize, limit: usize) -> (Vec<Value>, usize) {
        let state = self.state();
        let mut rows: Vec<&ArchiveRow> = state.rows.values().collect();
        rows.sort_by(|a, b| b.ts.total_cmp(&a.ts).then_with(|| state.order(&a.id).cmp(&state.order(&b.id))));
        (rows.iter().skip(offset).take(limit).map(|r| summary_of(r)).collect(), rows.len())
    }

    /// 主题、人、附件名或正文含有每个词的行；主题里有词的在前，其次附件名，再按新旧。
    pub fn search(&self, query: &Search<'_>) -> (Vec<Value>, usize) {
        let terms: Vec<String> = query.terms.iter().filter(|t| !t.is_empty()).map(|t| t.to_lowercase()).collect();
        let sender = query.sender.to_lowercase();
        let state = self.state();
        let mut found: Vec<(usize, &ArchiveRow)> = Vec::new();
        for row in state.rows.values() {
            if query.since.is_some_and(|s| row.ts < s) || query.until.is_some_and(|u| row.ts >= u) {
                continue;
            }
            if !sender.is_empty() && !row.from.to_lowercase().contains(&sender) {
                continue;
            }
            let subject = row.subject.to_lowercase();
            let names = row.attachments.join(" ").to_lowercase();
            let hay = if query.subject_only {
                subject.clone()
            } else {
                [row.subject.as_str(), &row.from, &row.to, &row.cc, &row.attachments.join(" "), &row.text]
                    .join("\n")
                    .to_lowercase()
            };
            if terms.iter().all(|t| hay.contains(t)) {
                let score = terms
                    .iter()
                    .map(|t| {
                        if subject.contains(t) {
                            3
                        } else if names.contains(t) {
                            2
                        } else {
                            0
                        }
                    })
                    .sum();
                found.push((score, row));
            }
        }
        found.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.ts.total_cmp(&a.1.ts))
                .then_with(|| state.order(&a.1.id).cmp(&state.order(&b.1.id)))
        });
        let total = found.len();
        (found.iter().take(query.limit).map(|(_, r)| summary_of(r)).collect(), total)
    }
}

/// 搜索条件。
#[derive(Clone, Debug, Default)]
pub struct Search<'a> {
    pub terms: Vec<&'a str>,
    pub sender: &'a str,
    pub since: Option<f64>,
    pub until: Option<f64>,
    pub subject_only: bool,
    pub limit: usize,
}

/// .pst 的扫描与读取（`pst` 模块实现；目录只管存）。
pub trait PstScan {
    /// 要扫的邮件数（进度用）；没变时 1。
    fn units(&self, catalog: &Catalog) -> usize;
    fn scan(&self, catalog: &Catalog, result: &mut ScanResult, step: &dyn Fn(usize));
    fn raw(&self, catalog: &Catalog, row: &ArchiveRow) -> AppResult<Vec<u8>>;
}

/// 还读不了 .pst 时：已有的行留着，这次扫描记一条失败，打开时说格式不支持。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPst;

impl PstScan for NoPst {
    fn units(&self, _: &Catalog) -> usize {
        1
    }
    fn scan(&self, _: &Catalog, result: &mut ScanResult, _: &dyn Fn(usize)) {
        result.failed.push(failure(PST_PACK, "", ErrorCode::ArchiveUnsupported.as_str()));
    }
    fn raw(&self, _: &Catalog, _: &ArchiveRow) -> AppResult<Vec<u8>> {
        Err(AppError::new(ErrorCode::ArchiveUnsupported))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn summary_of(row: &ArchiveRow) -> Value {
    let first = hy_core::address::parse_list(&row.from).into_iter().next().unwrap_or_default();
    let name = if first.name.is_empty() { first.address.clone() } else { first.name };
    let mut out = Map::new();
    for (k, v) in [
        ("id", json!(row.id)),
        ("fid", json!("archive")),
        ("subject", json!(row.subject)),
        ("from", json!(row.from)),
        ("fromName", json!(name)),
        ("fromEmail", json!(first.address)),
        ("to", json!(row.to)),
        ("date", json!(row.date)),
        ("ts", json!(row.ts)),
        ("preview", json!(row.preview)),
        ("size", json!(row.size)),
        ("flags", json!({"read": true, "attached": !row.attachments.is_empty()})),
        ("archived", json!(true)),
        ("encrypted", json!(row.encrypted)),
        ("scheduleAt", Value::Null),
        ("tags", json!([])),
    ] {
        out.insert(k.into(), v);
    }
    Value::Object(out)
}
