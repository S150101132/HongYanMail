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

- B9 完成：`hy-crypto`（DER/证书/CMS 解密与加密/签名与验签/PFX，ADR-0005）。用原系统生成的 PFX 与密文
  夹具证明兼容（含 AES-256 信封）。评审阻断 1 项（恶意嵌套的 OCTET STRING 递归撑爆栈）已修：深度上限 32，
  1 万层嵌套与 2000 层 MIME 测试通过；另采纳 7 条建议（OID 溢出、KU/EKU 解析失败即拒绝、收件人去重等）。
- B10 完成：`hy-mail` 阅读侧（另加通讯录；第四、五轮评审的 6 个阻断项已修：规则撤销丢状态、SVG CSS 字符串绕过、共享邮箱邮件混进个人往来等）。
  - 阅读侧：MailCache（与原 cache.db 格式兼容，用原系统生成的夹具测试）、文件夹树与共享邮箱、
    列表与预取、读信（先剥签名再解密，证书未解锁返回“锁定”文档）、超大邮件按部分读取。
  - 邮件操作：标记/移动/删除/举报垃圾/彻底删除/清空/全部已读/文件夹管理/黑白名单；整批发送、
    未确认逐封重试、部分失败如实报告。搜索与会话、附件取用与预览、阅读窗格视图、标签、会议邀请答复、
    收信规则（独立 RuleServer 端口）与自动回复。
  - 评审三轮共 9 个阻断问题已修，其中两项原系统同样存在：
    服务器没报数量的文件夹会被当作空的直接删除（连同邮件）——改为先列一封确认、协议层也要求明确为 0；
    S/MIME 内层可自带外层没有的 Reply-To/Cc（回复被引到外部地址）——外层头为准。
    其余：取消共享后已解析/已缓存的邮件仍可读、举报垃圾/彻底删除部分失败时本地不记账、
    能拉黑本人地址的域名、未读计数语义不一致、后批失败丢掉前批结果、SVG 预览可经 CSS 转义/SMIL/外来命名空间绕过。
  - 系统文件夹按固定 id 认角色（原系统 SYSTEM_ROLES，第一版漏了）；serde_json 启用 preserve_order 以读写
    原系统按插入顺序保存的记录。

### 观察（B10）

- mailparse 对深层嵌套 MIME 是平方级变慢（2000 层约 1 秒、2 万层 11 秒）；读信入口需体积上限（已在任务池）。
- 原系统的 flags 以 `bool(v)` 存；新实现用 is_true_flag 统一判断。
- 搜索筛选全部由服务器执行（协议层都支持），不再本机二次筛选。
- 会议邀请卡片不再按邮件缓存（原系统缓存是为了避免重复解密；只有未加密邮件才有卡片，直接读缓存正文即可）。

- 2026-12-17 用户追加需求：中英双语 → ADR-0006、任务 B16（下层只出代码、文字表唯一、界面字典、xtask 检查）；默认语言见 Q4。
- B11 进行中：写信与发送。
  - hy-mime `outgoing`：发出邮件的 MIME 写出（正文图片变内嵌部件、附件、.eml 原样转发、RFC 2047/2231 编码）。
  - hy-mail：Draft（与原草稿/发件记录 JSON 同形）、本机草稿库、回复收件人、S/MIME 组装（测试证书读回验证）、
    Submitter（写信会话、上传、定时、服务器草稿）、Outbox（同一版本只提交一次、不确定不重发、中断恢复）、
    收件人组、投递/撤回状态表、收件人证书（补上了“证书必须写着该地址”的核对）、发送用例（撤销发送、离线发件箱、定时）。
  - 删除：`reconcile`/`find_sent_candidates`（原系统中永远回到 Unknown，无效果）。
  - 留给 B14：写信窗口的初始内容（回复引用 HTML、签名、作为附件转发）、从服务器草稿/定时邮件生成草稿、
    导入/导出 .eml、打印——都是界面形状，且引用文字需要双语。
- B11 完成：两轮独立评审共 8 个阻断项全部修复，其中 3 个原系统也有——撤销发送后离线发件箱仍会补发、
  “结果不确定”的发送改一字再发会重复提交、加密邮件提交前出错被误记为不确定。另有头部换行注入、
  旧记录 null 字段导致发件记录被静默丢弃、补发与撤销并发。
