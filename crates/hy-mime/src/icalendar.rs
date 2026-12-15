//! 会议邀请：邮件里的 text/calendar 部分（RFC 5545 / iTIP）。
//!
//! 只读邀请卡片需要的：METHOD，以及主事件的主题、时间、地点、组织者和参与人。时间换成 UTC 毫秒，
//! 由页面按查看者自己的时区显示。TZID 先按邀请自带的 VTIMEZONE（标准/夏令时偏移和每年的规则）解析，
//! 再查固定偏移表；认不出的时区按“浮动本地时间”报告，不猜。

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime};
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::LazyLock;

pub const CALENDAR_TYPES: [&str; 3] = ["text/calendar", "application/ics", "text/x-vcalendar"];
pub const MAX_ICS_BYTES: usize = 512 * 1024;
const METHODS: [&str; 8] = ["REQUEST", "CANCEL", "REPLY", "PUBLISH", "COUNTER", "REFRESH", "ADD", "DECLINECOUNTER"];
const PARTSTATS: [&str; 5] = ["NEEDS-ACTION", "ACCEPTED", "DECLINED", "TENTATIVE", "DELEGATED"];
/// 不实行夏令时的时区，IANA 名和 Windows 名（Outlook 写后者）→ 小时。
const FIXED_OFFSETS: [(&str, f64); 38] = [
    ("asia/shanghai", 8.0),
    ("asia/chongqing", 8.0),
    ("asia/harbin", 8.0),
    ("asia/hong_kong", 8.0),
    ("asia/macau", 8.0),
    ("asia/taipei", 8.0),
    ("asia/singapore", 8.0),
    ("asia/kuala_lumpur", 8.0),
    ("asia/manila", 8.0),
    ("asia/urumqi", 6.0),
    ("asia/tokyo", 9.0),
    ("asia/seoul", 9.0),
    ("asia/riyadh", 3.0),
    ("asia/dubai", 4.0),
    ("asia/karachi", 5.0),
    ("asia/kolkata", 5.5),
    ("asia/calcutta", 5.5),
    ("asia/dhaka", 6.0),
    ("asia/bangkok", 7.0),
    ("asia/jakarta", 7.0),
    ("asia/ho_chi_minh", 7.0),
    ("europe/moscow", 3.0),
    ("utc", 0.0),
    ("etc/utc", 0.0),
    ("gmt", 0.0),
    ("china standard time", 8.0),
    ("taipei standard time", 8.0),
    ("singapore standard time", 8.0),
    ("tokyo standard time", 9.0),
    ("korea standard time", 9.0),
    ("arab standard time", 3.0),
    ("arabian standard time", 4.0),
    ("india standard time", 5.5),
    ("se asia standard time", 7.0),
    ("russian standard time", 3.0),
    ("utc+08", 8.0),
    ("w. australia standard time", 8.0),
    ("(utc+08:00) beijing, chongqing, hong kong, urumqi", 8.0),
];
const MAX_NESTING: usize = 8;
const MAX_ATTENDEES: usize = 500;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("{e}"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Default)]
pub struct Person {
    pub name: String,
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Attendee {
    #[serde(flatten)]
    pub person: Person,
    pub role: String,
    pub partstat: String,
    pub rsvp: bool,
}

/// 邀请卡片数据；字段名即页面契约。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
    pub method: String,
    pub cancelled: bool,
    pub uid: String,
    pub sequence: u64,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub all_day: bool,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub floating: Option<String>,
    pub floating_end: Option<String>,
    pub tzid: String,
    pub organizer: Person,
    pub attendees: Vec<Attendee>,
    pub status: String,
    pub recurring: bool,
    pub exceptions: usize,
}

