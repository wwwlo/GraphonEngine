@echo off
chcp 65001 >nul
setlocal EnableExtensions DisableDelayedExpansion

set "REPO=https://github.com/wwwlo/GraphonEngine.git"
set "GAME_DIR=D:\Destop\Проект А12\GraphonEngine"
set "BRANCH=master"
set "RUST_BIN=C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin"
set "FMT_ARGS=--all -- --check"
set "RESET_LOCAL=0"
set "RESULT=1"

set "GIT_EXIT=NOT RUN"
set "FMT_EXIT=NOT RUN"
set "BUILD_EXIT=NOT RUN"
set "TEST_EXIT=NOT RUN"
set "SMOKE_EXIT=NOT RUN"

rem Keep logs outside GAME_DIR when this script is stored outside the repo.
rem Each run has its own directory, including failed runs.
set "RUN_ID="
for /f "delims=" %%T in ('powershell.exe -NoProfile -Command "Get-Date -Format yyyy-MM-dd_HH-mm-ss-fff" 2^>nul') do set "RUN_ID=%%T"
if not defined RUN_ID set "RUN_ID=run_%RANDOM%_%RANDOM%"
set "LOG_DIR=%~dp0logs\%RUN_ID%_%RANDOM%"
mkdir "%LOG_DIR%" 2>nul
if errorlevel 1 goto log_error

set "FULL_LOG=%LOG_DIR%\all.log"
set "SUMMARY_LOG=%LOG_DIR%\summary.log"
> "%FULL_LOG%" echo GraphonEngine checks - %DATE% %TIME%
if errorlevel 1 goto log_error
>> "%FULL_LOG%" echo Repository: "%GAME_DIR%"
>> "%FULL_LOG%" echo Branch: %BRANCH%
echo Logs: "%LOG_DIR%"

:parse_args
if "%~1"=="" goto preflight
if /i "%~1"=="--fix" (
    set "FMT_ARGS=--all"
    shift
    goto parse_args
)
if /i "%~1"=="--reset" (
    set "RESET_LOCAL=1"
    shift
    goto parse_args
)
set "FAIL_REASON=Unknown argument. Use --fix or --reset."
goto finish

:preflight
echo.
echo Checking tools...
call :check_tools > "%LOG_DIR%\00_preflight.log" 2>&1
set "PREFLIGHT_EXIT=%ERRORLEVEL%"
call :print_log "%LOG_DIR%\00_preflight.log"
if not "%PREFLIGHT_EXIT%"=="0" (
    set "FAIL_REASON=Preflight failed. See 00_preflight.log."
    goto finish
)
set "PATH=%RUST_BIN%;%PATH%"

echo.
echo ==============================
echo [1/5] Updating %BRANCH%
echo ==============================
call :git_update > "%LOG_DIR%\01_git_update.log" 2>&1
set "GIT_EXIT=%ERRORLEVEL%"
call :print_log "%LOG_DIR%\01_git_update.log"
if not "%GIT_EXIT%"=="0" (
    set "FAIL_REASON=Git operation failed. Build and checks were not started."
    goto finish
)

pushd "%GAME_DIR%" 2>nul
if errorlevel 1 (
    set "FAIL_REASON=Cannot open repository directory."
    goto finish
)

echo.
echo ==============================
echo [2/5] Cargo fmt %FMT_ARGS%
echo ==============================
echo Writing 02_cargo_fmt.log ...
> "%LOG_DIR%\02_cargo_fmt.log" echo Command: cargo fmt %FMT_ARGS%
cargo fmt %FMT_ARGS% >> "%LOG_DIR%\02_cargo_fmt.log" 2>&1
set "FMT_EXIT=%ERRORLEVEL%"
call :print_log "%LOG_DIR%\02_cargo_fmt.log"

echo.
echo ==============================
echo [3/5] Building DEBUG
echo ==============================
echo Writing 03_debug_build.log ...
> "%LOG_DIR%\03_debug_build.log" echo Command: cargo build
cargo build >> "%LOG_DIR%\03_debug_build.log" 2>&1
set "BUILD_EXIT=%ERRORLEVEL%"
call :print_log "%LOG_DIR%\03_debug_build.log"

