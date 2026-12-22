# 打包 Rust 版鸿雁：发布构建 → dist\Hongyan-rs（免安装，可以直接运行）→ 冒烟检查 → 安装程序。
# 用法：pwsh -File packaging/build.ps1。先跑 scripts/check.ps1。
# -Daily：只做免安装的日常版，放进 app-next；下次双击 Hongyan.cmd 时换上（正在用的不受影响）。
param([switch]$Daily)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $root
$dist = Join-Path $root ($Daily ? 'app-build' : 'dist\Hongyan-rs')
# 免安装用法会把数据放在程序旁边：有就停下，绝不连数据一起删。
foreach ($place in @($dist) + ($Daily ? @(Join-Path $root 'app-next') : @())) {
    if (-not (Test-Path -LiteralPath (Join-Path $place 'HongyanData'))) { continue }
    throw "$place contains user data (HongyanData). Quit Hongyan and move that folder somewhere else before building."
}
$winlibs = Get-ChildItem (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Packages') -Directory -Filter 'BrechtSanders.WinLibs*' -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName 'mingw64\bin' } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $winlibs) { throw 'MinGW (WinLibs) not found: winget install BrechtSanders.WinLibs.POSIX.UCRT' }
$env:PATH = "$(Join-Path $HOME '.cargo\bin');$winlibs;$env:PATH"
cargo build --release -p hy-desktop -p hy-mcp
if ($LASTEXITCODE) { throw 'release build failed' }

if (Test-Path -LiteralPath $dist) { Remove-Item -LiteralPath $dist -Recurse -Force }
New-Item -ItemType Directory -Path $dist | Out-Null
Copy-Item 'target\release\hongyan.exe', 'target\release\hongyan-mcp.exe' $dist
Copy-Item 'web' $dist -Recurse
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$sys = [regex]::Match((Get-Content 'Cargo.lock' -Raw), 'name = "webview2-com-sys"\s+version = "([^"]+)"').Groups[1].Value
$loader = Get-ChildItem "$cargoHome\registry\src\*\webview2-com-sys-$sys\x64\WebView2Loader.dll" | Select-Object -First 1
if (-not $loader) { throw 'WebView2Loader.dll not found in the cargo registry (webview2-com-sys)' }
Copy-Item $loader.FullName $dist

# 冒烟检查：用空的数据目录启动，窗口要出现；再启动一次要自己退出（交给第一个）。
$data = Join-Path $root "target\smoke-$PID"
New-Item -ItemType Directory -Path $data | Out-Null
$env:HONGYAN_DATA_DIR = $data
$first = Start-Process (Join-Path $dist 'hongyan.exe') -PassThru
try {
    $limit = (Get-Date).AddSeconds(20)
    do { Start-Sleep -Milliseconds 300; $first.Refresh() } until ($first.HasExited -or $first.MainWindowHandle -ne 0 -or (Get-Date) -gt $limit)
    if ($first.HasExited -or $first.MainWindowHandle -eq 0) { throw 'smoke check: hongyan.exe did not show a window' }
    $second = Start-Process (Join-Path $dist 'hongyan.exe') -PassThru
    if (-not $second.WaitForExit(10000)) { $second.Kill(); throw 'smoke check: a second start did not hand over to the first' }
    Start-Sleep -Seconds 2
    $first.Refresh()
    if ($first.HasExited) { throw 'smoke check: hongyan.exe exited early' }
}
finally {
    $env:HONGYAN_DATA_DIR = $null
    if (-not $first.HasExited) { $first.Kill(); $first.WaitForExit() }
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $data -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Host "${dist}: ok"
if ($Daily) {
    # 做完整、检查过了才改名：Hongyan.cmd 不会换上半份。
    if (Test-Path -LiteralPath 'app-next\HongyanData') { throw 'app-next contains user data (HongyanData); move it to app\HongyanData.' }
    if (Test-Path -LiteralPath 'app-next') { Remove-Item -LiteralPath 'app-next' -Recurse -Force }
    Move-Item -LiteralPath $dist 'app-next'
    Write-Host 'ready: quit Hongyan (tray icon > Quit), then double-click Hongyan.cmd'
    exit 0
}

$iscc = @($env:ISCC,
          (Get-Command ISCC.exe -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source),
          (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
          (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')) |
        Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
if (-not $iscc) { Write-Warning 'Inno Setup 6 (ISCC.exe) not found; set $env:ISCC to build the installer.'; exit 0 }
$version = (Select-String -LiteralPath 'Cargo.toml' -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
& $iscc /Q "/DAppVersion=$version" 'packaging\hongyan.iss'
if ($LASTEXITCODE) { throw 'installer build failed' }
Copy-Item 'packaging\Install-Hongyan.cmd' 'dist'  # 写不了 %TEMP% 的电脑用它启动安装程序。
Write-Host "installer: dist\Hongyan-rs-Setup-$version.exe"
