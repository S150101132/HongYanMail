//! 任务关系（照搬原系统 tests/test_task_plan.py）。

use hy_core::ErrorCode;
use hy_tasks::plan::{self, Rollup, Tasks};
use hy_tasks::rules::Task;

fn row(id: i64, status: &str, blockers: &str) -> Task {
    Task {
        system: "CRM".into(),
        content: format!("任务{id}"),
        status: status.into(),
        blockers: blockers.into(),
        ..Task::blank(id)
    }
}

fn tasks(rows: Vec<Task>) -> Tasks {
    rows.into_iter().map(|t| (t.id, t)).collect()
}

#[test]
fn parsed_from_the_blockers_text() {
    assert_eq!(plan::links(&row(5, "未开始", "上级 #2；依赖 #3、#4 和 #5，另见 #9")), (Some(2), vec![3, 4]));
    assert_eq!(plan::links(&row(5, "未开始", "前置：#7\n属于#1")), (Some(1), vec![7]));
    let t = tasks(vec![
        row(1, "未开始", ""),
        row(2, "未开始", "属于 #1"),
        row(3, "已完成", "上级 #1"),
        row(4, "已取消", "上级 #1"),
        row(5, "受阻", "上级 #2 依赖 #3 依赖 #99"),
    ]);
    let rel = plan::relations(&t);
    assert_eq!(
        (rel[&1].children.clone(), rel[&3].next.clone(), rel[&5].missing.clone()),
        (vec![2, 3, 4], vec![5], vec![99])
    );
    assert_eq!(plan::rollup(&t, &rel, 1), Rollup { done: 1, total: 3 });
    let view = plan::view(&t, 5).unwrap_or_else(|| panic!("task 5"));
    assert_eq!(
        (view.parent.map(|p| p.id), view.deps.iter().map(|d| d.id).collect::<Vec<_>>(), view.waiting, view.rollup),
        (Some(2), vec![3], vec![], None)
    );
}

#[test]
fn loops_are_refused() {
    let t = tasks(vec![row(1, "未开始", "依赖 #2"), row(2, "未开始", "上级 #3"), row(3, "未开始", "")]);
    assert!(plan::cycle(&t, 2, "依赖 #1"));
    assert!(plan::cycle(&t, 3, "属于 #2"));
    assert!(!plan::cycle(&t, 3, "依赖 #1"));
    assert_eq!(plan::check(&t, 2, "依赖 #1").err().map(|e| e.code), Some(ErrorCode::TaskRelationCycle));
}

#[test]
fn unblocked_when_every_predecessor_is_done() {
    let t = tasks(vec![
        row(1, "已完成", ""),
        row(2, "进行中", ""),
        row(3, "受阻", "依赖 #1"),
        row(4, "受阻", "依赖 #1 依赖 #2"),
        row(5, "进行中", "依赖 #1"),
    ]);
    assert_eq!(plan::unblocked(&t, &[1]).iter().map(|u| u.0).collect::<Vec<_>>(), vec![3]);
}