- B12 进行中（ADR-0007：AI 用例在第 2 层 `hy-ai`，不直接读邮箱）：
  - `hy-llm`：OpenAI 兼容客户端（DeepSeek/Gemini），固定错误码、429/5xx 退避、流式、工具调用、模型列表。
  - `hy-mime::html_to_text` 改为只取看得见的文字（显示与 AI 共用）；`hy-core::text::tidy` 唯一整理函数；
    `hy-mail::attachment_texts` 附件速读。
  - `hy-ai`：邮件材料（随机边界、只给显示名和域名）、总结（校验 JSON）、问鸿雁护栏（注入识别、高影响操作须用户原话、
    引用校正、一次自修、只记数字的计数）；JSON 提取的唯一实现。
  - 第一轮评审 2 个阻断（自定义标签绕过隐藏文字过滤、样式里的 hidden 误删正文）已修：改为直接遍历 HTML5 树。
  - 已完成：会话总结、写信辅助（回复方向的收件人只能取自邮件正文）、理解卡片与纠正规则、周报概要、
    发送前检查、公司识别、AI 优化表格（后三项照搬原系统测试用例核对通过）、问鸿雁工具循环（工具由应用层实现）。
  - 提示词原样放在 `hy-ai/src/prompts/`（.txt 与 ask.rs），属于双语检查的例外目录。
  - 下一步：hy-memory（工作记忆、关于我、资料库，原 memory/ 1093 行）与关于我起草；第二批评审结果处理。
- hy-memory（L2）：「关于我」、工作事实、资料库、加密库，原系统测试用例照搬通过。
  - 兼容：用原系统 Python 代码写出一个合成的记忆库（`tests/fixtures/python.*`），Rust 直接读出卡片、规则、事实和设置，
    项目键明文列逐字相同。
  - 收敛：项目定义（hy_core::project）、随机编号和时间戳（hy_core::id）各只有一处；hy-mail 原来的三份随机编号写法已删。
- 工作记忆评审第一轮 3 个阻断已修：旧记录字段为 null 时整条被丢（null_default 收到 `hy_core::stored`，扫遍所有存储结构）、
  「关于我」替换编号要用给模型看时的快照、只有设置时换错钥匙也要发现。第二轮 Gemini 未给出有效结果，自查。
- JSON 键顺序：preserve_order 原先只在 hy-mail 打开、靠特性合并生效，单独编译时顺序不同；改在 hy-core 打开。
  `hy_core::stored::python_json` = Python `json.dumps(ensure_ascii=False, sort_keys=True)`；AI 表格缓存键因此与原系统一致，
  原系统缓存可以复用。
- B13 进行中（hy-tasks，L2）：
  - rules、加密任务库（读原系统的库）、工作簿读写（复用 hy-preview 的 Package 读包）、文件夹导入导出。
  - 兼容问题已修：Excel 中认不出的日期原系统存为 `{"text": …}`，原先 Rust 读库会失败；日期字段改为 `When`。
  - 对照：工作簿用原系统测试的造表函数生成；Rust 读出的任务、报告、版式与原系统读出的相同；任务数据.json 逐字节相同；
    原系统读 Rust 写出的工作簿无差异（手工核对一次）。
  - Gemini 额度用完（约 12-20 恢复），这批由我自查，修了 3 处（就地写入失败的回滚、行号溢出、空验证类型）。
  - 未验证：Excel 实际打开 Rust 写出的工作簿（只验证了原系统读回）。
  - 继续（同日）：任务关系 plan、演进图 story（环节编号与原系统相同，已保存的 AI 标题可复用）、助手操作 actions
    （与原系统 parse_plan 规范化结果相同；模型回答解析放 hy-ai）、center 第一部分（原系统 CenterTests 9 个用例照搬通过）。
  - 原系统用线程局部变量传「谁在操作 / 只预览 / 来源邮件」，Rust 改为显式 `center::Ctx`。
  - 约束：hy-tasks 与 hy-ai 同层不互相依赖；演进图标题、任务助手的 AI 部分在 hy-ai，用普通数据交接，由应用层组合。
