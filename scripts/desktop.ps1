# 构建并启动 Rust 版鸿雁（开发用）。GNU 工具链下 WebView2 需要 WebView2Loader.dll 放在程序旁，这里自动复制。
# 用 -DataDir 指向一个空目录做试运行，避免与原 Python 版共用真实数据目录（两版不能同时运行）。
param([string]$DataDir = "", [switch]$Release)
$ErrorActionPreference = 'Stop'
$profileDir = if ($Release) { 'release' } else { 'debug' }
cargo build -p hy-desktop $(if ($Release) { '--release' })
if ($LASTEXITCODE) { throw 'build failed' }
$loader = Get-ChildItem "$env:USERPROFILE\.cargo\registry\src\*\webview2-com-sys-*\x64\WebView2Loader.dll" | Sort-Object FullName -Descending | Select-Object -First 1
Copy-Item $loader.FullName "target\$profileDir\" -Force
if ($DataDir) { $env:HONGYAN_DATA_DIR = (Resolve-Path $DataDir).Path }
Start-Process "target\$profileDir\hongyan.exe"
