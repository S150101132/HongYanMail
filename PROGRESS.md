# 进度

## 2026-12-15

- 安装 Rust（stable，x86_64-pc-windows-gnu）和 WinLibs gcc（供含 C 代码的 crate）。
- Gemini 通读原仓库产出 `docs/inventory/legacy-inventory.md`（业务概念、模块、依赖、状态所有权、重复实现、
  技术方案、规范偏离、bridge 契约）；Claude 抽查：「archive 丢钥静默建新钥」属实，但 `app/cache.py` 同样如此（清单原说法不全）。
- B1 完成：`hy-core` 15 个测试；`cargo xtask check` 分层检查；工作区 lint。
- 目标架构、ADR-0001~0003、任务池、待确认清单建立。
- B2 完成：`hy_core::address`（地址唯一解析）、`model`（Folder/MessageSummary/MessagePage）、`names`（文件夹/标签名统一规则）、`attachment`（附件限额与 base64 唯一实现）。
- B3 完成：`hy-protocol` 传输层。原 `probe/coremail_transport.py` 与 `DesktopSession` 两套合一；
  服务器拒绝码以返回值传出（替代线程不安全的 `_last_code`）；RPC 以枚举白名单约束。
  评审（Gemini）3 个阻断问题已修并加测试：Cookie 按名称+路径并识别 Expires/Max-Age；重定向和登录跳转去掉 URL 片段；GET 不带正文。
  建议采纳：`post` 只接受实测过的 JSP 端点、`https_only`、登录中途失败清 Cookie、空 sid 不算跳转。
  未采纳：`unescape_html` 要求分号（HTML5 本就允许部分实体省略分号，保持原行为）。
- B4 完成：类型化客户端（读信与邮件管理），读请求统一 3 次重试，`close()` 同时清掉时区缓存（修正原系统遗漏）。
- B5 完成：写信提交/上传/草稿/投递预编码、通讯录、投递记录/撤回/取消定时/会议邀请/证书目录、规则/标签/自动回复。
  分层改正：协议层不再依赖 compose/mime；回复来源 Message-ID 核对、内嵌图片、证书地址匹配移到上层（hy-mail / hy-crypto）。

### 观察（不改变行为，记录待上层处理）

- 原系统登录拿不到 sid 时报 AUTH_CHALLENGE（密码错也会提示“额外身份验证”）；照搬，B14 联调时核对文案。
- 原系统 `to` 列表在一处被转成 Python repr 字符串；新实现统一以 ", " 连接。
- `find_sent_candidates` 在原系统里无调用方效果，B11 迁移时确认后删除。
