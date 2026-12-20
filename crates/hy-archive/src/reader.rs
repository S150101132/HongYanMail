//! 官方客户端本地存档（archmails/*.cmpack）的只读解码。
//!
//! 格式依据用户验证过的 coremail-reader（decode_cache.mjs，2026-10-12）：
//!
//! - `.cmpack`：`CMDR` 目录，1024 字节一页；64 字节一项（数据页号、记录名 `*.data`），前 15 项在 576，
//!   其余在一个扩展页。每项指向一个 `PGFN` 页：记录长度和一段连续数据。
//! - 记录：`cmms` 头（解码后长度在 16），然后是 `CMCD` 块（输出与输入大小、32 字节头、各一个 Zstandard 帧），
//!   一个零块，再是重复每块位置和大小的 `CMCT` 表。旧记录是一个裸 Zstandard 帧。
//! - 原文：解码结果截到长度，再用一个字节异或：能让开头变成 RFC 822 头的那个字节就是钥匙。
//!
//! 别的格式一律拒绝（ARCHIVE_UNSUPPORTED），不猜。

use hy_core::error::{AppError, AppResult, ErrorCode};
use regex::bytes::Regex;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

pub const PAGE: u64 = 1024;
pub const PACK_LIMIT: u64 = 512 * 1024 * 1024;
pub const RECORD_LIMIT: usize = 64 * 1024 * 1024;
pub const OUTPUT_LIMIT: usize = 128 * 1024 * 1024;
const MAGIC: &[u8] = b"\x28\xb5\x2f\xfd";
static FIRST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9-]*:").unwrap_or_else(|_| unreachable!()));
static KNOWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im-u)^(?:From|Subject|Date|Received|Return-Path|Message-ID|MIME-Version):")
        .unwrap_or_else(|_| unreachable!())
});

fn bad() -> AppError {
    AppError::new(ErrorCode::ArchiveUnsupported)
}

fn u32_at(b: &[u8], at: usize) -> AppResult<u32> {
    b.get(at..at + 4).and_then(|s| s.try_into().ok()).map(u32::from_le_bytes).ok_or_else(bad)
}

fn u64_at(b: &[u8], at: usize) -> AppResult<u64> {
    b.get(at..at + 8).and_then(|s| s.try_into().ok()).map(u64::from_le_bytes).ok_or_else(bad)
}

/// 目录里的一项：能用的（名字、位置、长度），或不能用的（名字、原因）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Record { name: String, offset: usize, length: usize },
    Broken { name: String, reason: &'static str },
}

/// 存档包的目录。
pub fn entries(buffer: &[u8]) -> AppResult<Vec<Entry>> {
    if buffer.len() < 1536 || &buffer[..4] != b"CMDR" || u64::from(u32_at(buffer, 260)?) != PAGE {
        return Err(bad());
    }
    let (extension, extra, count) = (u64_at(buffer, 512)?, u64_at(buffer, 520)?, u64_at(buffer, 528)?);
    if count > 31 || (count > 15 && (extra != 1 || extension == 0)) {
        return Err(bad());
    }
    let len = buffer.len() as u64;
    let mut out = Vec::new();
    for i in 0..count {
        let at = if i < 15 { 576 + i * 64 } else { 512 + extension.saturating_mul(PAGE) + (i - 15) * 64 };
        if at.saturating_add(64) > len {
            return Err(bad());
        }
        let at = at as usize;
        let raw_name = &buffer[at + 8..at + 64];
        let name = String::from_utf8_lossy(raw_name.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
        let block = u64_at(buffer, at)?;
        let page = 512u64.saturating_add(block.saturating_mul(PAGE));
        let found = (|| -> Result<(usize, usize), &'static str> {
            if block == 0 || page.saturating_add(PAGE) > len || &buffer[page as usize..page as usize + 4] != b"PGFN" {
                return Err("page");
            }
            let page = page as usize;
            let num = |at| u64_at(buffer, at).map_err(|_| "page");
            if num(page + 8)? != 0 {
                return Err("fragmented");
            }
            let length = num(page + 24)?;
            let (data_block, pages) = (num(page + 64)?, num(page + 72)?);
            let offset = 512u64.saturating_add(data_block.saturating_mul(PAGE));
            if data_block == 0 || pages == 0 || pages.saturating_mul(PAGE) < length {
                return Err("extent");
            }
            if !name.ends_with(".data") || length == 0 || offset.saturating_add(length) > len {
                return Err("bounds");
            }
            Ok((offset as usize, length as usize))
        })();
        out.push(match found {
            Ok((offset, length)) => Entry::Record { name, offset, length },
            Err(reason) => Entry::Broken { name: if name.is_empty() { format!("#{i}") } else { name }, reason },
        });
    }
    Ok(out)
}

