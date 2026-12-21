//! 本地存档的应用层：设置（官方客户端账号文件夹、Outlook .pst）、扫描、列表、搜索，以及给读信用的原文来源。

use crate::{App, Args, guard};
use hy_archive::{Catalog, PstSource, Search};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_mail::{MailCache, Row};
use hy_vault::Protector;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const ARCHIVE_METHODS: [&str; 5] = ["archiveStatus", "setArchiveFolder", "archiveScan", "archiveView", "searchArchive"];

/// 一个账号的本地存档：设置在邮件缓存里，目录库在缓存旁，第一次用到时才打开。
pub(crate) struct Archive {
    path: PathBuf,
    protector: Arc<dyn Protector>,
    cache: Arc<MailCache>,
    catalog: Mutex<Option<Arc<Catalog>>>,
    /// 扫描中：（已做，总数）。
    scanning: Mutex<Option<(usize, usize)>>,
}

impl std::fmt::Debug for Archive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Archive").field("path", &self.path).finish_non_exhaustive()
    }
}

impl Archive {
    pub(crate) fn new(path: PathBuf, protector: Arc<dyn Protector>, cache: Arc<MailCache>) -> Self {
        Self { path, protector, cache, catalog: Mutex::new(None), scanning: Mutex::new(None) }
    }

    /// （账号文件夹，.pst）；空字符串表示没设。
    fn settings(&self) -> (String, String) {
        let saved: Map<String, Value> = self.cache.get("archive").unwrap_or_default();
        let text = |k: &str| saved.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        (text("folder"), text("pst"))
    }

    pub(crate) fn on(&self) -> bool {
        let (folder, pst) = self.settings();
        !folder.is_empty() || !pst.is_empty()
    }

    pub(crate) fn catalog(&self) -> AppResult<Arc<Catalog>> {
        let mut slot = guard(&self.catalog);
        if let Some(found) = slot.as_ref() {
            return Ok(found.clone());
        }
        let opened = Arc::new(Catalog::open(&self.path, &*self.protector)?);
        *slot = Some(opened.clone());
        Ok(opened)
    }

    /// 设了 .pst 时它的来源。
    fn pst(&self) -> Option<PstSource> {
        Some(self.settings().1).filter(|p| !p.is_empty()).map(|p| PstSource::new(Path::new(&p)))
    }

    fn folder(&self) -> Option<PathBuf> {
        Some(self.settings().0).filter(|f| !f.is_empty()).map(PathBuf::from)
    }

    fn status(&self) -> AppResult<Value> {
        let (folder, pst) = self.settings();
        let catalog = if self.on() { Some(self.catalog()?) } else { None };
        let scanning = guard(&self.scanning).map(|(done, total)| json!({"done": done, "total": total}));
        Ok(json!({"folder": folder, "pst": pst, "messages": catalog.as_ref().map_or(0, |c| c.len()),
            "lastScan": catalog.and_then(|c| c.get("lastScan")), "scanning": scanning}))
    }
}

impl hy_mail::LocalSource for Archive {
    fn raw(&self, mid: &str) -> AppResult<Vec<u8>> {
        if !self.on() {
            return Err(AppError::new(ErrorCode::ArchiveNotFound));
        }
        let pst = self.pst();
        self.catalog()?.raw(self.folder().as_deref(), mid, pst.as_ref().map(|p| p as &dyn hy_archive::PstScan))
    }

    fn summary(&self, mid: &str) -> Option<Row> {
        let summary = self.catalog().ok()?.summary(mid)?;
        serde_json::from_value(summary).ok()
    }
}

fn cleaned(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(|s| s.trim().trim_matches('"').to_owned()).unwrap_or_default()
}

