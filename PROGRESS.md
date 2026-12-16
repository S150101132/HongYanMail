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

- B5 评审 3 个阻断问题已修：撤回无逐人回答不算成功；取消定时要求新草稿 id 非空且原邮件与新草稿都不再定时；预编码投递字段名校验。
- B6 完成：推送通道。WebSocket 帧改用 tungstenite（删除自写 RFC 6455 编解码）；评审 3 个阻断问题（探测期限、读帧不交还控制权、停止竞争/自等/无限等待）已修并加测试。
- B7 完成：`hy-vault`，四套加密库骨架合一（ADR-0004）；用原 Python 类生成夹具证明格式兼容；真实 DPAPI 往返测试通过。
  密钥规则统一为“有数据无钥即锁定”（原存档库/邮件缓存会静默新建）→ OPEN_QUESTIONS Q3。
  xtask 新增 unsafe 位置检查（只允许 `hy-vault/src/dpapi.rs`）。
- 生成夹具时用安装版 Python 导入原仓库模块（只读）；原仓库 git 状态未变（__pycache__ 已被忽略）。

## 2026-12-16

- B7 评审 2 个阻断问题已修：读不出库信息或只有 WAL 时也按“有数据”锁定；首次建钥用硬链接独占创建，
  并发首次打开不再互相覆盖密钥。另：推送线程改用代号停止。
- B8 完成：`hy-mime`（mailparse 解析、ammonia 两级清洗、HTML 转文本、会议邀请）与 `hy-preview`
  （Office/SVG 附件预览，初稿 Gemini 生成）。EncryptionState 增加 Unsupported。
  评审两轮共 4 个阻断问题都在富文本 CSS 清洗：改为 DOM 内替换 `<style>` 文字、整条删声明并复查、
  规范化转义/换行/注释两种结果都查、image-set() 等一并拦截。原 Python 实现同样有“挖掉 position:fixed”
  的拼接问题，新实现一并修正（安全修复，不是行为保留）。

### 观察（不改变行为，记录待上层处理）

- mailparse 按行前缀匹配分隔符（`--b1` 也匹配 `--b10`）；真实邮件分隔符是长随机串，暂接受。
- 极深嵌套的 HTML（6 万层 div）清洗需数分钟（HTML5 树构建的作用域检查是平方级，bleach 同样）；
  B10 读信用例在清洗前按体积/层级设上限 → 任务池。
- 工作表 XML 损坏时整表报错（原系统流式解析会保留已读部分）。

- 原系统登录拿不到 sid 时报 AUTH_CHALLENGE（密码错也会提示“额外身份验证”）；照搬，B14 联调时核对文案。
- 原系统 `to` 列表在一处被转成 Python repr 字符串；新实现统一以 ", " 连接。
- `find_sent_candidates` 在原系统里无调用方效果，B11 迁移时确认后删除。