/// 邮件里第一个日历部分：(内容, 文件名, 字符集, method 参数)。
pub fn calendar_part(raw: &[u8]) -> Option<(Vec<u8>, String, String, String)> {
    let message = mailparse::parse_mail(raw).ok()?;
    let mut stack = vec![&message];
    while let Some(part) = stack.pop() {
        let disposition = part.get_content_disposition();
        let name =
            disposition.params.get("filename").or_else(|| part.ctype.params.get("name")).cloned().unwrap_or_default();
        if CALENDAR_TYPES.contains(&part.ctype.mimetype.as_str()) || name.to_lowercase().ends_with(".ics") {
            let payload = part.get_body_raw().ok().filter(|p| !p.is_empty() && p.len() <= MAX_ICS_BYTES);
            if let Some(payload) = payload {
                let charset = part.ctype.params.get("charset").cloned().unwrap_or_else(|| "utf-8".into());
                let method = part.ctype.params.get("method").cloned().unwrap_or_default();
                return Some((payload, name, charset, method));
            }
        }
        stack.extend(part.subparts.iter().rev());
    }
    None
}

type Params = HashMap<String, String>;
type Prop = (String, Params, String);

#[derive(Default)]
struct Component {
    name: String,
    props: Vec<Prop>,
    children: Vec<Component>,
}

impl Component {
    fn first(&self, name: &str) -> Option<(&Params, &str)> {
        self.props.iter().find(|(n, _, _)| n == name).map(|(_, p, v)| (p, v.as_str()))
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.first(name).map(|(_, v)| v)
    }
}

fn unfold(text: &str) -> String {
    static FOLD: LazyLock<Regex> = LazyLock::new(|| re(r"\n[ \t]"));
    FOLD.replace_all(&text.replace("\r\n", "\n"), "").into_owned()
}

/// 不在引号里的 `sep` 处切开。
fn split_unquoted(text: &str, sep: char, once: bool) -> Vec<&str> {
    let (mut parts, mut quoted, mut start) = (Vec::new(), false, 0);
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            parts.push(&text[start..i]);
            start = i + c.len_utf8();
            if once {
                break;
            }
        }
    }
    parts.push(&text[start..]);
    parts
}

fn lines(text: &str) -> Vec<Prop> {
    let mut result = Vec::new();
    for line in unfold(text).split('\n').filter(|l| !l.trim().is_empty()) {
        let cut = split_unquoted(line, ':', true);
        let [head, value] = cut.as_slice() else { continue };
        let mut parts = split_unquoted(head, ';', false).into_iter();
        let name = parts.next().unwrap_or_default().to_uppercase();
        let params = parts
            .map(|item| {
                let (k, v) = item.split_once('=').unwrap_or((item, ""));
                (k.trim().to_uppercase(), v.trim().trim_matches('"').to_owned())
            })
            .collect();
        result.push((name, params, (*value).to_owned()));
    }
    result
}

/// BEGIN/END 嵌套成组件树（最多 8 层，更深的内容并入第 8 层）。
fn components(lines: Vec<Prop>) -> Component {
    // 路径栈：从根到当前组件的子下标。
    let mut root = Component { name: "ROOT".into(), ..Component::default() };
    let mut path: Vec<usize> = Vec::new();
    fn at<'a>(root: &'a mut Component, path: &[usize]) -> &'a mut Component {
        path.iter().fold(root, |node, &i| &mut node.children[i])
    }
    for (name, params, value) in lines {
        match name.as_str() {
            "BEGIN" => {
                let node = at(&mut root, &path);
                node.children.push(Component { name: value.trim().to_uppercase(), ..Component::default() });
                if path.len() + 1 < MAX_NESTING {
                    path.push(node.children.len() - 1);
                }
            }
            "END" => {
                path.pop();
            }
            _ => at(&mut root, &path).props.push((name, params, value)),
        }
    }
    root
}

fn text(value: Option<&str>) -> String {
    static ESCAPE: LazyLock<Regex> = LazyLock::new(|| re(r"\\([\;,nN])"));
    let Some(v) = value else { return String::new() };
    ESCAPE
        .replace_all(
            v,
            |c: &regex::Captures<'_>| if c[1].eq_ignore_ascii_case("n") { "\n".to_owned() } else { c[1].to_owned() },
        )
        .trim()
        .to_owned()
}

