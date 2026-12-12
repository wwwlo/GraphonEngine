$ErrorActionPreference = 'Continue'
$rustBin = 'C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$env:PATH = "$rustBin;$env:PATH"
$env:CARGO_BUILD_JOBS = '2'
Set-Location (Split-Path -Parent $PSScriptRoot)
& "$rustBin\cargo.exe" run --locked -p graphon_app --bin alife_scene_smoke -j 2 *> 'logs\simulation_lod_billboard_diagnostic.log'
exit $LASTEXITCODE