- B13 完成：任务中心（center 三部分、周报、任务助手的模型部分 planner），与原系统输出逐字节对照。
- B14 进行中（2026-12-20）：
  - ADR-0008：宿主用 wry/tao（WebView2），原 web/ 原样复制，qwebchannel.js 换成垫片，契约不变。
  - hy-app（L3）：方法分派、登录与快速启动、会话过期重登一次、被拒的保存密码不再重试、偏好校正、证书、
    邮件操作、写信与发送（写信内容生成在 hy-mail compose.rs，引用原文与原系统逐字一致）。
  - hy-desktop（L4）：窗口、hongyan:// 资源（只给 web 目录内文件）、写操作排邮件线程、只读另开线程、撤销发送计时器。
    冒烟：试运行数据目录启动不崩溃，界面调用了 savedLogin。GNU 工具链需要 WebView2Loader.dll 放程序旁（scripts/desktop.ps1）。
  - 新检查 tests/methods.rs：界面每个 api('…') 方法要么已接入，要么在 pending_methods.txt；接入即删，清单只减不增。
  - 之后接入：通讯录/收件人组/规则/自动回复、收信同步与附件、任务中心 25 个方法、发送前检查；宿主方法 17/33
    （定时收信与断网重试、选文件/文件夹、保存附件、证书解锁、复制、打开链接）。断网错误码集合收为 hy_core::error::NETWORK。
  - 真实账号试用（2026-12-20，用户在场，run-real-test.cmd，独立数据目录）：登录、读信、证书加密发给自己并在本机解密、
    任务中心通过，无错误码。debug 版打开邮件约 6 秒，release 版 4–787 ms。账号填错时显示“额外身份验证”（与原系统同，文案待改）。
  - 未验证：宿主其余 16 个方法（打印、PDF 页、读信窗口、复制邮件、托盘与新邮件提醒等）；剩余 89 个后端方法未接。
- B14 继续（2026-12-20 晚）：AI 设置与用量、总结/回复方向/起草/会话总结/口述成信/表格整理、关于我与资料、
  功能使用周报与试隐藏（导出与原系统逐字节相同）、工作记忆页面、理解层（含 AI 理解新邮件）、从邮件整理资料、
  公司周计划、任务助手（一句话操作、邮件转任务、自动更新、故事线标题）、定时邮件改期与改内容、AI 识别公司、
  网络检测（hy-protocol netcheck，逐段只给固定结果码）。每批 app 测试用假 AI 回答；Gemini 额度用完，均为自查。
  - 自查发现并修：任务预览的 changes 是对象不是列表（自动更新会把可写的进展全当成拿不准）；故事线步骤日期键是 day；
    起标题的参数顺序是（内容，系统，状态）。
  - 未验证：真实 AI 调用、真实定时邮件改期（假服务器只覆盖校验和拒绝路径）、真实网络检测。
  - 剩：本地存档（新 crate hy-archive）、问鸿雁与助理卡片、关于我初版、MCP（B15）。

## B14 继续（2026-12-20 夜）
- ea00c43 本地存档接入应用：hy-mail 加 LocalSource（arc: 原文和列表行由存档给）；设置、扫描与 archiveProgress、列表、搜索、只读打开。.pst 暂用 NoPst（ARCHIVE_UNSUPPORTED），待用户确认是否在用。
- 9e57c4d 「关于我」初版：hy-ai profile（参考资料 UTF-8/GB18030、材料、截断回答）；aboutPrepare / aboutDraft。
- 下一步：askMailbox / cancelAsk 与 9 个 assistant* 方法。需要先把 ai/tools.py（约 950 行：search/read/contact、任务、计划卡片、起草、关联、邮件操作、记住、资料）移植成 hy-app 的 Tools 实现，工具说明原样生成到 hy-ai/src/prompts。

## Outlook .pst（2026-12-21）

