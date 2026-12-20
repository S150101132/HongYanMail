//! 本地存档：用这里造的存档包（与官方客户端同样布局，见 reader.rs）测解码；加密目录；
//! 与原系统对照：fixtures/archive 由 make_archive.py 用原系统生成（两个存档包和原系统写的目录库）。

use hy_archive::catalog::{Catalog, PST_PACK, Search};
use hy_archive::reader::{self, Entry};
use hy_archive::{archive_dir, describe};
use hy_core::error::ErrorCode;
use hy_vault::{Protector, VaultResult};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// 原系统测试用的 DPAPI 替身：逐字节异或 0x5A。
struct Xor;

impl Protector for Xor {
    fn protect(&self, data: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(data.iter().map(|b| b ^ 0x5a).collect())
    }
    fn unprotect(&self, data: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(data.iter().map(|b| b ^ 0x5a).collect())
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("archive-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("me").join("archmails")).unwrap_or_else(|e| panic!("{e}"));
        Self(dir)
    }
    fn account(&self) -> PathBuf {
        self.0.join("me")
    }
    fn write(&self, name: &str, data: &[u8]) {
        std::fs::write(self.account().join("archmails").join(name), data).unwrap_or_else(|e| panic!("{e}"));
    }
    fn catalog(&self) -> Catalog {
        Catalog::open(&self.0.join("cache").join("acct.archive.db"), &Xor).unwrap_or_else(|e| panic!("{e}"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mail(i: u32, body: &str, subject: Option<&str>, date: &str) -> Vec<u8> {
    let subject = subject.map_or_else(|| format!("BI UAT Sign-Off {i}"), str::to_owned);
    format!(
        "From: \"Zeeshan\" <z{i}@inspur.com>\r\nTo: \"Bowen\" <me@inspur.com>\r\nSubject: {subject}\r\nDate: {date}\r\n\
         Message-ID: <m{i}@example.invalid>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

fn plain(i: u32) -> Vec<u8> {
    mail(i, "正文内容 UAT 签收", None, "Tue, 10 Feb 2026 14:17:45 +0300")
}

fn zstd(data: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

/// cmms 封装：异或后的原文分块压缩，一个零块，再是 CMCT 表。
fn record(raw: &[u8], key: u8, chunk: usize) -> Vec<u8> {
    let masked: Vec<u8> = raw.iter().map(|b| b ^ key).collect();
    let mut padded = masked.clone();
    padded.extend_from_slice(&[0; 7]); // 客户端会补齐；头里的长度把它截掉。
    let mut out = b"cmms".to_vec();
    out.extend_from_slice(&[0; 12]);
    out.extend_from_slice(&(masked.len() as u64).to_le_bytes());
    out.extend_from_slice(&[0; 40]);
    let mut table = Vec::new();
    for piece in padded.chunks(chunk) {
        let packed = zstd(piece);
        table.push((out.len() as u64, piece.len() as u32, packed.len() as u32));
        out.extend_from_slice(b"CMCD");
        out.extend_from_slice(&(piece.len() as u32).to_le_bytes());
        out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 20]);
        out.extend_from_slice(&packed);
    }
    out.extend_from_slice(b"CMCD");
    out.extend_from_slice(&[0; 28]);
    for (at, o, g) in &table {
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&o.to_le_bytes());
        out.extend_from_slice(&g.to_le_bytes());
    }
    out.extend_from_slice(b"CMCT");
    out.extend_from_slice(&((table.len() * 16) as u32).to_le_bytes());
    out
}

fn put_u64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// CMDR 存档包：目录在第 0 页，超过 15 项时有扩展页，然后每条记录一个 PGFN 页和它的数据页。
fn pack(records: &[Vec<u8>], names: &[(usize, &str)]) -> Vec<u8> {
    let count = records.len();
    let extension = usize::from(count > 15);
    let mut next = if extension == 1 { 2 } else { 1 };
    let mut pages: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut directory = Vec::new();
    for (i, data) in records.iter().enumerate() {
        let (pgfn, first) = (next, next + 1);
        let n = data.len().div_ceil(1024).max(1);
        let mut page = vec![0u8; 1024];
        page[..4].copy_from_slice(b"PGFN");
        put_u64(&mut page, 24, data.len() as u64);
        put_u64(&mut page, 64, first as u64);
        put_u64(&mut page, 72, n as u64);
        pages.push((pgfn, page));
        for k in 0..n {
            let mut p = data[(k * 1024).min(data.len())..((k + 1) * 1024).min(data.len())].to_vec();
            p.resize(1024, 0);
            pages.push((first + k, p));
        }
        next = first + n;
        let name =
            names.iter().find(|(j, _)| *j == i).map_or_else(|| format!("{i:02x}.data"), |(_, n)| (*n).to_owned());
        directory.push((pgfn, name));
    }
    let mut out = vec![0u8; 512 + 1024 * next];
    out[..4].copy_from_slice(b"CMDR");
    out[260..264].copy_from_slice(&1024u32.to_le_bytes());
    for (number, content) in pages {
        out[512 + number * 1024..512 + (number + 1) * 1024].copy_from_slice(&content);
    }
    put_u64(&mut out, 512, extension as u64);
    put_u64(&mut out, 520, extension as u64);
    put_u64(&mut out, 528, count as u64);
    for (i, (block, name)) in directory.iter().enumerate() {
        let at = if i < 15 { 576 + i * 64 } else { 512 + extension * 1024 + (i - 15) * 64 };
        put_u64(&mut out, at, *block as u64);
        out[at + 8..at + 8 + name.len()].copy_from_slice(name.as_bytes());
    }
    out
}

fn code<T>(r: hy_core::AppResult<T>) -> Option<ErrorCode> {
    r.err().map(|e| e.code)
}

fn unpack(data: &[u8]) -> Vec<Vec<u8>> {
    reader::entries(data)
        .unwrap_or_else(|e| panic!("{e}"))
        .into_iter()
        .map(|e| match e {
            Entry::Record { offset, length, .. } => {
                reader::decode(&data[offset..offset + length]).unwrap_or_else(|e| panic!("{e}"))
            }
            Entry::Broken { name, reason } => panic!("{name}: {reason}"),
        })
        .collect()
}

#[test]
fn records_round_trip_and_damage_is_refused() {
    let raw = plain(1);
    for key in [0u8, 0x5a, 0xff] {
        assert_eq!(reader::decode(&record(&raw, key, 40)).ok(), Some(raw.clone()));
    }
    let mut bare = b"junk".to_vec();
    bare.extend(zstd(&raw.iter().map(|b| b ^ 7).collect::<Vec<u8>>()));
    assert_eq!(reader::decode(&bare).ok(), Some(raw.clone()));
    let good = record(&raw, 0x5a, 40);
    let mut longer = good.clone();
    longer[16..24].copy_from_slice(&1_000_000u64.to_le_bytes()); // 长度超过各块。
    let renamed = String::from_utf8_lossy(&good).replace("CMCT", "XXXX");
    let short = [b"cmms".as_slice(), &good[4..60]].concat();
    for bad in [
        good[..good.len() - 6].to_vec(),
        renamed.into_bytes(),
        short,
        longer,
        record(&b"\x00\x01 not a mail at all ".repeat(10), 0x5a, 40),
        b"no frame here".to_vec(),
    ] {
        assert_eq!(code(reader::decode(&bad)), Some(ErrorCode::ArchiveUnsupported));
    }
    assert!(reader::decode_limited(&good, 10).is_err());
}

#[test]
fn directory_with_extension_page_and_bad_directories() {
    let raws: Vec<Vec<u8>> = (0..17).map(plain).collect();
    let data = pack(&raws.iter().map(|r| record(r, 0x5a, 40)).collect::<Vec<_>>(), &[]);
    assert_eq!(unpack(&data), raws);

    let data = pack(&[record(&plain(1), 0x5a, 40)], &[]);
    let mut magic = data.clone();
    magic[..4].copy_from_slice(b"XXXX");
    let mut page = data.clone();
    page[260..264].copy_from_slice(&4096u32.to_le_bytes());
    let mut count = data.clone();
    put_u64(&mut count, 528, 40);
    for bad in [magic, page, count] {
        assert!(reader::entries(&bad).is_err());
    }
    let mut far = data.clone();
    put_u64(&mut far, 576, 999); // 这一项的页超出范围：只是这一项。
    assert!(matches!(reader::entries(&far).ok().as_deref(), Some([Entry::Broken { reason: "page", .. }])));
    let named = pack(&[record(&plain(1), 0x5a, 40)], &[(0, "x.bin")]);
    assert!(matches!(reader::entries(&named).ok().as_deref(), Some([Entry::Broken { reason: "bounds", .. }])));
}

#[test]
fn read_record_checks_the_stamp() {
    let s = Scratch::new("stamp");
    let raw = plain(1);
    s.write("00.cmpack", &pack(&[record(&raw, 0x5a, 40)], &[]));
    let path = s.account().join("archmails").join("00.cmpack");
    let (data, stamp) = reader::read_pack(&path).unwrap_or_else(|e| panic!("{e}"));
    let Some(Entry::Record { offset, length, .. }) = reader::entries(&data).ok().and_then(|e| e.into_iter().next())
    else {
        panic!("no record")
    };
    assert_eq!(reader::read_record(&path, offset as u64, length, stamp).ok(), Some(raw));
    let changed = reader::read_record(&path, offset as u64, length, (stamp.0 + 1, stamp.1));
    assert_eq!(code(changed), Some(ErrorCode::ArchiveChanged));
    let gone = reader::read_record(&s.account().join("gone.cmpack"), 0, 10, stamp);
    assert_eq!(code(gone), Some(ErrorCode::ArchiveNotFound));
}

#[test]
fn scan_search_read_and_rescan() {
    let s = Scratch::new("scan");
    let crm = mail(2, "网络申请 DMZ", Some("CRM 网络"), "Tue, 10 Feb 2026 14:17:45 +0300");
    s.write("00.cmpack", &pack(&[record(&plain(1), 0x5a, 40), record(&crm, 0x5a, 40)], &[]));
    s.write(
        "01.cmpack",
        &pack(&[record(&mail(3, "正文内容 UAT 签收", None, "Mon, 05 Jan 2026 09:00:00 +0300"), 0x5a, 40)], &[]),
    );
    let catalog = s.catalog();
    let steps = std::sync::Mutex::new(Vec::new());
    let progress = |d: usize, t: usize| steps.lock().unwrap_or_else(|e| e.into_inner()).push((d, t));
    let result = catalog.scan(Some(&s.account()), None, &progress, &|| false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((result.packs, result.scanned, result.messages, result.failed.len()), (2, 2, 3, 0));
    assert_eq!(steps.lock().unwrap_or_else(|e| e.into_inner()).last(), Some(&(2, 2)));
    let find = |terms: &[&str], f: &dyn Fn(&mut Search<'_>)| {
        let mut q = Search { terms: terms.to_vec(), limit: 200, ..Search::default() };
        f(&mut q);
        catalog.search(&q)
    };
    let (rows, total) = find(&["uat", "签收"], &|_| {});
    assert_eq!(total, 2);
    assert!(rows.iter().all(|r| r["id"].as_str().is_some_and(|i| i.starts_with("arc:")) && r["archived"] == true));
    assert_eq!(find(&["dmz"], &|_| {}).1, 1);
    assert_eq!(find(&["网络"], &|q| q.subject_only = true).1, 1);
    assert_eq!(find(&[], &|q| q.sender = "z3@").1, 1);
    let day = |d: &str| hy_core::mail_time::epoch_seconds(d) as f64;
    assert_eq!(find(&[], &|q| (q.since, q.until) = (Some(day("2026-02-01")), Some(day("2026-03-01")))).1, 2);
    let (listing, total) = catalog.listing(0, 50);
    assert_eq!((total, listing[2]["subject"].as_str()), (3, Some("BI UAT Sign-Off 3")));
    let first = rows[0]["id"].as_str().unwrap_or_default();
    let n: u32 = rows[0]["subject"].as_str().and_then(|t| t[t.len() - 1..].parse().ok()).unwrap_or(0);
    assert_eq!(catalog.raw(Some(&s.account()), first, None).ok(), Some(plain(n)));

    // 没变的跳过；新的读进来；存档文件夹里什么也不写。
    let before = std::fs::read(s.account().join("archmails").join("00.cmpack")).unwrap_or_default();
    s.write("02.cmpack", &pack(&[record(&plain(4), 0x5a, 40)], &[]));
    let again = catalog.scan(Some(&s.account()), None, &|_, _| {}, &|| false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((again.scanned, again.skipped, again.messages), (1, 2, 4));
    assert_eq!(std::fs::read(s.account().join("archmails").join("00.cmpack")).unwrap_or_default(), before);
}

#[test]
fn catalog_is_encrypted_reloads_and_tracks_removed_or_changed_packs() {
    let s = Scratch::new("reload");
    s.write(
        "00.cmpack",
        &pack(&[record(&mail(1, "机密正文 ABCDEF", None, "Tue, 10 Feb 2026 14:17:45 +0300"), 0x5a, 40)], &[]),
    );
    s.write("01.cmpack", &pack(&[record(&plain(2), 0x5a, 40)], &[]));
    {
        let catalog = s.catalog();
        catalog.scan(Some(&s.account()), None, &|_, _| {}, &|| false).unwrap_or_else(|e| panic!("{e}"));
    }
    let db = s.0.join("cache").join("acct.archive.db");
    let mut bytes = std::fs::read(&db).unwrap_or_default();
    bytes.extend(std::fs::read(db.with_extension("db-wal")).unwrap_or_default());
    for secret in ["机密正文".as_bytes(), b"ABCDEF", b"BI UAT", b"inspur.com"] {
        assert!(!bytes.windows(secret.len()).any(|w| w == secret));
    }
    let catalog = s.catalog();
    assert_eq!(catalog.len(), 2);
    let mid = catalog.search(&Search { terms: vec!["机密"], limit: 10, ..Search::default() }).0[0]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    std::fs::remove_file(s.account().join("archmails").join("01.cmpack")).unwrap_or_else(|e| panic!("{e}"));
    s.write(
        "00.cmpack",
        &pack(
            &[
                record(&mail(1, "机密正文 ABCDEF", None, "Tue, 10 Feb 2026 14:17:45 +0300"), 0x5a, 40),
                record(&plain(5), 0x5a, 40),
            ],
            &[],
        ),
    );
    let result = catalog.scan(Some(&s.account()), None, &|_, _| {}, &|| false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((result.messages, result.skipped), (2, 0));
    assert!(catalog.raw(Some(&s.account()), &mid, None).is_ok());
    // 原文被改过：拒绝，不给错的内容。
    s.write("00.cmpack", &pack(&[record(&mail(1, "改过", None, "Tue, 10 Feb 2026 14:17:45 +0300"), 0x5a, 40)], &[]));
    assert_eq!(code(catalog.raw(Some(&s.account()), &mid, None)), Some(ErrorCode::ArchiveChanged));
}

#[test]
fn failures_are_reported_not_fatal_and_missing_folders_refused() {
    let s = Scratch::new("failures");
    let good = record(&plain(1), 0x5a, 40);
    s.write("00.cmpack", &pack(std::slice::from_ref(&good), &[]));
    s.write("01.cmpack", &pack(&[good, [b"cmms".as_slice(), &[0; 70]].concat()], &[]));
    s.write("02.cmpack", &b"not a pack".repeat(200));
    s.write("notes.txt", b"ignored");
    let catalog = s.catalog();
    let result = catalog.scan(Some(&s.account()), None, &|_, _| {}, &|| false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(result.messages, 1); // 同一封原文两次：一行。
    let mut failed: Vec<(String, String)> = result
        .failed
        .iter()
        .map(|f| {
            (f["pack"].as_str().unwrap_or_default().to_owned(), f["reason"].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    failed.sort();
    assert_eq!(
        failed,
        [("01.cmpack".into(), "ARCHIVE_UNSUPPORTED".into()), ("02.cmpack".into(), "ARCHIVE_UNSUPPORTED".into())]
    );
    assert_eq!(catalog.get("lastScan").map(|l| l["failedCount"].clone()), Some(2.into()));
    let again = catalog.scan(Some(&s.account()), None, &|_, _| {}, &|| false).unwrap_or_else(|e| panic!("{e}"));
    // 没变的包不重试；它们的失败仍然计数。
    assert_eq!((again.skipped, again.scanned), (2, 0));
    assert_eq!(catalog.get("lastScan").map(|l| l["failedCount"].clone()), Some(2.into()));

    let missing = catalog.scan(Some(&s.0.join("nowhere")), None, &|_, _| {}, &|| false);
    assert_eq!(code(missing), Some(ErrorCode::ArchiveNotFound));
    assert_eq!(archive_dir(&s.account().join("archmails")), s.account().join("archmails"));
    assert_eq!(archive_dir(&s.account()), s.account().join("archmails"));
    assert_eq!(code(catalog.raw(None, "arc:none", None)), Some(ErrorCode::MessageUnavailable));
}

#[test]
fn encrypted_mail_keeps_its_envelope_only() {
    let smime = String::from_utf8_lossy(&mail(1, "MIIBencryptedpayload", None, "Tue, 10 Feb 2026 14:17:45 +0300"))
        .replace(
            "Content-Type: text/plain; charset=utf-8",
            "Content-Type: application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m",
        );
    let row = describe(smime.as_bytes(), "arc:x");
    assert!(row.encrypted);
    assert_eq!((row.text.as_str(), row.subject.as_str()), ("", "BI UAT Sign-Off 1"));
}

/// 原系统写的目录库 Rust 能读；同样的原文 Rust 编出同样的行；列表和搜索顺序相同。
#[test]
fn the_original_catalog_and_rows_match() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/archive");
    let s = Scratch::new("parity");
    for (from, to) in
        [("cache/acct.archive.db", "cache/acct.archive.db"), ("cache/acct.archive.key", "cache/acct.archive.key")]
    {
        std::fs::create_dir_all(s.0.join("cache")).unwrap_or_else(|e| panic!("{e}"));
        std::fs::copy(fixture.join(from), s.0.join(to)).unwrap_or_else(|e| panic!("{e}"));
    }
    let expected: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture.join("expected.json")).unwrap_or_default())
            .unwrap_or_else(|e| panic!("{e}"));
    let catalog = s.catalog();
    let rows = expected["rows"].as_object().cloned().unwrap_or_default();
    assert_eq!(catalog.len(), rows.len());
    for (mid, want) in &rows {
        let mut got = serde_json::to_value(catalog.row(mid)).unwrap_or_default();
        if let Some(m) = got.as_object_mut() {
            m.remove("stamp");
        }
        assert_eq!(&got, want, "{mid}");
    }
    let listing: Vec<Value> = catalog.listing(0, 50).0.iter().map(|r| r["id"].clone()).collect();
    assert_eq!(Value::Array(listing), expected["listing"]);
    for term in ["uat", "team"] {
        let found = catalog.search(&Search { terms: vec![term], limit: 200, ..Search::default() }).0;
        assert_eq!(Value::Array(found), expected["search"][term], "{term}");
    }
    assert_eq!(catalog.pack_info(PST_PACK), None);

    // 同样的原文，Rust 编出的行与原系统相同。
    for name in ["00.cmpack", "01.cmpack"] {
        let data = std::fs::read(fixture.join("me/archmails").join(name)).unwrap_or_default();
        for raw in unpack(&data) {
            let digest: String = sha_hex(&raw);
            let mid = format!("arc:{}", &digest[..24]);
            let mut got = serde_json::to_value(describe(&raw, &mid)).unwrap_or_default();
            let mut want = rows[&mid].clone();
            for k in ["pack", "offset", "length", "sha256"] {
                if let (Some(g), Some(w)) = (got.as_object_mut(), want.as_object_mut()) {
                    g.remove(k);
                    w.remove(k);
                }
            }
            // HTML 正文转纯文本用 hy-mime 的唯一实现（ADR-0003），段落间空行数可能不同；只供搜索，按词比较。
            for row in [&mut got, &mut want] {
                row["text"] = Value::from(hy_core::text::squash(row["text"].as_str().unwrap_or_default(), usize::MAX));
            }
            assert_eq!(got, want, "{mid}");
        }
    }
}

fn sha_hex(raw: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(raw).iter().map(|b| format!("{b:02x}")).collect()
}
