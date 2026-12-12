$ErrorActionPreference = 'Continue'
$rustBin = 'C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$env:PATH = "$rustBin;$env:PATH"
$env:CARGO_BUILD_JOBS = '2'
Set-Location (Split-Path -Parent $PSScriptRoot)
$summary = 'logs\simulation_lod_app_check_refresh_summary.log'
& "$rustBin\cargo.exe" clean -p graphon_alife *> 'logs\simulation_lod_app_check_refresh_clean.log'
"clean_alife=$LASTEXITCODE" | Set-Content -Encoding utf8 $summary
if ($LASTEXITCODE -ne 0) { exit 1 }
& "$rustBin\cargo.exe" check --locked -p graphon_app --all-targets -j 2 *> 'logs\simulation_lod_app_check_refresh_check.log'
"app_check=$LASTEXITCODE" | Add-Content -Encoding utf8 $summary
exit $LASTEXITCODE