fn cut(s: String, chars: usize) -> String {
    match s.char_indices().nth(chars) {
        Some((i, _)) => s[..i].to_owned(),
        None => s,
    }
}

/// `+0800` / `-053000` → 秒。
fn offset(value: Option<&str>) -> Option<i64> {
    static OFFSET: LazyLock<Regex> = LazyLock::new(|| re(r"^([+-])(\d\d)(\d\d)(\d\d)?$"));
    let c = OFFSET.captures(value?.trim())?;
    let n = |i: usize| c.get(i).map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0));
    let seconds = n(2) * 3600 + n(3) * 60 + n(4);
    Some(if &c[1] == "+" { seconds } else { -seconds })
}

enum Local {
    Date(NaiveDate),
    Time(NaiveDateTime, bool),
}

fn local(value: Option<&str>) -> Option<Local> {
    static STAMP: LazyLock<Regex> = LazyLock::new(|| re(r"^(\d{4})(\d\d)(\d\d)(?:T(\d\d)(\d\d)(\d\d)?)?(Z)?$"));
    let c = STAMP.captures(value?.trim())?;
    let n = |i: usize| c.get(i).map(|m| m.as_str().parse::<u32>().unwrap_or(u32::MAX));
    let date = NaiveDate::from_ymd_opt(i32::try_from(n(1)?).ok()?, n(2)?, n(3)?)?;
    match n(4) {
        None => Some(Local::Date(date)),
        Some(h) => {
            Some(Local::Time(date.and_time(NaiveTime::from_hms_opt(h, n(5)?, n(6).unwrap_or(0))?), c.get(7).is_some()))
        }
    }
}

/// 某年某月按 BYDAY（如 2SU、-1SU）定出的那一天。
fn nth_weekday(year: i32, month: u32, rule: &str) -> Option<NaiveDate> {
    static RULE: LazyLock<Regex> = LazyLock::new(|| re(r"^([+-]?\d)?(MO|TU|WE|TH|FR|SA|SU)$"));
    let c = RULE.captures(rule)?;
    let nth: i64 = c.get(1).map_or(Some(1), |m| m.as_str().parse().ok())?;
    let weekday = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"].iter().position(|d| *d == &c[2])? as i64;
    let day = if nth > 0 {
        let first = NaiveDate::from_ymd_opt(year, month, 1)?;
        first
            + Duration::days(
                (weekday - i64::from(first.weekday().num_days_from_monday())).rem_euclid(7) + 7 * (nth - 1),
            )
    } else {
        let next = if month == 12 {
            NaiveDate::from_ymd_opt(year + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(year, month + 1, 1)
        };
        let last = next? - Duration::days(1);
        last - Duration::days(
            (i64::from(last.weekday().num_days_from_monday()) - weekday).rem_euclid(7) + 7 * (-nth - 1),
        )
    };
    (day.month() == month).then_some(day)
}

struct Observance {
    start: NaiveDateTime,
    offset: i64,
    rule: HashMap<String, String>,
    before: i64,
}

/// 一个 VTIMEZONE：各段偏移及其起始规则。
struct Zone(Vec<Observance>);

impl Zone {
    fn new(node: &Component) -> Self {
        let observances = node
            .children
            .iter()
            .filter(|c| c.name == "STANDARD" || c.name == "DAYLIGHT")
            .filter_map(|child| {
                let to = offset(child.value("TZOFFSETTO"))?;
                let Some(Local::Time(start, _)) = local(child.value("DTSTART")) else { return None };
                let rule = child
                    .value("RRULE")
                    .unwrap_or("")
                    .split(';')
                    .filter_map(|item| item.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
                    .collect();
                Some(Observance { start, offset: to, rule, before: offset(child.value("TZOFFSETFROM")).unwrap_or(to) })
            })
            .collect();
        Self(observances)
    }

    fn onsets(&self, year: i32) -> Vec<(NaiveDateTime, i64)> {
        let mut found = Vec::new();
        for o in &self.0 {
            let month = o.rule.get("BYMONTH").filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()));
            if o.rule.get("FREQ").is_some_and(|f| f == "YEARLY")
                && let Some(month) = month
            {
                let first_rule = o.rule.get("BYDAY").map_or("", |d| d.split(',').next().unwrap_or(""));
                if let Some(day) = month.parse().ok().and_then(|m| nth_weekday(year, m, first_rule)) {
                    found.push((day.and_time(o.start.time()), o.offset));
                }
            } else if o.start.year() <= year {
                found.push((o.start, o.offset));
            }
        }
        found
    }

    fn offset(&self, moment: NaiveDateTime) -> Option<i64> {
        let earliest = self.0.iter().min_by_key(|o| o.start)?;
        let best = [moment.year() - 1, moment.year()]
            .into_iter()
            .flat_map(|y| self.onsets(y))
            .filter(|(onset, _)| *onset <= moment)
            .fold(None::<(NaiveDateTime, i64)>, |best, cur| match best {
                Some(b) if cur.0 <= b.0 => Some(b),
                _ => Some(cur),
            });
        Some(best.map_or(earliest.before, |(_, o)| o))
    }
}

