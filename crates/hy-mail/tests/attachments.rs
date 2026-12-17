#[test]
fn attachment_texts_are_bounded_and_skip_unreadable_files() {
    use hy_mail::attachments::{AI_FILE_CHARS, AI_TOTAL_CHARS, attachment_texts};
    use hy_mime::{AttachmentInfo, MessageDocument};
    let mut doc = MessageDocument::default();
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("a.png", b"\x89PNG\r\n\x1a\nxxxx".to_vec()),
        ("b.txt", "说".repeat(5000).into_bytes()),
        ("c.pdf", b"%PDF-1.4 x".to_vec()),
        ("d.html", b"<p>x</p>".to_vec()),
        ("e.csv", "表".repeat(5000).into_bytes()),
        ("f.txt", b"never reached".to_vec()),
    ];
    for (i, (name, data)) in files.into_iter().enumerate() {
        let part_id = i.to_string();
        doc.attachments.push(AttachmentInfo {
            part_id: part_id.clone(),
            name: name.into(),
            media_type: String::new(),
            size: None,
        });
        doc.attachment_payloads.insert(part_id, data);
    }
    let pdf = |_: &[u8]| Some("PDF 文字".to_owned());
    let texts = attachment_texts(&doc, Some(&pdf), AI_TOTAL_CHARS);
    let names: Vec<&str> = texts.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["b.txt", "c.pdf", "e.csv"]);
    assert_eq!(texts[0].text.chars().count(), AI_FILE_CHARS);
    assert!(texts[0].truncated && !texts[1].truncated);
    let used: usize = texts.iter().map(|t| t.text.chars().count()).sum();
    assert_eq!(used, AI_TOTAL_CHARS, "the last file gets only what is left");
    assert!(attachment_texts(&doc, None, AI_TOTAL_CHARS).iter().all(|t| t.name != "c.pdf"));
}
