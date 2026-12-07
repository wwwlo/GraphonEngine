# Run on Windows with a Vulkan-capable physical GPU. Hardware mode requires ray queries.
param([switch]$Hardware)
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
$flags = @('GRAPHON_VGSF_SMOKE','GRAPHON_VGSF_DENSE','GRAPHON_VGSF_QUARTER','GRAPHON_VGSF_QUALITY','GRAPHON_VGSF_FORWARD','GRAPHON_VGSF_ASYNC_SMOKE','GRAPHON_CONTACT_HYBRID','GRAPHON_CONTACT_HARDWARE','GRAPHON_CONTACT_ASYNC_SMOKE','GRAPHON_CONTACT_ASYNC','WGPU_BACKEND')
$old = @{}
foreach ($flag in $flags) { $old[$flag] = [Environment]::GetEnvironmentVariable($flag, 'Process') }
try {
    $out = 'artifacts/vgsf-validation'
    New-Item -ItemType Directory -Force $out | Out-Null
    cargo build --locked -p graphon_app --bin point_shadow_smoke
    if ($LASTEXITCODE -ne 0) { throw 'VGSF smoke build failed' }
    $cases = @(
        @{name='screen';flags=@('GRAPHON_VGSF_SMOKE');marker='VGSF OK:'},
        @{name='quarter-dense';flags=@('GRAPHON_VGSF_SMOKE','GRAPHON_VGSF_QUARTER','GRAPHON_VGSF_DENSE');marker='VGSF OK:'},
        @{name='software';flags=@('GRAPHON_VGSF_SMOKE','GRAPHON_CONTACT_HYBRID');marker='VGSF OK:'},
        @{name='async-software';flags=@('GRAPHON_CONTACT_ASYNC_SMOKE','GRAPHON_VGSF_ASYNC_SMOKE','GRAPHON_CONTACT_HYBRID');marker='CONTACT ASYNC OK'},
        @{name='quality';flags=@('GRAPHON_VGSF_QUALITY');marker='VGSF QUALITY OK'},
        @{name='forward';flags=@('GRAPHON_VGSF_FORWARD');marker='VGSF FORWARD OK'}
    )
    if ($Hardware) {
        $cases += @{name='hardware';flags=@('GRAPHON_VGSF_SMOKE','GRAPHON_CONTACT_HYBRID','GRAPHON_CONTACT_HARDWARE');marker='VGSF OK:'}
        $cases += @{name='async-hardware';flags=@('GRAPHON_CONTACT_ASYNC_SMOKE','GRAPHON_VGSF_ASYNC_SMOKE','GRAPHON_CONTACT_HYBRID','GRAPHON_CONTACT_HARDWARE');marker='CONTACT ASYNC OK'}
    }
    foreach ($case in $cases) {
        foreach ($flag in $flags) { [Environment]::SetEnvironmentVariable($flag, $null, 'Process') }
        $env:WGPU_BACKEND = 'vulkan'
        foreach ($flag in $case.flags) { [Environment]::SetEnvironmentVariable($flag, '1', 'Process') }
        $log = Join-Path $out ($case.name + '.log')
        & .\target\debug\point_shadow_smoke.exe *> $log
        $code = $LASTEXITCODE
        Get-Content $log
        if ($code -ne 0 -or -not (Select-String -Path $log -SimpleMatch $case.marker -Quiet)) {
            throw "VGSF case failed: $($case.name), exit $code"
        }
    }
} finally {
    foreach ($flag in $flags) { [Environment]::SetEnvironmentVariable($flag, $old[$flag], 'Process') }
    Pop-Location
}
