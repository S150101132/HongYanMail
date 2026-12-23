//! 演示用的服务器：合成数据，全在内存里，不联网（原 app/demo.py 的 DemoAdapter）。
//! 地址只用 example.invalid / external.example；日期从启动时往前排，“最近 30 天”里总有邮件。

use crate::online::{Connector, Server};
use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};
use hy_core::attachment::DraftAttachment;
use hy_core::error::{AppResult, ErrorCode};
use hy_core::mail_time::{epoch_seconds, store_zone};
use hy_core::model::{Folder, FolderRole, MessagePage, MessageSummary, is_true_flag};
use hy_core::search::{Row as SearchRow, SearchFilters};
use hy_mail::contacts::DirectoryServer;
use hy_mail::rules::RuleServer;
use hy_mail::send::ComposeServer;
use hy_mail::sending::SentServer;
use hy_mail::server::MailServer;
use hy_mime::outgoing::{Part, encode_word, extract_inline, fill_inline, format_address, write_headers};
use hy_protocol::Mailbox;
use hy_protocol::client::{SearchResult, SenderLists, SharedMailbox};
use hy_protocol::compose::{ComposeAction, ReplyKind};
use hy_protocol::delivery::{DeliveryRecord, InviteAnswer, RecallResult};
use hy_protocol::directory::{Candidate, Department, Person, PersonDetails};
use hy_protocol::netcheck::{GetFailure, Probe, TlsFailure};
use hy_protocol::settings::{AutoReply, Tag, TagOp};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex};