- a8368e8 hy-archive pst.rs（outlook-pst 1.2）。用户给的真实 backup.pst（4.55 GB，只读）上对照原系统，只比数量和哈希：
  - 遍历：3171 项、3022 封邮件、697 封加密；身份、核对值、位置三项摘要与原版完全一致（Rust 2 秒，原版 15 秒）。先按内容表里的类别跳过非邮件，113 个约会/联系人不再报错。
  - 目录行逐字段（3022 封）：附件名改用原版同样的叶子遍历后只剩 3 封不同。剩下的差异大多是原版自己的解码瑕疵：签名邮件的长名字和主题在原版里多出或丢了空格（Python email 折行编码词）；10 封原版（libpff）读不出收件人而 Rust 能读出；正文 19 封、摘要 13 封细小差别（HTML 转文字）。1 封 String8 主题解码不同，未查。
  - 端到端：目录扫描 3021 行（同 Message-ID 去重，与原版同）、第二次跳过；按位置重新打开 303 封全部成功。整扫 60 秒。
- 测试 pst_shape / pst_rows / pst_catalog 都是 ignored，HY_PST 环境变量指向 .pst 才跑；对照数据在 target/pst（git 忽略）。

## 问鸿雁与助理卡片（2026-12-21）

- aea561e hy-ai tools.rs：问鸿雁的 18 个工具（搜信、读信、存档、联系人、任务、计划卡片、起草、关联、邮件操作、记住、资料），工具说明从原系统原样生成到 prompts/tools.json；数据来源是 Backend trait（hy-ai 不能依赖 hy-mail / hy-tasks）。10 个测试。
- 2ac746b hy-app ask.rs：askMailbox、cancelAsk 和 9 个 assistant* 方法，与原 backend 逐个对照。对话的编号状态独立成 Conversation；计划 30 分钟过期、最多 20 个、同一对话同一任务新计划替换旧的，都只在内存里（同原系统）。界面方法只剩 MCP 2 个。
  - 有意不同：撤销「标已读/星标」时，邮件原来没有这个标记就当作 false。原系统当作不知道而跳过，所以把未读邮件标已读后撤销不生效。
- 7ec910e 发后跟进：服务器收下回复/转发后结果带 after（要我做卡片标已回复、提示可关的任务、助理起草的信提议一条进展）。原系统有，Rust 版之前漏了：它不是界面方法，methods.rs 查不到。已加进任务池：扫一遍这类顺带触发的行为。
- 未验证：真实 AI 的多轮工具调用（测试用假回答，覆盖计划、邮件操作与撤销、记住、关联、回复卡片）；起草的写信窗口和流式正文（假服务器不支持回复准备）；真实发送后的 after。
- d284e85 扫原 backend 的 154 个内部方法，找由别的方法顺带触发的行为。补了两处：openMessage 打开时自动存档（文件夹右键设置的 .eml，原文、加密的仍加密）；试隐藏共享邮箱后 sharedMailboxes 返回空、poll 不再刷新。新检查 hidden_checks.txt：原系统后端每个试隐藏检查 hy-app 都要有（ask.mcp 随 B15）。其余内部方法（理解新邮件的资料/关于我提议、发送的离线排队、证书自动解锁、预取）都已对上。

## 宿主方法（2026-12-21）

- e1a45e3 pickPst；copyMail（每封原文存 .eml，文件列表放进剪贴板，clipboard-win）；findText（WebView2 没有查找接口，用 window.find）。hy-app 加 export_eml。
- 3b99718 读信窗口：openReader / openAttachedMail / closeReaders / notifyMain。每个窗口的调用带窗口号，回复、关闭、查找回到发起的窗口；读信窗口只能把 mailChanged / authRequired / afterSend 转给主窗口。hy-mail 加 import_eml（内存里最近 16 个、eml: 编号）和 open_attached_mail；之前 Rust 版完全没有 .eml 只读打开。
- 剩 6 个：printMessage、exportPdf、previewPdfPage、closePreview、copyImage、replaceMisspelled；还有双击 .eml 从命令行打开（及第二次启动转交）。
  打印的做法：hy-app 移植 print_html；宿主建不显示的窗口装打印文档，载入后用 webview2-com 的 ICoreWebView2_7::PrintToPdf（导出 PDF）和 ICoreWebView2_16::ShowPrintUI（系统打印对话框），结果发 printed 事件给发起的窗口。PDF 页预览要渲染 PDF（原系统用 QtPdf/PDFium），可用 Windows.Data.Pdf。