echo.
echo ==============================
echo [4/5] Cargo test - workspace
echo ==============================
echo Writing 04_cargo_test.log ...
> "%LOG_DIR%\04_cargo_test.log" echo Command: cargo test --workspace -- --test-threads=1
cargo test --workspace -- --test-threads=1 >> "%LOG_DIR%\04_cargo_test.log" 2>&1
set "TEST_EXIT=%ERRORLEVEL%"
call :print_log "%LOG_DIR%\04_cargo_test.log"

echo.
echo ==============================
echo [5/5] GPU smoke - MaterialPass
echo ==============================
echo Writing 05_gpu_smoke.log ...
> "%LOG_DIR%\05_gpu_smoke.log" echo Command: cargo run -p graphon_app --bin material_pass_smoke
cargo run -p graphon_app --bin material_pass_smoke >> "%LOG_DIR%\05_gpu_smoke.log" 2>&1
set "SMOKE_EXIT=%ERRORLEVEL%"
if "%SMOKE_EXIT%"=="0" if not exist "artifacts\material_pass_smoke.png" (
    >> "%LOG_DIR%\05_gpu_smoke.log" echo ERROR: GPU smoke image was not found.
    set "SMOKE_EXIT=1"
)
call :print_log "%LOG_DIR%\05_gpu_smoke.log"

set "RESULT=0"
if not "%FMT_EXIT%"=="0" set "RESULT=1"
if not "%BUILD_EXIT%"=="0" set "RESULT=1"
if not "%TEST_EXIT%"=="0" set "RESULT=1"
if not "%SMOKE_EXIT%"=="0" set "RESULT=1"
popd
goto finish

:check_tools
echo Rust toolchain: "%RUST_BIN%"
if not exist "%RUST_BIN%\cargo.exe" (
    echo ERROR: cargo.exe not found.
    exit /b 1
)
if not exist "%RUST_BIN%\rustc.exe" (
    echo ERROR: rustc.exe not found.
    exit /b 1
)
where git
if errorlevel 1 (
    echo ERROR: git not found.
    exit /b 1
)
exit /b 0

:git_update
echo Repository: "%GAME_DIR%"
echo Branch: %BRANCH%
if not exist "%GAME_DIR%\.git" (
    git clone --branch "%BRANCH%" "%REPO%" "%GAME_DIR%"
    if errorlevel 1 exit /b 1
) else (
    git -C "%GAME_DIR%" checkout "%BRANCH%"
    if errorlevel 1 exit /b 1

    if "%RESET_LOCAL%"=="1" (
        echo WARNING: Discarding tracked local changes...
        git -C "%GAME_DIR%" reset --hard HEAD
        if errorlevel 1 exit /b 1
    )

    git -C "%GAME_DIR%" pull --ff-only origin "%BRANCH%"
    if errorlevel 1 exit /b 1
)
echo.
echo Current commit:
git -C "%GAME_DIR%" log -1 --oneline
exit /b %ERRORLEVEL%

:print_log
rem Output is written to the stage log while the command runs.
rem Copy it to the combined log and console after the command completes.
>> "%FULL_LOG%" echo.
>> "%FULL_LOG%" echo ============================== %~nx1
type "%~1" >> "%FULL_LOG%"
type "%~1"
exit /b 0

:write_summary
echo.
echo ==============================
echo RESULTS (0 = OK)
echo ==============================
echo Git update:  %GIT_EXIT%
echo Cargo fmt:   %FMT_EXIT%
echo Debug build: %BUILD_EXIT%
echo Cargo test:  %TEST_EXIT%
echo GPU smoke:   %SMOKE_EXIT%
if defined FAIL_REASON echo ERROR: %FAIL_REASON%
if "%BUILD_EXIT%"=="0" echo Debug editor: "%GAME_DIR%\target\debug\graphon_app.exe"
if "%SMOKE_EXIT%"=="0" echo GPU image: "%GAME_DIR%\artifacts\material_pass_smoke.png"
if not "%SMOKE_EXIT%"=="0" echo GPU image may be stale. Do not use it as a new result.
if "%RESULT%"=="0" (echo ALL CHECKS PASSED) else (echo ONE OR MORE CHECKS FAILED)
echo Logs: "%LOG_DIR%"
echo Finished: %DATE% %TIME%
exit /b 0

:finish
call :write_summary > "%SUMMARY_LOG%" 2>&1
call :print_log "%SUMMARY_LOG%"
echo.
pause
endlocal & exit /b %RESULT%

:log_error
echo ERROR: Cannot create log directory or log file: "%LOG_DIR%"
echo Checks were not started.
pause
endlocal & exit /b 1