/// 一个 Zstandard 帧，最多 `limit` 字节。
fn zstd(data: &[u8], limit: usize) -> AppResult<Vec<u8>> {
    let mut source = data;
    let decoder = ruzstd::decoding::StreamingDecoder::new(&mut source).map_err(|_| bad())?;
    let mut out = Vec::new();
    decoder.take(limit as u64 + 1).read_to_end(&mut out).map_err(|_| bad())?;
    if out.len() > limit {
        return Err(bad());
    }
    Ok(out)
}

/// 找出异或的那个字节，还原原文。
pub fn unmask(raw: Vec<u8>) -> AppResult<Vec<u8>> {
    let head = &raw[..raw.len().min(4096)];
    for key in 0..=255u8 {
        let probe: Vec<u8> = head.iter().map(|b| b ^ key).collect();
        if FIRST.is_match(&probe) && KNOWN.is_match(&probe) {
            return Ok(if key == 0 { raw } else { raw.into_iter().map(|b| b ^ key).collect() });
        }
    }
    Err(bad())
}

/// 一条存档记录 → 原文。
pub fn decode(record: &[u8]) -> AppResult<Vec<u8>> {
    decode_limited(record, OUTPUT_LIMIT)
}

pub fn decode_limited(record: &[u8], limit: usize) -> AppResult<Vec<u8>> {
    if record.len() > RECORD_LIMIT {
        return Err(bad());
    }
    if !record.starts_with(b"cmms") {
        let start = record.windows(4).position(|w| w == MAGIC).ok_or_else(bad)?;
        return unmask(zstd(&record[start..], limit)?);
    }
    if record.len() < 64 {
        return Err(bad());
    }
    let total = usize::try_from(u64_at(record, 16)?).map_err(|_| bad())?;
    if total > limit {
        return Err(bad());
    }
    let (mut chunks, mut table, mut at, mut size) = (Vec::new(), Vec::<(u64, u32, u32)>::new(), 64usize, 0usize);
    loop {
        if at + 32 > record.len() || &record[at..at + 4] != b"CMCD" {
            return Err(bad());
        }
        let (output, given) = (u32_at(record, at + 4)?, u32_at(record, at + 8)?);
        if output == 0 && given == 0 {
            let trailer = at + 32 + table.len() * 16;
            if trailer + 8 > record.len()
                || &record[trailer..trailer + 4] != b"CMCT"
                || u32_at(record, trailer + 4)? as usize != table.len() * 16
            {
                return Err(bad());
            }
            for (i, expected) in table.iter().enumerate() {
                let p = at + 32 + i * 16;
                if (u64_at(record, p)?, u32_at(record, p + 8)?, u32_at(record, p + 12)?) != *expected {
                    return Err(bad());
                }
            }
            break;
        }
        let (out_len, in_len) = (output as usize, given as usize);
        if out_len == 0 || in_len == 0 || at + 32 + in_len > record.len() || size + out_len > limit {
            return Err(bad());
        }
        let chunk = zstd(&record[at + 32..at + 32 + in_len], out_len)?;
        if chunk.len() != out_len {
            return Err(bad());
        }
        chunks.extend_from_slice(&chunk);
        table.push((at as u64, output, given));
        size += out_len;
        at += 32 + in_len;
    }
    if size < total || size - total > 15 {
        return Err(bad());
    }
    chunks.truncate(total);
    unmask(chunks)
}

/// （大小，修改时间纳秒）：与原系统 `os.stat` 的 `st_size`、`st_mtime_ns` 相同。
pub fn stamp(path: &Path) -> std::io::Result<(u64, u128)> {
    let meta = std::fs::metadata(path)?;
    let modified = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    Ok((meta.len(), modified))
}

/// 读整个存档包；读的时候官方客户端改了它 → ARCHIVE_CHANGED。
pub fn read_pack(path: &Path) -> AppResult<(Vec<u8>, (u64, u128))> {
    let not_found = |_| AppError::new(ErrorCode::ArchiveNotFound);
    let before = stamp(path).map_err(not_found)?;
    if before.0 > PACK_LIMIT {
        return Err(bad());
    }
    let data = std::fs::read(path).map_err(not_found)?;
    if stamp(path).map_err(not_found)? != before || data.len() as u64 != before.0 {
        return Err(AppError::new(ErrorCode::ArchiveChanged));
    }
    Ok((data, before))
}

/// 一条记录的原文，前提是存档包还是编目时那一份。
pub fn read_record(path: &Path, offset: u64, length: usize, expected: (u64, u128)) -> AppResult<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let not_found = |_| AppError::new(ErrorCode::ArchiveNotFound);
    if stamp(path).map_err(not_found)? != expected {
        return Err(AppError::new(ErrorCode::ArchiveChanged));
    }
    let mut file = std::fs::File::open(path).map_err(not_found)?;
    file.seek(SeekFrom::Start(offset)).map_err(not_found)?;
    let mut record = Vec::new();
    file.take(length as u64).read_to_end(&mut record).map_err(not_found)?;
    if record.len() != length {
        return Err(AppError::new(ErrorCode::ArchiveChanged));
    }
    decode(&record)
}