- 未验证：读信窗口、复制邮件、查找都没在真机界面上点过（只编译和后端测试）。
- c13fd1f 打印和导出 PDF：hy-mail print_html（与原系统同样的独立文档）；宿主用不显示的窗口载入，WebView2 系统打印对话框 / PrintToPdf，printed 事件回发起的窗口。两个 COM 调用在 hy-desktop/src/print.rs，登记进 architecture.toml [unsafe_code]（ADR-0004 那句已改）。有意不同：系统打印对话框打完不回报，成功不再提示「已发送到打印机」。
  - 剩 4 个宿主方法：previewPdfPage、closePreview（PDF 渲染，可用 Windows.Data.Pdf）、copyImage、replaceMisspelled；双击 .eml 从命令行打开。
  - 未验证：打印和导出 PDF 没在真机上点过；不显示的窗口里 PrintToPdf 能否出页面要实测。
- a1b6f33 双击 .eml：命令行参数是 .eml 时，第一次收信成功后只读导入并弹出读信窗口。还没做：第二次启动时转交给已开着的鸿雁（单实例），以及安装包里的 .eml 文件关联。
- 9953a05 copyImage / replaceMisspelled：原系统自己画右键菜单再回调；WebView2 用自己的右键菜单（拼写建议、复制图片），这两个方法不会被调到，回 true。未验证：WebView2 菜单在写信窗口里确实出现拼写建议。
- PDF 附件逐页预览：Windows.Data.Pdf 渲染成 PNG（不用 PDFium，不加依赖包），只留最近一份；宿主的 unsafe 文件改名 com.rs（WebView2 打印、导出 PDF、线程进 WinRT 套间）。界面要的宿主方法全部实现（33 个，ALL_NATIVE 随之删掉）。测试用现算的一页 PDF 渲染并核对尺寸、PNG 头、坏文件拒绝。

## B15 本机只读 MCP：设计（2026-12-21，开工前记下）

- 原系统：应用在「允许本机 AI 工具读取邮箱」打开时监听命名管道；mcp.key（DPAPI 保护的 JSON `{pipe, key}`）给转接程序；转接程序（`python -m coremail_desktop.mcp`）把 stdio 上一行一条的 JSON-RPC 转给应用。工具是问邮箱的只读四个（hy_ai::tools::mcp_specs）。错误只给固定码和固定文字。mcpStatus 返回 `{enabled, command, ...本次使用统计}`；setMcp(bool) 建/删 mcp.key。
- Rust 版：新 crate hy-mcp（L2，依赖 hy-core、hy-vault）：`handle()`（纯 JSON-RPC，和原系统一致）、帧（4 字节长度 + JSON）、HMAC-SHA256 双向挑战认证（任意 Read+Write，可测）、Windows 命名管道服务端（CreateNamedPipeW，unsafe 单独一个文件登记 architecture.toml）；客户端用 std 打开 `\\.\pipe\…`。二进制 `hongyan-mcp`（转接程序）。hy-app 拿 Host 和 answer。
- mcp.key 格式保持 `{pipe, key}`，原系统写的文件 Rust 版能直接用（换管道协议后旧的 Python 转接程序连不上，需要按设置里的新命令重新添加——设置里会给出 hongyan-mcp.exe 的命令）。
- b208745 / 5048f82 B15 完成。和原系统的不同：管道上不再用 Python multiprocessing 的 pickle 协议，改成长度帧 + JSON + 双向 HMAC 挑战，所以原来用 `python -m coremail_desktop.mcp` 添加的 Claude Code 条目要按设置里的新命令（hongyan-mcp.exe）重新添加；mcp.key 格式不变。
  - 测了：协议处理逐项对照原系统；真管道问答、错密钥被拒、关掉后连不上；转接程序 exe 端到端（真 DPAPI）；应用层开关、只读工具、使用次数、试隐藏。
  - 未验证：没有在真机上用 Claude Code 实际连过（需要用户跑设置里给出的命令）。

## B16 中英双语（2026-12-21）

