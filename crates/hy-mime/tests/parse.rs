//! MIME 解析行为基线（对应原 tests/test_desktop_mime.py 的主要场景）。

use hy_core::consent::EncryptionState;
use hy_mime::parse_mime;

fn mail(body: &str) -> Vec<u8> {
    body.replace('\n', "\r\n").into_bytes()
}

#[test]
fn alternative_prefers_html_and_keeps_text() {
    let raw = mail(concat!(
        "From: =?utf-8?B?5byg5LiJ?= <a@x.com>\nSubject: =?gb2312?B?suLK1A==?=\nMIME-Version: 1.0\n",
        "Content-Type: multipart/alternative; boundary=\"b\"\n\n",
        "--b\nContent-Type: text/plain; charset=utf-8\n\n纯文本\n",
        "--b\nContent-Type: text/html; charset=utf-8\n\n<p onclick=x>你好<script>evil()</script></p>\n--b--\n"
    ));
    let d = parse_mime(&raw, "m1", false);
    assert_eq!(d.remote_id, "m1");
    assert_eq!(d.raw_digest.len(), 64);
    assert_eq!(d.text.trim(), "纯文本");
    assert_eq!(d.html.as_deref().map(str::trim), Some("<p>你好</p>"));
    assert_eq!(d.headers.get("subject").map(Vec::as_slice), Some(&["测试".to_owned()][..]));
    assert_eq!(d.headers.get("from").and_then(|v| v.first()).map(String::as_str), Some("张三 <a@x.com>"));
    assert_eq!(d.encryption_state, EncryptionState::None);
}

