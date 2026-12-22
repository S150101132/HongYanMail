@echo off
rem Trial of the Rust version with a real account: own data folder (target\real-test); trace.log holds method names, times and error codes only.
cd /d "%~dp0"
set HONGYAN_DATA_DIR=%~dp0target\real-test
set HONGYAN_TRACE=1
if not exist "%HONGYAN_DATA_DIR%" mkdir "%HONGYAN_DATA_DIR%"
start "" "%~dp0target\release\hongyan.exe"
