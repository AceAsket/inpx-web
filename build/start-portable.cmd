@echo off
setlocal DisableDelayedExpansion
"%~dps0inpx-web.exe" --portable %*
set "result=%errorlevel%"
if not "%result%"=="0" pause
exit /b %result%
