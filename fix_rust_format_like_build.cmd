@echo off
chcp 65001 >nul
setlocal EnableExtensions DisableDelayedExpansion

rem Format GraphonEngine and push the formatting-only commit to master.
set "GAME_DIR=D:\Destop\Проект А12\GraphonEngine"
if exist "%~dp0Cargo.toml" if exist "%~dp0crates\" set "GAME_DIR=%~dp0."

set "RUST_BIN=%USERPROFILE%\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin"
if not exist "%RUST_BIN%\cargo.exe" set "RUST_BIN=C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin"
if exist "%RUST_BIN%\cargo.exe" set "PATH=%RUST_BIN%;%PATH%"
if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%PATH%;%USERPROFILE%\.cargo\bin"

set "STEP=Checking project and tools"
if not exist "%GAME_DIR%\Cargo.toml" (
    echo ERROR: Cargo.toml not found in "%GAME_DIR%"
    goto :error
)
where cargo.exe >nul 2>&1
if errorlevel 1 (
    echo ERROR: cargo.exe not found. Check Rust installation and RUST_BIN.
    goto :error
)
where rustc.exe >nul 2>&1
if errorlevel 1 (
    echo ERROR: rustc.exe not found. Check Rust installation and RUST_BIN.
    goto :error
)
where git.exe >nul 2>&1
if errorlevel 1 (
    echo ERROR: git.exe not found.
    goto :error
)
where powershell.exe >nul 2>&1
if errorlevel 1 goto :error

set "STEP=Opening repository"
pushd "%GAME_DIR%"
if errorlevel 1 goto :error
set "IN_PROJECT=1"
if not exist ".git" goto :error

set "STAMP="
for /f %%I in ('powershell.exe -NoProfile -Command "Get-Date -Format yyyy-MM-dd_HH-mm-ss-fff"') do set "STAMP=%%I"
if not defined STAMP set "STAMP=%RANDOM%_%RANDOM%"
set "LOG_DIR=%CD%\logs\format"
set "STEP=Creating log directory"
if not exist "%LOG_DIR%\" mkdir "%LOG_DIR%"
if not exist "%LOG_DIR%\" goto :error
set "FORMAT_LOG=%LOG_DIR%\%STAMP%_%RANDOM%_format.log"

echo ========================================
echo GraphonEngine: Fix Rust formatting
echo Project: %CD%
echo Log: "%FORMAT_LOG%"
echo ========================================

set "STEP=Checking local changes"
git diff --quiet --
if errorlevel 1 goto :dirty
git diff --cached --quiet --
if errorlevel 1 goto :dirty

set "STEP=Updating master"
call :run git.exe checkout master
if errorlevel 1 goto :error
call :run git.exe pull --ff-only origin master
if errorlevel 1 goto :error
rem Refuse to push pre-existing local commits.
git diff --quiet --
if errorlevel 1 goto :dirty
git diff --cached --quiet --
if errorlevel 1 goto :dirty
set "LOCAL_HEAD="
set "REMOTE_HEAD="
for /f %%I in ('git rev-parse HEAD') do set "LOCAL_HEAD=%%I"
for /f %%I in ('git rev-parse origin/master') do set "REMOTE_HEAD=%%I"
if not defined LOCAL_HEAD goto :error
if not defined REMOTE_HEAD goto :error
if not "%LOCAL_HEAD%"=="%REMOTE_HEAD%" (
    echo ERROR: Local master differs from origin/master. No automatic push.
    goto :error
)

set "STEP=Checking rustfmt installation"
call :run cargo.exe fmt --version
if errorlevel 1 (
    echo Install the Rust formatter with: rustup component add rustfmt
    goto :error
)
set "STEP=Formatting Rust code"
call :run cargo.exe fmt --all
if errorlevel 1 goto :error
set "STEP=Checking formatting"
call :run cargo.exe fmt --all -- --check
if errorlevel 1 goto :error

set "STEP=Checking formatting changes"
git diff --quiet --
if errorlevel 2 goto :error
if not errorlevel 1 goto :unchanged
call :run git.exe diff --stat
if errorlevel 1 goto :error

set "STEP=Staging formatted Rust files"
call :run git.exe add -u -- '*.rs'
if errorlevel 1 goto :error
rem Refuse to commit if unexpected unstaged tracked changes remain.
git diff --quiet --
if errorlevel 1 goto :dirty
set "STEP=Creating formatting commit"
call :run git.exe commit -m 'Fix Rust formatting'
if errorlevel 1 goto :error
set "STEP=Pushing master"
call :run git.exe push origin master
if errorlevel 1 goto :error

set "RESULT=SUCCESS: Formatting fixed, checked and pushed to master."
goto :success

:unchanged
set "RESULT=SUCCESS: Formatting check passed. No changes to commit."

:success
echo.
echo %RESULT%
powershell.exe -NoProfile -Command "$env:RESULT | Out-File -LiteralPath $env:FORMAT_LOG -Append -Encoding Unicode"
echo GitHub Actions: https://github.com/wwwlo/GraphonEngine/actions
set "RC=0"
goto :finish

:dirty
set "STEP=Checking working tree - local changes detected or Git diff failed"
call :run git.exe status --short
goto :error

:error
echo.
echo ERROR: %STEP%
if defined FORMAT_LOG powershell.exe -NoProfile -Command "('ERROR: ' + $env:STEP) | Out-File -LiteralPath $env:FORMAT_LOG -Append -Encoding Unicode"
echo No automatic reset will be performed.
set "RC=1"

:finish
if defined IN_PROJECT popd
if defined FORMAT_LOG echo Log: "%FORMAT_LOG%"
pause
exit /b %RC%

:run
rem Stream console output to the log and preserve the native exit code.
echo.
echo ^> %*
set "RUN_CMD=%*"
powershell.exe -NoProfile -Command "$ErrorActionPreference='Continue'; ('> ' + $env:RUN_CMD) | Out-File -LiteralPath $env:FORMAT_LOG -Append -Encoding Unicode; & %* 2>&1 | ForEach-Object { $_.ToString() } | Tee-Object -FilePath $env:FORMAT_LOG -Append; exit $LASTEXITCODE"
exit /b %ERRORLEVEL%
