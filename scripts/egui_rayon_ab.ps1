# Run the ignored CPU test against an isolated copy of the project. No cargo,
# global environment edits, window, GPU or writes to developer assets.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$TestExe,
    [Parameter(Mandatory)][string]$Fixture,
    [Parameter(Mandatory)][string]$OutputDir,
    [int[]]$Workers = @(2, 4, 0), # zero = automatic size
    [int[]]$Pressure = @(0, 4)
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $TestExe).Path
$dir = (Resolve-Path -LiteralPath $Fixture).Path
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
if ($dir -eq $repo -or $dir.StartsWith($repo + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Use an isolated project outside the checkout.'
}
$scene = Join-Path $dir 'assets/scenes/test_terrain.ges'
if (!(Test-Path -LiteralPath $scene -PathType Leaf)) { throw "Missing $scene" }
$out = [IO.Path]::GetFullPath($OutputDir)
if ($out -eq $repo -or $out.StartsWith($repo + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Use a separate output directory outside the checkout.'
}
New-Item -ItemType Directory -Force $out | Out-Null
$utc = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssfffZ')
$hash = (Get-FileHash -LiteralPath $scene).Hash
$summary = [Collections.Generic.List[string]]::new()
$summary.Add('case,workers,busy_threads,rayon,shapes,vertices,pairs,p50_ms,p95_ms,p99_ms')
foreach ($p in $Pressure) {
    foreach ($t in $Workers) {
        if ($p -lt 0 -or $p -gt 32 -or $t -lt 0 -or $t -gt 64) { throw 'Invalid thread count' }
        $log = Join-Path $out "ab-$utc-w$t-p$p.log"
        $pi = New-Object System.Diagnostics.ProcessStartInfo
        $pi.FileName = $exe
        $pi.WorkingDirectory = $dir
        $pi.UseShellExecute = $false
        $pi.CreateNoWindow = $true
        $pi.RedirectStandardOutput = $true
        $pi.RedirectStandardError = $true
        $pi.Arguments = 'editor::tessellation::tests::terrain_editor_tessellation_ab --ignored --exact --nocapture --test-threads=1'
        $pi.EnvironmentVariables['GRAPHON_SETTINGS'] = 'off'
        $pi.EnvironmentVariables['GRAPHON_PROJECT'] = (Join-Path $dir 'project.gproj')
        $pi.EnvironmentVariables['APPDATA'] = (Join-Path $out 'roaming')
        $pi.EnvironmentVariables['LOCALAPPDATA'] = (Join-Path $out 'local')
        $pi.EnvironmentVariables['RUST_MIN_STACK'] = '16777216'
        $pi.EnvironmentVariables['GRAPHON_BENCH_BUSY_THREADS'] = "$p"
        if ($t) { $pi.EnvironmentVariables['RAYON_NUM_THREADS'] = "$t" }
        else { $pi.EnvironmentVariables.Remove('RAYON_NUM_THREADS') }
        $child = [Diagnostics.Process]::Start($pi)
        try {
            $stdout = $child.StandardOutput.ReadToEndAsync()
            $stderr = $child.StandardError.ReadToEndAsync()
            $child.WaitForExit()
            $body = $stdout.GetAwaiter().GetResult()
            $err = $stderr.GetAwaiter().GetResult()
            [IO.File]::WriteAllText($log, "scene_sha256=$hash`r`n$body`r`n$err")
            # libtest prefixes the first sample with the test name.
            $samples = [regex]::Matches($body, 'SAMPLE,[^\r\n]+')
            $rows = [regex]::Matches($body, '(?m)^AB,([^\r\n]+)')
            if ($child.ExitCode -ne 0 -or $body -notmatch '1 passed' -or $rows.Count -ne 4 -or $samples.Count -ne 400) {
                throw "A/B failed or was filtered out; see $log"
            }
            foreach ($row in $rows) {
                $fields = $row.Groups[1].Value.Split(',')
                if ($fields.Count -ne 10 -or ($t -and [int]$fields[1] -ne $t) -or [int]$fields[2] -ne $p -or $fields[6] -ne '200') {
                    throw "Unexpected A/B conditions; see $log"
                }
                $summary.Add($row.Groups[1].Value)
                $row.Value
            }
        } finally { $child.Dispose() }
    }
}

if ((Get-FileHash -LiteralPath $scene).Hash -ne $hash) { throw 'Fixture scene changed during benchmark.' }
[IO.File]::WriteAllLines((Join-Path $out "summary-$utc.csv"), $summary)
