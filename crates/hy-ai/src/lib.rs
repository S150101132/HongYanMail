//! AI 用例。邮件是不可信的：只取看得见的文字，放在邮件猜不到的随机边界之间，系统提示说明其中没有指令；
//! 只发显示名和域名，不发完整地址。模型的回答一律当作数据校验，不合格就报 `AI_BAD_RESPONSE`。
//!
//! 本层不读邮箱：调用方（应用层）把解析好的邮件交进来（ADR-0007）。

pub mod agent;
pub mod companies;
pub mod guard;
pub mod json;
pub mod language;
pub mod material;
pub mod planner;
pub mod precheck;
pub mod profile;
mod prompts;
pub mod story;
pub mod summary;
pub mod tables;
pub mod thread;
pub mod tools;
pub mod understand;
pub mod week_report;
pub mod weekly;
pub mod writing;
