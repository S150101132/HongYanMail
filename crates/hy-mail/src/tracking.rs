//! 撤回和投递状态码 → 固定说明与显示类别。代码与措辞来自部署环境自己的 webmail 表
//! （mail_rcl_state_*、mail_sent_state_*）。不认识的代码显示为“未知”，绝不当作成功。
//! 文字表在 B16（双语）迁到 hy-core 的文字表。

use hy_core::i18n::pick;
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
        0 | 16 => (pick("不支持撤回", "Recall not supported"), "bad"),
        1 => (pick("正在撤回", "Recalling"), "wait"),
        2 => (pick("已撤回", "Recalled"), "ok"),
        3 => (pick("已撤回（重复操作）", "Recalled (repeated)"), "ok"),
        4 => (pick("撤回失败：邮件不存在", "Recall failed: message not found"), "bad"),
        5 => (pick("撤回失败：对方已阅读", "Recall failed: already read"), "bad"),
        6 => (pick("撤回失败：对方已用 POP 收取", "Recall failed: already downloaded by POP"), "bad"),
        7 => (pick("撤回失败：邮件已被对方转发出去", "Recall failed: already forwarded"), "bad"),
        8 => (pick("撤回失败：邮件已过期", "Recall failed: message expired"), "bad"),
        9 => (pick("撤回失败：系统不允许", "Recall failed: not allowed by the system"), "bad"),
        14 => (pick("撤回失败：收件人不存在", "Recall failed: recipient not found"), "bad"),
        15 => (pick("撤回出错", "Recall error"), "bad"),
        _ => return None,
    })
}

fn delivery_table(code: i64) -> Option<(&'static str, &'static str)> {
    Some(match code {
        0 => (pick("已成功处理", "Processed"), "ok"),
        1 => (pick("重新投递中", "Retrying delivery"), "wait"),
        2 => (pick("发送失败", "Sending failed"), "bad"),
        3 => (pick("对方邮箱拒收", "Rejected by the recipient's mailbox"), "bad"),
        4 => (pick("投递不成功", "Not delivered"), "bad"),
        5 => (pick("邮件被丢弃", "Discarded"), "bad"),
        6 => (pick("对方已接收，但被判为病毒邮件", "Received, but marked as virus mail"), "bad"),
        7 | 100 => (pick("已投递到对方邮箱", "Delivered to the mailbox"), "ok"),
        8 => (pick("已被自动转发", "Forwarded automatically"), "ok"),
        9 => (pick("对方已阅读", "Read"), "read"),
        12 => (pick("投递已取消", "Delivery cancelled"), "bad"),
        13 => (pick("已投递到隔离区", "Delivered to quarantine"), "bad"),
        15 => (pick("网关审核中", "Under gateway review"), "wait"),
        16 => (pick("被网关拦截", "Blocked by the gateway"), "bad"),
        101 => (pick("投递出错，重新投递中", "Delivery error, retrying"), "wait"),
        110 => (pick("重复投递", "Delivered again"), "ok"),
        200 => (pick("已到达对方服务器", "Reached the recipient's server"), "ok"),
        201 => (pick("对方服务器未响应，重新投递中", "The recipient's server didn't respond, retrying"), "wait"),
        204 => (pick("被对方服务器退回", "Returned by the recipient's server"), "bad"),
        412 => (pick("审核邮件已被撤回", "Recalled during review"), "bad"),
        600 => (pick("已通过审核", "Approved"), "ok"),
        601 => (pick("待审核", "Waiting for approval"), "wait"),
        602 | 603 => (pick("未通过审核", "Not approved"), "bad"),
        700 | 800 => (pick("已撤回", "Recalled"), "ok"),
        709 | 809 => (pick("撤回失败：对方已阅读", "Recall failed: already read"), "bad"),
        _ => return None,
    })
}

/// 撤回结果（每个收件人）。
pub fn recall_state(code: Option<i64>) -> (State, bool) {
    match code.and_then(|c| recall_table(c).map(|t| (c, t))) {
        Some((c, (text, kind))) => (state(text, kind), matches!(c, 2 | 3)),
        None => (state(pick("撤回结果未知", "Recall result unknown"), "wait"), false),
    }
}

/// 投递状态。有撤回结果时，它比投递结果更能说明对方那份邮件的情况。
pub fn delivery_state(result: Option<i64>, recall: Option<i64>) -> State {
    if let Some(r) = recall.filter(|r| *r != 0) {
        return recall_state(Some(r)).0;
    }
    let Some(code) = result else {
        return state(pick("投递状态未知", "Delivery status unknown"), "wait");
    };
    match delivery_table(code).or_else(|| delivery_table(code.rem_euclid(100))) {
        Some((text, kind)) => state(text, kind),
        None => match hy_core::i18n::current() {
            hy_core::i18n::Lang::Zh => state(&format!("投递状态未知（代码 {code}）"), "wait"),
            hy_core::i18n::Lang::En => state(&format!("Delivery status unknown (code {code})"), "wait"),
        },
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
