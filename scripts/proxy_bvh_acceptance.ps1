param(
    [Parameter(Mandatory = $true)][string]$Out,
    [ValidateSet('performance', 'diagnostics', 'all')][string]$Mode = 'all',
    [string]$Probe = 'target/debug/transport_scene_probe.exe',
    [ValidateRange(3, 60)][int]$Warmup = 6,
    [ValidateRange(4, 60)][int]$Frames = 6
)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
$previous = @{}
$sanitized = $false

function Set-ProbeEnv([string]$Name, $Value) {
    if ($null -eq $Value -or $Value -eq '') {
        Remove-Item -LiteralPath ("Env:" + $Name) -ErrorAction SilentlyContinue
    } else {
        [Environment]::SetEnvironmentVariable($Name, $Value, 'Process')
    }
}

function Run-Probe(
    [string]$Tag, [bool]$Near, [bool]$Sah, [long]$ProfilePairs,
    [string]$Audit = '', [bool]$Images = $false
) {
    $dir = Join-Path $Out $Tag
    Set-ProbeEnv 'GRAPHON_PROXY_BVH_NEAR_FIRST' $(if ($Near) {'1'} else {$null})
    Set-ProbeEnv 'GRAPHON_PROXY_BVH_SAH' $(if ($Sah) {'1'} else {$null})
    Set-ProbeEnv 'GRAPHON_WEBRAY_PROFILE' $(if ($ProfilePairs) {'1'} else {$null})
    Set-ProbeEnv 'GRAPHON_WEBRAY_PROXY_BREAKDOWN' $(if ($ProfilePairs -eq 54) {'1'} else {$null})
    Set-ProbeEnv 'GRAPHON_TRANSPORT_DIAGNOSTICS' $(if ($Audit -or $Images) {'1'} else {$null})
    Set-ProbeEnv 'GRAPHON_PATH_AUDIT' $(if ($Audit) {$Audit} else {$null})
    Set-ProbeEnv 'TRANSPORT_WARM' $(if ($Audit -or $Images) {'3'} else {"$Warmup"})
    Set-ProbeEnv 'TRANSPORT_FRAMES' $(if ($Audit -or $Images) {'4'} else {"$Frames"})

    Write-Host "PROXY_BVH_CASE $Tag"
    & $Probe terrain static $dir
    if ($LASTEXITCODE -ne 0) { throw "$Tag exited $LASTEXITCODE" }
    $manifest = Get-Content -Raw (Join-Path $dir 'manifest.txt')
    if ($manifest -notmatch 'backend:Proxy;' -or $manifest -notmatch 'internal=1280x720') {
        throw "$Tag changed the authored workload or backend"
    }
    $passes = Import-Csv (Join-Path $dir 'passes.csv')
    foreach ($row in (Import-Csv (Join-Path $dir 'frames.csv'))) {
        $framePasses = @($passes | Where-Object { $_.frame -eq $row.frame })
        if ($ProfilePairs -gt 0) {
            $count = @($framePasses | Where-Object { $_.pass.StartsWith('WebRay ') }).Count
            if ($count -ne $ProfilePairs) { throw "$Tag frame $($row.frame): $count expected $ProfilePairs stage pairs" }
        } elseif (@($framePasses | Where-Object { $_.pass -eq 'pathtrace trace' }).Count -ne 1) {
            throw "$Tag frame $($row.frame): missing unique fused trace"
        }
    }
}

try {
    $Probe = (Resolve-Path -LiteralPath $Probe).Path
    if (Get-Process -Name 'graphon','graphon_app','GraphonEngine','transport_scene_probe','cargo','rustc','link' -ErrorAction SilentlyContinue) {
        throw 'Close the competing editor/build/probe before using the GPU for these measurements.'
    }
    if (Test-Path -LiteralPath $Out) { throw "Use a fresh output directory: $Out" }
    New-Item -ItemType Directory -Path $Out | Out-Null
    (Get-FileHash -LiteralPath $Probe -Algorithm SHA256).Hash |
        Set-Content -Encoding ascii (Join-Path $Out 'probe.sha256')
    Get-ChildItem Env: | Where-Object Name -Match '^(GRAPHON_|TRANSPORT_|WGPU_)' | ForEach-Object {
        $previous[$_.Name] = $_.Value
    }
    $sanitized = $true
    foreach ($key in $previous.Keys) { Set-ProbeEnv $key $null }

    if ($Mode -in 'all','performance') {
        # Two balanced replications, followed by matched diagnostic replications.
        Run-Probe 'fused-median-1' $false $false 0
        Run-Probe 'fused-near-1' $true $false 0
        Run-Probe 'fused-sah-1' $false $true 0
        Run-Probe 'fused-sah-2' $false $true 0
        Run-Probe 'fused-near-2' $true $false 0
        Run-Probe 'fused-median-2' $false $false 0
        Run-Probe 'staged38-1' $false $false 38
        Run-Probe 'staged54-1' $false $false 54
        Run-Probe 'staged54-2' $false $false 54
        Run-Probe 'staged38-2' $false $false 38
    }
    if ($Mode -in 'all','diagnostics') {
        # Instrumented and image-readback submissions are not sample timings.
        foreach ($kind in 'median','near','sah') {
            $near = $kind -eq 'near'
            $sah = $kind -eq 'sah'
            Run-Probe "work-$kind" $near $sah 0 'work'
            Run-Probe "proxy-$kind" $near $sah 0 'proxy'
            Run-Probe "image-$kind" $near $sah 0 '' $true
        }
        Run-Probe 'image-staged38' $false $false 38 '' $true
        Run-Probe 'image-staged54' $false $false 54 '' $true
    }
} finally {
    if ($sanitized) {
        Get-ChildItem Env: | Where-Object Name -Match '^(GRAPHON_|TRANSPORT_|WGPU_)' | ForEach-Object {
            Set-ProbeEnv $_.Name $null
        }
        foreach ($key in $previous.Keys) { Set-ProbeEnv $key $previous[$key] }
    }
    Pop-Location
}
