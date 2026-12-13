# Run after cargo build --locked -p graphon_app --bin alife_headless (Debug).
# Synthetic simulation only. No rendering, hardware counters or Play agents.
[CmdletBinding()]
param([string]$Binary = 'target/debug/alife_headless.exe')
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Push-Location $root
try {
    $exe = (Resolve-Path $Binary).Path
    $dir = 'artifacts/alife/' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff')
    New-Item -ItemType Directory -Path $dir | Out-Null
    $hash = (Get-FileHash $exe).Hash
    $meta = [ordered]@{
        revision = (git rev-parse HEAD)
        modified = @(git status --short -- crates)
        binary_sha256 = $hash
        cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
        seed = 42
        warmup = 300
        measured = 3000
        workers = @(1,2,4)
        max_work = 4096
        mode = 'headless synthetic static, serial / forced workers / adaptive CPU, no GPU'
        memory = 'max sampled process PeakWorkingSet64 bytes including initialization and checkpoint'
    }
    $meta | ConvertTo-Json | Set-Content "$dir/conditions.json" -Encoding utf8
    $summary = foreach ($size in 100,1000,10000,100000) {
        $baseline = $null
        foreach ($mode in 'serial','pool2','pool4','adaptive') {
            $workers = switch ($mode) { 'serial' { 1 } 'pool2' { 2 } default { 4 } }
            foreach ($run in 1..3) {
                $prefix = "$dir/$size-$mode-$run"
                $arguments = @('--agents',$size,'--ticks',3300,'--max-work',4096,'--seed',42,'--csv',"$prefix.csv",'--workers',$workers)
                if ($mode -eq 'adaptive') { $arguments += '--adaptive' }
                $process = Start-Process -FilePath $exe -ArgumentList $arguments -RedirectStandardOutput "$prefix.log" -RedirectStandardError "$prefix.err" -WindowStyle Hidden -PassThru
                $peak = $null
                try {
                    while (!$process.WaitForExit(5)) {
                        $process.Refresh()
                        if (!$process.HasExited -and $process.PeakWorkingSet64 -gt $peak) {
                            $peak = $process.PeakWorkingSet64
                        }
                    }
                    $process.WaitForExit()
                    if ($process.ExitCode -ne 0) { throw "Run failed, see $prefix.err" }
                } finally { $process.Dispose() }
                $result = Get-Content "$prefix.log" -Raw
                if ($result -notmatch 'fingerprint=([0-9a-f]+)') { throw "Missing fingerprint in $prefix.log" }
                $digest = $Matches[1]
                if ($baseline -and $digest -ne $baseline) { throw "Replay diverged for $size agents" }
                $baseline = $digest
                $data = @(Import-Csv "$prefix.csv" | Select-Object -Skip 300)
                if ($data.Count -ne 3000 -or $data[0].tick -ne 301 -or $data[-1].tick -ne 3300) {
                    throw "Incomplete samples in $prefix.csv"
                }
                $row = [ordered]@{ agents = $size; mode = $mode; run = $run; fingerprint = $digest; peak_ws_bytes = $peak }
                foreach ($metric in 'wall_us','core_us') {
                    $values = [long[]]$data.$metric
                    [array]::Sort($values)
                    foreach ($pct in 50,95,99) {
                        $row["${metric}_p$pct"] = $values[[math]::Floor(($values.Length-1)*$pct/100)]
                    }
                }
                foreach ($metric in 'due','deferred','oldest_due_age') {
                    $row["max_$metric"] = ($data | Measure-Object -Property $metric -Maximum).Maximum
                }
                [pscustomobject]$row
            }
        }
    }
    if ((Get-FileHash $exe).Hash -ne $hash) { throw 'Binary changed during measurement' }
    $summary | Export-Csv "$dir/summary.csv" -NoTypeInformation -Encoding utf8
    Write-Output "$dir/summary.csv"
} finally { Pop-Location }