#[test]
fn attachments_inline_images_and_generic_names() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let raw = mail(&format!(
        "Subject: t\nContent-Type: multipart/mixed; boundary=m\n\n\
--m\nContent-Type: multipart/related; boundary=r\n\n\
--r\nContent-Type: text/html; charset=gbk\nContent-Transfer-Encoding: base64\n\n{html}\n\
--r\nContent-Type: image/png; name=image001.png\nContent-ID: <logo@x>\nContent-Transfer-Encoding: base64\n\n{png}\n\
--r\nContent-Type: image/png; name=unused.png\nContent-ID: <other@x>\nContent-Transfer-Encoding: base64\n\n{png}\n--r--\n\
--m\nContent-Type: application/octet-stream\nContent-Disposition: attachment; filename=\"reply_att4.blob\"\nContent-Transfer-Encoding: base64\n\n{png}\n\
--m\nContent-Type: text/plain\nContent-Disposition: attachment; filename=\"../evil\u{1}.txt\"\n\nx\n--m--\n",
        html = "PHA+PGltZyBzcmM9ImNpZDpsb2dvQHgiPsTjusM8L3A+", // <p><img src="cid:logo@x">你好</p> (GBK)
    ));
    let d = parse_mime(&raw, "m2", false);
    let names: Vec<(&str, &str, &str)> =
        d.attachments.iter().map(|a| (a.part_id.as_str(), a.name.as_str(), a.media_type.as_str())).collect();
    assert_eq!(
        names,
        [
            ("1.1.3", "unused.png", "image/png"),
            ("1.2", "reply_att4.png", "image/png"),
            ("1.3", "evil.txt", "text/plain")
        ]
    );
    assert!(d.html.as_deref().is_some_and(|h| h.contains(r#"<img src="cid:logo@x">"#) && h.contains("你好")));
    assert!(d.cid_resources.contains_key("logo@x") && d.cid_resources.contains_key("other@x"));
    assert_eq!(d.attachment_payloads.get("1.2").map(|p| &p[..4]), Some(&b"\x89PNG"[..]));
    assert_eq!(d.text, "你好");
}

#[test]
fn encrypted_and_broken_mail() {
    let locked = mail("Content-Type: application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m\n\nAAAA\n");
    let d = parse_mime(&locked, "m", false);
    assert_eq!(d.encryption_state, EncryptionState::Locked);
    assert!(d.text.contains("加密邮件已锁定"));
    let other = mail("Content-Type: multipart/encrypted; boundary=x\n\n--x--\n");
    assert_eq!(parse_mime(&other, "m", false).encryption_state, EncryptionState::Unsupported);
    let empty = mail("Subject: x\nContent-Type: image/png\n\nAAAA\n");
    assert_eq!(parse_mime(&empty, "m", false).text, "此邮件没有可显示的正文。");
    let mut deep = String::from("Content-Type: multipart/mixed; boundary=b0x\n\n");
    for i in 1..40 {
        deep.push_str(&format!("--b{}x\nContent-Type: multipart/mixed; boundary=b{i}x\n\n", i - 1));
    }
    deep.push_str("--b39x\nContent-Type: text/plain\n\nx\n");
    for i in (0..40).rev() {
        deep.push_str(&format!("--b{i}x--\n"));
    }
    let d = parse_mime(&mail(&deep), "m", false);
    assert!(d.text.contains("超出限制") && d.html.is_none(), "{}", d.text);
}

#[test]
fn forwarded_mail_is_one_attachment_with_its_original_bytes() {
    let raw = mail(concat!(
        "Content-Type: multipart/mixed; boundary=m\n\n--m\nContent-Type: text/plain\n\nsee below\n",
        "--m\nContent-Type: message/rfc822\n\nSubject: inner\nContent-Type: text/plain\n\ninner body\n--m--\n"
    ));
    let d = parse_mime(&raw, "m", true);
    assert_eq!(d.attachments.len(), 1);
    assert_eq!(d.attachments[0].media_type, "message/rfc822");
    let inner = d.attachment_payloads.get("1.2").map(|p| String::from_utf8_lossy(p).into_owned()).unwrap_or_default();
    assert!(inner.starts_with("Subject: inner\r\n") && inner.contains("inner body"), "{inner:?}");
    assert_eq!(d.text.trim(), "see below");
}

#[test]
fn html_attachments_lose_scripts() {
    use hy_mime::{CidResources, sanitize_rich_html};
    let page = concat!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>周报</title><script>alert("x")</script>"#,
        r#"<style>h1{color:#2563eb} td{border:1px solid #ccc;padding:4px 8px}</style></head>"#,
        r#"<body onload="steal()"><h1>项目周报（合成演示数据）</h1><p>本周完成附件预览，<b>下周</b>打包测试。</p>"#,
        r#"<table><tr><td>进度</td><td>80%</td></tr></table><p><img src="https://tracker.example.invalid/pixel.gif" alt="远程图片"></p>"#,
        r#"<iframe src="https://example.invalid"></iframe></body></html>"#
    );
    let none = CidResources::new();
    let html = sanitize_rich_html(page, &none, true);
    for bad in ["alert", "<script", "onload", "<iframe", "<title", "周报</"] {
        assert!(!html.contains(bad), "{bad} in {html}");
    }
    assert!(html.contains("<h1>项目周报"));
    let data = r#"<img src="data:image/png;base64,AAAA">"#;
    assert!(sanitize_rich_html(data, &none, true).contains("<img"));
    assert!(!sanitize_rich_html(data, &none, false).contains("data:"));
    assert!(!sanitize_rich_html(r#"<img src="data:text/html;base64,AAAA">"#, &none, true).contains("data:text"));
}

#[test]
fn deeply_nested_rich_html_does_not_overflow_the_stack() {
    let page = format!("<style>a{{color:red}}</style>{}x{}", "<div>".repeat(6_000), "</div>".repeat(6_000));
    let out = hy_mime::sanitize_rich_html(&page, &hy_mime::CidResources::new(), false);
    assert!(out.contains("a{color:red}"));
}

#[test]
fn unlabeled_bodies_fall_back_like_the_original() {
    assert_eq!(hy_mime::decode_unlabeled("中文".as_bytes()), "中文");
    // “中文”的 GB18030 与 Big5 编码。
    assert_eq!(hy_mime::decode_unlabeled(b"\xd6\xd0\xce\xc4"), "中文");
    assert!(hy_mime::decode_unlabeled(b"<meta charset=big5>\xa4\xa4\xa4\xe5").ends_with("中文"));
}

/// 上万层 multipart 的邮件不解析（解析器要算十几秒），只说明原因。
#[test]
fn absurdly_nested_multiparts_are_refused_quickly() {
    let mut raw = String::from("Subject: x\r\n");
    for i in 0..20_000 {
        raw.push_str(&format!("Content-Type: Multipart/mixed; boundary=b{i}x\r\n\r\n--b{i}x\r\n"));
    }
    let started = std::time::Instant::now();
    let doc = hy_mime::parse::parse_mime(raw.as_bytes(), "1", true);
    assert!(started.elapsed().as_secs() < 5);
    assert!(doc.attachments.is_empty());
}
