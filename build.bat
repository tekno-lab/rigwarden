@echo off
rem Builds the portable single-file executable: dist\RigWarden.exe
setlocal
cd /d "%~dp0"
cargo build --release || goto :fail
if not exist dist mkdir dist
copy /y target\release\rigwarden.exe dist\RigWarden.exe >nul || goto :fail
echo.
echo Built: %~dp0dist\RigWarden.exe
exit /b 0
:fail
echo Build failed.
exit /b 1
