# Reproducible RT validation matrix. Run from any directory (Windows).
[CmdletBinding()]
param(
    [ValidateSet('cpu','fixtures','hardware-query','proxy','software','gpu','native','native-gpu','lifecycle','native-lifecycle','pipelines','native-pipelines','bvh','sort','native-cpu-lifecycle','shared-deform','native-shared-deform','shared-deform-frame','native-shared-deform-frame','hlbvh','hlbvh-fixtures','hlbvh-gpu','hlbvh-native-gpu','wide4','wide8','wide4-fixtures','wide8-fixtures','wide4-gpu','wide8-gpu','wide8-cpu','wide8-native','wide8-shared','wide4-apv','wide8-apv','wavefront','wavefront-unsorted','wavefront-native','wavefront-wide8','wavefront-cpu')]
    [string[]]$Cases = @('cpu','fixtures','hardware-query','proxy','software','gpu','native','native-gpu','pipelines','native-pipelines','bvh','sort','native-lifecycle','native-cpu-lifecycle'),
    [ValidateRange(1,3600)][int]$TimeoutSeconds = 600,
    [switch]$AllowHardwareSkip
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$logs = Join-Path $root ('artifacts/rt-validation/' + (Get-Date -Format 'yyyy-MM-dd_HH-mm-ss-fff'))
New-Item -ItemType Directory -Force $logs | Out-Null
$flags = @('GRAPHON_TRIANGLE_GI','GRAPHON_GPU_BVH','GRAPHON_GPU_HLBVH','GRAPHON_RT_BVH_WIDTH','GRAPHON_RT_WAVEFRONT','GRAPHON_RT_RAY_SORT','GRAPHON_RT_WAVEFRONT_VALIDATE','GRAPHON_RT_TESS','GRAPHON_SHARED_DEFORM','GRAPHON_DEFORM_REBUILD_FRAME','GRAPHON_HARDWARE_RT','GRAPHON_RTAO','GRAPHON_RT_ASYNC','GRAPHON_RT_PREWARM','GRAPHON_ENCODE_THREADS','GRAPHON_PARALLEL_ENCODE','WGPU_BACKEND','RUST_BACKTRACE')
$saved = @{}
foreach ($flag in $flags) { $saved[$flag] = [Environment]::GetEnvironmentVariable($flag, 'Process') }
$oldPath = $env:PATH
$results = [System.Collections.Generic.List[object]]::new()

function Invoke-Check([string]$Name, [string]$Program, [string[]]$Arguments, [string]$PassMarker = '', [switch]$Hardware) {
    $out = Join-Path $logs "$Name.stdout.log"
    $err = Join-Path $logs "$Name.stderr.log"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Write-Host "[$Name] starting"
    $params = @{
        FilePath = $Program
        WorkingDirectory = $root
        RedirectStandardOutput = $out
        RedirectStandardError = $err
        NoNewWindow = $true
        PassThru = $true
    }
    if ($Arguments.Count -gt 0) { $params.ArgumentList = $Arguments }
    $process = Start-Process @params
    # Windows PowerShell loses ExitCode after exit unless the process handle is retained.
    $null = $process.Handle
    if (!$process.WaitForExit($TimeoutSeconds * 1000)) {
        # Only terminate this test and its subprocesses, never unrelated engine instances.
        & taskkill.exe /PID $process.Id /T /F | Out-Null
        $process.WaitForExit()
        $status = 'TIMEOUT'
        $exitCode = 124
    } else {
        $process.WaitForExit()
        $exitCode = $process.ExitCode
        if ($null -eq $exitCode) { throw "Cannot read exit code for $Name" }
        $status = if ($exitCode -eq 0) { 'PASS' } else { 'FAIL' }
        $stdout = Get-Content -LiteralPath $out -Raw
        if ($status -eq 'PASS' -and $Hardware -and $stdout -match '(?m)^SKIP:') {
            $status = 'SKIP'
        } elseif ($status -eq 'PASS' -and $Name.StartsWith('cpu-') -and $stdout -notmatch 'test result: ok\. [1-9][0-9]* passed') {
            $status = 'FAIL (no matching tests)'
        } elseif ($status -eq 'PASS' -and $PassMarker -and !($stdout -match [regex]::Escape($PassMarker))) {
            $status = 'FAIL (missing completion marker)'
        }
    }
    $timer.Stop()
    $results.Add([pscustomobject]@{
        case = $Name; status = $status; exit_code = $exitCode
        seconds = [math]::Round($timer.Elapsed.TotalSeconds, 2)
        stdout = $out; stderr = $err
    })
    $results | ConvertTo-Json -Depth 3 | Set-Content -Encoding UTF8 (Join-Path $logs 'summary.json')
    Write-Host "[$Name] $status ($exitCode, $([math]::Round($timer.Elapsed.TotalSeconds, 2))s)"
    return $status
}

try {
    Push-Location $root
    $cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
    if (!$cargo) {
        $toolchain = Join-Path $HOME '.rustup/toolchains/stable-x86_64-pc-windows-msvc/bin'
        $env:PATH = "$toolchain;$env:PATH"
        $cargo = Get-Command cargo.exe -ErrorAction Stop
    }
    git rev-parse HEAD | Set-Content -Encoding UTF8 (Join-Path $logs 'commit.txt')
    git status --short | Set-Content -Encoding UTF8 (Join-Path $logs 'worktree.txt')
    $env:WGPU_BACKEND = 'vulkan'
    $env:RUST_BACKTRACE = '1'
    $env:GRAPHON_ENCODE_THREADS = '1'
    $env:GRAPHON_PARALLEL_ENCODE = '0'
    $env:GRAPHON_RTAO = '0'
    $env:GRAPHON_RT_ASYNC = '1'
    $env:GRAPHON_RT_PREWARM = '0'
    $env:GRAPHON_TRIANGLE_GI = '0'
    $env:GRAPHON_GPU_BVH = '0'
    $env:GRAPHON_GPU_HLBVH = '0'
    $env:GRAPHON_RT_BVH_WIDTH = '2'
    $env:GRAPHON_RT_WAVEFRONT = '0'
    $env:GRAPHON_RT_RAY_SORT = '1'
    $env:GRAPHON_RT_WAVEFRONT_VALIDATE = '0'
    $env:GRAPHON_RT_TESS = '0'
    $env:GRAPHON_SHARED_DEFORM = '0'
    $env:GRAPHON_DEFORM_REBUILD_FRAME = '0'
    $env:GRAPHON_HARDWARE_RT = '0'
    $target = Join-Path $root 'target'
    # Quote target dir for Windows Start-Process command line.
    $targetArg = '"' + $target + '"'
    if ($Cases -contains 'cpu') {
        foreach ($filter in @('raytracing','triangle_scene','sah_partition','sah_static_cluster_cost_and_leaf_contract','wide_bvh','wavefront','wgsl_shaders_parse','rt_pipeline','rt_cache','sg_function_in_vertex_output','bgl_counts_match_snapshot','shared_vertex_shader_contract','displacement_frame_adjacency_and_shader','repo_examples_validate')) {
            $null = Invoke-Check "cpu-$filter" $cargo.Source @('test','--target-dir',$targetArg,'-p','graphon_render','--lib',$filter,'--','--test-threads=1') 'test result: ok.'
        }
    }
    $gpuCases = @($Cases | Where-Object { $_ -ne 'cpu' })
    if ($gpuCases.Count -gt 0) {
        $build = Invoke-Check 'debug-build' $cargo.Source @('build','--target-dir',$targetArg,'-p','graphon_app','--bin','directional_sh_trace_smoke','--bin','ray_query_hardware_smoke','--bin','probe_volume_smoke')
        if ($build -ne 'PASS') { throw 'Debug build failed; old binaries will not be run.' }
        $trace = Join-Path $target 'debug/directional_sh_trace_smoke.exe'
        $hardware = Join-Path $target 'debug/ray_query_hardware_smoke.exe'
        $apv = Join-Path $target 'debug/probe_volume_smoke.exe'
        foreach ($case in $gpuCases) {
            $env:GRAPHON_TRIANGLE_GI = if ($case -in @('software','gpu','native','native-gpu','lifecycle','native-lifecycle','native-cpu-lifecycle','pipelines','native-pipelines','shared-deform','native-shared-deform','shared-deform-frame','native-shared-deform-frame','hlbvh-gpu','hlbvh-native-gpu','wide4-gpu','wide8-gpu','wide8-cpu','wide8-native','wide8-shared','wavefront','wavefront-unsorted','wavefront-native','wavefront-wide8','wavefront-cpu')) {'1'} else {'0'}
            $env:GRAPHON_GPU_BVH = if ($case -in @('gpu','native-gpu','lifecycle','native-lifecycle','pipelines','native-pipelines','shared-deform','native-shared-deform','shared-deform-frame','native-shared-deform-frame','hlbvh-gpu','hlbvh-native-gpu','wide4-gpu','wide8-gpu','wide8-native','wide8-shared','wavefront','wavefront-unsorted','wavefront-native','wavefront-wide8')) {'1'} else {'0'}
            $env:GRAPHON_GPU_HLBVH = if ($case -in @('hlbvh','hlbvh-fixtures','hlbvh-gpu','hlbvh-native-gpu','wide4','wide8','wide4-fixtures','wide8-fixtures','wide4-gpu','wide8-gpu','wide8-native','wide8-shared','wide4-apv','wide8-apv','wavefront-wide8')) {'1'} else {'0'}
            $env:GRAPHON_RT_BVH_WIDTH = if ($case.StartsWith('wide4')) {'4'} elseif ($case.StartsWith('wide8') -or $case -eq 'wavefront-wide8') {'8'} else {'2'}
            $env:GRAPHON_RT_WAVEFRONT = if ($case.StartsWith('wavefront')) {'1'} else {'0'}
            $env:GRAPHON_RT_WAVEFRONT_VALIDATE = $env:GRAPHON_RT_WAVEFRONT
            $env:GRAPHON_RT_RAY_SORT = if ($case -eq 'wavefront-unsorted') {'0'} else {'1'}
            $env:GRAPHON_RT_TESS = $env:GRAPHON_GPU_BVH
            $env:GRAPHON_SHARED_DEFORM = if ($case -in @('shared-deform','native-shared-deform','shared-deform-frame','native-shared-deform-frame','wide8-shared')) {'1'} else {'0'}
            $env:GRAPHON_DEFORM_REBUILD_FRAME = if ($case -in @('shared-deform-frame','native-shared-deform-frame')) {'1'} else {'0'}
            $env:GRAPHON_HARDWARE_RT = if ($case -in @('native','native-gpu','native-lifecycle','native-cpu-lifecycle','native-pipelines','native-shared-deform','native-shared-deform-frame','hlbvh-native-gpu','wide8-native','wavefront-native')) {'1'} else {'0'}
            switch ($case) {
                'hardware-query' {
                    $null = Invoke-Check $case $hardware @() 'Hardware BLAS/TLAS query: 8/8 PASS' -Hardware
                }
                'sort' {
                    $null = Invoke-Check $case $trace @('--sort-only') 'GPU radix sort and BVH parity: PASS'
                }
                'bvh' {
                    $null = Invoke-Check $case $trace @('--bvh-only') 'GPU BVH topology, exact posed bounds, adaptive indirect rebuild: PASS'
                }
                { $_ -in @('hlbvh','wide4','wide8') } {
                    $null = Invoke-Check $case $trace @('--hlbvh-only') 'GPU HLBVH quality, topology and adaptive rebuild: PASS'
                }
                { $_ -in @('wide4-apv','wide8-apv') } {
                    $null = Invoke-Check $case $apv @()
                }
                { $_ -in @('fixtures','hlbvh-fixtures','wide4-fixtures','wide8-fixtures') } {
                    $null = Invoke-Check $case $trace @('--fixtures-only') 'RT numeric GPU fixtures: PASS'
                }
                { $_ -in @('pipelines','native-pipelines') } {
                    $null = Invoke-Check $case $trace @('--pipelines-only') 'RT lazy pipelines and prewarm: PASS'
                }
                { $_ -in @('lifecycle','native-lifecycle','native-cpu-lifecycle','shared-deform','native-shared-deform','shared-deform-frame','native-shared-deform-frame','wide8-shared') } {
                    $null = Invoke-Check $case $trace @('--lifecycle-only') 'RT scene lifecycle: PASS'
                }
                { $_.StartsWith('wavefront') } {
                    $null = Invoke-Check $case $trace @('--render-only') 'Wavefront raw sample parity: PASS'
                }
                default {
                    $null = Invoke-Check $case $trace @('--render-only') 'Directional SH trace + temporal + spatial + PBR + hybrid + Shader Graph GPU smoke: PASS'
                }
            }
        }
    }
} finally {
    Pop-Location
    foreach ($flag in $flags) { [Environment]::SetEnvironmentVariable($flag, $saved[$flag], 'Process') }
    $env:PATH = $oldPath
    Write-Host "RT validation logs: $logs"
}
$failed = @($results | Where-Object { $_.status -ne 'PASS' -and !($AllowHardwareSkip -and $_.status -eq 'SKIP') })
$results | Format-Table case,status,exit_code,seconds -AutoSize
if ($failed.Count -gt 0) { exit 1 }
exit 0
