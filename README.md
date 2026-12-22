# 鸿雁（Rust 版）

公司 Coremail 服务器的 Windows 桌面客户端，按原 Python 版（`D:\workspace\redocoreemail`，只读参考）的
真实需求、业务约束和产品形态，用 Rust 重新建立的工程。

- 架构地图与约束：`docs/ARCHITECTURE.md`、`architecture.toml`
- 架构决策：`docs/adr/`
- 进度与任务池：`PROGRESS.md`、`TASKS.md`

日常使用（不用安装）：双击 `Hongyan.cmd`。改完代码双击 `Update-Hongyan.cmd`，完全退出鸿雁后再双击 `Hongyan.cmd` 就是新版。
和原来的 Python 版数据分开，可以同时开着（ADR-0009）。

```powershell
pwsh -File scripts/check.ps1   # 一键：fmt、clippy、测试、架构检查（自动找 MinGW）
cargo test                 # 全部测试
cargo clippy --all-targets # lint（工作区统一规则，警告即失败）
cargo xtask check          # 架构约束：crate 分层与依赖方向
cargo run -p hy-desktop -- --demo   # 演示：合成邮箱，不联网
node scripts/demo-walk.mjs         # 用演示模式把真程序逐页点一遍
```

工具链：Rust stable（x86_64-pc-windows-gnu）+ WinLibs MinGW（`dlltool`、`gcc`）。
