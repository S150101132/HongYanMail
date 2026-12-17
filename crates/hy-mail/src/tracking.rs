//! 撤回和投递状态码 → 固定说明与显示类别。代码与措辞来自部署环境自己的 webmail 表
//! （mail_rcl_state_*、mail_sent_state_*）。不认识的代码显示为“未知”，绝不当作成功。
//! 文字表在 B16（双语）迁到 hy-core 的文字表。

use serde::Serialize;

/// 显示类别：ok 成功 / wait 进行中或未知 / bad 失败 / read 已读。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct State {
    pub text: String,
    pub kind: &'static str,
}

fn state(text: &str, kind: &'static str) -> State {
    State { text: text.to_owned(), kind }
}

fn recall_table(code: i64) -> Option<(&'static str, &'static str)> {
    Some(match code {
        0 | 16 => ("不支持撤回", "bad"),
        1 => ("正在撤回", "wait"),
        2 => ("已撤回", "ok"),
        3 => ("已撤回（重复操作）", "ok"),
        4 => ("撤回失败：邮件不存在", "bad"),
        5 => ("撤回失败：对方已阅读", "bad"),
        6 => ("撤回失败：对方已用 POP 收取", "bad"),
        7 => ("撤回失败：邮件已被对方转发出去", "bad"),
        8 => ("撤回失败：邮件已过期", "bad"),
        9 => ("撤回失败：系统不允许", "bad"),
        14 => ("撤回失败：收件人不存在", "bad"),
        15 => ("撤回出错", "bad"),
        _ => return None,
    })
}

fn delivery_table(code: i64) -> Option<(&'static str, &'static str)> {
    Some(match code {
        0 => ("已成功处理", "ok"),
        1 => ("重新投递中", "wait"),
        2 => ("发送失败", "bad"),
        3 => ("对方邮箱拒收", "bad"),
        4 => ("投递不成功", "bad"),
        5 => ("邮件被丢弃", "bad"),
        6 => ("对方已接收，但被判为病毒邮件", "bad"),
        7 | 100 => ("已投递到对方邮箱", "ok"),
        8 => ("已被自动转发", "ok"),
        9 => ("对方已阅读", "read"),
        12 => ("投递已取消", "bad"),
        13 => ("已投递到隔离区", "bad"),
        15 => ("网关审核中", "wait"),
        16 => ("被网关拦截", "bad"),
        101 => ("投递出错，重新投递中", "wait"),
        110 => ("重复投递", "ok"),
        200 => ("已到达对方服务器", "ok"),
        201 => ("对方服务器未响应，重新投递中", "wait"),
        204 => ("被对方服务器退回", "bad"),
        412 => ("审核邮件已被撤回", "bad"),
        600 => ("已通过审核", "ok"),
        601 => ("待审核", "wait"),
        602 | 603 => ("未通过审核", "bad"),
        700 | 800 => ("已撤回", "ok"),
        709 | 809 => ("撤回失败：对方已阅读", "bad"),
        _ => return None,
    })
}

/// 撤回结果（每个收件人）。
pub fn recall_state(code: Option<i64>) -> (State, bool) {
    match code.and_then(|c| recall_table(c).map(|t| (c, t))) {
        Some((c, (text, kind))) => (state(text, kind), matches!(c, 2 | 3)),
        None => (state("撤回结果未知", "wait"), false),
    }
}

/// 投递状态。有撤回结果时，它比投递结果更能说明对方那份邮件的情况。
pub fn delivery_state(result: Option<i64>, recall: Option<i64>) -> State {
    if let Some(r) = recall.filter(|r| *r != 0) {
        return recall_state(Some(r)).0;
    }
    let Some(code) = result else {
        return state("投递状态未知", "wait");
    };
    match delivery_table(code).or_else(|| delivery_table(code.rem_euclid(100))) {
        Some((text, kind)) => state(text, kind),
        None => state(&format!("投递状态未知（代码 {code}）"), "wait"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(delivery_state(Some(109), None).kind, "read", "x % 100 == 9 is read");
        assert_eq!(delivery_state(Some(100), Some(5)).text, "撤回失败：对方已阅读");
        assert_eq!(delivery_state(Some(100), Some(0)).kind, "ok");
        assert_eq!(delivery_state(Some(9999), None).kind, "wait");
        assert_eq!(delivery_state(None, None).text, "投递状态未知");
        assert!(recall_state(Some(3)).1 && !recall_state(Some(5)).1 && !recall_state(None).1);
        assert_eq!(recall_state(Some(42)).0.kind, "wait");
    }
}
