#requires -Version 5.1
<#
GraphonEngine Forward P0 integration acceptance.
Run from an authorized existing master workspace via Desktop Commander:
  powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/forward_p0_validate.ps1
No clones, worktrees, checkouts, resets, or branch mutations are performed.
Each command has its own stdout/stderr log. Exit nonzero on any failed gate.
#>
[CmdletBinding()]
param(
    [ValidateRange(1,16)][int]$Jobs = 16,
    [ValidateRange(1,20)][int]$PixelStride = 4,
    [string]$GoldenDir = ""
)

$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)
$repo = (Get-Location).Path
$branch = (& git.exe branch --show-current).Trim()
if ($LASTEXITCODE -ne 0 -or $branch -ne 'master') {
    throw "P0 validation requires the authorized master workspace, found: '$branch'"
}
$sha = (& git.exe rev-parse HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $sha -notmatch '^[0-9a-f]{40}$') {
    throw 'Unable to identify exact Git commit'
}
$dirty = @(& git.exe status --porcelain --untracked-files=no)
if ($LASTEXITCODE -ne 0 -or $dirty.Count -gt 0) {
    throw 'Tracked files are dirty; build provenance would be ambiguous'
}
$cargoCmd = Get-Command cargo.exe -ErrorAction SilentlyContinue
if ($cargoCmd) {
    $cargo = $cargoCmd.Source
} else {
    $cargo = Join-Path $env:USERPROFILE '.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin\cargo.exe'
}
if (!(Test-Path -LiteralPath $cargo)) {
    throw "cargo.exe not found: $cargo"
}
# Cargo discovers external subcommands through PATH. On machines invoking
# cargo.exe directly from .rustup\toolchains\...\bin, cargo-fmt.exe can
# be present next to cargo.exe but missing from the original PATH.
$cargoBin = Split-Path -Parent $cargo
$rustupProxyBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path -LiteralPath $rustupProxyBin) {
    $env:PATH = "$cargoBin;$rustupProxyBin;$env:PATH"
} else {
    $env:PATH = "$cargoBin;$env:PATH"
}
$runId = (Get-Date -Format 'yyyyMMdd-HHmmss') + "-" + $sha.Substring(0,8)
$logs = Join-Path $repo ("artifacts/forward_p0_validation/" + $runId)
New-Item -ItemType Directory -Force -Path $logs | Out-Null
"commit=$sha" | Set-Content -Encoding utf8 -Path (Join-Path $logs 'provenance.txt')
"branch=master" | Add-Content -Path (Join-Path $logs 'provenance.txt')
"cwd=$repo" | Add-Content -Path (Join-Path $logs 'provenance.txt')
$results = New-Object System.Collections.Generic.List[string]

function Invoke-Verified {
    param([string]$Name, [string[]]$Arguments)
    $out = Join-Path $logs ($Name + '.out.log')
    $err = Join-Path $logs ($Name + '.err.log')
    Write-Host "[P0] $Name : cargo $($Arguments -join ' ')"
    $process = Start-Process -FilePath $cargo -ArgumentList $Arguments -WorkingDirectory $repo -NoNewWindow -Wait -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
    $results.Add("$Name=$($process.ExitCode)") | Out-Null
    if ($process.ExitCode -ne 0) {
        throw "$Name failed with exit code $($process.ExitCode); see $out and $err"
    }
    if ($Name.StartsWith('screenshot_')) {
        $errorText = Get-Content -LiteralPath $err -Raw -ErrorAction SilentlyContinue
        if ($errorText -match 'GRAPHON_SCENE.*демо-сцена') {
            throw "$Name silently loaded the demo fallback, not the integration scene"
        }
    }
}

