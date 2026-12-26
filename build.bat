@echo off
rem Builds the portable single-file executable: dist\RamCapper.exe
setlocal
cd /d "%~dp0"
cargo build --release || goto :fail
if not exist dist mkdir dist
copy /y target\release\ramcapper.exe dist\RamCapper.exe >nul || goto :fail
echo.
echo Built: %~dp0dist\RamCapper.exe
exit /b 0
:fail
echo Build failed.
exit /b 1
