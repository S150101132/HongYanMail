//! 列表与读信：文件夹、共享邮箱、分页列表、下载与解析（含 S/MIME）、已解析邮件的内存缓存、预取。

use crate::cache::{MailCache, Row};
use crate::folders::{self, FolderView, SharedView};
use crate::server::MailServer;
use chrono::Utc;
use hy_core::consent::EncryptionState;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_crypto::{CryptoService, SignatureReport};
use hy_mime::{AttachmentInfo, CidResources, MessageDocument, parse_mime};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// 传输层拒绝更大的响应；这样的邮件按部分读。
pub const RAW_LIMIT: i64 = 64 * 1024 * 1024;
/// 正文里显示的图片超过这个大小就留作附件。
pub const INLINE_LIMIT: i64 = 5 * 1024 * 1024;
/// 内存里保留的已解析邮件：重开不再解析和解密。
pub const DOC_KEEP: usize = 60;
pub const DOC_BUDGET: usize = 200 * 1024 * 1024;
/// 按部分读取的邮件的 `raw_digest`：附件在打开时才取。
pub const PARTED: &str = "server-parts";
/// 预取的线程数；比这大的邮件排在后面下载。
const PREFETCHERS: usize = 4;
const PREFETCH_LATER: i64 = 2 * 1024 * 1024;
/// 预取时只解析这么大以内的邮件。
const WARM_LIMIT: usize = 5 * 1024 * 1024;
pub(crate) const OFFLINE: [ErrorCode; 2] = hy_core::error::NETWORK;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 打开之后的缓存读写失败（磁盘、权限）。
pub(crate) fn stored(_: hy_vault::VaultError) -> AppError {
    AppError::new(ErrorCode::LocalStorageUnavailable)
}

/// 一封解析好的邮件。
#[derive(Clone, Debug)]
pub struct Document {
    pub doc: MessageDocument,
    pub signature: Option<SignatureReport>,
}

impl Document {
    fn size(&self) -> usize {
        self.doc.html.as_ref().map_or(0, String::len)
            + self.doc.text.len()
            + self.doc.attachment_payloads.values().map(Vec::len).sum::<usize>()
            + self.doc.cid_resources.values().map(|(_, b)| b.len()).sum::<usize>()
    }

    pub fn is_parted(&self) -> bool {
        self.doc.raw_digest == PARTED
    }
}

/// 解析原始邮件：先剥一层签名，加密的用本机证书解开。证书未解锁时返回“锁定”状态的文档。
/// 外层的发件人、收件人、主题等头总以外层为准（内层可能被伪造）。
pub fn parse(raw: &[u8], mid: &str, crypto: &CryptoService) -> AppResult<Document> {
    let now = Utc::now();
    let outer = mailparse::parse_headers(raw).map(|(h, _)| h).unwrap_or_default();
    let header_values = |name: &str| -> Vec<String> {
        outer.iter().filter(|h| h.get_key_ref().eq_ignore_ascii_case(name)).map(|h| h.get_value()).collect()
    };
    let sender = header_values("from")
        .first()
        .and_then(|f| hy_core::address::parse_list(f).into_iter().next())
        .map(|m| m.address)
        .unwrap_or_default();
    let inner = |content: &[u8], state: EncryptionState, signature: Option<SignatureReport>| {
        let mut doc = parse_mime(content, mid, true);
        // 外层是服务器收到的头：外层没有的（例如 Reply-To、Cc）内层也不能自己加，否则回复可能被引到外部地址。
        for name in ["from", "to", "cc", "subject", "reply-to", "message-id", "references", "date"] {
            let values = header_values(name);
            if values.is_empty() {
                doc.headers.remove(name);
            } else {
                doc.headers.insert(name.to_owned(), values);
            }
        }
        if state != EncryptionState::None {
            doc.encryption_state = state;
        }
        Document { doc, signature }
    };
    if let Ok(Some((content, report))) = hy_crypto::unwrap_signed(raw, &sender, now)
        && !content.is_empty()
    {
        return Ok(inner(&content, EncryptionState::None, Some(report)));
    }
    if hy_crypto::detect_envelope_format(raw).ok().flatten() == Some(hy_crypto::EnvelopeFormat::SmimeEnvelopedData) {
        return match crypto.decrypt(raw, &sender, now) {
            Ok(result) => Ok(inner(&result.mime_bytes, EncryptionState::Decrypted, result.signature)),
            Err(ErrorCode::CertLocked) => {
                let mut doc = parse_mime(raw, mid, true);
                doc.encryption_state = EncryptionState::Locked;
                Ok(Document { doc, signature: None })
            }
            Err(code) => Err(AppError::new(code)),
        };
    }
    Ok(Document { doc: parse_mime(raw, mid, true), signature: None })
}

