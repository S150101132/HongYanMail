# 2026-12-02 功能使用周报与两步软隐藏精简机制（H3）

## 摘要

按「**先客观记录周使用频率 → 试隐藏验证（藏入口 + 停后台，不丢数据）→ 确认无不便后再删代码**」原则落地 H3，并将 H2 的 AI 质量与反馈指标（采纳率、撤销、纠错、自纠、API 缓存命中）一并接入设置区只读展示。整套统计与隐藏逻辑高度内聚在独立模块中，后续完成系统裁剪后可整块摘除不留包袱。

## 实现要点

1. **后端按周记录与隐私边界**（[usage.py](../../coremail_desktop/app/usage.py)）
   - 覆盖 8 大功能域、**38 项**两级子功能；只记主动触发的功能 ID、ISO 周次（`YYYY-Www`）、整数次数及试隐藏起始日期（`YYYY-MM-DD`），保存在 `<data_dir>/usage.json`，绝不存储邮件正文、主题、联系人或地址。
   - 通过 `resolve_feature()` 自动剔除 `poll` / `prefetch` / `cachedView` / `messages` / `understandPending` / `tasksNewMail` / 统计自身 RPC 等后台轮询；普通搜索与普通发送不计入淘汰池，仅将高级搜索（带 `filters`）与定时发送等增值子功能纳入统计。
   - **豁免规则**：核心收发（收信、读信、回复、转发、草稿、附件、基础搜索）与安全救急能力（证书加密与签名、30 秒发送撤销、已发撤回、断网发件箱、垃圾举报与黑名单）永久豁免。
   - **分档与候选**：近 4 周合计 >= 5 次为「高频」、1–4 次为「低频」、0 次为「零使用」；观察满 4 周后对仍连续 4 周零使用的项标为「建议试隐藏候选」；试隐藏满 14 天标为「试隐已满 14 天，若无不便可删代码」。

2. **RPC 单点打点与后台联动暂停**（[shell.py](../../coremail_desktop/app/shell.py)、[backend.py](../../coremail_desktop/app/backend.py)）
   - 在 [shell.py](../../coremail_desktop/app/shell.py) `Bridge.call` 单点识别主动 RPC 与原生操作（如导出 PDF、独立阅读窗口），无需散落埋点。
   - 在 [backend.py](../../coremail_desktop/app/backend.py) 对带有后台开销的功能加入联动暂停（均完整保留既有本地数据，点「恢复」即刻恢复）：
     - `mail.shared` → 跳过 `shared_mailboxes()` 与 `poll()` 共享邮箱同步
     - `ai.understand` → `understand_pending()` 暂停新轮次
     - `ai.notes` → `_notes_learn()` 暂停理解层自动写资料
     - `tasks.auto_mail` / `tasks.core` → `tasks_new_mail()` 暂停新邮件自动更新检查
     - `ask.mcp` → `mcp_record()` 停用本机 MCP 监听（随 `setFeatureHidden` 立即生效）
     - `tools.archive` → `archive_scan()` 暂停本地存档扫描

3. **设置页折叠区、软隐藏样式与命令过滤**（[usage.js](../../coremail_desktop/app/web/usage.js)、[index.html](../../coremail_desktop/app/web/index.html)、[style.css](../../coremail_desktop/app/web/style.css)、[app.js](../../coremail_desktop/app/web/app.js)、[commands.js](../../coremail_desktop/app/web/commands.js)）
   - 在 **设置 → 常规** 底部加入默认折叠的「功能使用与精简（每周记录与试隐藏）」区块（不新增一级分页、不弹窗），展示 **H2 AI 质量与反馈栏**、观察天数、分档筛选、`试隐藏 / 恢复` 按钮，以及一键「复制报告」和「导出 .md」。
   - 前端对纯界面功能（巡检看板、`Ctrl+K`、高级搜索面板、写信表格、周报入口）补充轻量计数与 `html.feat-hide-*` 入口隐藏及命令面板过滤。

## 验证结果

- JS 语法检查（Node VM）：[usage.js](../../coremail_desktop/app/web/usage.js)、[app.js](../../coremail_desktop/app/web/app.js)、[commands.js](../../coremail_desktop/app/web/commands.js) 均通过。
- 单元测试与集成回归：
  - 命令：`python -u -m unittest tests.test_usage tests.test_harness tests.test_commands tests.test_monitor_report tests.test_shared_mailbox tests.test_app_backend tests.test_about_me tests.test_notes tests.test_understand tests.test_assistant tests.test_tasks tests.test_mcp tests.test_eval_harness tests.test_lean_toolbar`
  - 结果：**`Ran 229 tests in 64.281s — OK`**

## 真机待验收

1. 打开「设置 → 常规」，展开底部的「功能使用与精简」，确认能看到观察天数、38 项两级清单与顶部的 H2 AI 质量汇总栏。
2. 在客户端正常点开一两个平时用的功能（如按会话分组、总结这封、任务中心），点一下「刷新」，确认对应计数立刻 +1，且未触碰的轮询不会虚增数字。
3. 选一个平时不用的功能点「试隐藏」，确认左侧栏/工具栏/命令框中对应入口消失；再点「恢复」，确认入口与原有数据完好无损地回来。
4. 点击「复制报告」与「导出 .md」，检查 Markdown 周报格式清楚、不含任何敏感内容。
