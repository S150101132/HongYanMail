# ADR-0003 五层 crate 结构与依赖方向

- 状态：已采纳（2026-12-15）
- 决定：见 `docs/ARCHITECTURE.md` §2。依赖只能指向更低层，同层不互相依赖，由 `cargo xtask check` 强制。
- 消除的原系统问题：`app↔ai`、`ai↔tasks`、`storage↔drafts/outbox` 三个包级环；协议层反向依赖 compose/mime；
  mcp 依赖 ui 文案；archive 依赖 ai 的私有文本函数（改为依赖 `hy-mime` 的唯一纯文本提取）。
- Deletion Test：每个 crate 都封装一类真实复杂度（协议细节、MIME、密码学、加密存储、AI 协议）；
  删除任何一个都会让复杂度扩散到多个调用方。`hy-app` 只做分派和边界处理，若某个分派只是一行转发，
  直接让 bridge 表指向用例函数，不再包一层。
