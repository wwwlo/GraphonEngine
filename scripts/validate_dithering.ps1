$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$dir = Join-Path (Get-Location) 'artifacts/dithering-validation'
New-Item -ItemType Directory -Force $dir | Out-Null
function Run-Checked([string]$name, [string[]]$arguments) {
    $log = Join-Path $dir "$name.log"
    & cargo @arguments 2>&1 | Tee-Object -FilePath $log | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$name failed ($LASTEXITCODE)" }
}
$modes = @('GRAPHON_DITHER_CAMERA_SMOKE','GRAPHON_COMPLEMENTARY_ALPHA_SMOKE','GRAPHON_STRICT_GRAPH_SMOKE','GRAPHON_SIGNAL_ATROUS_SMOKE','GRAPHON_DITHER_DENSE_REFERENCE')
$previous = @{}
foreach ($mode in $modes) { $previous[$mode] = [Environment]::GetEnvironmentVariable($mode, 'Process') }
try {
    foreach ($mode in $modes) { [Environment]::SetEnvironmentVariable($mode, $null, 'Process') }
    Run-Checked 'shader-parse' @('test','-p','graphon_render','--lib','wgsl_shaders_parse')
    Run-Checked 'shader-examples' @('test','-p','graphon_render','--lib','shader_code::tests::repo_examples_validate')
    Run-Checked 'render-tests' @('test','-p','graphon_render','--lib')
    foreach ($mode in $modes[0..3]) {
        [Environment]::SetEnvironmentVariable($mode, '1', 'Process')
        Run-Checked $mode @('run','-p','graphon_app','--bin','hashed_alpha_smoke')
        [Environment]::SetEnvironmentVariable($mode, $null, 'Process')
    }
    $env:GRAPHON_DITHER_CAMERA_SMOKE = '1'
    $env:GRAPHON_DITHER_DENSE_REFERENCE = '1'
    Run-Checked 'dense-reference' @('run','-p','graphon_app','--bin','hashed_alpha_smoke')
    function Fingerprints([string]$name) {
        @(Select-String -Path (Join-Path $dir "$name.log") -Pattern 'DITHER_AB frame=\d+ hdr=[0-9a-f]+ coverage=[0-9a-f]+' | ForEach-Object { $_.Matches[0].Value })
    }
    $sparse = @(Fingerprints 'GRAPHON_DITHER_CAMERA_SMOKE')
    $dense = @(Fingerprints 'dense-reference')
    if ($sparse.Count -ne 6 -or $dense.Count -ne 6) { throw 'Expected six camera A/B fingerprints per run' }
    if (($sparse -join "`n") -ne ($dense -join "`n")) { throw 'Dense/sparse fingerprints differ; inspect logs for numerical or scene nondeterminism' }
    Write-Host "Dithering smoke checks and dense/sparse fingerprints passed: $dir"
} finally {
    foreach ($mode in $modes) { [Environment]::SetEnvironmentVariable($mode, $previous[$mode], 'Process') }
}