/// (UTC 毫秒, 全天日期, 浮动本地时间)。
fn instant(
    value: Option<&str>,
    params: Option<&Params>,
    zones: &HashMap<String, Zone>,
) -> (Option<i64>, Option<String>, Option<String>) {
    static GMT: LazyLock<Regex> = LazyLock::new(|| re(r"(?:GMT|UTC)\s*([+-])(\d{1,2})(?::?(\d\d))?"));
    let (moment, utc) = match local(value) {
        None => return (None, None, None),
        Some(Local::Date(d)) => return (None, Some(d.format("%Y-%m-%d").to_string()), None),
        Some(Local::Time(m, utc)) => (m, utc),
    };
    let epoch_ms = |offset_seconds: i64| (moment.and_utc().timestamp() - offset_seconds) * 1000;
    if utc {
        return (Some(epoch_ms(0)), None, None);
    }
    let tzid = params.and_then(|p| p.get("TZID")).map_or("", |t| t.trim());
    let mut seconds = zones.get(tzid).and_then(|z| z.offset(moment));
    if seconds.is_none() && !tzid.is_empty() {
        let key = tzid.trim_matches('/').to_lowercase();
        let hours = FIXED_OFFSETS.iter().find(|(k, _)| *k == key).map(|(_, h)| *h).or_else(|| {
            let c = GMT.captures(tzid)?;
            let h: f64 = c[2].parse().ok()?;
            let m: f64 = c.get(3).map_or(Some(0.0), |m| m.as_str().parse().ok())?;
            Some((h + m / 60.0) * if &c[1] == "+" { 1.0 } else { -1.0 })
        });
        seconds = hours.map(|h| (h * 3600.0).round() as i64);
    }
    match seconds {
        Some(s) => (Some(epoch_ms(s)), None, None),
        None => (None, None, Some(moment.format("%Y-%m-%d %H:%M").to_string())),
    }
}

fn person(params: &Params, value: &str) -> Person {
    static MAILTO: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^mailto:"));
    let email = MAILTO.replace(value.trim(), "").into_owned();
    let ok = email.contains('@') && email.chars().count() < 320;
    Person { name: cut(text(params.get("CN").map(String::as_str)), 200), email: if ok { email } else { String::new() } }
}

