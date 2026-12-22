@echo off
rem Daily start: double-click this file. "app" is the program in use, "app-next" the one built by Update-Hongyan.cmd.
rem While Hongyan is open its .exe cannot be opened for writing, so the current program is kept; quit it completely to switch.
rem ASCII only: cmd misreads other characters on a Chinese Windows (checked by cargo xtask check).
cd /d "%~dp0"
if not exist "app-next\hongyan.exe" goto start
rem Data beside the program (computers that refuse the user profile) is never deleted.
if exist "app-old\HongyanData" goto stranded
if exist "app-next\HongyanData" goto stranded
if exist "app-old" rmdir /s /q "app-old"
if not exist "app" goto swap
2>nul (>>"app\hongyan.exe" (call )) || goto start
ren "app" "app-old" 2>nul || goto start
:swap
ren "app-next" "app" 2>nul && goto data
if exist "app-old" ren "app-old" "app"
goto start
:data
if not exist "app-old\HongyanData" goto start
move "app-old\HongyanData" "app\HongyanData" >nul || goto stranded
:start
if not exist "app\hongyan.exe" (
  echo Run Update-Hongyan.cmd first.
  pause
  exit /b 1
)
start "" "%~dp0app\hongyan.exe" %*
exit /b 0
:stranded
echo Data was found in app-old\HongyanData or app-next\HongyanData. Nothing was deleted.
echo Move that folder to app\HongyanData, then start again.
pause
exit /b 1
