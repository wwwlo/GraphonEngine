param([switch]$Performance, [switch]$Native)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$dir = Join-Path (Get-Location) 'artifacts/dithering-validation'
New-Item -ItemType Directory -Force $dir | Out-Null
function Run-Checked([string]$name, [string[]]$arguments) {
    $log = Join-Path $dir "$name.log"
    # Windows PowerShell can wrap native stderr (including compiler warnings)
    # in ErrorRecords. Judge native success by its exit code, not stderr.
    $ErrorActionPreference = 'Continue'
    & cargo @arguments 2>&1 | Tee-Object -FilePath $log | Out-Host
    $code = $LASTEXITCODE
    if ($code -ne 0) { throw "$name failed ($code)" }
}
$modes = @('GRAPHON_DITHER_CAMERA_SMOKE','GRAPHON_COMPLEMENTARY_ALPHA_SMOKE','GRAPHON_STRICT_GRAPH_SMOKE','GRAPHON_SIGNAL_ATROUS_SMOKE','GRAPHON_DITHER_DENSE_REFERENCE','GRAPHON_DITHER_PERF','GRAPHON_DITHER_SIZE','GRAPHON_DITHER_ASYNC','GRAPHON_DITHER_NATIVE_SPARSE')
$previous = @{}
$previousPath = $env:PATH
foreach ($mode in $modes) { $previous[$mode] = [Environment]::GetEnvironmentVariable($mode, 'Process') }
try {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        $bin = Join-Path $env:USERPROFILE '.rustup/toolchains/stable-x86_64-pc-windows-msvc/bin'
        if (-not (Test-Path (Join-Path $bin 'cargo.exe'))) {
            throw 'cargo not found; add the Rust toolchain to PATH'
        }
        $env:PATH = "$bin;$env:PATH"
    }
    foreach ($mode in $modes) { [Environment]::SetEnvironmentVariable($mode, $null, 'Process') }
    Run-Checked 'shader-parse' @('test','-p','graphon_render','--lib','wgsl_shaders_parse')
    Run-Checked 'shader-examples' @('test','-p','graphon_render','--lib','shader_code::tests::repo_examples_validate')
    Run-Checked 'render-tests' @('test','-p','graphon_render','--lib')
    Run-Checked 'inspector-guard' @('test','-p','graphon_app','--lib','ui_lang_section_visible_headless_both_variants')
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
    if ($Native) {
        Remove-Item Env:GRAPHON_DITHER_DENSE_REFERENCE -ErrorAction SilentlyContinue
        $env:GRAPHON_DITHER_ASYNC = '1'
        foreach ($variant in @('native','native-sparse')) {
            if ($variant -eq 'native-sparse') { $env:GRAPHON_DITHER_NATIVE_SPARSE = '1' }
            Run-Checked $variant @('run','-p','graphon_app','--bin','hashed_alpha_smoke')
            $result = @(Fingerprints $variant)
            if ($result.Count -ne 6 -or ($result -join "`n") -ne ($sparse -join "`n")) {
                throw "$variant camera fingerprints differ from graphics sparse"
            }
        }
        Remove-Item Env:GRAPHON_DITHER_ASYNC,Env:GRAPHON_DITHER_NATIVE_SPARSE -ErrorAction SilentlyContinue
    }
    if ($Performance) {
        Remove-Item Env:GRAPHON_DITHER_CAMERA_SMOKE -ErrorAction SilentlyContinue
        $env:GRAPHON_DITHER_PERF = '1'
        $variants = @('sparse','dense')
        if ($Native) { $variants += @('native','native-sparse') }
        foreach ($size in @('1280x720','1920x1080','2560x1440','3840x2160')) {
            $env:GRAPHON_DITHER_SIZE = $size
            foreach ($variant in $variants) {
                Remove-Item Env:GRAPHON_DITHER_ASYNC,Env:GRAPHON_DITHER_NATIVE_SPARSE -ErrorAction SilentlyContinue
                if ($variant.StartsWith('native')) { $env:GRAPHON_DITHER_ASYNC = '1' }
                if ($variant -eq 'native-sparse') { $env:GRAPHON_DITHER_NATIVE_SPARSE = '1' }
                if ($variant -eq 'dense') {
                    $env:GRAPHON_DITHER_DENSE_REFERENCE = '1'
                } else {
                    Remove-Item Env:GRAPHON_DITHER_DENSE_REFERENCE -ErrorAction SilentlyContinue
                }
                Run-Checked "perf-${size}-${variant}" @('run','-p','graphon_app','--bin','hashed_alpha_smoke')
            }
        }
    }
} finally {
    $env:PATH = $previousPath
    foreach ($mode in $modes) { [Environment]::SetEnvironmentVariable($mode, $previous[$mode], 'Process') }
}
