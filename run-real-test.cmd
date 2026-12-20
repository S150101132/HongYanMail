@echo off
rem 真实账号试用 Rust 版：独立数据目录（target\real-test），不碰原 Python 版的数据；trace.log 只记方法名、耗时和错误码。
cd /d "%~dp0"
set HONGYAN_DATA_DIR=%~dp0target\real-test
set HONGYAN_TRACE=1
if not exist "%HONGYAN_DATA_DIR%" mkdir "%HONGYAN_DATA_DIR%"
start "" "%~dp0target\release\hongyan.exe"
