# 本地 CI：格式、lint、测试、架构约束。全部通过才算完成一批。
# 用法：pwsh -File scripts/check.ps1
$ErrorActionPreference = 'Stop'
$cargoBin = Join-Path $HOME '.cargo\bin'
$winlibs = Get-ChildItem (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Packages') -Directory -Filter 'BrechtSanders.WinLibs*' -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName 'mingw64\bin' } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $winlibs) { throw 'MinGW (WinLibs) not found: winget install BrechtSanders.WinLibs.POSIX.UCRT (GNU 工具链需要 dlltool/gcc)' }
$env:PATH = "$cargoBin;$winlibs;$env:PATH"
Set-Location (Join-Path $PSScriptRoot '..')
cargo fmt --all -- --check; if ($LASTEXITCODE) { throw 'cargo fmt: run `cargo fmt --all`' }
cargo clippy --workspace --all-targets -q -- -D warnings; if ($LASTEXITCODE) { throw 'clippy failed' }
cargo test --workspace -q; if ($LASTEXITCODE) { throw 'tests failed' }
cargo xtask check; if ($LASTEXITCODE) { throw 'architecture check failed' }
Write-Host 'check: ok'