- b5bda39 hy-core i18n（Lang、当前语言、from_locale、pick）；错误码宏每项必须写中英两句，196 条英文逐条对照中文写成；测试核对英文不含中文（两条带中文文件名的除外）。
- 剩余规模已量过：web 约 2800 处中文、crates 非测试代码约 1100 处中文字面量（hy-ai 工具/提示词约 400、hy-app usage 约 140、hy-tasks 约 130……）。范围问用户（Q5），先不动界面。
- 用户定了 B（先做日常部分）。B16a 日常部分完成：做法见 ADR-0006 修订（中文原句做键）。用一次性的 codemod（Node 自带的 acorn）给约 1200 处加 T；英文约 1520 条。
  - 和原系统不同的小处：设置 → 常规 第一项是语言；重新载入页面时会话还在就直接进收件箱（原来只在“保持登录”时）；系统文件夹名在界面按语言显示。
  - 回信、转发的引用抬头按界面语言写（用户 2026-12-21 同意）：英文界面用 Original message / From / Sent / To / Cc / Subject，中文界面与原系统逐字相同。
  - 验证：tests/i18n.rs、tests/language.rs；用原系统的演示后端（合成数据）在浏览器里看过登录、收件箱、读信、写信、设置、规则、通讯录、Ctrl+K，中英来回切换。未验证：真机 WebView2 窗口里的切换和首次启动语言。

## 英文界面补齐（2026-12-22）

- B16a 后一半：ai.js、today.js、tasks.js、weekly.js、memory.js、notes.js 全部接上字典（英文共约 2330 条），tests/i18n.rs 的 LATER 删掉。任务的状态、优先级存的仍是中文，只在显示时翻译（tasks.js `tkWord`）。
- Ctrl+K：英文界面认 “unread from Li last week”、“with attachments”、“last 7 days” 这类说法，中文说法照样能用。tests/commands.rs 用 node 核对（没装 node 就跳过）。
- B16b：问鸿雁的查找步骤和计划卡片、发送前检查、提醒回信、演进图环节、投递状态等用 `pick` / `say!`；演进图环节的原文（AI 标题的键由它算出）不变，另给 `shown`。AI 按界面语言回答见 ADR-0006 第 6 条。
- 修正一个真实缺陷：意图护栏只认中文，英文提问“mark these as read”“reply to …”读过邮件后会被拒绝；现在中英都认，否定说法（don't / only read …）仍然拦住。
- B16c：xtask 中文字面量检查。
- 验证：各 crate 测试；用原系统演示后端加合成数据在浏览器里看过六个页面的英文。未验证：真实 AI 服务在英文界面下的回答、真机窗口。

## 桌面常驻与打包（2026-12-22，B17）

- 起因：对照原 shell.py 发现“宿主方法全部实现”漏了不经过界面方法的行为（托盘、提醒、关闭选择、开机启动、推送、预取、退出时收回等待中的信）。
- 模块：`single.rs`（互斥量 + 管道，互斥量名和原版相同，两版不会同时写一份数据）、`tray.rs`、`startup.rs`（HKCU Run）、`poll.rs`
  （收信节奏和提醒内容）、`com.rs`（系统调用）、hy-app `daily.rs`。推送连着时定时收信放宽到 5 分钟保底，断了马上恢复。
- 图标没有真的显示在托盘里（注册表 NotifyIconSettings 说没登记）时不藏窗口，改为最小化到任务栏，免得找不回来。
- 隐私：WebView2 原来默认把缓存放在 `hongyan.exe.WebView2`（程序旁边，会落盘）；现在所有页面走 `view()`：无痕 + 数据目录 `webview`。
- 恶意邮件：multipart 头超过 2000 个不解析；HTML 标签嵌套超过 512 层时去掉更深的标签、保留文字（和 Chromium 上限一致）。
- 诊断记录只有 `hy_core::diagnostics::append` 一处写法（原来四份），满 1 MB 换新；新增 `hongyan-errors.log`、`hongyan-push.log`。
- 打包：`packaging/build.ps1` → `dist/Hongyan-rs` 免安装版（带启动检查）→ Inno Setup。Claude 启动的 ISCC 写 dist 被本机拒绝（错误 5，
  文件夹权限正常，推断是终端防护），脚本用 `/O-` 检查语法通过；要用户在自己的终端里运行。

