@echo off
rem builds the plugin and puts it into cinder
setlocal
cd /d "%~dp0"

where cargo >nul 2>nul
if errorlevel 1 (
    echo Rust isn't installed. Get it from https://rustup.rs, then run this again.
    pause
    exit /b 1
)

set "name="
for /f "tokens=2 delims==" %%a in ('findstr /b /r /c:"name *=" Cargo.toml') do if not defined name set "name=%%a"
set "name=%name: =%"
set "name=%name:"=%"

cargo build --release --target wasm32-wasip2 --target-dir target
if errorlevel 1 (
    echo.
    echo It didn't build. The first error above says why.
    echo If it says the wasm32-wasip2 target may not be installed, run this once:
    echo     rustup target add wasm32-wasip2
    pause
    exit /b 1
)

set "to=%LOCALAPPDATA%\Cinder\plugins\%name%"
if not exist "%to%" mkdir "%to%"
copy /y "target\wasm32-wasip2\release\%name:-=_%.wasm" "%to%\plugin.wasm" >nul && copy /y plugin.json "%to%\plugin.json" >nul
if errorlevel 1 (
    echo.
    echo It built, but couldn't be copied to %to%
    pause
    exit /b 1
)

echo.
echo Done. It's in %to%
echo Switch it on under Plugins in Cinder. If it's on already, it reloads by itself.
pause