# Verify cargo-fmt before the strict formatting gate. If only rustfmt is
# missing, install the component in the *same* toolchain used by cargo.exe;
# otherwise stop instead of silently skipping the P0 acceptance requirement.
function Ensure-CargoFmt {
    $probeOut = Join-Path $logs 'rustfmt_probe.out.log'
    $probeErr = Join-Path $logs 'rustfmt_probe.err.log'
    $probe = Start-Process -FilePath $cargo -ArgumentList @('fmt', '--version') -WorkingDirectory $repo -NoNewWindow -Wait -PassThru -RedirectStandardOutput $probeOut -RedirectStandardError $probeErr
    if ($probe.ExitCode -eq 0) {
        Write-Host "[P0] cargo fmt available: $((Get-Content $probeOut -Raw).Trim())"
        return
    }

    $details = Get-Content $probeErr -Raw -ErrorAction SilentlyContinue
    if ($details -notmatch '(?i)no such command.*fmt|rustfmt.*not installed|rustfmt.*is not installed') {
        throw "Cannot probe cargo fmt (exit $($probe.ExitCode)); see $probeErr"
    }

    $rustupCmd = Get-Command rustup.exe -ErrorAction SilentlyContinue
    $rustup = if ($rustupCmd) {
        $rustupCmd.Source
    } else {
        Join-Path $rustupProxyBin 'rustup.exe'
    }
    $installOut = Join-Path $logs 'rustfmt_install.out.log'
    $installErr = Join-Path $logs 'rustfmt_install.err.log'
    if (!(Test-Path -LiteralPath $rustup)) {
        "rustup.exe missing; install Rustup and run: rustup component add rustfmt" |
            Set-Content -Encoding utf8 -Path $installErr
        throw "cargo fmt unavailable and rustup.exe not found; see $installErr"
    }

    $args = @('component', 'add', 'rustfmt')
    # A direct rustup toolchain cargo binary must receive rustfmt in that
    # specific toolchain, not in an unrelated rustup default/override.
    if ($cargo -match '[\\/]toolchains[\\/]([^\\/]+)[\\/]bin[\\/]cargo\.exe
Invoke-Verified 'debug' @('build','--locked','--workspace','--jobs',"$Jobs")
Invoke-Verified 'release' @('build','--locked','--release','--workspace','--jobs',"$Jobs")
Invoke-Verified 'unit_full' @('test','--locked','--workspace','--jobs',"$Jobs")
Invoke-Verified 'unit_release' @('test','--locked','--release','--workspace','--jobs',"$Jobs")

# Live GPU A/B: existing renderer exercises Deferred/Forward permutations.
Invoke-Verified 'gpu_ssr_matrix' @('run','--locked','--release','-p','graphon_app','--bin','ssr_temporal_smoke')
$env:GRAPHON_GI_MATRIX = '1'
try {
    Invoke-Verified 'gpu_gi_matrix' @('run','--locked','--release','-p','graphon_app','--bin','gi_accum_smoke')
} finally {
    Remove-Item Env:\GRAPHON_GI_MATRIX -ErrorAction SilentlyContinue
}
Invoke-Verified 'gpu_async_compute' @('run','--locked','--release','-p','graphon_app','--bin','async_compute_smoke')
# Native async has dedicated ownership/fences. A native SKIP must be
# reported as missing hardware coverage rather than counting as PASS.
$originalBackend = $env:WGPU_BACKEND
$originalAsync = $env:GRAPHON_ASYNC_COMPUTE
$env:WGPU_BACKEND = 'vulkan'
$env:GRAPHON_ASYNC_COMPUTE = '1'
try {
    Invoke-Verified 'gpu_native_async' @('run','--locked','--release','-p','graphon_app','--bin','async_compute_smoke')
} finally {
    if ($null -eq $originalBackend) { Remove-Item Env:\WGPU_BACKEND -ErrorAction SilentlyContinue }
    else { $env:WGPU_BACKEND = $originalBackend }
    if ($null -eq $originalAsync) { Remove-Item Env:\GRAPHON_ASYNC_COMPUTE -ErrorAction SilentlyContinue }
    else { $env:GRAPHON_ASYNC_COMPUTE = $originalAsync }
}
$nativeOutput = (Get-Content (Join-Path $logs 'gpu_native_async.out.log') -Raw) +
    (Get-Content (Join-Path $logs 'gpu_native_async.err.log') -Raw)
if ($nativeOutput -match '(?i)native.*SKIP|SKIP.*native|no dedicated compute') {
    throw 'Dedicated Vulkan compute queue unavailable: native async cannot be accepted'
}
Invoke-Verified 'gpu_screen_indirect' @('run','--locked','--release','-p','graphon_app','--bin','screen_indirect_smoke')
# Separate coverage for static/dynamic geometry, alpha cutout, SG,
# two-sided cloth, multi-pass and particle depth/motion.
foreach ($smoke in @(
    'tess_smoke',
    'simulation_mesh_lod_gpu_smoke',
    'nla_smoke',
    'hashed_alpha_smoke',
    'sg_two_sided_smoke',
    'cloth_two_sided_smoke',
    'material_pass_smoke',
    'depth_fade_smoke',
    'vfx_smoke'
)) {
    Invoke-Verified ("gpu_" + $smoke) @('run','--locked','--release','-p','graphon_app','--bin',$smoke)
}
# Particle SG alpha-depth/velocity must be exercised with its dedicated
# depth_write and motion vectors A/B, not only the default particle shader.
$env:GRAPHON_PARTICLE_SG = '2'
try {
    Invoke-Verified 'gpu_particle_sg_depth_motion' @('run','--locked','--release','-p','graphon_app','--bin','vfx_smoke')
} finally {
    Remove-Item Env:\GRAPHON_PARTICLE_SG -ErrorAction SilentlyContinue
}

# The screenshot program supports a deterministic debug-view subset.
$env:GRAPHON_SCENE = 'assets/scenes/forward_p0_integration.ges'
$env:GRAPHON_VIEWS = '0,2,4,5,6,9,47'
$env:GRAPHON_WARMUP = '4'
$env:GRAPHON_TAA = '0'
$env:GRAPHON_GI_MODE = 'ssrtgi'
$env:GRAPHON_PT_FRAMES = '2'
function Capture-Case([string]$Name, [string]$Glass, [string]$GlassDepth) {
    $env:GRAPHON_GLASS = $Glass
    $env:GRAPHON_GLASS_DEPTH = $GlassDepth
    $started = (Get-Date).ToUniversalTime()
    Invoke-Verified ("screenshot_" + $Name) @('run','--locked','--release','-p','graphon_app','--bin','screenshot')
    $dest = Join-Path $logs $Name
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    # Only these requested views count: old artifacts may coexist in the
    # repository and must not be deleted or mistaken for new screenshots.
    foreach ($view in @('final','light_buffer','velocity','material_mask','depth','shadow_vis','shadow_atlas')) {
        $filename = "phase1_$view.png"
        $src = Join-Path (Join-Path $repo 'artifacts') $filename
        if (!(Test-Path -LiteralPath $src)) {
            throw "$Name missing requested diagnostic screenshot: $filename"
        }
        if ((Get-Item -LiteralPath $src).LastWriteTimeUtc -lt $started.AddSeconds(-1)) {
            throw "$Name reused a stale diagnostic image: $filename"
        }
        Copy-Item -LiteralPath $src -Destination (Join-Path $dest $filename)
    }
}
try {
    Capture-Case 'glass_on' '1' '1'
    Capture-Case 'glass_off' '0' '1'
    Capture-Case 'glass_no_depth' '1' '0'
} finally {
    foreach ($name in @('GRAPHON_SCENE','GRAPHON_VIEWS','GRAPHON_WARMUP','GRAPHON_TAA','GRAPHON_GI_MODE','GRAPHON_PT_FRAMES','GRAPHON_GLASS','GRAPHON_GLASS_DEPTH')) {
        Remove-Item -Path ("Env:\" + $name) -ErrorAction SilentlyContinue
    }
}

# Pixel-level invariants are not an artistic golden, but they prevent
# accidentally bypassing all glass, contaminating opaque HDR and depth gates.
Add-Type -AssemblyName System.Drawing
function Compare-Png([string]$A, [string]$B, [int]$Stride) {
    $one = [System.Drawing.Bitmap]::new($A)
    $two = [System.Drawing.Bitmap]::new($B)
    try {
        if ($one.Width -ne $two.Width -or $one.Height -ne $two.Height) {
            throw "Image size mismatch: $A vs $B"
        }
        [long]$sum = 0
        [long]$changed = 0
        [long]$samples = 0
        for ($y=0; $y -lt $one.Height; $y += $Stride) {
            for ($x=0; $x -lt $one.Width; $x += $Stride) {
                $c = $one.GetPixel($x,$y)
                $d = $two.GetPixel($x,$y)
                $delta = [Math]::Abs([int]$c.R-[int]$d.R) + [Math]::Abs([int]$c.G-[int]$d.G) + [Math]::Abs([int]$c.B-[int]$d.B)
                $sum += $delta
                if ($delta -ge 12) { $changed++ }
                $samples++
            }
        }
        [pscustomobject]@{
            Samples = $samples
            Changed = $changed
            MeanRgbError = [Math]::Round($sum / [double](3*$samples),4)
        }
    } finally {
        $one.Dispose()
        $two.Dispose()
    }
}
function Png([string]$Case, [string]$View) {
    return Join-Path (Join-Path $logs $Case) ("phase1_" + $View + ".png")
}
$glassDiff = Compare-Png (Png 'glass_on' 'final') (Png 'glass_off' 'final') $PixelStride
$depthDiff = Compare-Png (Png 'glass_on' 'depth') (Png 'glass_no_depth' 'depth') $PixelStride
$opaqueDiff = Compare-Png (Png 'glass_on' 'light_buffer') (Png 'glass_off' 'light_buffer') $PixelStride
$check = @(
    "Glass final ON/OFF: $($glassDiff | ConvertTo-Json -Compress)"
    "GlassDepth depth ON/OFF: $($depthDiff | ConvertTo-Json -Compress)"
    "Opaque LightBuffer glass ON/OFF: $($opaqueDiff | ConvertTo-Json -Compress)"
)
$check | Set-Content -Path (Join-Path $logs 'visual_ab.txt') -Encoding utf8
if ($glassDiff.Changed -lt 64) { throw 'Glass ON/OFF had no meaningful visible effect' }
if ($depthDiff.Changed -lt 64) { throw 'TransparentDepth ON/OFF had no visible depth effect' }
if ($opaqueDiff.Changed -gt 0) { throw 'Opaque HDR changed when only transparent glass was toggled' }

# Only compare a golden after the user has explicitly approved one.
# Never bless an unverified screenshot automatically.
if ($GoldenDir) {
    if (!(Test-Path -LiteralPath $GoldenDir)) { throw "Golden directory missing: $GoldenDir" }
    foreach ($case in @('glass_on','glass_off','glass_no_depth')) {
        foreach ($file in Get-ChildItem (Join-Path $logs $case) -Filter 'phase1_*.png') {
            $golden = Join-Path (Join-Path $GoldenDir $case) $file.Name
            if (!(Test-Path -LiteralPath $golden)) { throw "Golden missing: $golden" }
            $diff = Compare-Png $file.FullName $golden $PixelStride
            if ($diff.MeanRgbError -gt 2.0) {
                throw "Visual regression: $case/$($file.Name) mean RGB error=$($diff.MeanRgbError)"
            }
        }
    }
}
$results | Set-Content -Path (Join-Path $logs 'summary.txt') -Encoding utf8
Write-Host "[P0] ALL GATES PASSED for $sha. Logs: $logs"
) {
        $args += @('--toolchain', $Matches[1])
    }
    Write-Host "[P0] rustfmt missing; installing via rustup $($args -join ' ')"
    $install = Start-Process -FilePath $rustup -ArgumentList $args -WorkingDirectory $repo -NoNewWindow -Wait -PassThru -RedirectStandardOutput $installOut -RedirectStandardError $installErr
    $results.Add("rustfmt_install=$($install.ExitCode)") | Out-Null
    if ($install.ExitCode -ne 0) {
        throw "rustfmt installation failed (exit $($install.ExitCode)); see $installOut and $installErr"
    }

    $recheckOut = Join-Path $logs 'rustfmt_recheck.out.log'
    $recheckErr = Join-Path $logs 'rustfmt_recheck.err.log'
    $recheck = Start-Process -FilePath $cargo -ArgumentList @('fmt', '--version') -WorkingDirectory $repo -NoNewWindow -Wait -PassThru -RedirectStandardOutput $recheckOut -RedirectStandardError $recheckErr
    if ($recheck.ExitCode -ne 0) {
        throw "rustfmt installed, but cargo fmt still unavailable; see $recheckErr. Check the toolchain bin directory on PATH."
    }
    Write-Host "[P0] cargo fmt ready: $((Get-Content $recheckOut -Raw).Trim())"
}

# Build/test gates. Test configuration and GPU driver stay in the machine logs.
Ensure-CargoFmt
Invoke-Verified 'format' @('fmt','--all','--','--check')
Invoke-Verified 'debug' @('build','--locked','--workspace','--jobs',"$Jobs")
Invoke-Verified 'release' @('build','--locked','--release','--workspace','--jobs',"$Jobs")
Invoke-Verified 'unit_full' @('test','--locked','--workspace','--jobs',"$Jobs")
Invoke-Verified 'unit_release' @('test','--locked','--release','--workspace','--jobs',"$Jobs")

# Live GPU A/B: existing renderer exercises Deferred/Forward permutations.
Invoke-Verified 'gpu_ssr_matrix' @('run','--locked','--release','-p','graphon_app','--bin','ssr_temporal_smoke')
$env:GRAPHON_GI_MATRIX = '1'
try {
    Invoke-Verified 'gpu_gi_matrix' @('run','--locked','--release','-p','graphon_app','--bin','gi_accum_smoke')
} finally {
    Remove-Item Env:\GRAPHON_GI_MATRIX -ErrorAction SilentlyContinue
}
Invoke-Verified 'gpu_async_compute' @('run','--locked','--release','-p','graphon_app','--bin','async_compute_smoke')
# Native async has dedicated ownership/fences. A native SKIP must be
# reported as missing hardware coverage rather than counting as PASS.
$originalBackend = $env:WGPU_BACKEND
$originalAsync = $env:GRAPHON_ASYNC_COMPUTE
$env:WGPU_BACKEND = 'vulkan'
$env:GRAPHON_ASYNC_COMPUTE = '1'
try {
    Invoke-Verified 'gpu_native_async' @('run','--locked','--release','-p','graphon_app','--bin','async_compute_smoke')
} finally {
    if ($null -eq $originalBackend) { Remove-Item Env:\WGPU_BACKEND -ErrorAction SilentlyContinue }
    else { $env:WGPU_BACKEND = $originalBackend }
    if ($null -eq $originalAsync) { Remove-Item Env:\GRAPHON_ASYNC_COMPUTE -ErrorAction SilentlyContinue }
    else { $env:GRAPHON_ASYNC_COMPUTE = $originalAsync }
}
$nativeOutput = (Get-Content (Join-Path $logs 'gpu_native_async.out.log') -Raw) +
    (Get-Content (Join-Path $logs 'gpu_native_async.err.log') -Raw)
if ($nativeOutput -match '(?i)native.*SKIP|SKIP.*native|no dedicated compute') {
    throw 'Dedicated Vulkan compute queue unavailable: native async cannot be accepted'
}
Invoke-Verified 'gpu_screen_indirect' @('run','--locked','--release','-p','graphon_app','--bin','screen_indirect_smoke')
# Separate coverage for static/dynamic geometry, alpha cutout, SG,
# two-sided cloth, multi-pass and particle depth/motion.
foreach ($smoke in @(
    'tess_smoke',
    'simulation_mesh_lod_gpu_smoke',
    'nla_smoke',
    'hashed_alpha_smoke',
    'sg_two_sided_smoke',
    'cloth_two_sided_smoke',
    'material_pass_smoke',
    'depth_fade_smoke',
    'vfx_smoke'
)) {
    Invoke-Verified ("gpu_" + $smoke) @('run','--locked','--release','-p','graphon_app','--bin',$smoke)
}
# Particle SG alpha-depth/velocity must be exercised with its dedicated
# depth_write and motion vectors A/B, not only the default particle shader.
$env:GRAPHON_PARTICLE_SG = '2'
try {
    Invoke-Verified 'gpu_particle_sg_depth_motion' @('run','--locked','--release','-p','graphon_app','--bin','vfx_smoke')
} finally {
    Remove-Item Env:\GRAPHON_PARTICLE_SG -ErrorAction SilentlyContinue
}

# The screenshot program supports a deterministic debug-view subset.
$env:GRAPHON_SCENE = 'assets/scenes/forward_p0_integration.ges'
$env:GRAPHON_VIEWS = '0,2,4,5,6,9,47'
$env:GRAPHON_WARMUP = '4'
$env:GRAPHON_TAA = '0'
$env:GRAPHON_GI_MODE = 'ssrtgi'
$env:GRAPHON_PT_FRAMES = '2'
function Capture-Case([string]$Name, [string]$Glass, [string]$GlassDepth) {
    $env:GRAPHON_GLASS = $Glass
    $env:GRAPHON_GLASS_DEPTH = $GlassDepth
    $started = (Get-Date).ToUniversalTime()
    Invoke-Verified ("screenshot_" + $Name) @('run','--locked','--release','-p','graphon_app','--bin','screenshot')
    $dest = Join-Path $logs $Name
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    # Only these requested views count: old artifacts may coexist in the
    # repository and must not be deleted or mistaken for new screenshots.
    foreach ($view in @('final','light_buffer','velocity','material_mask','depth','shadow_vis','shadow_atlas')) {
        $filename = "phase1_$view.png"
        $src = Join-Path (Join-Path $repo 'artifacts') $filename
        if (!(Test-Path -LiteralPath $src)) {
            throw "$Name missing requested diagnostic screenshot: $filename"
        }
        if ((Get-Item -LiteralPath $src).LastWriteTimeUtc -lt $started.AddSeconds(-1)) {
            throw "$Name reused a stale diagnostic image: $filename"
        }
        Copy-Item -LiteralPath $src -Destination (Join-Path $dest $filename)
    }
}
try {
    Capture-Case 'glass_on' '1' '1'
    Capture-Case 'glass_off' '0' '1'
    Capture-Case 'glass_no_depth' '1' '0'
} finally {
    foreach ($name in @('GRAPHON_SCENE','GRAPHON_VIEWS','GRAPHON_WARMUP','GRAPHON_TAA','GRAPHON_GI_MODE','GRAPHON_PT_FRAMES','GRAPHON_GLASS','GRAPHON_GLASS_DEPTH')) {
        Remove-Item -Path ("Env:\" + $name) -ErrorAction SilentlyContinue
    }
}

# Pixel-level invariants are not an artistic golden, but they prevent
# accidentally bypassing all glass, contaminating opaque HDR and depth gates.
Add-Type -AssemblyName System.Drawing
function Compare-Png([string]$A, [string]$B, [int]$Stride) {
    $one = [System.Drawing.Bitmap]::new($A)
    $two = [System.Drawing.Bitmap]::new($B)
    try {
        if ($one.Width -ne $two.Width -or $one.Height -ne $two.Height) {
            throw "Image size mismatch: $A vs $B"
        }
        [long]$sum = 0
        [long]$changed = 0
        [long]$samples = 0
        for ($y=0; $y -lt $one.Height; $y += $Stride) {
            for ($x=0; $x -lt $one.Width; $x += $Stride) {
                $c = $one.GetPixel($x,$y)
                $d = $two.GetPixel($x,$y)
                $delta = [Math]::Abs([int]$c.R-[int]$d.R) + [Math]::Abs([int]$c.G-[int]$d.G) + [Math]::Abs([int]$c.B-[int]$d.B)
                $sum += $delta
                if ($delta -ge 12) { $changed++ }
                $samples++
            }
        }
        [pscustomobject]@{
            Samples = $samples
            Changed = $changed
            MeanRgbError = [Math]::Round($sum / [double](3*$samples),4)
        }
    } finally {
        $one.Dispose()
        $two.Dispose()
    }
}
function Png([string]$Case, [string]$View) {
    return Join-Path (Join-Path $logs $Case) ("phase1_" + $View + ".png")
}
$glassDiff = Compare-Png (Png 'glass_on' 'final') (Png 'glass_off' 'final') $PixelStride
$depthDiff = Compare-Png (Png 'glass_on' 'depth') (Png 'glass_no_depth' 'depth') $PixelStride
$opaqueDiff = Compare-Png (Png 'glass_on' 'light_buffer') (Png 'glass_off' 'light_buffer') $PixelStride
$check = @(
    "Glass final ON/OFF: $($glassDiff | ConvertTo-Json -Compress)"
    "GlassDepth depth ON/OFF: $($depthDiff | ConvertTo-Json -Compress)"
    "Opaque LightBuffer glass ON/OFF: $($opaqueDiff | ConvertTo-Json -Compress)"
)
$check | Set-Content -Path (Join-Path $logs 'visual_ab.txt') -Encoding utf8
if ($glassDiff.Changed -lt 64) { throw 'Glass ON/OFF had no meaningful visible effect' }
if ($depthDiff.Changed -lt 64) { throw 'TransparentDepth ON/OFF had no visible depth effect' }
if ($opaqueDiff.Changed -gt 0) { throw 'Opaque HDR changed when only transparent glass was toggled' }

# Only compare a golden after the user has explicitly approved one.
# Never bless an unverified screenshot automatically.
if ($GoldenDir) {
    if (!(Test-Path -LiteralPath $GoldenDir)) { throw "Golden directory missing: $GoldenDir" }
    foreach ($case in @('glass_on','glass_off','glass_no_depth')) {
        foreach ($file in Get-ChildItem (Join-Path $logs $case) -Filter 'phase1_*.png') {
            $golden = Join-Path (Join-Path $GoldenDir $case) $file.Name
            if (!(Test-Path -LiteralPath $golden)) { throw "Golden missing: $golden" }
            $diff = Compare-Png $file.FullName $golden $PixelStride
            if ($diff.MeanRgbError -gt 2.0) {
                throw "Visual regression: $case/$($file.Name) mean RGB error=$($diff.MeanRgbError)"
            }
        }
    }
}
$results | Set-Content -Path (Join-Path $logs 'summary.txt') -Encoding utf8
Write-Host "[P0] ALL GATES PASSED for $sha. Logs: $logs"
