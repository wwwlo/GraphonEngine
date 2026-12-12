$ErrorActionPreference = 'Continue'
$projectRoot = Split-Path -Parent $PSScriptRoot
$rustBin = 'C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$env:PATH = "$rustBin;$env:PATH"
$env:CARGO_BUILD_JOBS = '2'
Set-Location $projectRoot
$checks = @(
    @{ Name = 'simulation'; Args = @('test', '--locked', '-p', 'graphon_simulation', '--lib', '-j', '2') },
    @{ Name = 'simulation_gpu'; Args = @('test', '--locked', '-p', 'graphon_simulation_gpu', '-j', '2') },
    @{ Name = 'navigation'; Args = @('test', '--locked', '-p', 'graphon_navigation', '-j', '2') },
    @{ Name = 'alife'; Args = @('test', '--locked', '-p', 'graphon_alife', '-j', '2') },
    @{ Name = 'behavior'; Args = @('test', '--locked', '-p', 'graphon_behavior', '-j', '2') },
    @{ Name = 'physics'; Args = @('test', '--locked', '-p', 'graphon_physics', '-j', '2') },
    @{ Name = 'jolt'; Args = @('test', '--locked', '-p', 'graphon_jolt', '-j', '2') },
    @{ Name = 'app_check'; Args = @('check', '--locked', '-p', 'graphon_app', '--all-targets', '-j', '2') }
)
$summary = 'logs\simulation_lod_checks_20261212_summary.log'
"Started $(Get-Date -Format o)" | Set-Content -Encoding utf8 $summary
$failed = 0
foreach ($check in $checks) {
    $log = "logs\simulation_lod_checks_20261212_$($check.Name).log"
    "RUN $($check.Name) $(Get-Date -Format o)" | Tee-Object -FilePath $summary -Append
    & "$rustBin\cargo.exe" @($check.Args) *> $log
    $code = $LASTEXITCODE
    "$($check.Name) exit=$code $(Get-Date -Format o) log=$log" | Tee-Object -FilePath $summary -Append
    if ($code -ne 0) { $failed++ }
}
"FAILED=$failed" | Tee-Object -FilePath $summary -Append
if ($failed -gt 0) { exit 1 }
