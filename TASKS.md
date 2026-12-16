# 优化任务池

状态：✓ 完成 · ✱ 进行中 · ○ 待做。顺序 = 依赖顺序。每项完成需：行为基线测试、迁移、删除被替代实现、复审、验证、防回归约束。

| # | 批次 | 内容 | 状态 |
| --- | --- | --- | --- |
| B1 | hy-core | 错误码词表、邮件时间、会话、搜索筛选、AI 同意、诊断脱敏；xtask 架构检查 | ✓ |
| B2 | hy-core | 邮箱地址唯一解析（替代 12+ 处）、领域值类型（Folder/MessageSummary/…） | ✓ |
| B3 | hy-protocol | 传输：同源、登录页解析、扩展 JSON、RPC 白名单、失败分类、响应上限 | ✓ |
| B4 | hy-protocol | 类型化客户端：文件夹、列表、读信、分段、搜索、标记、移动、文件夹管理 | ✓ |
| B5 | hy-protocol | 写信提交、上传、草稿、定时、撤回、投递状态、规则/标签/自动回复、通讯录、证书目录 | ✓ |
| B6 | hy-protocol | 推送通道（Socket.IO v2 / Engine.IO v3） | ✓ |
| B7 | hy-vault | DPAPI + AES-GCM + SQLite 唯一实现，兼容读取原数据文件 | ✓ |
| B8 | hy-mime + hy-preview | 解析、清洗、纯文本、iCalendar；附件预览（xlsx/docx/pptx/SVG） | ✓ |
| B9 | hy-crypto | CMS 解密/加密/签名/验签、PFX | ✱ |
| B10 | hy-mail | 同步/缓存/阅读用例 | ○ |
| B11 | hy-mail | 写信/发送/发件箱/草稿 | ○ |
| B12 | hy-llm + AI 用例 | 客户端、摘要、问鸿雁、理解层 | ○ |
| B13 | hy-tasks | 任务中心 | ○ |
| B14 | hy-app + hy-desktop | bridge 分派 + 宿主，原 web UI 跑起来 | ○ |
| B15 | hy-mcp | 本机只读 MCP | ○ |
