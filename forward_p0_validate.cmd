@echo off
setlocal EnableExtensions DisableDelayedExpansion
rem GraphonEngine P0 Forward Rendering: update master safely, then run all gates.
rem Run only from the existing authorized master workspace. No clone/worktree/reset.
rem Optional: set GRAPHON_P0_SKIP_UPDATE=1 to validate current local master offline.
rem Args are forwarded to scripts\forward_p0_validate.ps1 (-Jobs, -GoldenDir...).

set "REPO_DIR=%~dp0"
set "RESULT=1"
pushd "%REPO_DIR%" >nul 2>nul
if errorlevel 1 (
    echo ERROR: Cannot open repository directory: "%REPO_DIR%"
    exit /b 1
)

if not exist "Cargo.toml" goto error_repo
if not exist "scripts\forward_p0_validate.ps1" goto error_runner
where git.exe >nul 2>nul
if errorlevel 1 goto error_git
where powershell.exe >nul 2>nul
if errorlevel 1 goto error_powershell

set "CURRENT_BRANCH="
for /f "delims=" %%B in ('git branch --show-current 2^>nul') do set "CURRENT_BRANCH=%%B"
if not "%CURRENT_BRANCH%"=="master" goto error_branch

rem Preserve all tracked user changes: fail before git pull or build.
git diff --quiet --exit-code
if errorlevel 1 goto error_dirty
git diff --cached --quiet --exit-code
if errorlevel 1 goto error_dirty

if /I "%GRAPHON_P0_SKIP_UPDATE%"=="1" goto run_validation

echo.
echo [P0] Updating master with fast-forward only...
git pull --ff-only origin master
if errorlevel 1 goto error_pull

:run_validation
echo.
echo [P0] Running fmt, Debug, Release, workspace tests, GPU A/B and visual checks...
echo [P0] Existing target and Cargo caches will be reused.
echo [P0] Per-step logs: artifacts\forward_p0_validation\
echo.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%REPO_DIR%scripts\forward_p0_validate.ps1" %*
set "RESULT=%ERRORLEVEL%"
if not "%RESULT%"=="0" (
    echo.
    echo [P0] FAILED with exit code %RESULT%. Inspect artifacts\forward_p0_validation\
    goto finish
)
echo.
echo [P0] All automated checks passed. Review GPU PNGs and approved visual golden images.
goto finish

:error_repo
echo ERROR: Cargo.toml is absent. Place this CMD at the GraphonEngine repository root.
goto finish
:error_runner
echo ERROR: scripts\forward_p0_validate.ps1 is absent. Update the repository.
goto finish
:error_git
echo ERROR: git.exe was not found on PATH.
goto finish
:error_powershell
echo ERROR: powershell.exe was not found on PATH.
goto finish
:error_branch
echo ERROR: Refusing to modify a branch other than master. Current: "%CURRENT_BRANCH%"
goto finish
:error_dirty
echo ERROR: Tracked working-tree or index changes detected. Nothing was modified.
goto finish
:error_pull
echo ERROR: Fast-forward pull failed; no checkout, reset or force was attempted.
goto finish

:finish
popd
if /I "%GRAPHON_P0_PAUSE%"=="1" pause
endlocal & exit /b %RESULT%