/// 已解析邮件：最近打开的在前，超过数量或体积时最老的出去。清空后代号加一，之前开始的解析结果不再收下。
#[derive(Default)]
struct Docs {
    order: VecDeque<String>,
    map: HashMap<String, Arc<Document>>,
    generation: u64,
}

impl Docs {
    fn total(&self) -> usize {
        self.map.values().map(|d| d.size()).sum()
    }

    fn touch(&mut self, mid: &str, document: Arc<Document>) {
        self.order.retain(|m| m != mid);
        self.order.push_front(mid.to_owned());
        self.map.insert(mid.to_owned(), document);
        let mut total = 0;
        let mut keep = 0;
        for m in &self.order {
            total += self.map.get(m).map_or(0, |d| d.size());
            if keep >= 1 && (keep >= DOC_KEEP || total > DOC_BUDGET) {
                break;
            }
            keep += 1;
        }
        for gone in self.order.split_off(keep) {
            self.map.remove(&gone);
        }
    }

    /// 预取的邮件排在最后，只在有空位时放入，绝不挤掉用户打开过的。
    fn warm(&mut self, mid: &str, document: Arc<Document>) -> bool {
        if self.map.contains_key(mid) {
            return true;
        }
        if self.map.len() >= DOC_KEEP || self.total() + document.size() > DOC_BUDGET {
            return false;
        }
        self.order.push_back(mid.to_owned());
        self.map.insert(mid.to_owned(), document);
        true
    }
}

/// 首屏：缓存里的文件夹和第一页，不联网。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedView {
    pub folders: Vec<FolderView>,
    pub rows: Vec<Row>,
    pub cached_total: usize,
}

/// 服务器的一页。
#[derive(Clone, Debug, Serialize)]
pub struct Page {
    pub rows: Vec<Row>,
    pub total: Option<i64>,
    pub offset: i64,
    pub more: bool,
}

/// 一个账号的邮件读取。所有方法可从多个线程调用；网络调用不持锁。
/// 只在这台电脑上的邮件（本地存档 `arc:`）：原文和列表行由它给，不经服务器、不进缓存。
pub trait LocalSource: Send + Sync {
    fn raw(&self, mid: &str) -> AppResult<Vec<u8>>;
    fn summary(&self, mid: &str) -> Option<Row>;
}

pub struct Mail {
    pub(crate) server: Arc<dyn MailServer>,
    pub(crate) cache: Arc<MailCache>,
    pub(crate) crypto: Arc<CryptoService>,
    pub(crate) folders: Mutex<Vec<FolderView>>,
    pub(crate) shared: Mutex<Vec<SharedView>>,
    docs: Mutex<Docs>,
    /// 打开与预取可能同时要同一封新邮件：后到的等先到的，不重复下载。
    body_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// 预取一批一批来，不同时开很多下载。
    prefetching: Mutex<()>,
    local: Mutex<Option<Arc<dyn LocalSource>>>,
    /// 只读打开的 .eml（`eml:` 编号 → 原文），最近的 16 个，只在内存里。
    imported: Mutex<Vec<(String, Arc<Vec<u8>>)>>,
}

impl std::fmt::Debug for Mail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mail").finish_non_exhaustive()
    }
}

impl Mail {
    pub fn new(server: Arc<dyn MailServer>, cache: Arc<MailCache>, crypto: Arc<CryptoService>) -> Self {
        let shared = cache.get::<Vec<SharedView>>("shared").unwrap_or_default();
        let folders = cache.get::<Vec<FolderView>>("folders").unwrap_or_default();
        Self {
            server,
            cache,
            crypto,
            folders: Mutex::new(folders),
            shared: Mutex::new(shared),
            docs: Mutex::new(Docs::default()),
            body_locks: Mutex::default(),
            prefetching: Mutex::new(()),
            local: Mutex::new(None),
            imported: Mutex::new(Vec::new()),
        }
    }

