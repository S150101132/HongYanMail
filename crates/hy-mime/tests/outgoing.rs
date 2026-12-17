//! 发出邮件的 MIME：用本 crate 的解析器读回来核对。

use hy_core::attachment::DraftAttachment;
use hy_mime::outgoing::{Content, Envelope, extract_inline, fill_inline, inner_entity, outer_headers, write_headers};
use hy_mime::parse::parse_mime;

const PNG: &str = "iVBORw0KGgo=";

fn whole(content: &Content<'_>, subject: &str) -> Vec<u8> {
    let to = vec!["\"张三\" <zhang@example.com>".to_owned()];
    let e = Envelope {
        from: "me@example.com",
        display_name: "王 五",
        to: &to,
        cc: &[],
        subject,
        date: "Wed, 16 Dec 2026 10:00:00 +0300",
        message_id: "<x1@example.com>",
        in_reply_to: "<p@example.com>",
        references: "<p@example.com>",
        request_receipt: true,
    };
    let mut out = Vec::new();
    let mut headers = outer_headers(&e);
    headers.push(("MIME-Version".into(), "1.0".into()));
    write_headers(&mut out, &headers);
    let mut n = 0;
    out.extend(
        inner_entity(content, false, &mut |_| {
            n += 1;
            format!("img{n}@hongyan.invalid")
        })
        .unwrap_or_else(|e| panic!("{e}")),
    );
    out
}

#[test]
fn inline_images_are_deduplicated_and_tokens_filled() {
    let html = format!(
        r#"<p>a</p><img src="data:image/png;base64,{PNG}"><img alt=x src='data:image/png;base64,{PNG}'><img src="data:text/html;base64,PGI+">"#
    );
    let (template, images) = extract_inline(&html).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].name, "image1.png");
    assert!(
        template.contains(r#"src="hy-inline:0""#)
            && template.contains("src='hy-inline:0'")
            && template.contains(r#"src="""#)
    );
    let filled = fill_inline(&template, &["cid:a".into()]);
    assert!(filled.contains(r#"src="cid:a""#) && filled.contains("src='cid:a'"));
    assert!(extract_inline(r#"<img src="data:image/png;base64,!!">"#).is_err());
}

#[test]
fn an_html_mail_with_images_and_attachments_reads_back() {
    let html = format!(r#"<p>你好，世界</p><img src="data:image/png;base64,{PNG}">"#);
    let forwarded = b"Subject: old\r\nFrom: a@b.com\r\n\r\nold body\r\n".to_vec();
    let attachments = vec![
        DraftAttachment {
            name: "报价 单.pdf".into(),
            media_type: "application/pdf".into(),
            payload: b"%PDF-1.4".to_vec(),
        },
        DraftAttachment { name: "old.eml".into(), media_type: "message/rfc822".into(), payload: forwarded },
    ];
    let raw = whole(
        &Content { body: &html, is_html: true, attachments: &attachments },
        "季度报告：第一季度的收入与成本分析（含附件和图片，主题很长需要折行）",
    );
    let text = String::from_utf8_lossy(&raw);
    assert!(text.lines().all(|l| l.len() <= 998));
    assert!(!text.to_lowercase().contains("bcc"));
    let doc = parse_mime(&raw, "r", true);
    assert_eq!(
        doc.headers.get("subject").map(|v| v[0].as_str()),
        Some("季度报告：第一季度的收入与成本分析（含附件和图片，主题很长需要折行）")
    );
    assert!(doc.headers.get("from").is_some_and(|v| v[0].contains("王 五") && v[0].contains("me@example.com")));
    assert_eq!(doc.headers.get("disposition-notification-to").map(|v| v[0].as_str()), Some("me@example.com"));
    assert!(doc.text.contains("你好，世界"), "{}", doc.text);
    assert!(doc.html.as_deref().is_some_and(|h| h.contains("你好")));
    assert!(
        doc.cid_resources.contains_key("img1@hongyan.invalid"),
        "{:?}",
        doc.cid_resources.keys().collect::<Vec<_>>()
    );
    let names: Vec<&str> = doc.attachments.iter().map(|a| a.name.as_str()).collect();
    assert!(names.contains(&"报价 单.pdf"), "{names:?}");
    assert!(text.contains("message/rfc822") && text.contains("old body"), "the forwarded mail is attached as it is");
}

#[test]
fn signed_content_is_seven_bit() {
    let body = Content { body: "短的 ASCII 以外的内容\nline two", is_html: false, attachments: &[] };
    let raw = inner_entity(&body, true, &mut |_| String::new()).unwrap_or_else(|e| panic!("{e}"));
    assert!(raw.is_ascii());
    assert!(String::from_utf8_lossy(&raw).contains("Content-Transfer-Encoding: base64"));
    let plain = inner_entity(&Content { body: "hello\nworld", is_html: false, attachments: &[] }, false, &mut |_| {
        String::new()
    })
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(String::from_utf8_lossy(&plain).ends_with("hello\r\nworld"));
}

#[test]
fn line_breaks_never_open_new_headers() {
    let mut out = Vec::new();
    let headers = vec![
        ("Subject".to_owned(), hy_mime::outgoing::encode_word("Hi\r\nBcc: leak@external.com")),
        ("X-Test".to_owned(), "a\nBcc: x@y.com\r\n\r\nbody".to_owned()),
    ];
    write_headers(&mut out, &headers);
    let text = String::from_utf8_lossy(&out);
    assert!(!text.lines().any(|l| l.starts_with("Bcc")), "{text}");
    assert_eq!(text.matches("\r\n").count(), 2, "{text}");
    let part = hy_mime::outgoing::Part::binary("text/plain", b"x", "attachment", "a.txt\r\nX-Injected: 1").to_bytes();
    assert!(!String::from_utf8_lossy(&part).lines().any(|l| l.starts_with("X-Injected")));
}
