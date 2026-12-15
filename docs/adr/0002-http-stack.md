# ADR-0002 唯一 HTTP/TLS 栈：ureq 3 + native-tls（SChannel）+ 系统根证书

- 状态：已采纳（2026-12-15）
- 背景：原系统有四套 HTTP/TLS 客户端（urllib、自写 keep-alive 连接池、推送自写 TLS、网检自写），重试叠层。
  公司电脑有 Sangfor 终端防护，原 Python 使用 Windows 系统证书库。
- 决定：同步阻塞的 `ureq` 3，TLS 用 `native-tls`（Windows 上即 SChannel），根证书用平台验证器（系统库）。
  不自动跟随重定向：传输层逐跳检查同源后自己跟随。不开 gzip（与原行为一致，服务器未验证过）。
- 理由：同步模型与原系统的线程池语义一致，不引入 async 运行时；SChannel 与原版信任同一证书库，
  企业 TLS 拦截环境下行为一致；纯 Rust + 系统库，无需 C 编译。
- 后果：AI 客户端、网检、推送握手都复用同一栈；流式 AI 用分块读取。
