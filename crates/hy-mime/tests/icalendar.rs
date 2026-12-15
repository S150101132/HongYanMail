//! 会议邀请基线（对应原 tests/test_invitations.py）。

use chrono::{TimeZone, Utc};
use hy_mime::icalendar::{find_invitation, parse_invitation};

const OUTLOOK: &str = r#"BEGIN:VCALENDAR
METHOD:REQUEST
PRODID:Microsoft Exchange Server 2010
VERSION:2.0
BEGIN:VTIMEZONE
TZID:China Standard Time
BEGIN:STANDARD
DTSTART:16010101T000000
TZOFFSETFROM:+0800
TZOFFSETTO:+0800
END:STANDARD
END:VTIMEZONE
BEGIN:VEVENT
ORGANIZER;CN="张 晓明":mailto:zhangxm@example.invalid
ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=李华:mailto:l
 ihua@example.invalid
ATTENDEE;ROLE=OPT-PARTICIPANT;PARTSTAT=ACCEPTED;CN="Wang, Fang":mailto:wangfang@example.invalid
SUMMARY;LANGUAGE=zh-CN:设计评审\, 第二轮
DTSTART;TZID=China Standard Time:20261020T150000
DTEND;TZID=China Standard Time:20261020T163000
UID:040000008200E00074C5B7101A82E008
SEQUENCE:2
LOCATION:3 号会议室
DESCRIPTION:议程：\n1. 交互\n2. 接口
STATUS:CONFIRMED
END:VEVENT
END:VCALENDAR
"#;

const DST: &str = r#"BEGIN:VCALENDAR
METHOD:REQUEST
BEGIN:VTIMEZONE
TZID:Europe/Berlin
BEGIN:DAYLIGHT
DTSTART:19700329T020000
TZOFFSETFROM:+0100
TZOFFSETTO:+0200
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU
END:DAYLIGHT
BEGIN:STANDARD
DTSTART:19701025T030000
TZOFFSETFROM:+0200
TZOFFSETTO:+0100
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU
END:STANDARD
END:VTIMEZONE
BEGIN:VEVENT
UID:a
DTSTART;TZID=Europe/Berlin:20260720T100000
DTEND;TZID=Europe/Berlin:20261220T100000
SUMMARY:x
END:VEVENT
END:VCALENDAR
"#;

fn ms(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Option<i64> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).single().map(|t| t.timestamp_millis())
}

fn crlf(s: &str) -> Vec<u8> {
    s.replace('\n', "\r\n").into_bytes()
}

#[test]
fn outlook_request() {
    let card = parse_invitation(&crlf(OUTLOOK), "utf-8", "").unwrap_or_else(|| panic!("card"));
    assert_eq!(card.method, "REQUEST");
    assert!(!card.cancelled);
    assert_eq!(card.summary, "设计评审, 第二轮");
    assert_eq!(card.location, "3 号会议室");
    assert_eq!(card.description, "议程：\n1. 交互\n2. 接口");
    assert_eq!(card.start, ms(2026, 10, 20, 7, 0));
    assert_eq!(card.end, ms(2026, 10, 20, 8, 30));
    assert_eq!((card.organizer.name.as_str(), card.organizer.email.as_str()), ("张 晓明", "zhangxm@example.invalid"));
    let emails: Vec<&str> = card.attendees.iter().map(|a| a.person.email.as_str()).collect();
    assert_eq!(emails, ["lihua@example.invalid", "wangfang@example.invalid"]);
    assert_eq!(card.attendees[1].person.name, "Wang, Fang");
    assert_eq!(card.attendees[1].partstat, "ACCEPTED");
    assert!(card.attendees[0].rsvp);
    assert_eq!(card.sequence, 2);
    assert_eq!(card.tzid, "China Standard Time");
    let json = serde_json::to_value(&card).unwrap_or_default();
    assert_eq!(json["allDay"], false);
    assert_eq!(json["attendees"][0]["email"], "lihua@example.invalid");
    assert!(json.get("floatingEnd").is_some() && json.get("startDate").is_some());
}

#[test]
fn daylight_rules_from_vtimezone() {
    let card = parse_invitation(DST.as_bytes(), "utf-8", "").unwrap_or_else(|| panic!("card"));
    assert_eq!(card.start, ms(2026, 7, 20, 8, 0));
    assert_eq!(card.end, ms(2026, 12, 20, 9, 0));
}

#[test]
fn utc_all_day_duration_and_unknown_zone() {
    let base = |middle: &str| {
        format!(
            "BEGIN:VCALENDAR\nMETHOD:CANCEL\nBEGIN:VEVENT\nUID:b\nSTATUS:CANCELLED\n{middle}\nEND:VEVENT\nEND:VCALENDAR\n"
        )
    };
    let card = |middle: &str| parse_invitation(base(middle).as_bytes(), "utf-8", "").unwrap_or_else(|| panic!("card"));
    let c = card("DTSTART:20261021T010000Z\nDURATION:PT45M");
    assert!(c.cancelled);
    assert_eq!(c.end.zip(c.start).map(|(e, s)| e - s), Some(45 * 60 * 1000));
    let c = card("DTSTART;VALUE=DATE:20261022\nDTEND;VALUE=DATE:20261023");
    assert!(c.all_day);
    assert_eq!((c.start_date.as_deref(), c.end_date.as_deref()), (Some("2026-10-22"), Some("2026-10-23")));
    let c = card("DTSTART;TZID=Mars/Olympus:20261022T090000");
    assert_eq!(c.start, None);
    assert_eq!(c.floating.as_deref(), Some("2026-10-22 09:00"));
    let c = card("DTSTART;TZID=\"(UTC+08:00) Beijing\":20261022T090000");
    assert_eq!(c.start, ms(2026, 10, 22, 1, 0));
}

#[test]
fn no_event_garbage_and_unknown_charset() {
    assert!(parse_invitation(b"BEGIN:VCALENDAR\nEND:VCALENDAR", "utf-8", "").is_none());
    assert!(parse_invitation(b"hello", "utf-8", "").is_none());
    assert!(parse_invitation(DST.as_bytes(), "no-such-charset", "").is_none());
}

#[test]
fn find_in_message() {
    let raw = format!(
        "From: a@example.invalid\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"zz\"\r\n\r\n\
--zz\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n请参加\r\n\
--zz\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{}\r\n--zz--\r\n",
        OUTLOOK.replace('\n', "\r\n")
    );
    let card = find_invitation(raw.as_bytes()).unwrap_or_else(|| panic!("card"));
    assert_eq!(card.summary, "设计评审, 第二轮");
    assert!(find_invitation(b"From: a@example.invalid\r\nContent-Type: text/plain\r\n\r\nx\r\n").is_none());
}
