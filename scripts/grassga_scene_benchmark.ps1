[CmdletBinding()]
param([string]$Out='artifacts/grassga_acceptance/scene', [int]$Warmup=8, [int]$Frames=16,
      [int]$Trials=3, [string[]]$Modes=@(), [string]$Exe='target/debug/grassga_scene_probe.exe')
$ErrorActionPreference='Stop'
if($Frames -lt 1 -or $Warmup -lt 2 -or $Trials -lt 1){throw 'Invalid measurement counts'}
$exePath=(Resolve-Path $Exe).Path
$outPath=[IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
$null=New-Item -ItemType Directory -Force $outPath
$files=@($exePath,'assets/scenes/test_terrain.ges','assets/Grass/Grass_export_Mat.gmat','assets/Grass/SpeedTree.gsg','assets/Grass/Grass_export_Color.png','assets/textures/Grass_export/Grass_export_Color.png','assets/Grass/Grass_export.gem','assets/Grass/Grass_export_Normal.png')
$signature=@($files | ForEach-Object {(Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash})
$expected='A0A9BDD911F65DDCF9CDBA3E5E7097448AB8EFD6140377D3E6844E57E43CC5C7'
if($signature[4] -ne $expected -or $signature[5] -ne $expected){throw 'Expected identical authored/alias atlas content; input changed'}
if(@(Get-ChildItem Env:GRAPHON_*).Count -gt 0){throw 'For this production-graph test, start with no GRAPHON_* overrides'}
$manifest=for($k=0;$k -lt $files.Count;$k++){[PSCustomObject]@{path=$(if($k -eq 0){[IO.Path]::GetFileName($exePath)}else{$files[$k]});sha256=$signature[$k]}}
$manifest|Export-Csv -Encoding UTF8 -NoTypeInformation (Join-Path $outPath 'inputs.csv')
$env:GRASS_GA_FRAMES="$Frames";$env:GRASS_GA_WARMUP="$Warmup";$env:GRASS_GA_VRAM_HOLD='3'

for($t=0;$t -lt $Trials;$t++){
    if($Modes.Count){$run=$Modes}else{
        $cycle=@('bc7','ga12','ga24')
        $run=@(for($j=0;$j -lt 3;$j++){$cycle[($t+$j)%3]})
        if($t -eq 0){$run=@('ref','key')+$run}else{$run+=@('ref')}
    }
    foreach($mode in $run){
        if($mode -notin @('ref','key','bc7','ga12','ga24')){throw "Unknown mode: $mode"}
        for($k=0;$k -lt $files.Count;$k++){if((Get-FileHash -LiteralPath $files[$k] -Algorithm SHA256).Hash -ne $signature[$k]){throw "Input or binary changed during benchmark: $($files[$k])"}}
        $d=Join-Path $outPath "trial-$($t+1)-$mode"
        if(Test-Path (Join-Path $d 'stdout.log')){throw "Results already exist: $d"}
        $null=New-Item -ItemType Directory -Force $d
        $proc=Start-Process -FilePath $exePath -ArgumentList "$mode `"$d`"" -NoNewWindow -PassThru -RedirectStandardOutput (Join-Path $d 'stdout.log') -RedirectStandardError (Join-Path $d 'stderr.log')
        $nativeHandle=$proc.Handle # retain a Windows process handle until ExitCode has been read
        $rows=[Collections.Generic.List[object]]::new()
        $prefix="pid_$($proc.Id)_"
        $marker=Join-Path $d 'measuring.pid'
        while(-not $proc.HasExited){
            if(Test-Path $marker){
                try{
                    $phase=[IO.File]::ReadAllText((Join-Path $d "vram-phase.txt"))
                    $counter=Get-Counter @(("\GPU Process Memory("+$prefix+"*)\Dedicated Usage"),"\GPU Engine(*engtype_3D)\Utilization Percentage") -MaxSamples 1 -ErrorAction SilentlyContinue
                    # Only record the largest competing 3D engine, never window titles or other process IDs.
                    $other=@($counter.CounterSamples|Where-Object {$_.InstanceName -notlike ($prefix+"*") -and $_.Path -like "*\Utilization Percentage" -and $_.Status -in @(0,1)})
                    $otherMax=if($other.Count){[Math]::Round(($other|Measure-Object -Property CookedValue -Maximum).Maximum,3)}else{$null}
                    $matching=@($counter.CounterSamples|Where-Object {$_.Path -like "*\Dedicated Usage" -and $_.InstanceName.StartsWith($prefix) -and $_.Status -in @(0,1)})
                    if(-not (Test-Path $marker) -or $phase -ne [IO.File]::ReadAllText((Join-Path $d "vram-phase.txt"))){continue}
                    foreach($c in $matching){
                        $rows.Add([pscustomobject]@{utc=$counter.Timestamp.ToUniversalTime().ToString('o');pid=$proc.Id;phase=$phase;other_3d_peak_pct=$otherMax;instance=$c.InstanceName;dedicated_bytes=[int64]$c.CookedValue})
                    }
                }catch{ Add-Content (Join-Path $d 'counter-error.log') $_.Exception.Message }
            }
            Start-Sleep -Milliseconds 250
        }
        $proc.WaitForExit();$exitCode=$proc.ExitCode
        if($rows.Count){$rows|Export-Csv -NoTypeInformation -Encoding UTF8 (Join-Path $d 'wddm.csv')}
        if($null -eq $exitCode -or $exitCode -ne 0 -or -not (Test-Path (Join-Path $d 'frames.csv')) -or -not (Select-String -Quiet -Pattern '^COMPLETE mode=' -Path (Join-Path $d 'stdout.log'))){
            Get-Content (Join-Path $d 'stderr.log') -Tail 25
            throw "Probe failed: $d (exit $exitCode)"
        }
        Write-Output "completed $d process=$($proc.Id) counter_samples=$($rows.Count)"
    }
}