    /// 只读打开一个 .eml 文件（双击打开、邮件里附带的邮件）：放在内存里，给一个读信窗口能用的 `eml:` 编号
    /// （能回复、转发；不存盘也不上传）。
    pub fn import_eml(&self, raw: Vec<u8>) -> AppResult<String> {
        if raw.is_empty() {
            return Err(ErrorCode::EmlInvalid.into());
        }
        if raw.len() > MAX_EML_BYTES {
            return Err(ErrorCode::EmlTooLarge.into());
        }
        if !looks_like_mail(&raw) {
            return Err(ErrorCode::EmlInvalid.into());
        }
        use sha2::Digest;
        let digest = sha2::Sha256::digest(&raw);
        let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
        let mid = format!("eml:{hex}");
        let mut imported = lock(&self.imported);
        imported.retain(|(k, _)| *k != mid);
        imported.insert(0, (mid.clone(), Arc::new(raw)));
        imported.truncate(16);
        Ok(mid)
    }

    /// 邮件里附带的邮件（message/rfc822 或 .eml 附件）像本地 .eml 一样只读打开。
    pub fn open_attached_mail(&self, mid: &str, part: &str) -> AppResult<String> {
        let found = self.attachment(mid, part)?;
        if found.media_type.to_lowercase() != "message/rfc822" && !found.name.to_lowercase().ends_with(".eml") {
            return Err(ErrorCode::PreviewUnavailable.into());
        }
        self.import_eml(found.data)
    }

    /// 接上本地存档（应用层登录时）。
    pub fn set_local(&self, source: Arc<dyn LocalSource>) {
        *lock(&self.local) = Some(source);
    }

    fn local_source(&self) -> AppResult<Arc<dyn LocalSource>> {
        lock(&self.local).clone().ok_or_else(|| AppError::new(ErrorCode::ArchiveNotFound))
    }

    /// 列表行：缓存里的，本地存档的由存档给。
    pub fn summary(&self, mid: &str) -> Option<Row> {
        if Self::local_only(mid) {
            return lock(&self.local).clone().and_then(|s| s.summary(mid));
        }
        self.cache.summary(mid)
    }

    pub fn cache(&self) -> &MailCache {
        &self.cache
    }

    // ------------------------------------------------------------ 文件夹

    /// 文件夹树。离线时用上次缓存的。
    pub fn folders(&self, refresh: bool) -> AppResult<Vec<FolderView>> {
        if !refresh && let Some(known) = Some(lock(&self.folders).clone()).filter(|f| !f.is_empty()) {
            return Ok(known);
        }
        let listed = match self.server.list_folders(&folders::mailbox_arg(None)?) {
            Ok(list) => list,
            Err(e) if OFFLINE.contains(&e.code) => {
                return self.cache.get::<Vec<FolderView>>("folders").filter(|f| !f.is_empty()).ok_or(e);
            }
            Err(e) => return Err(e),
        };
        let ordered = folders::ordered(listed.iter().map(|f| FolderView::new(f, None)).collect());
        self.cache.set("folders", &ordered).map_err(stored)?;
        *lock(&self.folders) = ordered.clone();
        Ok(ordered)
    }

    fn shared_ids(&self) -> Vec<String> {
        lock(&self.shared).iter().map(|s| s.id.clone()).collect()
    }

