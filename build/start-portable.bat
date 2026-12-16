@echo off
setlocal DisableDelayedExpansion
"%~dp0inpx-web.exe" --portable %*
set "result=%errorlevel%"
if not "%result%"=="0" pause
exit /b %result%
