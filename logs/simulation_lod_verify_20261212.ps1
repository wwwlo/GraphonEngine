$ErrorActionPreference = 'Continue'
$rustBin = 'C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$env:PATH = "$rustBin;$env:PATH"
$env:CARGO_BUILD_JOBS = '2'
Set-Location (Split-Path -Parent $PSScriptRoot)
$checks = @(
    @{ Name = 'alife_recheck'; Args = @('test', '--locked', '-p', 'graphon_alife', '--test', 'living_world', '-j', '2') },
    @{ Name = 'app_recheck'; Args = @('check', '--locked', '-p', 'graphon_app', '--all-targets', '-j', '2') },
    @{ Name = 'save_runtime_header'; Args = @('test', '--locked', '-p', 'graphon_app', '--lib', 'invalid_runtime_header_rejected_before_world_replacement', '-j', '2') },
    @{ Name = 'alife_scene_smoke'; Args = @('run', '--locked', '-p', 'graphon_app', '--bin', 'alife_scene_smoke', '-j', '2') },
    @{ Name = 'alife_headless'; Args = @('run', '--locked', '-p', 'graphon_app', '--bin', 'alife_headless', '-j', '2', '--', '--fixture', '.', '--seed', '42', '--ticks', '300', '--roundtrip') }
)
$summary = 'logs\simulation_lod_verify_20261212_summary.log'
"Started $(Get-Date -Format o)" | Set-Content -Encoding utf8 $summary
$failed = 0
foreach ($check in $checks) {
    $log = "logs\simulation_lod_verify_20261212_$($check.Name).log"
    "RUN $($check.Name) $(Get-Date -Format o)" | Tee-Object -FilePath $summary -Append
    & "$rustBin\cargo.exe" @($check.Args) *> $log
    $code = $LASTEXITCODE
    "$($check.Name) exit=$code $(Get-Date -Format o) log=$log" | Tee-Object -FilePath $summary -Append
    if ($code -ne 0) { $failed++ }
}
"FAILED=$failed" | Tee-Object -FilePath $summary -Append
if ($failed -gt 0) { exit 1 }
