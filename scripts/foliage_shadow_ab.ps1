<#
Reproducible GPU shadow hierarchy ON/OFF or fused/legacy comparison.
Requires the existing shared-target scatter_perf_smoke.exe.
Example: powershell -NoProfile -File scripts/foliage_shadow_ab.ps1 -Frames 96 -Warmup 24 -Pairs 2
Compare fused versus legacy (same enabled hierarchy):
  powershell -NoProfile -File scripts/foliage_shadow_ab.ps1 -Compare fused -Frames 96 -Warmup 24 -Pairs 2 -Tag stage10
#>
[CmdletBinding()]
param(
    [ValidateRange(8, 2000)][int]$Frames = 96,
    [ValidateRange(8, 500)][int]$Warmup = 24,
    [ValidateSet('full','full_no_cull','quarter','sixteenth','no_scatter')][string]$Variant = 'full',
    [ValidateSet('bookmark1','bookmark2','bookmark3','orbit')][string]$Camera = 'bookmark1',
    [ValidateRange(1, 5)][int]$Pairs = 2,
    [ValidateSet('hierarchy','fused')][string]$Compare = 'hierarchy',
    [ValidatePattern('^[a-zA-Z0-9_-]+$')][string]$Tag = 'stage9'
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $root
$exe = Join-Path (Resolve-Path '..\..\GraphonEngine\target\debug').Path 'scatter_perf_smoke.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    throw 'Build scatter_perf_smoke in the shared Cargo target first.'
}
$out = Join-Path $root 'artifacts\scatter_perf'
$logs = Join-Path $root 'artifacts\foliage_gpu_logs'
[IO.Directory]::CreateDirectory($out) | Out-Null
[IO.Directory]::CreateDirectory($logs) | Out-Null
$env:GRAPHON_SCATTER_PERF_ONLY_VARIANT = $Variant
$env:GRAPHON_SCATTER_PERF_ONLY_CAMERA = $Camera
$env:GRAPHON_SCATTER_PERF_FRAMES = [string]$Frames
$env:GRAPHON_SCATTER_PERF_WARMUP = [string]$Warmup
$env:GRAPHON_GPU_TIMING = '1'
$env:GRAPHON_SCATTER_OS_LOG = '0'
$env:GRAPHON_SCATTER_ENCODE_LOG = '0'
$env:GRAPHON_FOLIAGE_GPU_CULL = '1'
$env:GRAPHON_FOLIAGE_GPU_STORAGE = '1'
$env:GRAPHON_FOLIAGE_DENSITY_LOD = '1'

$culture = [Globalization.CultureInfo]::InvariantCulture
function TimeValue($row, [string]$key) {
    $value = [double]::Parse($row.$key, $culture)
    if ([double]::IsNaN($value) -or [double]::IsInfinity($value) -or $value -lt 0.0) {
        throw "Invalid timestamp field $key"
    }
    return $value
}
function Quantile($values, [double]$fraction) {
    $sorted = @($values | Sort-Object)
    if ($sorted.Count -eq 0) { return [double]::NaN }
    $i = [int][Math]::Round(($sorted.Count - 1) * $fraction)
    return [double]$sorted[$i]
}
$results = [Collections.Generic.List[object]]::new()
for ($pair = 1; $pair -le $Pairs; $pair++) {
    # Two adjacent pairs use ABBA order to reduce thermal drift.
    $modes = if ($pair % 2 -eq 1) { @('on','off') } else { @('off','on') }
    foreach ($mode in $modes) {
        $env:GRAPHON_FOLIAGE_SHADOW_CULL = if ($Compare -eq 'fused' -or $mode -eq 'on') { '1' } else { '0' }
        $env:GRAPHON_FOLIAGE_SHADOW_FUSED = if ($Compare -eq 'fused' -and $mode -eq 'off') { '0' } else { '1' }
        $runTag = $Tag + '_' + $pair + '_' + $mode
        $env:GRAPHON_SCATTER_PERF_TAG = $runTag
        $log = Join-Path $logs ('shadow_ab_' + $runTag + '.log')
        # Relative executable path avoids cmd.exe quote-stripping on Unicode root paths.
        cmd.exe /d /c ('..\..\GraphonEngine\target\debug\scatter_perf_smoke.exe > "' + $log + '" 2>&1')
        if ($LASTEXITCODE -ne 0) {
            Get-Content -LiteralPath $log -Tail 30
            throw "Smoke failed for $runTag (exit $LASTEXITCODE)."
        }
        $jsonPath = Join-Path $out ('scatter_perf_' + $runTag + '.json')
        $json = Get-Content -Raw -LiteralPath $jsonPath | ConvertFrom-Json
        if (-not $json.gpu_timing) {
            throw "GPU TIMESTAMP_QUERY unavailable for $runTag; cannot compare CPU time as GPU time."
        }
        if ($json.runs.Count -ne 1 -or $json.runs[0].variant -ne $Variant -or $json.runs[0].camera -ne $Camera) {
            throw "Scene/camera mismatch in $runTag; refusing unpaired comparison."
        }
        $file = Join-Path $out ('shadow_gpu_' + $runTag + '.csv')
        $rows = @(Import-Csv -Delimiter ';' -LiteralPath $file)
        if ($rows.Count -ne $Frames) {
            throw "Expected $Frames measurements; got $($rows.Count) for $runTag."
        }
        # The GPU readback is asynchronous; skip the first four frames.
        $rows = @($rows | Select-Object -Skip 4)
        $valid = @($rows | Where-Object {
            (TimeValue $_ 'foliage_shadow_gpu_ms') -gt 0.0 -and
            (TimeValue $_ 'shadow_cull_gpu_ms') -gt 0.0
        })
        if ($valid.Count -lt [Math]::Floor($rows.Count * 0.7)) {
            throw "Insufficient valid GPU samples ($($valid.Count)/$($rows.Count)) for $runTag."
        }
        $h = @($valid | ForEach-Object { TimeValue $_ 'foliage_shadow_gpu_ms' })
        $c = @($valid | ForEach-Object { TimeValue $_ 'shadow_cull_gpu_ms' })
        $s = @($valid | ForEach-Object { TimeValue $_ 'shadow_csm_gpu_ms' })
        $selection = @($valid | ForEach-Object {
            (TimeValue $_ 'foliage_shadow_gpu_ms') + (TimeValue $_ 'shadow_cull_gpu_ms')
        })
        $item = [PSCustomObject]@{
            pair = $pair
            comparison = $Compare
            mode = $mode
            variant = $Variant
            camera = $Camera
            frames = $Frames
            valid_samples = $valid.Count
            foliage_hierarchy_p50_ms = Quantile $h 0.5
            foliage_hierarchy_p95_ms = Quantile $h 0.95
            shadow_cull_p50_ms = Quantile $c 0.5
            shadow_cull_p95_ms = Quantile $c 0.95
            shadow_csm_p50_ms = Quantile $s 0.5
            shadow_csm_p95_ms = Quantile $s 0.95
            shadow_selection_p50_ms = Quantile $selection 0.5
        }
        $results.Add($item)
        Write-Output $item
    }
}
$summary = Join-Path $out ('shadow_ab_' + $Tag + '_summary.csv')
$results | Export-Csv -Delimiter ';' -NoTypeInformation -Encoding UTF8 -LiteralPath $summary
Write-Output "Saved $summary"
Write-Output 'Interpretation: compare per-pair shadow_selection_p50_ms (hierarchy + cull) and shadow_csm_p50_ms. GPU time is not FPS.'