### 观察（既有，不影响使用）

- mailparse 按行前缀匹配分隔符（真实邮件的分隔符是长随机串）。

## 演示模式（2026-12-22，B18）

- `hongyan.exe --demo`：`hy-app/src/demo.rs` 实现 `Server`，全在内存里；登录、同步、发送、加密都走正式代码。数据放在数据目录下的 `demo`，
  启动时清空，退出时删（WebView2 占着的留到下次启动清，里面只有合成数据）。自己的单实例，✕ 直接退出，不写开机启动、不取每日一句。
- 日期从启动时往前排（原版写死 2026-10-17，再用 mail_clock 假装“现在”；这里不需要）。
- AI 服务一律连不上（`NoNetwork`）：原版按提示词拼假回答约 200 行，和提示词逐字绑定，不移植。
- 证书 `demo.cer.b64`：演示同事共用一张自签证书，私钥没有保存。签名需要个人证书，演示里没有，关掉“签名”就能发。
- `node scripts/demo-walk.mjs`：用真程序逐页点一遍，页面有未处理的错误就失败。要能开窗口，所以不放进 check.ps1。
- 它抓到一个原版也有的错误：快速切换邮件时，迟到的计时器量已经移走的正文，抛 TypeError（用户看不到）；已修。

## 界面优化（2026-12-22，B20）

- 问鸿雁在右边一栏（窗口 1200px 起，`WIDE` 与 style.css 同一个宽度），列表和正文留着。写信原来也在这一栏，B21 改成独立窗口。
- 本机草稿只在 `localRows` 一处画：草稿箱最前面；等待联网、结果待确认、定时合成「待发送」，有信才出现。
  正在「待发送」里的信不在草稿箱重复出现（`localDrafts`）。
- Ctrl+K 的设置项直接从设置页读（h3、.pref-row、.check），加新设置不用登记；常用的别的叫法在 `SETTING_WORDS`。
- 设置说明：`<details class="st-more">`，第一句说清楚，其余点开看；会把内容发到 AI 服务的说明留在第一句。
- 自己填的 AI 地址、模型、Key 仍要点「保存并测试连接」：Key 跟着地址存，自动保存会在地址没填完时把 Key 存错地方。
- 正文大小（`bodyZoom`，80–200%）放大的是正文的 iframe，邮件按新大小重新排版；Ctrl+滚轮、Ctrl +/-/0 和设置页是同一组档位。

## 写信用独立窗口（2026-12-22，B21）

- 一个窗口从开到关只有一封信（`web/letters.js`），所以没有“换信”，B20 两轮复审修的那些竞态从结构上没有了；主窗口的页面不再有写信状态。
- 打开：任何窗口调 `openLetter(draft, {then, title, dirty})`；宿主登记（`letters.rs`，按本机编号和服务器草稿编号认，同一封只开一个），
  窗口的页面 `index.html#letter=<n>` 用 `letterJob` 取。AI 起草随信带过去（`then`），在那个窗口里写。
- 窗口关掉以后还要看的（撤销发送、发送结果、草稿已保存、撤销丢弃）经 `notifyMain` 显示在主窗口。
- ✕、Esc、Ctrl+W、退出、退出登录、换账号：都是页面先存好再自己关（`closeLetter`）。存不下就留着并问；退出作罢。
  页面 20 秒没回应时照常退出，排着的存草稿在退出时做完。页面崩溃重载后从最后一次保存接着写（20 秒自动存一次）。
- 位置：`place.rs`，记在数据目录的 `windows.json`，按屏幕组合分开记；没记过时放到主窗口不在的那个屏幕；看不见的位置不用。
- `cancelAi` 带编号，只停这个窗口的；`aiStream` 发给所有窗口，各认各的编号。
- `scripts/demo-walk.mjs` 连上每个写信窗口，逐项检查上面这些。

## 八条体验原则（2026-12-22，B22）

