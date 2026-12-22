@echo off
rem After changing the code: builds the release version and checks that it starts.
rem The running Hongyan is not touched; quit it completely, then double-click Hongyan.cmd to get the new version.
cd /d "%~dp0"
pwsh -NoProfile -File packaging\build.ps1 -Daily
pause