impl App {
    fn set_archive_folder(&self, archive: &Archive, params: &Map<String, Value>) -> AppResult<Value> {
        let folder = cleaned(params.get("folder"));
        if !folder.is_empty() && (folder.chars().count() > 500 || !hy_archive::archive_dir(Path::new(&folder)).is_dir())
        {
            return Err(AppError::new(ErrorCode::ArchiveNotFound));
        }
        // pst 不传：保留原来的；空字符串：关掉。
        let pst = match params.get("pst") {
            None | Some(Value::Null) => archive.settings().1,
            other => cleaned(other),
        };
        if !pst.is_empty() {
            let path = Path::new(&pst);
            let is_pst = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pst"));
            if pst.chars().count() > 500 || !is_pst || !path.is_file() {
                return Err(AppError::new(ErrorCode::ArchivePstNotFound));
            }
        }
        archive.cache.set("archive", &json!({"folder": folder, "pst": pst})).map_err(|_| crate::stored())?;
        archive.status()
    }

    /// 让目录跟上存档（第一次要几分钟；没变的存档包跳过）。
    fn archive_scan(&self, archive: &Archive) -> AppResult<Value> {
        if self.usage.is_hidden("tools.archive") {
            return archive.status();
        }
        if !archive.on() {
            return Err(AppError::new(ErrorCode::ArchiveNotFound));
        }
        {
            let mut scanning = guard(&archive.scanning);
            if scanning.is_some() {
                return Err(AppError::new(ErrorCode::ArchiveScanning));
            }
            *scanning = Some((0, 0));
        }
        let step = |done: usize, total: usize| {
            *guard(&archive.scanning) = Some((done, total));
            self.emit("archiveProgress", json!({"done": done, "total": total}));
        };
        let pst = archive.pst();
        let result = archive.catalog().and_then(|c| {
            c.scan(archive.folder().as_deref(), pst.as_ref().map(|p| p as &dyn hy_archive::PstScan), &step, &|| false)
        });
        *guard(&archive.scanning) = None;
        let result = result?;
        let mut status = archive.status()?;
        status["failed"] = json!(result.failed.iter().take(50).collect::<Vec<_>>());
        Ok(status)
    }

    /// 本地存档里符合搜索框（每个词）和它支持的筛选的邮件。
    fn search_archive(&self, archive: &Archive, params: &Map<String, Value>) -> AppResult<Value> {
        let empty = json!({"rows": [], "total": 0});
        if !archive.on() {
            return Ok(empty);
        }
        let filters = match params.get("filters") {
            None | Some(Value::Null) => hy_core::search::SearchFilters::default(),
            Some(v) => hy_core::search::SearchFilters::parse(v)?,
        };
        if filters.to.is_some() || filters.unread || filters.flagged || filters.folder.is_some() {
            return Ok(empty); // 存档邮件满足不了的条件（或别的文件夹）。
        }
        let query = params.get("query").and_then(Value::as_str).unwrap_or_default();
        let day = |d: &Option<String>| d.as_deref().map(|d| hy_core::mail_time::epoch_seconds(d) as f64);
        let search = Search {
            terms: query.split_whitespace().collect(),
            sender: filters.from.as_deref().or(filters.with.as_deref()).unwrap_or_default(),
            since: day(&filters.since),
            until: day(&filters.until).map(|u| u + 86400.0),
            subject_only: filters.subject_only,
            limit: 200,
        };
        let (mut rows, total) = archive.catalog()?.search(&search);
        if filters.attachment {
            rows.retain(|r| r["flags"]["attached"] == true);
        }
        Ok(json!({"rows": rows, "total": total}))
    }

    pub(crate) fn archive_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !ARCHIVE_METHODS.contains(&method) {
            return Ok(None);
        }
        let account = self.account()?;
        let archive = &*account.archive;
        let a = Args(params);
        let value = match method {
            "archiveStatus" => archive.status()?,
            "setArchiveFolder" => self.set_archive_folder(archive, params)?,
            "archiveScan" => self.archive_scan(archive)?,
            "archiveView" => {
                if !archive.on() {
                    return Ok(Some(json!({"rows": [], "total": 0})));
                }
                let offset = usize::try_from(a.int_or("offset", 0)?).unwrap_or(0);
                let limit = usize::try_from(a.int_or("limit", 5000)?.clamp(1, 5000)).unwrap_or(1);
                let (rows, total) = archive.catalog()?.listing(offset, limit);
                json!({"rows": rows, "total": total})
            }
            _ => self.search_archive(archive, params)?,
        };
        Ok(Some(value))
    }
}
