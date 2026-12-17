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
| B9 | hy-crypto | CMS 解密/加密/签名/验签、PFX | ✓ |
| B10 | hy-mail | 缓存/列表/阅读、邮件操作、搜索与会话、附件预览、阅读窗格、标签、邀请、规则与自动回复、通讯录 | ✓ |
| B11 | hy-mail | 写信/发送/发件箱/草稿 | ✓ |
| B12 | hy-llm + hy-ai + hy-memory | AI 用例（客户端、总结、会话总结、写信辅助、理解卡片与规则、周报、发送前检查、公司识别、AI 表格、问鸿雁循环）与工作记忆（关于我、工作事实、资料库、加密库）✓；归应用层：问鸿雁工具实现（原 tools.py）、会话上下文与纠正记录（原 harness）、关于我起草流程、演示 AI | ✓ |
| B13 | hy-tasks | 任务中心：规则、加密任务库、工作簿读写、文件夹导入导出、任务关系、演进图（AI 标题在 hy-ai）、助手操作规范化、center 第一部分（修改操作、导入、导出与核验、备份）✓；待做：center 第二部分（overview/get/story 视图、撤销、审核、suggest、preview/run_plan、外部修改 resolve_external/compare、restore）、hy-ai 任务助手计划解析（parse_plan、上下文、邮件→任务）、report.py 周报 | ✱ |
| B14 | hy-app + hy-desktop | bridge 分派 + 宿主，原 web UI 跑起来 | ○ |
| B15 | hy-mcp | 本机只读 MCP | ○ |
| B16 | 全部 | 中英双语（ADR-0006）：错误码与提示补英文、下层中文字面量改代码、界面字典、语言设置、xtask 检查 | ○ |

## 已知缺口（迁移到应用层时补上）

- 写信窗口初始内容（回复引用 HTML、签名、作为附件转发）、从服务器草稿/定时邮件生成可编辑草稿、改定时时间。
- 打开附件（写入 opened/ 并调用系统程序）、导入/导出 .eml、打印：涉及文件与系统调用，放 hy-app / hy-desktop（B14）。
- 本地存档（arc: 邮件）、AI 访问判断、自动保存附件：阅读窗格视图由 hy-app 在 `Mail::message_view` 之上补齐。
- 打开时“稍后标已读”（UI 先显示、后台再告诉服务器）：hy-app 用 `Mail::mark_read_on_open` 在后台线程实现。
- 读信用例对超深 MIME/HTML 的体积与层级上限（见观察）。