原则（以后加功能照这个查）：系统能判断的不留给用户；此刻没用的不出现；能替人做的直接做；同一件事处处一样；按下去有回应、再按能收回；不打断手上的事；常用的好做、会丢东西的难误碰；界面自己说明自己。

- 提示：`toast` 最多三条，同一句不重复；能撤销的都留 8 秒（`afterUndo`、`undoHtml`）。`undoHtml` 在正文又改动后自动作废，不会盖掉后来的字。
- Esc 只关最上面一层（`closeTopLayer`）；同一个按钮再按一次收起菜单、摘要、回复思路、对话。
- 出错信息带下一步按钮（`FAIL_ACTION`）；列表读不出来就地给「重试」（`loadFailed`）。
- 弹窗里再开弹窗，关掉后回到原来那个，填的还在（`promptDialog` 的栈）。
- 任务每次修改（包括 AI 执行的）能撤销就给「撤销」；新任务不能撤销，用「取消任务」。
- 收信间隔不再是设置：有推送 300 秒，没有 60 秒。试隐藏名单只留真的能藏的 20 项。
- 托盘说明一辈子只出现一次（`toldTray`）；没发出去的提醒点开是「待发送」。
- 证书：先选文件再问密码，密码错了就地重填；宿主记着选中的路径，页面不能自己指定别的文件。
- 演示里的 AI：先 `node scripts/demo-ai.mjs 9399`，再带 `HONGYAN_DEMO_AI=9399` 启动 `--demo`，设置里填任意 Key。只有演示模式读这个变量，只连 127.0.0.1。

## 提速（2026-12-23，B23）

- 启动：`main()` 一开始就在另一个线程 `auto_login` 并排一次收信，和建窗口、开页面同时进行；页面来问 `autoLogin` 时直接用现成的。
- 会话：`session.bin`（ADR-0011）。有它时启动后第一次请求就能收信；失效了自动登录一次。
- 连接：建一条要 0.5～2 秒，服务器约 60 秒才断（55 秒可用、70 秒已断），所以空闲留 40 秒、最多 10 条；响应用 gzip。
- 不排队：`prefetch` 有自己的线程；每封一把下载锁；大附件的排在最后下载，几个线程从同一个队里取。
- 打开未读邮件：`openMessage` 只读，带 `marking`；页面显示正文后再调 `markOpened`，服务器不答应就把未读标记放回去。
- 鼠标原始移动消息不收（`DeviceEventFilter::Always`）：用不到。
- 发件记录：每份带整封信和附件（Bowen 有 75 份、170 多 MB）。以前启动读一遍、每次收信读两遍，DPAPI 解密要 5～14 秒，邮件线程全在等。
  现在另存 `outbox/index.dat`（大小和修改时间对得上才用），只读变了的；第一次建目录时还要读一遍。
- 快慢记录：数据目录的 `hongyan-speed.log`，只有步骤（window、account、webview、list、mail）或慢于 0.4 秒的方法名和毫秒数。
- 本机限制：WebView2 起来约 0.5 秒，省不掉；换新程序后的第一次启动，安全软件扫描另加 1～2 秒。要更快只能让它一直开着（开机自动启动、关窗口留在托盘）。

## 动效（2026-12-23，B24，ADR-0012）

- 审查方法：`scripts/motion-audit.mjs` 触发 90 多种状态变化，逐帧找突然出现、消失、跳位的。改之前 66 处，改之后 24 处；剩下的多是整块换新（设置换页、任务和邮箱切换、筛选），旧内容直接让位，新内容淡入。
- 800 封的长列表，加一次星标的脚本用时：改之前的程序约 190 毫秒，现在约 30 毫秒（同一台机器交替各量两轮）。演示模式从启动到出现邮件列表，新旧一样（中位 1.4 和 1.6 秒，差别在波动范围内）。
- 以前就有的卡死：Windows 关掉动画效果后，选中条的监听反复触发自己，页面不再响应。已修，`demo-walk` 里有检查。原系统同一段代码可能也有，没有去改。
- 影子不能被当成真的：删掉的收件人淡出时曾仍被 `$$('.chip')` 数到（提交前发现）。`$` / `$$` 现在跳过影子，`demo-walk` 里有这一条检查。