    /// 本账号可以打开的共享邮箱及其文件夹。某个邮箱的文件夹取不到时保留上次的；
    /// 不再共享的邮箱的邮件离开缓存。
    pub fn shared_mailboxes(&self, refresh: bool) -> AppResult<Vec<SharedView>> {
        let known = lock(&self.shared).clone();
        if !refresh && !known.is_empty() {
            return Ok(known);
        }
        let boxes = match self.server.shared_mailboxes() {
            Ok(b) => b,
            Err(e) if !known.is_empty() && OFFLINE.contains(&e.code) => return Ok(known),
            Err(e) => return Err(e),
        };
        let mut result = Vec::with_capacity(boxes.len());
        for info in &boxes {
            let listed = match self.server.list_folders(&folders::mailbox_arg(Some(&info.id))?) {
                Ok(list) => Some(list),
                Err(e) if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) => return Err(e),
                Err(_) => None,
            };
            let views = match listed {
                Some(list) => folders::ordered(list.iter().map(|f| FolderView::new(f, Some(&info.id))).collect()),
                None => known.iter().find(|k| k.id == info.id).map(|k| k.folders.clone()).unwrap_or_default(),
            };
            result.push(SharedView::new(info, views));
        }
        self.cache.set("shared", &result).map_err(stored)?;
        let keep: HashSet<String> = result.iter().map(|s| s.id.clone()).collect();
        let revoked: Vec<String> = known.iter().map(|k| k.id.clone()).filter(|id| !keep.contains(id)).collect();
        *lock(&self.shared) = result.clone();
        self.cache.drop_mailboxes(&keep, &revoked).map_err(stored)?;
        if !revoked.is_empty() {
            // 取消共享后，已解析的那些邮件也不能再读（进行中的解析因代号变化不会收下）。
            self.clear_documents();
        }
        Ok(result)
    }

    /// 页面上的 id → (服务器 id, 共享邮箱)。
    pub fn locate(&self, value: &str) -> (String, Option<String>) {
        let ids = self.shared_ids();
        folders::locate(value, ids.iter().map(String::as_str))
    }

    // ------------------------------------------------------------ 列表

    pub fn cached_view(&self, folder_id: &str, unread_only: bool, limit: usize) -> CachedView {
        let (rows, cached_total) = self.cache.summaries(folder_id, 0, limit, unread_only);
        CachedView { folders: self.cache.get("folders").unwrap_or_default(), rows, cached_total }
    }

    pub fn messages(&self, folder_id: &str, offset: i64, limit: i64, unread_only: bool) -> AppResult<Page> {
        let (fid, mailbox) = self.locate(folder_id);
        let page = self.server.list_messages(&fid, offset, limit, &folders::mailbox_arg(mailbox.as_deref())?)?;
        let rows: Vec<Row> = page
            .items
            .iter()
            .map(|item| {
                let mut row = Row::from_summary(item);
                if let Some(b) = &mailbox {
                    row.id = format!("{}@{b}", row.id);
                    row.fid = format!("{}@{b}", row.fid);
                    row.mailbox = Some(b.clone());
                }
                row
            })
            .collect();
        self.cache.put_summaries(folder_id, &rows, offset == 0).map_err(stored)?;
        let more = i64::try_from(rows.len()).is_ok_and(|n| n == limit);
        let rows = if unread_only { rows.into_iter().filter(|r| !r.flag("read")).collect() } else { rows };
        Ok(Page { rows, total: page.total, offset, more })
    }

    // ------------------------------------------------------------ 读信

    /// 缓存的原始邮件，或下载一次放进缓存。
    pub fn raw(&self, mid: &str) -> AppResult<Vec<u8>> {
        if mid.starts_with("eml:") {
            let found = lock(&self.imported).iter().find(|(k, _)| k == mid).map(|(_, raw)| raw.clone());
            return found.map(|raw| raw.to_vec()).ok_or_else(|| AppError::new(ErrorCode::MessageUnavailable));
        }
        if Self::local_only(mid) {
            return self.local_source()?.raw(mid);
        }
        if let Some(raw) = self.cache.get_body(mid).map_err(stored)? {
            return Ok(raw);
        }
        // 每封一把锁：下载大附件的那封不挡住别的。没人用的顺手清掉。
        let one = {
            let mut locks = lock(&self.body_locks);
            locks.retain(|_, l| Arc::strong_count(l) > 1);
            locks.entry(mid.to_owned()).or_default().clone()
        };
        let _guard = lock(&one);
        if let Some(raw) = self.cache.get_body(mid).map_err(stored)? {
            return Ok(raw);
        }
        let (remote, mailbox) = self.locate(mid);
        let raw = self.server.fetch_mime(&remote, &folders::mailbox_arg(mailbox.as_deref())?)?;
        // 下载期间邮箱被取消共享：不写进缓存。
        if self.locate(mid).1 == mailbox {
            self.cache.put_body(mid, &raw).map_err(stored)?;
        }
        Ok(raw)
    }

    /// 已知的文件夹（不读网络）。
    /// 已知的文件夹：这次运行列过的，否则上次存的（不读网络）。
    pub fn known_folders(&self) -> Vec<FolderView> {
        let known = lock(&self.folders).clone();
        if known.is_empty() { self.cache.get::<Vec<FolderView>>("folders").unwrap_or_default() } else { known }
    }

    /// 已在内存里的邮件（不读网络、不解析）；关联到任务时取信头用。
    pub fn cached_document(&self, mid: &str) -> Option<Arc<Document>> {
        lock(&self.docs).map.get(mid).cloned()
    }

    /// 解析好的邮件（内存里有就直接用）。超大邮件按部分读。证书未解锁的不留在内存里，解锁后重开会解密。
    pub fn document(&self, mid: &str) -> AppResult<Arc<Document>> {
        let generation = {
            let mut docs = lock(&self.docs);
            if let Some(found) = docs.map.get(mid).cloned() {
                docs.touch(mid, found.clone());
                return Ok(found);
            }
            docs.generation
        };
        let large = self.cache.summary(mid).and_then(|r| r.size).unwrap_or(0) > RAW_LIMIT;
        let document = if large && !self.cache.has_body(mid) {
            self.parted_document(mid)?
        } else {
            match self.raw(mid) {
                Ok(raw) => parse(&raw, mid, &self.crypto)?,
                Err(e) if e.code == ErrorCode::ResponseTooLarge => self.parted_document(mid)?,
                Err(e) => return Err(e),
            }
        };
        let document = Arc::new(document);
        if document.doc.encryption_state != EncryptionState::Locked {
            let mut docs = lock(&self.docs);
            if docs.generation == generation {
                docs.touch(mid, document.clone());
            }
        }
        Ok(document)
    }

    /// 一封邮件的已解析结果作废（彻底删除后）。
    pub(crate) fn forget_document(&self, mid: &str) {
        let mut docs = lock(&self.docs);
        docs.order.retain(|m| m != mid);
        docs.map.remove(mid);
    }

    /// 已解析的邮件作废（退出登录、证书变化）。
    pub fn clear_documents(&self) {
        let mut docs = lock(&self.docs);
        docs.order.clear();
        docs.map.clear();
        docs.generation += 1;
    }

    /// 超过下载上限的邮件（大附件）像网页版那样按部分读：正文和它显示的图片现在取，
    /// 附件打开或保存时才取。加密邮件只能整封读，所以仍然拒绝。
    fn parted_document(&self, mid: &str) -> AppResult<Document> {
        let (remote, mailbox) = self.locate(mid);
        let mailbox = folders::mailbox_arg(mailbox.as_deref())?;
        let structure = self.server.read_structure(&remote, &mailbox)?;
        let part_id = |key: &str| {
            structure
                .get(key)
                .and_then(Value::as_object)
                .and_then(|o| o.get("id"))
                .map(value_text)
                .filter(|p| !p.is_empty())
        };
        let fetch = |part: &str| self.server.fetch_part(&remote, part, &mailbox);
        let source =
            part_id("html").map(|p| fetch(&p)).transpose()?.map(|b| hy_mime::decode_unlabeled(&b)).unwrap_or_default();
        let text =
            part_id("text").map(|p| fetch(&p)).transpose()?.map(|b| hy_mime::decode_unlabeled(&b)).unwrap_or_default();
        if source.is_empty() && text.is_empty() {
            return Err(AppError::new(ErrorCode::ResponseTooLarge));
        }
        let shown = cid_references(&source);
        let mut resources = CidResources::new();
        let mut attachments = Vec::new();
        for item in
            structure.get("attachments").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object)
        {
            let Some(id) = item.get("id").map(value_text).filter(|i| !i.is_empty()) else { continue };
            let kind =
                item.get("contentType").and_then(Value::as_str).unwrap_or("application/octet-stream").to_lowercase();
            let size = item.get("estimateSize").and_then(Value::as_i64);
            let cid = hy_mime::normalize_cid(item.get("contentId").and_then(Value::as_str).unwrap_or(""));
            let name = hy_mime::clean_name(item.get("filename").and_then(Value::as_str).filter(|n| !n.is_empty()));
            let listed = AttachmentInfo {
                part_id: id.clone(),
                name,
                media_type: kind.clone(),
                size: size.and_then(|s| usize::try_from(s).ok()),
            };
            let inline = !cid.is_empty()
                && shown.contains(&cid)
                && hy_mime::IMAGE_TYPES.contains(&kind.as_str())
                && size.unwrap_or(0) <= INLINE_LIMIT;
            match inline.then(|| fetch(&id)) {
                Some(Ok(bytes)) => {
                    resources.insert(cid, (kind, bytes));
                }
                _ => attachments.push(listed),
            }
        }
        let names = |key: &str| -> Vec<String> {
            structure
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(value_text)
                .filter(|v| !v.is_empty())
                .collect()
        };
        let mut headers = std::collections::BTreeMap::new();
        for key in ["from", "to", "cc"] {
            let list = names(key);
            if !list.is_empty() {
                headers.insert(key.to_owned(), list);
            }
        }
        if let Some(subject) = structure.get("subject").map(value_text).filter(|s| !s.is_empty()) {
            headers.insert("subject".to_owned(), vec![subject]);
        }
        let html = (!source.is_empty()).then(|| hy_mime::sanitize_rich_html(&source, &resources, false));
        let text = if text.is_empty() { hy_mime::html_to_text(html.as_deref().unwrap_or("")) } else { text };
        Ok(Document {
            doc: MessageDocument {
                remote_id: mid.to_owned(),
                raw_digest: PARTED.to_owned(),
                text,
                html,
                attachments,
                headers,
                cid_resources: resources,
                ..MessageDocument::default()
            },
            signature: None,
        })
    }

    // ------------------------------------------------------------ 预取

    /// 提前下载正文，打开时秒开；最新的几封还提前解析好。后台运行：吞掉所有失败。
    /// `limit` 只计下载次数；已缓存的只花一次查找。
    pub fn prefetch(&self, ids: &[String], limit: usize) -> usize {
        let _batch = lock(&self.prefetching);
        let mut seen = HashSet::new();
        let unique: Vec<&String> = ids.iter().filter(|m| seen.insert(m.as_str())).collect();
        let mut missing: Vec<&String> =
            unique.iter().copied().filter(|m| !self.cache.has_body(m)).take(limit).collect();
        // 带大附件的放最后：几个线程从同一个队里取，一封大的只占一个线程。
        missing.sort_by_key(|m| self.cache.summary(m).and_then(|r| r.size).unwrap_or(0) > PREFETCH_LATER);
        let next = AtomicUsize::new(0);
        let fetched = std::thread::scope(|scope| {
            let one = || {
                let take = || missing.get(next.fetch_add(1, Ordering::Relaxed));
                std::iter::from_fn(take).filter(|m| self.raw(m).is_ok()).count()
            };
            let workers: Vec<_> = (0..missing.len().min(PREFETCHERS)).map(|_| scope.spawn(one)).collect();
            workers.into_iter().map(|w| w.join().unwrap_or(0)).sum()
        });
        let generation = lock(&self.docs).generation;
        for mid in unique.into_iter().take(6) {
            if lock(&self.docs).map.contains_key(mid.as_str()) {
                continue;
            }
            if self.cache.summary(mid).and_then(|r| r.size).unwrap_or(0) > WARM_LIMIT as i64 {
                continue;
            }
            let Ok(Some(raw)) = self.cache.get_body(mid) else { continue };
            if raw.len() > WARM_LIMIT {
                continue;
            }
            let Ok(document) = parse(&raw, mid, &self.crypto) else { continue };
            if document.doc.encryption_state == EncryptionState::Locked {
                continue;
            }
            let _ = self.signature_view(&document); // 和公司目录比对签名证书要联网：先比好，打开时不等。
            let mut docs = lock(&self.docs);
            if docs.generation != generation || !docs.warm(mid, Arc::new(document)) {
                break;
            }
        }
        fetched
    }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// 正文 HTML 里引用的 cid:（规范化后）。
