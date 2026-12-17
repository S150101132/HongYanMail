# 鸿雁（Rust 版）目标架构

> 原则：假设今天是产品诞生第一天，但已知道全部真实需求与约束（见 `docs/inventory/legacy-inventory.md`）。
> 规则的机器可执行版本在 `architecture.toml`（`cargo xtask check`），本文解释为什么。

## 1. 产品形态（不变的约束）

- 给一个人用的 Windows 工作邮箱客户端，连接公司 Coremail（`https://newmail.inspur.com/coremail/`），私有 JSON-RPC 协议，无 IMAP。
- 界面是 HTML/CSS/JS 单页应用（约 1.2 万行，零依赖、严格 CSP），宿主通过一个 `bridge` 对象提供
  `call(id, method, argsJson)` / `reply(id, ok, payloadJson)` / `event(name, payloadJson)` 三个通道；
  199 个后端方法 + 31 个原生方法 + 16 个事件构成**对外契约**，迁移期间保持不变。
- 本机数据全部加密（DPAPI 保护的 AES-256-GCM 密钥）；已有用户数据目录必须能被新版直接读取。
- 同事默认 S/MIME 加密、外部默认不加密，**绝不静默降级为明文**；发送结果不明时不自动重发。
- 错误只以固定代码穿过各层，文字只在边界按代码补上；从不回显服务器或异常文字。
- 真实账号测试只读或自发自收；只记录结构、计数和布尔值。

## 2. 分层（依赖只能向下）

| 层 | crate | 职责（一句话） | 状态 |
| --- | --- | --- | --- |
| 0 | `hy-core` | 领域词表与纯规则：错误码、邮件时间、会话、搜索筛选、AI 同意、地址、领域值类型。无 I/O。 | 已建 |
| 1 | `hy-protocol` | Coremail 传输（HTTPS、同源、登录页、扩展 JSON）与类型化客户端；推送通道。 | 进行中 |
| 1 | `hy-mime` | MIME 解析与构建、HTML 清洗（唯一清洗器）、纯文本提取（只取看得见的文字）、iCalendar。 | 已建 |
| 1 | `hy-crypto` | CMS/X.509：S/MIME 加解密与签验、PFX 证书库。只处理字节，不碰 MIME。 | 计划 |
| 1 | `hy-vault` | 唯一的本机加密存储：DPAPI 密钥 + AES-GCM 行加密 + SQLite；原四套加密库的唯一实现。 | 计划 |
| 1 | `hy-llm` | OpenAI 兼容 AI 客户端（流式、重试、工具调用、错误码映射）。 | 已建 |
| 2 | `hy-mail` | 邮件用例：同步与缓存、阅读、写信/发送/发件箱/草稿、规则标签、通讯录、存档。 | 计划 |
| 2 | `hy-ai` | AI 用例：邮件材料（随机边界、只给名字和域名）、总结、问鸿雁护栏、JSON 校验与一次自修。不读邮箱（ADR-0007）。 | 进行中 |
| 2 | `hy-tasks` | 任务中心：任务库、DAG、Excel/JSON 往返、周报。 | 计划 |
| 2 | `hy-memory` | 理解层、工作记忆、关于我、资料库。 | 计划 |
| 3 | `hy-app` | 应用门面：把 bridge 方法名分派到各用例；结果补文字；线程池语义。替代 5,818 行的 `backend.py`。 | 计划 |
| 4 | `hy-desktop` | 桌面宿主（窗口、`hongyan://` 资源、托盘、通知、单实例、打印），承载原 web UI。 | 计划 |
| 4 | `hy-mcp` | 本机只读 MCP 服务（命名管道 + stdio 中继）。 | 计划 |

同层 crate 之间不互相依赖；需要协作时由上一层组合。第 0 层禁止网络、数据库、界面框架依赖（`architecture.toml [forbidden]`）。

## 3. 唯一权威来源（SSOT）表

| 概念 | 唯一位置 | 原系统中的分叉 |
| --- | --- | --- |
| 错误码与中文说明 | `hy-core::error::ErrorCode` | `errors.py` + `ui/messages.py` + 6 套异常类型 + 散落文案表 |
| 邮件时间/时区 | `hy-core::mail_time` | `mailtime.py` + `app.js` 双写 +03:00、6 份日期校验 |
| 会话键 | `hy-core::conversation` | `conversation.py` ↔ `app.js threadKey`（契约测试保持一致） |
| 高级搜索筛选 | `hy-core::search` | `searchfilter.py` |
| 加密邮件交给 AI | `hy-core::consent` | `ai/consent.py` |
| 邮箱地址解析 | `hy-core::address`（计划） | 12+ 处互不一致的正则 |
| Coremail 传输 | `hy-protocol::transport` | `probe/coremail_transport.py` + `DesktopSession` 子类覆写 |
| 读请求重试 | `hy-protocol` 一处（计划） | 适配器 3 份复制 + 连接池 + AI + 推送各自重试 |
| HTTP/TLS 客户端 | `ureq` + native-tls（SChannel） | urllib、自写连接池、push 自写 TLS、netcheck 自写 |
| 本机加密存储 | `hy-vault`（计划） | cache/tasks/memory/archive 四份复制，丢钥处理不一致 |
| HTML 清洗 | `hy-mime::sanitize`（计划） | 5 套清洗与可见文本提取 |
| LLM JSON 提取/引文裁剪 | `hy-ai::json` | 6 个 JSON 提取变体、5 处引文裁剪 |

## 4. 删除清单（不迁移）

- `--classic` 旧 Qt Widgets 界面及其专用包：`ui/`（除错误文案外）、`reader/`、`session/`、`mailbox/`、`drafts/autosave.py`、`storage/preferences.py`、`ui/demo.py`。**待确认**（见 `OPEN_QUESTIONS.md` Q1）。
- `probe/` 与 `DesktopSession` 的双会话：只保留一个传输实现。
- `last_login_diagnostics`：只被探针 CLI 使用，Rust 版不提供。

## 5. 防回归约束

| 规范 | 机器检查 |
| --- | --- |
| 依赖只能向下、crate 必须登记 | `cargo xtask check` |
| 底层不得有 I/O 依赖 | `cargo xtask check`（`[forbidden]`） |
| 不 `unwrap`、不 `unsafe`（DPAPI 等 FFI 例外需在 crate 内显式放行）、不 `print` | 工作区 clippy lint（警告即失败） |
| 错误码只能来自 `ErrorCode` | 类型系统：`AppError` 只接受 `ErrorCode` |
| 页面与后端会话键一致 | 契约测试（宿主批次加入） |

## 双语

界面与提示支持中文和英文（ADR-0006）：下层只返回代码和结构化数据，文字按语言在 hy-core 的文字表里查；界面文字来自 `web/i18n/` 字典。
