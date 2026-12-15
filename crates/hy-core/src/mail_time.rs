//! 邮件时间（Z1）：唯一知道邮件时间属于哪个时区的地方。
//!
//! 存储约定：服务器、缓存、本地存档和适配器都把邮件时间存为利雅得时间文本
//! `YYYY-MM-DD HH:MM:SS`（每个 JSON-RPC 请求的 tz 头都是这个时区，2026-10-17 实测），
//! 因此用户出差时已存的数据不会变化。显示和「今天」按电脑所在时区计算（GLOSSARY 邮件时间）。

use crate::error::{AppError, ErrorCode};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};

/// 沙特全年 +03:00，没有夏令时，不需要时区数据库。
pub const STORE_ZONE_NAME: &str = "Asia/Riyadh";
const STORE_OFFSET_SECS: i32 = 3 * 3600;

/// 存储时区（利雅得，+03:00）。
pub fn store_zone() -> FixedOffset {
    FixedOffset::east_opt(STORE_OFFSET_SECS).expect("constant offset is in range")
}

/// 账号 `time_zone` 属性可接受的固定偏移时区（小时）。只列没有夏令时的时区：
/// 没有时区数据时，夏令时时区无法安全换算。
const FIXED_ZONES: &[(&str, f64)] = &[
    ("Asia/Shanghai", 8.0),
    ("Asia/Chongqing", 8.0),
    ("Asia/Harbin", 8.0),
    ("Asia/Urumqi", 6.0),
    ("Asia/Hong_Kong", 8.0),
    ("Asia/Macau", 8.0),
    ("Asia/Taipei", 8.0),
    ("Asia/Singapore", 8.0),
    ("Asia/Kuala_Lumpur", 8.0),
    ("Asia/Manila", 8.0),
    ("Asia/Tokyo", 9.0),
    ("Asia/Seoul", 9.0),
    ("Asia/Riyadh", 3.0),
    ("Asia/Dubai", 4.0),
    ("Asia/Karachi", 5.0),
    ("Asia/Kolkata", 5.5),
    ("Asia/Calcutta", 5.5),
    ("Asia/Dhaka", 6.0),
    ("Asia/Bangkok", 7.0),
    ("Asia/Jakarta", 7.0),
    ("Asia/Ho_Chi_Minh", 7.0),
    ("Europe/Moscow", 3.0),
    ("Africa/Nairobi", 3.0),
    ("UTC", 0.0),
    ("Etc/UTC", 0.0),
    ("GMT", 0.0),
    ("Etc/GMT", 0.0),
];

fn read(text: &str, zone: FixedOffset) -> Option<DateTime<FixedOffset>> {
    let head: String = text.chars().take(19).collect();
    let naive = NaiveDateTime::parse_from_str(&head, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(&head, "%Y-%m-%d %H:%M"))
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(&head, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
        })?;
    zone.from_local_datetime(&naive).single()
}

/// 存储文本 → 它表示的时刻；不是日期时为 `None`。
pub fn moment(text: &str) -> Option<DateTime<FixedOffset>> {
    read(text, store_zone())
}

/// 存储文本 → Unix 秒；没有日期时为 0（原 `cache.date_ts`）。
pub fn epoch_seconds(text: &str) -> i64 {
    moment(text).map_or(0, |m| m.timestamp())
}

/// 以 `zone` 写的服务器文本 → 存储用的利雅得文本；读不出的原样返回。
pub fn stored(text: &str, zone: FixedOffset) -> String {
    match read(text, zone) {
        Some(v) => v
            .with_timezone(&store_zone())
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
        None => text.to_owned(),
    }
}

/// 账号的 `time_zone` 属性 → 固定偏移时区；无法确定时返回 `SCHEDULE_ZONE_UNSUPPORTED`。
pub fn account_zone(name: &str) -> Result<FixedOffset, AppError> {
    let unsupported = || AppError::new(ErrorCode::ScheduleZoneUnsupported);
    let hours = if let Some((_, h)) = FIXED_ZONES.iter().find(|(n, _)| *n == name) {
        *h
    } else {
        parse_offset(name.trim()).ok_or_else(unsupported)?
    };
    // 精确到分钟；f64 → i32 的转换在 ±14 小时内无损。
    #[allow(clippy::cast_possible_truncation)]
    let secs = (hours * 3600.0).round() as i32;
    FixedOffset::east_opt(secs).ok_or_else(unsupported)
}

/// `(?:GMT|UTC)?([+-])(\d{1,2})(?::?(\d\d))?`，小时不超过 14。
fn parse_offset(s: &str) -> Option<f64> {
    let s = s
        .strip_prefix("GMT")
        .or_else(|| s.strip_prefix("UTC"))
        .unwrap_or(s);
    let mut chars = s.chars();
    let sign = match chars.next()? {
        '+' => 1.0,
        '-' => -1.0,
        _ => return None,
    };
    let rest = chars.as_str();
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let (hours, tail) = match digits {
        1 | 2 => (&rest[..digits], &rest[digits..]),
        3 | 4 => (&rest[..digits - 2], &rest[digits - 2..]),
        _ => return None,
    };
    let tail = tail.strip_prefix(':').unwrap_or(tail);
    let minutes = match tail.len() {
        0 => 0.0,
        2 if tail.chars().all(|c| c.is_ascii_digit()) => tail.parse::<f64>().ok()?,
        _ => return None,
    };
    let h: f64 = hours.parse().ok()?;
    if h > 14.0 {
        return None;
    }
    Some(sign * (h + minutes / 60.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_text_is_riyadh() {
        let m = moment("2026-10-17 09:30:00").unwrap_or_else(|| panic!("date"));
        assert_eq!(m.offset().local_minus_utc(), 3 * 3600);
        assert_eq!(
            epoch_seconds("2026-10-17 00:00:00"),
            epoch_seconds("2026-10-17")
        );
        assert_eq!(epoch_seconds("not a date"), 0);
        assert_eq!(
            moment("2026-10-17 09:30").map(|m| m.timestamp()),
            moment("2026-10-17 09:30:00").map(|m| m.timestamp())
        );
    }

    #[test]
    fn server_text_converts_to_store_zone() {
        let shanghai = account_zone("Asia/Shanghai").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            stored("2026-10-17 14:00:00", shanghai),
            "2026-10-17 09:00:00"
        );
        assert_eq!(stored("garbage", shanghai), "garbage");
    }

    #[test]
    fn account_zone_forms() {
        let secs = |s: &str| account_zone(s).map(|z| z.local_minus_utc());
        assert_eq!(secs("Asia/Kolkata"), Ok(19800));
        assert_eq!(secs("GMT+8"), Ok(28800));
        assert_eq!(secs("+05:30"), Ok(19800));
        assert_eq!(secs("UTC-0330"), Ok(-12600));
        assert_eq!(
            secs("+15").map_err(|e| e.code),
            Err(ErrorCode::ScheduleZoneUnsupported)
        );
        assert_eq!(
            secs("Europe/Berlin").map_err(|e| e.code),
            Err(ErrorCode::ScheduleZoneUnsupported)
        );
    }
}