pub const SERVER: &str = "https://demo.invalid/coremail/";
pub const ACCOUNT: &str = "demo@example.invalid";
const NAME: &str = "演示用户";
const COLLEAGUES: &str = "@example.invalid";
const PEOPLE: [(&str, &str); 7] = [
    ("产品协作组", "product@example.invalid"),
    ("研发团队", "rd@example.invalid"),
    ("张晓明", "zhangxm@example.invalid"),
    ("李华", "lihua@example.invalid"),
    ("人力资源部", "hr@example.invalid"),
    ("IT 服务台", "itsupport@example.invalid"),
    ("合作伙伴 · 外部", "partner@external.example"),
];
const SUBJECTS: [&str; 8] = [
    "项目进展与本周计划",
    "关于设计评审的会议纪要",
    "【通知】办公网络维护安排",
    "研发周报 · 第 42 周",
    "Re: 接口联调时间确认",
    "季度预算申请表（请于周五前反馈）",
    "新员工入职培训安排",
    "服务器迁移方案评审",
];
/// 共享邮箱里的编号故意和本人的重复（demo0…）：客户端必须分得开。
const SHARED: &str = "@rd";
const SHARED_NAME: &str = "研发部公共邮箱";
const SHARED_ADDRESS: &str = "rd-office@example.invalid";
const SHARED_SUBJECTS: [&str; 6] = [
    "【部门】服务器采购需求汇总",
    "外部合作方接口文档更新",
    "部门例会时间调整",
    "测试环境账号申请",
    "【提醒】季度安全检查",
    "客户问题反馈汇总",
];
const INVITE: &str = "demo6";
const CANCELLED: &str = "demo13";
/// 带各种可预览附件的那封。
const SAMPLES: &str = "demo1";
/// 演示同事共用的一张证书（到 2049 年；私钥生成后就丢掉了），用来演示默认加密的发送。
const CERTIFICATE: &str = include_str!("demo.cer.b64");
const TEXT: &str = "各位同事：本周的设计评审已经完成。（合成演示数据）";
const PREVIEW: &str = "本周的设计评审已经完成，请查看以下安排：邮箱工作台交互优化、草稿与阅读流程验证……";
const BODY: &str = r##"<div style="font-family:Microsoft YaHei;font-size:14px"><p>各位同事：</p><p>本周的设计评审已经完成，请查看以下安排：</p><table border="1" cellpadding="6" style="border-collapse:collapse"><tr style="background:#eef4ff"><th>事项</th><th>负责人</th><th>截止</th></tr><tr><td>邮箱工作台交互优化</td><td>张晓明</td><td>周四</td></tr><tr><td>草稿与阅读流程验证</td><td>李华</td><td>周五</td></tr></table><p style="color:#b42318"><b>请注意：</b>周五下午 3 点进行集中演示。</p><p>谢谢！<br>产品协作组</p><p style="color:#98a2b3;font-size:12px">（以上内容为合成演示数据）</p></div>"##;
const DRAFT_BODY: &str = r#"<p>各位：</p><p>预算草案如下，请补充：</p><table border="1" cellpadding="6" style="border-collapse:collapse"><tr><th>项目</th><th>金额</th></tr><tr><td>设备</td><td>12 万</td></tr></table>"#;
/// （部门编号, 上级, 部门名, 人员（姓名, 地址, 职务））。
type Staff = (&'static str, &'static str, &'static str, &'static [(&'static str, &'static str, &'static str)]);
const DEPARTMENTS: [Staff; 7] = [
    ("d/rd", "", "研发中心", &[("研发团队", "rd@example.invalid", "公共邮箱")]),
    (
        "d/rd-fe",
        "d/rd",
        "前端组",
        &[
            ("张晓明", "zhangxm@example.invalid", "前端工程师"),
            ("王芳", "wangfang@example.invalid", "高级工程师"),
            ("赵磊", "zhaolei@example.invalid", "工程师"),
        ],
    ),
    (
        "d/rd-be",
        "d/rd",
        "后端组",
        &[("李华", "lihua@example.invalid", "架构师"), ("陈静", "chenjing@example.invalid", "工程师")],
    ),
    (
        "d/product",
        "",
        "产品部",
        &[("产品协作组", "product@example.invalid", "公共邮箱"), ("孙悦", "sunyue@example.invalid", "产品经理")],
    ),
    ("d/hr", "", "人力资源部", &[("人力资源部", "hr@example.invalid", "公共邮箱")]),
    ("d/it", "", "IT 服务部", &[("IT 服务台", "itsupport@example.invalid", "公共邮箱")]),
    // 和真实服务器一样：有没有登记人的部门。
    ("d/sales", "", "销售中心", &[]),
];

#[derive(Clone, Default)]
struct Row {
    id: String,
    fid: String,
    subject: String,
    from: String,
    to: String,
    cc: String,
    bcc: String,
    date: String,
    flags: Map<String, Value>,
    schedule_at: Option<String>,
    tags: Vec<String>,
    /// 这次写的邮件和草稿有自己的正文；合成的邮件都用 BODY。
    html: Option<String>,
    text: Option<String>,
    files: Vec<DraftAttachment>,
    recalled: bool,
    /// 本机加密好提交的整封邮件，原样保存。
    raw: Option<Vec<u8>>,
}

impl Row {
    fn flag(&self, name: &str) -> bool {
        is_true_flag(self.flags.get(name))
    }

    /// 自己写的正文转成的文字；合成邮件没有。
    fn own_text(&self) -> Option<String> {
        self.text.clone().or_else(|| self.html.as_deref().map(hy_mime::html_to_text))
    }

    fn preview(&self) -> String {
        match self.own_text() {
            _ if self.raw.is_some() => String::new(),
            Some(text) => text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(100).collect(),
            None => PREVIEW.into(),
        }
    }

    fn recipients(&self) -> Vec<hy_core::address::Mailbox> {
        [&self.to, &self.cc, &self.bcc].into_iter().flat_map(|l| hy_core::address::parse_list(l)).collect()
    }

    fn summary(&self) -> MessageSummary {
        MessageSummary {
            remote_id: self.id.clone(),
            folder_id: self.fid.clone(),
            subject: self.subject.clone(),
            sender: self.from.clone(),
            date_text: self.date.clone(),
            flags: self.flags.clone(),
            preview: self.preview(),
            recipients: self.to.clone(),
            size: Some(24_000),
            schedule_at: self.schedule_at.clone(),
            tags: self.tags.clone(),
        }
    }
}

/// 一个邮箱：文件夹（编号, 名字, 上级）和邮件。
#[derive(Default)]
struct MailboxData {
    folders: Vec<(String, String, Option<String>)>,
    rows: Vec<Row>,
}

impl MailboxData {
    fn new(folders: &[(&str, &str)]) -> Self {
        let folders = folders.iter().map(|(id, name)| ((*id).into(), (*name).into(), None)).collect();
        Self { folders, rows: Vec::new() }
    }

    fn row(&mut self, id: &str) -> AppResult<&mut Row> {
        self.rows.iter_mut().find(|r| r.id == id).ok_or_else(|| ErrorCode::MessageUnavailable.into())
    }

    fn page(&self, offset: i64, limit: i64, keep: impl Fn(&Row) -> bool) -> MessagePage {
        let mut rows: Vec<&Row> = self.rows.iter().filter(|r| keep(r)).collect();
        rows.sort_by(|a, b| b.date.cmp(&a.date));
        let at = |n: i64| usize::try_from(n).unwrap_or(0);
        let items = rows.iter().skip(at(offset)).take(at(limit)).map(|r| r.summary()).collect();
        MessagePage { items, total: i64::try_from(rows.len()).ok() }
    }

    /// 对每封都做；返回做成的编号。
    fn each(&mut self, ids: &[String], change: impl Fn(&mut Row)) -> Vec<String> {
        let mut done = Vec::new();
        for row in self.rows.iter_mut().filter(|r| ids.contains(&r.id)) {
            change(row);
            done.push(row.id.clone());
        }
        done
    }
}

struct State {
    own: MailboxData,
    shared: MailboxData,
    tags: Vec<(String, Value)>,
    rules: Vec<Map<String, Value>>,
    auto_reply: AutoReply,
    lists: SenderLists,
    uploads: HashMap<String, DraftAttachment>,
    counter: u32,
}

impl State {
    /// 用哪个地址发：共享邮箱发的存在共享邮箱里。
    fn sender(&mut self, account: &str) -> (String, &mut MailboxData) {
        if account.contains(SHARED_ADDRESS) {
            (person(SHARED_NAME, SHARED_ADDRESS), &mut self.shared)
        } else {
            (person(NAME, ACCOUNT), &mut self.own)
        }
    }
}

struct Demo {
    now: DateTime<FixedOffset>,
    state: Mutex<State>,
}

/// 演示不联网：AI 服务和网络检查一律连不上。
#[derive(Debug)]
pub struct NoNetwork;

impl hy_llm::Http for NoNetwork {
    fn send(
        &self,
        _: &str,
        _: &str,
        _: &[(&str, &str)],
        _: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn io::Read + Send>), hy_llm::Failure> {
        Err(hy_llm::Failure::Network)
    }
}

/// 走查用：`HONGYAN_DEMO_AI=<端口>` 时，演示的 AI 请求都转给本机这个端口上的假服务（scripts/demo-ai.mjs）。
struct LocalAi(hy_llm::UreqHttp, u16);

impl hy_llm::Http for LocalAi {
    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn io::Read + Send>), hy_llm::Failure> {
        let path = url.rsplit('/').next().unwrap_or_default();
        self.0.send(method, &format!("http://127.0.0.1:{}/{path}", self.1), headers, body)
    }
}

pub fn ai_http() -> Arc<dyn hy_llm::Http> {
    match std::env::var("HONGYAN_DEMO_AI").ok().and_then(|p| p.parse().ok()) {
        Some(port) => Arc::new(LocalAi(hy_llm::UreqHttp::local(std::time::Duration::from_secs(30)), port)),
        None => Arc::new(NoNetwork),
    }
}

impl Probe for NoNetwork {
    fn local_address(&self) -> io::Result<()> {
        Err(io::ErrorKind::NotConnected.into())
    }
    fn proxy(&self) -> Option<(String, u16)> {
        None
    }
    fn resolve(&self, _: &str, _: u16) -> io::Result<()> {
        Err(io::ErrorKind::NotConnected.into())
    }
    fn connect(&self, _: &str, _: u16) -> io::Result<()> {
        Err(io::ErrorKind::NotConnected.into())
    }
    fn handshake(&self, _: &str, _: u16) -> Result<(), TlsFailure> {
        Err(TlsFailure::Failed)
    }
    fn get(&self, _: &str) -> Result<u16, GetFailure> {
        Err(GetFailure::NoResponse)
    }
}

/// 演示连接：任何账号都“登录”到同一份合成数据。
pub fn connector() -> Connector {
    let demo: Arc<dyn Server> = Arc::new(Demo::new(Utc::now()));
    Box::new(move |_| Ok(demo.clone()))
}

fn stamp(at: DateTime<FixedOffset>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

fn person(name: &str, address: &str) -> String {
    format!("\"{name}\" <{address}>")
}

fn flags(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn sample(name: &str, media_type: &str, payload: &str) -> DraftAttachment {
    DraftAttachment { name: name.into(), media_type: media_type.into(), payload: payload.as_bytes().to_vec() }
}

impl Demo {
    fn new(now: DateTime<Utc>) -> Self {
        let now = now.with_timezone(&store_zone());
        let me = person(NAME, ACCOUNT);
        let mut own = MailboxData::new(&[
            ("1", "收件箱"),
            ("2", "草稿箱"),
            ("3", "已发送"),
            ("4", "已删除"),
            ("5", "垃圾邮件"),
            ("100", "项目归档"),
        ]);
        for i in 0..140_usize {
            let (name, address) = PEOPLE[i % PEOPLE.len()];
            let fid = if i < 120 {
                "1"
            } else if i < 132 {
                "3"
            } else {
                "100"
            };
            let sent = fid == "3";
            let mut set = flags(json!({"read": sent || i % 4 != 0, "attached": i % 5 == 1, "flagged": i % 11 == 2}));
            if sent {
                set.extend(flags(json!({"rcptQueued": true, "rcptSucceed": true, "rcptRead": i % 2 == 0})));
            }
            let tags: &[&str] = match i {
                1 => &["demo-follow"],
                2 | 6 => &["demo-project"],
                5 => &["demo-follow", "demo-project"],
                _ => &[],
            };
            let hours = i64::try_from(i * 5 + i % 3).unwrap_or(0);
            own.rows.push(Row {
                id: format!("demo{i}"),
                fid: fid.into(),
                subject: format!("{}（演示）", SUBJECTS[i % SUBJECTS.len()]),
                from: if sent { me.clone() } else { person(name, address) },
                to: if sent { person(name, address) } else { ACCOUNT.into() },
                date: stamp(now - Duration::hours(hours)),
                flags: set,
                tags: tags.iter().map(|t| (*t).into()).collect(),
                ..Row::default()
            });
        }
        for (id, subject) in
            [(INVITE, "邀请：设计评审第二轮（演示）"), (CANCELLED, "已取消：服务器迁移方案沟通（演示）")]
        {
            if let Ok(row) = own.row(id) {
                row.subject = subject.into();
                row.from = person("张晓明", "zhangxm@example.invalid");
                row.flags.insert("attached".into(), json!(false));
            }
        }
        let later = now + Duration::hours(20);
        let draft = |id: &str, subject: &str, hours: i64| Row {
            id: id.into(),
            fid: "2".into(),
            subject: subject.into(),
            from: me.clone(),
            to: person("研发团队", "rd@example.invalid"),
            date: stamp(now - Duration::hours(hours)),
            flags: flags(json!({"read": true, "draft": true})),
            ..Row::default()
        };
        own.rows.push(Row {
            flags: flags(json!({"read": true, "scheduleDelivery": true})),
            date: stamp(later),
            schedule_at: Some(later.with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string()),
            ..draft("demo-sched", "周报提醒（演示定时邮件）", 0)
        });
        own.rows.push(Row {
            flags: flags(json!({"read": true, "draft": true, "attached": true})),
            html: Some(DRAFT_BODY.into()),
            files: vec![sample("预算明细.txt", "text/plain", "设备 12 万（演示）")],
            ..draft("demo-draft0", "季度预算草案（演示服务器草稿）", 3)
        });
        own.rows.push(Row {
            html: Some("<p>1. 进度回顾</p><p>2. 风险</p>".into()),
            ..draft("demo-draft1", "周五例会提纲（手机草稿）", 4)
        });
        let mut shared = MailboxData::new(&[("1", "收件箱"), ("2", "草稿箱"), ("3", "已发送"), ("4", "已删除")]);
        let office = person(SHARED_NAME, SHARED_ADDRESS);
        for i in 0..16_usize {
            let (name, address) = PEOPLE[(i + 2) % PEOPLE.len()];
            let sent = i >= 13;
            shared.rows.push(Row {
                id: format!("demo{i}"),
                fid: if sent { "3" } else { "1" }.into(),
                subject: format!("{}（演示）", SHARED_SUBJECTS[i % SHARED_SUBJECTS.len()]),
                from: if sent { office.clone() } else { person(name, address) },
                to: if sent { person(name, address) } else { office.clone() },
                date: stamp(now - Duration::hours(i64::try_from(i * 7 + 1).unwrap_or(0))),
                flags: flags(json!({"read": sent || i % 3 != 0, "attached": i % 4 == 1, "flagged": i == 2})),
                ..Row::default()
            });
        }
        let rules = [
            json!({"id": 100, "name": "项目归档", "continue": true, "actions": [{"type": "move", "target": 100}],
                "condictions": [{"field": "from", "operator": "=", "operand": "product@example.invalid,rd@example.invalid",
                    "ignoreCase": true, "listOfValues": true, "forAddress": true, "extractAddress": true}]}),
            json!({"id": 102, "name": "周报", "continue": true, "actions": [{"type": "flags", "value": {"read": true}}],
                "condictions": [{"field": "subject", "operator": "contains", "operand": "周报", "ignoreCase": true, "listOfValues": true}]}),
        ];
        let state = State {
            own,
            shared,
            tags: vec![
                ("demo-follow".into(), json!({"name": "待跟进", "color": "0"})),
                ("demo-project".into(), json!({"name": "项目 A", "color": "3"})),
            ],
            rules: rules.into_iter().map(flags).collect(),
            auto_reply: AutoReply {
                enabled: false,
                text: "下周休假，期间邮件回复会延迟。紧急事务请联系李华。（演示）".into(),
                start: stamp(now + Duration::days(3)),
                end: stamp(now + Duration::days(7)),
                internal_only: true,
                welcome_tip: true,
                zone: "Asia/Riyadh".into(),
            },
            lists: SenderLists {
                safelist: vec!["partner@external.example".into()],
                refuselist: vec!["*@spam.example".into(), "ads@promo.example".into()],
            },
            uploads: HashMap::new(),
            counter: 0,
        };
        Self { now, state: Mutex::new(state) }
    }

    /// 在本人或共享邮箱上做一件事。
    fn on<T>(&self, mailbox: &Mailbox, act: impl FnOnce(&mut MailboxData) -> AppResult<T>) -> AppResult<T> {
        let mut state = crate::guard(&self.state);
        match mailbox.as_str() {
            "" => act(&mut state.own),
            SHARED => act(&mut state.shared),
            _ => Err(ErrorCode::RpcRejected.into()),
        }
    }

    fn next(state: &mut State, prefix: &str) -> String {
        state.counter += 1;
        format!("{prefix}{}", state.counter)
    }

    fn mime(&self, row: &Row, mailbox: &str) -> AppResult<Vec<u8>> {
        if let Some(raw) = &row.raw {
            return Ok(raw.clone());
        }
        let own = mailbox.is_empty();
        let mut headers: Vec<(String, String)> = Vec::new();
        for (name, list) in [("From", &row.from), ("To", &row.to), ("Cc", &row.cc), ("Bcc", &row.bcc)] {
            let people = hy_core::address::parse_list(list);
            if !people.is_empty() {
                let text: Vec<String> = people.iter().map(|p| format_address(&p.name, &p.address)).collect();
                headers.push((name.into(), text.join(", ")));
            }
        }
        headers.push(("Subject".into(), encode_word(&row.subject)));
        let at = store_zone().timestamp_opt(epoch_seconds(&row.date), 0).single().unwrap_or(self.now);
        headers.push(("Date".into(), at.to_rfc2822()));
        headers.push(("Message-ID".into(), format!("<{}{}@example.invalid>", row.id, mailbox.replace('@', "."))));
        headers.push(("MIME-Version".into(), "1.0".into()));
        let part = if own && (row.id == INVITE || row.id == CANCELLED) {
            let cancelled = row.id == CANCELLED;
            let mut calendar = Part::text(&self.ics(cancelled), "calendar", false);
            if let Some(h) = calendar.headers.iter_mut().find(|h| h.0 == "Content-Type") {
                h.1.push_str(if cancelled { "; method=CANCEL" } else { "; method=REQUEST" });
            }
            Part::multi(
                "alternative",
                vec![Part::text("张晓明 邀请你参加会议。（合成演示数据）", "plain", false), calendar],
            )
        } else if let Some(text) = &row.text {
            Part::text(text, "plain", false)
        } else {
            let (template, images) = extract_inline(row.html.as_deref().unwrap_or(BODY))?;
            let sources: Vec<String> = (0..images.len()).map(|i| format!("cid:img{i}@demo.invalid")).collect();
            let mut html = Part::text(&fill_inline(&template, &sources), "html", false);
            if !images.is_empty() {
                let mut related = vec![html];
                related.extend(images.iter().enumerate().map(|(i, a)| {
                    Part::binary(&a.media_type, &a.payload, "inline", &a.name)
                        .with_header("Content-ID", &format!("<img{i}@demo.invalid>"))
                }));
                html = Part::multi("related", related);
            }
            let body = Part::multi(
                "alternative",
                vec![Part::text(row.own_text().as_deref().unwrap_or(TEXT), "plain", false), html],
            );
            let mut files = row.files.clone();
            if row.html.is_none() && row.flag("attached") {
                files.push(sample("会议纪要.txt", "text/plain", "演示附件内容\n"));
                if own && row.id == SAMPLES {
                    files.push(sample(
                        "支持需求清单.csv",
                        "text/csv",
                        "事项,负责人,状态\n接口联调,李华,进行中\n上线检查,张晓明,未开始\n",
                    ));
                    files.push(sample("周报.html", "text/html", BODY));
                    files.push(sample("标志.svg", "image/svg+xml", r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 60"><rect width="120" height="60" rx="8" fill="#2563eb"/><circle cx="60" cy="30" r="16" fill="#fff"/></svg>"##));
                }
            }
            if files.is_empty() {
                body
            } else {
                let mut parts = vec![body];
                parts.extend(files.iter().map(|a| Part::binary(&a.media_type, &a.payload, "attachment", &a.name)));
                Part::multi("mixed", parts)
            }
        };
        let mut raw = Vec::new();
        write_headers(&mut raw, &headers);
        raw.extend(part.to_bytes());
        Ok(raw)
    }

    fn ics(&self, cancelled: bool) -> String {
        let start = (self.now + Duration::days(2)).with_timezone(&Utc);
        let time = |t: DateTime<Utc>| t.format("%Y%m%dT%H0000Z").to_string();
        let (method, title, uid) = if cancelled {
            ("CANCEL", "服务器迁移方案沟通", "demo-cancel")
        } else {
            ("REQUEST", "设计评审第二轮", "demo-invite")
        };
        [
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//demo//invalid//",
            &format!("METHOD:{method}"),
            "BEGIN:VEVENT",
            &format!("UID:{uid}@example.invalid"),
            &format!("DTSTAMP:{}", time(start - Duration::days(3))),
            &format!("DTSTART:{}", time(start)),
            &format!("DTEND:{}", time(start + Duration::hours(1))),
            &format!("SUMMARY:{title}（演示）"),
            "LOCATION:3 号会议室",
            "ORGANIZER;CN=张晓明:mailto:zhangxm@example.invalid",
            &format!("ATTENDEE;CN={NAME};PARTSTAT=NEEDS-ACTION:mailto:{ACCOUNT}"),
            "END:VEVENT",
            "END:VCALENDAR",
            "",
        ]
        .join("\r\n")
    }

    fn departments(parent: &str) -> Vec<Department> {
        DEPARTMENTS
            .iter()
            .filter(|d| d.1 == parent)
            .map(|d| Department { id: d.0.into(), name: d.2.into(), children: Self::departments(d.0) })
            .collect()
    }

    fn dept_path(department: &Staff) -> String {
        match DEPARTMENTS.iter().find(|d| d.0 == department.1) {
            Some(parent) => format!("{} / {}", parent.2, department.2),
            None => department.2.into(),
        }
    }
}

impl Server for Demo {
    fn identities(&self) -> AppResult<Vec<String>> {
        Ok(vec![ACCOUNT.into()])
    }
    fn display_name(&self) -> AppResult<String> {
        Ok(NAME.into())
    }
    fn close(&self) {}
}

impl MailServer for Demo {
    fn list_folders(&self, mailbox: &Mailbox) -> AppResult<Vec<Folder>> {
        self.on(mailbox, |m| {
            let folder = |(id, name, parent): &(String, String, Option<String>)| {
                let rows = || m.rows.iter().filter(|r| r.fid == *id);
                Folder {
                    remote_id: id.clone(),
                    name: name.clone(),
                    role: FolderRole::system(id),
                    counts: flags(json!({"messageCount": rows().count(), "unreadMessageCount": rows().filter(|r| !r.flag("read")).count()})),
                    parent: parent.clone(),
                    system: FolderRole::system(id).is_some(),
                }
            };
            Ok(m.folders.iter().map(folder).collect())
        })
    }
    fn list_messages(&self, folder_id: &str, offset: i64, limit: i64, mailbox: &Mailbox) -> AppResult<MessagePage> {
        if !(1..=100).contains(&limit) {
            return Err(ErrorCode::InvalidPage.into()); // 和真实服务器一样。
        }
        self.on(mailbox, |m| Ok(m.page(offset, limit, |r| r.fid == folder_id)))
    }
    fn fetch_mime(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>> {
        let row = self.on(mailbox, |m| m.row(message_id).cloned())?;
        self.mime(&row, mailbox.as_str())
    }
    fn read_structure(&self, _: &str, _: &Mailbox) -> AppResult<Map<String, Value>> {
        Err(ErrorCode::MessageUnavailable.into()) // 只有超大邮件才按部分读；演示里没有。
    }
    fn fetch_part(&self, _: &str, _: &str, _: &Mailbox) -> AppResult<Vec<u8>> {
        Err(ErrorCode::MessageUnavailable.into())
    }
    fn shared_mailboxes(&self) -> AppResult<Vec<SharedMailbox>> {
        Ok(vec![SharedMailbox {
            id: "rd".into(),
            email: SHARED_ADDRESS.into(),
            name: SHARED_NAME.into(),
            send: true,
            rw: true,
            recallable: false,
        }])
    }
    fn set_flags(&self, ids: &[String], set: &Map<String, Value>, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        self.on(mailbox, |m| Ok(m.each(ids, |r| r.flags.extend(set.clone()))))
    }
    fn list_tags(&self) -> AppResult<Vec<Tag>> {
        Ok(crate::guard(&self.state).tags.iter().map(|(id, attrs)| Tag::from_server(id, attrs)).collect())
    }
    fn manage_tags(&self, op: TagOp, payload: &[Value]) -> AppResult<()> {
        let mut state = crate::guard(&self.state);
        for item in payload {
            let id = item.get(0).unwrap_or(item).as_str().unwrap_or_default().to_owned();
            let attrs = item.get(1).cloned().unwrap_or_default();
            match op {
                TagOp::Add => state.tags.push((id, attrs)),
                TagOp::Update => {
                    let known = state.tags.iter_mut().find(|t| t.0 == id).and_then(|t| t.1.as_object_mut());
                    if let Some(known) = known {
                        known.extend(flags(attrs));
                    }
                }
                TagOp::Delete => {
                    state.tags.retain(|t| t.0 != id);
                    state.own.rows.iter_mut().for_each(|r| r.tags.retain(|t| *t != id));
                }
            }
        }
        Ok(())
    }
    fn update_message_tags(&self, ids: &[String], add: &[String], remove: &[String]) -> AppResult<Vec<String>> {
        self.on(&Mailbox::own(), |m| {
            Ok(m.each(ids, |r| {
                r.tags.retain(|t| !remove.contains(t) && !add.contains(t));
                r.tags.extend(add.iter().cloned());
            }))
        })
    }
    fn tagged_messages(&self, tag_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage> {
        self.on(&Mailbox::own(), |m| Ok(m.page(offset, limit, |r| r.fid != "4" && r.tags.iter().any(|t| t == tag_id))))
    }
    fn respond_invitation(&self, message_id: &str, _: InviteAnswer) -> AppResult<()> {
        if message_id == INVITE { Ok(()) } else { Err(ErrorCode::InviteUnavailable.into()) }
    }
    fn public_certificates(&self, emails: &[String]) -> AppResult<BTreeMap<String, String>> {
        let known = emails.iter().map(|e| e.to_lowercase()).filter(|e| e.ends_with(COLLEAGUES));
        Ok(known.map(|e| (e, CERTIFICATE.to_owned())).collect())
    }
    fn move_messages(&self, ids: &[String], folder_id: &str, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        self.on(mailbox, |m| {
            if !m.folders.iter().any(|f| f.0 == folder_id) {
                return Err(ErrorCode::RpcRejected.into());
            }
            Ok(m.each(ids, |r| folder_id.clone_into(&mut r.fid)))
        })
    }
    fn report_spam(&self, ids: &[String], spam: bool) -> AppResult<Vec<String>> {
        self.move_messages(ids, if spam { "5" } else { "1" }, &Mailbox::own())
    }
    fn delete_messages(&self, ids: &[String], mailbox: &Mailbox) -> AppResult<Vec<String>> {
        self.on(mailbox, |m| {
            let done = m.each(ids, |_| {});
            m.rows.retain(|r| !done.contains(&r.id));
            Ok(done)
        })
    }
    fn empty_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()> {
        self.on(mailbox, |m| {
            m.rows.retain(|r| r.fid != folder_id);
            Ok(())
        })
    }
    fn unread_ids(&self, folder_id: &str, mailbox: &Mailbox, limit: usize) -> AppResult<Vec<String>> {
        self.on(mailbox, |m| {
            let unread = m.rows.iter().filter(|r| r.fid == folder_id && !r.flag("read"));
            Ok(unread.take(limit).map(|r| r.id.clone()).collect())
        })
    }
    fn create_folder(&self, name: &str, parent: Option<&str>, mailbox: &Mailbox) -> AppResult<String> {
        self.on(mailbox, |m| {
            let last = m.folders.iter().filter_map(|f| f.0.parse::<u32>().ok()).max().unwrap_or(0);
            let id = (last.max(100) + 1).to_string();
            m.folders.push((id.clone(), name.into(), parent.map(str::to_owned)));
            Ok(id)
        })
    }
    fn rename_folder(&self, folder_id: &str, name: &str, mailbox: &Mailbox) -> AppResult<()> {
        self.on(mailbox, |m| {
            let folder = m.folders.iter_mut().find(|f| f.0 == folder_id).ok_or(ErrorCode::RpcRejected)?;
            name.clone_into(&mut folder.1);
            Ok(())
        })
    }
    fn delete_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()> {
        self.on(mailbox, |m| {
            m.rows.iter_mut().filter(|r| r.fid == folder_id).for_each(|r| r.fid = "4".into());
            m.folders.retain(|f| f.0 != folder_id);
            Ok(())
        })
    }
    fn sender_lists(&self) -> AppResult<SenderLists> {
        Ok(crate::guard(&self.state).lists.clone())
    }
    fn set_sender_lists(&self, safelist: Option<&[String]>, refuselist: Option<&[String]>) -> AppResult<()> {
        let mut state = crate::guard(&self.state);
        if let Some(list) = safelist {
            state.lists.safelist = list.to_vec();
        }
        if let Some(list) = refuselist {
            state.lists.refuselist = list.to_vec();
        }
        Ok(())
    }
    fn search(&self, pattern: &str, offset: i64, limit: i64, filters: &SearchFilters) -> AppResult<SearchResult> {
        let hit = |r: &Row| {
            let row = SearchRow {
                from: &r.from,
                to: &r.to,
                subject: &r.subject,
                ts: epoch_seconds(&r.date),
                folder_id: &r.fid,
                attached: r.flag("attached"),
                read: r.flag("read"),
                flagged: r.flag("flagged"),
            };
            filters.matches(pattern, &row)
        };
        let page = self.on(&Mailbox::own(), |m| Ok(m.page(offset, limit, hit)))?;
        Ok(SearchResult { messages: page.items, total: page.total.unwrap_or(0) })
    }
}

impl ComposeServer for Demo {
    fn compose_continue(&self, _: &Map<String, Value>) -> AppResult<String> {
        Ok(Self::next(&mut crate::guard(&self.state), "compose"))
    }
    fn prepare_reply(&self, _: &str, _: ReplyKind, _: bool, _: &Mailbox) -> AppResult<String> {
        self.compose_continue(&Map::new())
    }
    fn upload_attachment(&self, _: &str, attachment: &DraftAttachment, inlined: bool) -> AppResult<Value> {
        let mut state = crate::guard(&self.state);
        let id = Self::next(&mut state, "upload");
        state.uploads.insert(id.clone(), attachment.clone());
        Ok(json!({"id": id, "inlined": inlined}))
    }
    fn compose_data_url(&self, _: &str, attachment_id: &str) -> AppResult<String> {
        use base64::Engine;
        let state = crate::guard(&self.state);
        let a = state.uploads.get(attachment_id).ok_or(ErrorCode::InvalidResponse)?;
        Ok(format!("data:{};base64,{}", a.media_type, base64::prelude::BASE64_STANDARD.encode(&a.payload)))
    }
    fn compose_submit(&self, action: ComposeAction, _: &str, attrs: &Map<String, Value>) -> AppResult<Value> {
        let text = |k: &str| match &attrs.get(k) {
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let mut state = crate::guard(&self.state);
        let id = Self::next(&mut state, "demo-new");
        let mut files = Vec::new();
        for item in attrs.get("attachments").and_then(Value::as_array).into_iter().flatten() {
            let file = item["id"].as_str().and_then(|id| state.uploads.remove(id));
            files.extend(file.filter(|_| item["inlined"] != true));
        }
        let mut set = flags(json!({"read": true, "attached": !files.is_empty()}));
        let mut date = Utc::now().with_timezone(&store_zone());
        let mut schedule_at = None;
        match action {
            ComposeAction::Deliver => set.extend(flags(json!({"rcptQueued": true}))),
            ComposeAction::Save => set.extend(flags(json!({"draft": true}))),
            ComposeAction::Schedule => {
                set.extend(flags(json!({"scheduleDelivery": true})));
                date = hy_core::mail_time::moment(&text("scheduleDate")).ok_or(ErrorCode::InvalidRequest)?;
                schedule_at = Some(date.with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string());
            }
        }
        let is_html = attrs.get("isHtml") == Some(&Value::Bool(true));
        let (from, target) = state.sender(&text("account"));
        target.rows.push(Row {
            id: id.clone(),
            fid: if action == ComposeAction::Deliver { "3" } else { "2" }.into(),
            subject: text("subject"),
            from,
            to: text("to"),
            cc: text("cc"),
            bcc: text("bcc"),
            date: stamp(date),
            flags: set,
            schedule_at,
            html: is_html.then(|| text("content")),
            text: (!is_html).then(|| text("content")),
            files,
            ..Row::default()
        });
        Ok(match action {
            ComposeAction::Deliver => json!({"code": "S_OK"}),
            ComposeAction::Schedule => json!({"code": "S_OK", "scheduledSent": {"mid": id}}),
            ComposeAction::Save => json!({"code": "S_OK", "draftId": id}),
        })
    }
    fn deliver_preencoded(&self, _: &str, fields: &[(&str, &str)], letter: &str) -> AppResult<Value> {
        let field = |k: &str| fields.iter().find(|f| f.0 == k).map(|f| f.1.to_owned()).unwrap_or_default();
        let mut state = crate::guard(&self.state);
        let id = Self::next(&mut state, "demo-new");
        let (from, target) = state.sender(&field("account"));
        target.rows.push(Row {
            id,
            fid: "3".into(),
            subject: field("subject"),
            from,
            to: field("to"),
            cc: field("cc"),
            bcc: field("bcc"),
            date: stamp(Utc::now().with_timezone(&store_zone())),
            flags: flags(json!({"read": true, "rcptQueued": true})),
            raw: Some(letter.as_bytes().to_vec()),
            ..Row::default()
        });
        Ok(json!({"code": "S_OK"}))
    }
    fn account_zone(&self) -> AppResult<FixedOffset> {
        Ok(store_zone())
    }
}

impl SentServer for Demo {
    fn delivery_history(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<DeliveryRecord>> {
        let row = self.on(mailbox, |m| m.row(message_id).cloned())?;
        let record = |p: hy_core::address::Mailbox| {
            let colleague = p.address.ends_with(COLLEAGUES);
            let result = if !colleague {
                200
            } else if row.flag("rcptRead") {
                509
            } else {
                100
            };
            DeliveryRecord {
                to: p.address,
                name: p.name,
                result: Some(if row.recalled { 100 } else { result }),
                recall: Some(if row.recalled { 2 } else { 0 }),
                recallable: colleague && result == 100 && !row.recalled,
                time: row.date.clone(),
            }
        };
        Ok(row.recipients().into_iter().map(record).collect())
    }
    fn recall(&self, message_id: &str) -> AppResult<RecallResult> {
        self.on(&Mailbox::own(), |m| {
            let row = m.row(message_id)?;
            let state = |address: &str| {
                if !address.ends_with(COLLEAGUES) {
                    json!(0)
                } else if is_true_flag(row.flags.get("rcptRead")) {
                    json!(5)
                } else {
                    json!(2)
                }
            };
            let people = row.recipients();
            let states: BTreeMap<String, Value> =
                people.into_iter().map(|p| (p.address.clone(), state(&p.address))).collect();
            row.recalled = !states.is_empty() && states.values().all(|v| v == 2);
            Ok(RecallResult { cancelled: false, states })
        })
    }
    fn scheduled_messages(&self, limit: i64) -> AppResult<Vec<MessageSummary>> {
        self.on(&Mailbox::own(), |m| Ok(m.page(0, limit, |r| r.fid == "2" && r.flag("scheduleDelivery")).items))
    }
    fn unschedule(&self, message_id: &str) -> AppResult<String> {
        self.on(&Mailbox::own(), |m| {
            let row = m.row(message_id)?;
            if !row.flag("scheduleDelivery") {
                return Err(ErrorCode::NotScheduled.into());
            }
            row.flags.insert("scheduleDelivery".into(), json!(false));
            row.schedule_at = None;
            Ok(message_id.to_owned())
        })
    }
}

impl DirectoryServer for Demo {
    fn match_contacts(&self, keyword: &str, limit: usize) -> AppResult<Vec<Candidate>> {
        let keyword = keyword.to_lowercase();
        let staff = DEPARTMENTS.iter().flat_map(|d| d.3.iter().map(|p| (p.0, p.1)));
        let mut found: Vec<Candidate> = Vec::new();
        for (name, email) in PEOPLE.into_iter().chain(staff) {
            if format!("{name}{email}").to_lowercase().contains(&keyword) && !found.iter().any(|c| c.email == email) {
                found.push(Candidate { name: name.into(), email: email.into() });
            }
        }
        found.truncate(limit);
        Ok(found)
    }
    fn directory_tree(&self) -> AppResult<Vec<Department>> {
        Ok(Self::departments(""))
    }
    fn directory_members(&self, dn: &str) -> AppResult<(Vec<Person>, usize)> {
        let people: Vec<Person> = DEPARTMENTS
            .iter()
            .filter(|d| d.0 == dn)
            .flat_map(|d| {
                let dept = Self::dept_path(d);
                d.3.iter().map(move |p| Person {
                    name: p.0.into(),
                    email: p.1.into(),
                    title: p.2.into(),
                    dept: dept.clone(),
                })
            })
            .collect();
        let total = people.len();
        Ok((people, total))
    }
    fn person_details(&self, email: &str) -> AppResult<Option<PersonDetails>> {
        Ok(DEPARTMENTS.iter().find_map(|d| {
            let p = d.3.iter().find(|p| p.1.eq_ignore_ascii_case(email))?;
            Some(PersonDetails {
                name: p.0.into(),
                title: p.2.into(),
                phone: "8000（演示）".into(),
                email: p.1.into(),
                dept: Self::dept_path(d),
                ..PersonDetails::default()
            })
        }))
    }
    fn head_image(&self, _: &str) -> AppResult<Option<Vec<u8>>> {
        Ok(None)
    }
    fn personal_contacts(&self) -> AppResult<Vec<Candidate>> {
        let (name, email) = PEOPLE[6];
        Ok(vec![Candidate { name: name.into(), email: email.into() }])
    }
}

impl RuleServer for Demo {
    fn mail_rules(&self) -> AppResult<Vec<Map<String, Value>>> {
        Ok(crate::guard(&self.state).rules.clone())
    }
    fn add_mail_rule(&self, rule: &Map<String, Value>) -> AppResult<()> {
        let mut state = crate::guard(&self.state);
        let last = state.rules.iter().filter_map(|r| r.get("id")?.as_i64()).max().unwrap_or(100);
        let mut rule = server_rule(rule.clone());
        rule.insert("id".into(), json!(last + 1));
        state.rules.push(rule);
        Ok(())
    }
    fn update_mail_rule(&self, rule: &Value) -> AppResult<()> {
        let mut state = crate::guard(&self.state);
        let known = state.rules.iter_mut().find(|r| r.get("id") == Some(&rule["id"])).ok_or(ErrorCode::RpcRejected)?;
        known.extend(server_rule(flags(rule.clone())));
        Ok(())
    }
    fn remove_mail_rule(&self, id: &Value) -> AppResult<()> {
        crate::guard(&self.state).rules.retain(|r| r.get("id") != Some(id));
        Ok(())
    }
    fn move_mail_rule(&self, id: &Value, neighbour: &Value) -> AppResult<()> {
        let mut state = crate::guard(&self.state);
        let at = |id: &Value| state.rules.iter().position(|r| r.get("id") == Some(id)).ok_or(ErrorCode::RpcRejected);
        let (a, b) = (at(id)?, at(neighbour)?);
        state.rules.swap(a, b);
        Ok(())
    }
    fn set_mail_rule_disabled(&self, id: &Value, disabled: bool) -> AppResult<()> {
        self.update_mail_rule(&json!({"id": id, "disabled": disabled}))
    }
    fn rule_matches(&self, id: &Value, folder_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage> {
        let state = crate::guard(&self.state);
        let rule = state.rules.iter().find(|r| r.get("id") == Some(id)).ok_or(ErrorCode::RpcRejected)?;
        let conditions = rule.get("condictions").and_then(Value::as_array).cloned().unwrap_or_default();
        let any = rule.get("operator").is_some_and(|o| o == "or");
        Ok(state.own.page(offset, limit, |r| {
            let mut hits = conditions.iter().map(|c| rule_hit(c, r));
            r.fid == folder_id && !conditions.is_empty() && if any { hits.any(|h| h) } else { hits.all(|h| h) }
        }))
    }
    fn auto_reply(&self) -> AppResult<AutoReply> {
        Ok(crate::guard(&self.state).auto_reply.clone())
    }
    fn set_auto_reply(&self, view: &AutoReply) -> AppResult<AutoReply> {
        let mut state = crate::guard(&self.state);
        state.auto_reply = AutoReply { zone: state.auto_reply.zone.clone(), ..view.clone() };
        Ok(state.auto_reply.clone())
    }
}

/// 提交时叫 conditions，服务器列出来时叫 condictions（服务器自己的拼写）。
fn server_rule(mut rule: Map<String, Value>) -> Map<String, Value> {
    if let Some(conditions) = rule.remove("conditions") {
        rule.insert("condictions".into(), conditions);
    }
    rule
}

/// 真实服务器自己匹配规则；演示只近似主题和地址的比较，别的条件都算不匹配。
fn rule_hit(condition: &Value, row: &Row) -> bool {
    let text = match condition["field"].as_str() {
        Some("from") => row.from.to_lowercase(),
        Some("to") => row.to.to_lowercase(),
        Some("cc") => row.cc.to_lowercase(),
        Some("recipients") => format!("{},{}", row.to, row.cc).to_lowercase(),
        Some("subject") => row.subject.to_lowercase(),
        _ => return false,
    };
    let operand = condition["operand"].as_str().unwrap_or_default().to_lowercase();
    let hit = operand.split(',').map(str::trim).filter(|v| !v.is_empty()).any(|v| text.contains(v));
    match condition["operator"].as_str() {
        Some("excludes" | "!=") => !hit,
        _ => hit,
    }
}