/// 日历文本 → 卡片数据；没有事件时为 None。认不出的字符集也是 None。
pub fn parse_invitation(data: &[u8], charset: &str, part_method: &str) -> Option<Invitation> {
    let decoded = charset::Charset::for_label(charset.trim().as_bytes())?.decode(data).0;
    let root = components(lines(&decoded));
    let calendar = root.children.iter().find(|c| c.name == "VCALENDAR")?;
    let events: Vec<&Component> = calendar.children.iter().filter(|c| c.name == "VEVENT").collect();
    let zones: HashMap<String, Zone> = calendar
        .children
        .iter()
        .filter(|c| c.name == "VTIMEZONE")
        .filter_map(|c| Some((c.value("TZID")?.trim().to_owned(), Zone::new(c))).filter(|(id, _)| !id.is_empty()))
        .collect();
    // 主事件（不是带 RECURRENCE-ID 的例外）描述这次会议。
    let event = *events.iter().find(|e| e.value("RECURRENCE-ID").is_none()).or(events.first())?;
    let method = calendar.value("METHOD").filter(|m| !m.is_empty()).unwrap_or(part_method).trim().to_uppercase();
    let (start_params, start_value) = event.first("DTSTART").map_or((None, None), |(p, v)| (Some(p), Some(v)));
    let (end_params, end_value) = event.first("DTEND").map_or((None, None), |(p, v)| (Some(p), Some(v)));
    let (start, start_date, floating) = instant(start_value, start_params, &zones);
    let (mut end, mut end_date, floating_end) = instant(end_value, end_params, &zones);
    if start_date.is_some() && end_date.is_none() {
        end_date.clone_from(&start_date);
    }
    static DURATION: LazyLock<Regex> =
        LazyLock::new(|| re(r"^P(?:(\d+)W)?(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?)?$"));
    if end.is_none()
        && let Some(s) = start
        && let Some(c) = DURATION.captures(event.value("DURATION").unwrap_or("").trim())
        && (1..=5).any(|i| c.get(i).is_some())
    {
        let n = |i: usize| c.get(i).map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0));
        end = Some(s + (n(1) * 604_800 + n(2) * 86_400 + n(3) * 3600 + n(4) * 60 + n(5)) * 1000);
    }
    let attendees = event
        .props
        .iter()
        .filter(|(n, _, _)| n == "ATTENDEE")
        .take(MAX_ATTENDEES)
        .map(|(_, params, value)| {
            let state = params.get("PARTSTAT").map_or("NEEDS-ACTION".to_owned(), |s| s.to_uppercase());
            Attendee {
                person: person(params, value),
                role: cut(params.get("ROLE").map_or("REQ-PARTICIPANT".to_owned(), |r| r.to_uppercase()), 30),
                partstat: if PARTSTATS.contains(&state.as_str()) { state } else { "NEEDS-ACTION".into() },
                rsvp: params.get("RSVP").is_some_and(|r| r.eq_ignore_ascii_case("TRUE")),
            }
        })
        .collect();
    let status = event.value("STATUS").unwrap_or("").trim().to_uppercase();
    let sequence =
        event.value("SEQUENCE").map(str::trim).filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    Some(Invitation {
        cancelled: method == "CANCEL" || status == "CANCELLED",
        method: if METHODS.contains(&method.as_str()) {
            method
        } else if method.is_empty() {
            "PUBLISH".into()
        } else {
            cut(method, 20)
        },
        uid: cut(text(event.value("UID")), 500),
        sequence: sequence.and_then(|s| s.parse().ok()).unwrap_or(0),
        summary: cut(text(event.value("SUMMARY")), 500),
        location: cut(text(event.value("LOCATION")), 500),
        description: cut(text(event.value("DESCRIPTION")), 4000),
        start,
        end,
        all_day: start_date.is_some(),
        start_date,
        end_date,
        floating,
        floating_end,
        tzid: cut(start_params.and_then(|p| p.get("TZID")).cloned().unwrap_or_default(), 100),
        organizer: event
            .first("ORGANIZER")
            .filter(|(_, v)| !v.is_empty())
            .map(|(p, v)| person(p, v))
            .unwrap_or_default(),
        attendees,
        status: cut(status, 20),
        recurring: event.value("RRULE").is_some(),
        exceptions: events.len() - 1,
    })
}

/// 邮件里的会议邀请。
pub fn find_invitation(raw: &[u8]) -> Option<Invitation> {
    let (data, _name, charset, method) = calendar_part(raw)?;
    parse_invitation(&data, &charset, &method)
}
