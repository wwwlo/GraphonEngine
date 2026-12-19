[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Settings,
    [Parameter(Mandatory)][string]$Out,
    [string]$Probe = 'target/debug/transport_scene_probe.exe',
    [ValidateSet('median','sah','threaded','sah-threaded','vector-box','threaded-vector-box')][string[]]$Modes = @('median','sah'),
    [ValidateRange(3,256)][int]$Warmup = 24,
    [ValidateRange(4,512)][int]$Frames = 64,
    [ValidateRange(1,12)][int]$Trials = 3,
    [switch]$Capture,
    [switch]$Cut,
    [switch]$Audit
)
$ErrorActionPreference = 'Stop'
if ($Cut -and -not $Capture) { throw 'Cuts require -Capture.' }
if ($Audit -and ($Capture -or $Cut)) { throw 'Run -Audit separately from quality capture.' }
$settingsPath = (Resolve-Path -LiteralPath $Settings).Path
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$probePath = (Resolve-Path -LiteralPath $Probe).Path
$root = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
if (Test-Path -LiteralPath $root) { throw 'Use an unused output directory.' }
$null = New-Item -ItemType Directory -Path $root -Force
$envOverrides = @{
    GRAPHON_SETTINGS = $settingsPath
    WGPU_BACKEND = 'vulkan'
    TRANSPORT_W = '2560'
    TRANSPORT_H = '1440'
    TRANSPORT_WARM = [string]$Warmup
    TRANSPORT_FRAMES = [string]$Frames
    TRANSPORT_PROFILER_CSV = $null
    GRAPHON_TRANSPORT_DIAGNOSTICS = $null
    GRAPHON_HARDWARE_RT = $null
    GRAPHON_PROXY_BVH_NEAR_FIRST = $null
    GRAPHON_PROXY_BVH_SAH = $null
    GRAPHON_PROXY_BVH_THREADED = $null
    GRAPHON_PROXY_BVH_VECTOR_BOX = $null
    GRAPHON_PATH_AUDIT = $null
    GRAPHON_SSRTGI_AUDIT = $null
    GRAPHON_CULL_PROFILE_DETAIL = $null
    TRANSPORT_CAMERA_PATH = $null
    TRANSPORT_PATH_REFERENCE = $null
    TRANSPORT_FRESH_PIVOT = $null
    TRANSPORT_RESIDENCY_HOLD = $null
}
function Set-ProbeEnv([string]$Name, [AllowNull()]$Value) {
    if ($null -eq $Value) {
        Remove-Item -LiteralPath "Env:$Name" -ErrorAction SilentlyContinue
    } else {
        Set-Item -LiteralPath "Env:$Name" -Value $Value
    }
}
$old = @{}
foreach ($key in $envOverrides.Keys) {
    $old[$key] = [Environment]::GetEnvironmentVariable($key,'Process')
    Set-ProbeEnv $key $envOverrides[$key]
}
Push-Location -LiteralPath $repo
try {
    for ($trial=0; $trial -lt $Trials; ++$trial) {
        # Rotate the same modes across repeats to balance cold/start-order bias.
        for ($offset=0; $offset -lt $Modes.Length; ++$offset) {
            $mode = $Modes[($trial + $offset) % $Modes.Length]
            Set-ProbeEnv GRAPHON_PROXY_BVH_SAH $(if ($mode -in @('sah','sah-threaded')) { '1' })
            Set-ProbeEnv GRAPHON_PROXY_BVH_THREADED $(if ($mode -in @('threaded','sah-threaded','threaded-vector-box')) { '1' })
            Set-ProbeEnv GRAPHON_PROXY_BVH_VECTOR_BOX $(if ($mode -in @('vector-box','threaded-vector-box')) { '1' })
            $pages = if ($Audit) { @('paths','closest','shadow') } else { @('off') }
            foreach ($page in $pages) {
                if (Get-Process -Name 'graphon_app','GraphonEngine','transport_scene_probe','cargo','rustc','link' -ErrorAction SilentlyContinue) {
                    throw 'A GraphonEngine editor, probe or build is already running. No processes were stopped.'
                }
                $case = Join-Path $root ('{0:D2}-{1}-{2}' -f $trial,$mode,$page)
                Set-ProbeEnv GRAPHON_SSRTGI_AUDIT $(if ($Audit) { $page })
                Set-ProbeEnv GRAPHON_TRANSPORT_DIAGNOSTICS $(if ($Audit -or $Capture) { '1' })
                $change = if ($Cut) { 'cut' } else { 'static' }
                Write-Host "SSRTGI $case"
                & $probePath terrain-ssrtgi-first $change $case *> "$case.log"
                if ($LASTEXITCODE -ne 0) { throw "Probe exit $LASTEXITCODE; see $case.log" }
                if (-not (Test-Path -LiteralPath (Join-Path $case 'manifest.txt'))) {
                    throw "Missing acceptance manifest at $case"
                }
            }
        }
    }
} finally {
    Pop-Location
    foreach ($key in $envOverrides.Keys) {
        Set-ProbeEnv $key $old[$key]
    }
}
