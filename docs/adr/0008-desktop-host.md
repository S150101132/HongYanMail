# ADR-0008 桌面宿主：wry/tao（WebView2）承载原 web 界面，bridge 契约不变

- 状态：已采纳（2026-12-20）
- 背景：ADR-0001 定下 web 界面原样保留、由 Rust 宿主承载。原宿主是 PySide6 + Qt WebEngine，界面通过 QWebChannel
  调 `bridge.call(id, method, argsJson)`，收 `reply(id, ok, payload)` 和 `event(name, payload)` 两个信号。
- 决定：
  1. 窗口与网页用 `tao` + `wry`（Windows 上是系统自带的 WebView2）。不用 Tauri：它的命令、权限和打包体系与已有 bridge 契约重复。
  2. 界面文件放 `web/`，经私有协议 `hongyan://`（WebView2 上表现为 `https://hongyan.localhost/`）提供；不开本地端口。
  3. 不改界面：宿主用同名的 `qwebchannel.js` 垫片提供 `QWebChannel` 与 `qt.webChannelTransport`，
     `bridge.call` 走 wry IPC，回复与事件由宿主用 `evaluate_script` 送回。方法名、参数、返回形状、错误 `{code, message}` 全部不变。
  4. 分派在 `hy-app`（`App::call`，方法表即原 `BACKEND_METHODS`），宿主只做线程、窗口与系统调用（`native_*` 方法）。
     原系统按方法分到 10 个线程池；这里先用按类别的工作线程保持「读信不排在收信后面」（B3/B4 的语义），细分留待实测。
  5. 会话过期重登由 `hy-app` 的 `Online`（实现 `MailServer`，包住 `Coremail`）统一处理，替代原 `_online`/`_connect` 的锁与计数。
- 后果（数据目录和单实例的部分已由 ADR-0009 取代）：与原 Python 版共用同一数据目录（`HONGYAN_DATA_DIR` → `%LOCALAPPDATA%\CoremailDesktopPreview` → 程序旁 `HongyanData`），
  两版不能同时运行（数据库会被两个进程写）；宿主启动时用单实例锁拒绝第二个。
- 未验证：WebView2 在用户这台受管电脑上的沙箱行为（原 Chromium 沙箱启动失败，见原项目 CLAUDE.md）。