fn cid_references(html: &str) -> HashSet<String> {
    let mut found = HashSet::new();
    // ASCII 小写不改变字节位置，所以可以在小写副本里找、在原文里取。
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(i) = lower[offset..].find("cid:") {
        offset += i + 4;
        let rest = &html[offset..];
        let end = rest.find(|c: char| matches!(c, '"' | '\'' | '>' | ')') || c.is_whitespace()).unwrap_or(rest.len());
        found.insert(hy_mime::normalize_cid(&rest[..end]));
        offset += end;
    }
    found
}

/// 能打开的 .eml 最大字节数。
pub const MAX_EML_BYTES: usize = 40 * 1024 * 1024;

/// 头部有发件人或主题，且 From/To/Subject/Date/Message-ID 至少一个有值（原系统的判断）。
fn looks_like_mail(raw: &[u8]) -> bool {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").or_else(|| raw.windows(2).position(|w| w == b"\n\n"));
    let head = String::from_utf8_lossy(&raw[..end.unwrap_or(raw.len())]);
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in head.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = fields.last_mut() {
                last.1.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            if name.is_empty() || name.contains(' ') {
                break; // 不像头部的一行：头部到此为止（同原系统的解析）。
            }
            fields.push((name.trim().to_lowercase(), value.trim().to_owned()));
        } else {
            break;
        }
    }
    let has = |k: &str| fields.iter().any(|(n, v)| n == k && !v.is_empty());
    (has("from") || has("subject")) && ["from", "to", "subject", "date", "message-id"].iter().any(|k| has(k))
}
