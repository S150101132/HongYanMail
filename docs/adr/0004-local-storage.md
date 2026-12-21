# ADR-0004 本机加密存储：一个实现，兼容原数据

日期：2026-12-15 · 状态：已采纳

## 背景

原系统有四套几乎相同的“DPAPI 保护密钥 + AES-GCM 记录 + SQLite”骨架（邮件缓存、任务库、记忆库、存档目录），
另有三处各自实现的 DPAPI 文件读写。它们在丢失密钥时的处理不一致：存档目录会静默新建密钥，旧记录从此读不出；
其余库报“锁定”。`synchronous` 级别也各不相同。

## 决定

- `hy-vault` 是唯一实现：`Protector`（DPAPI，测试可替换）、`Sealer`（记录封装）、`Store`（库 + 共有 kv 表）、
  `read_protected`/`write_protected`（DPAPI 文件，原子替换）。表结构仍由各领域 crate 自己定义。
- 格式逐字节沿用原系统，原数据文件直接打开；测试夹具由原 Python 类生成，作为兼容性回归基线。
- 密钥规则统一为最安全的一种：有 `.key` 就解开；没有 `.key` 但库里有数据 → `Locked`，绝不新建覆盖；
  都没有才生成新密钥。`Locked` 由上层换成场景错误码（任务库 `TASK_STORE_LOCKED`、记忆 `MEMORY_KEY_MISSING`）。
- 落盘强度由使用方选：正式记录（任务）`Full`，可重建的（缓存、记忆、存档目录）`Normal`。
- DPAPI 是存储层唯一的 `unsafe`。全仓库允许 unsafe 的文件登记在 `architecture.toml [unsafe_code]`（另有宿主的 WebView2 打印调用，2026-12-21），`cargo xtask check` 拒绝其他文件出现 unsafe。

## 后果

- 邮件缓存丢钥时不再静默清空（原系统会把缓存里的发件箱、收件人分组等 kv 数据一起丢掉）；
  需要上层提供“重建本机缓存”的明确操作（见 OPEN_QUESTIONS Q3）。
- 加新库只需定义表和记录名，不再复制骨架。
