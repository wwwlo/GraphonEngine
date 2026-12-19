[CmdletBinding()]
param([ValidateSet('cornell','cornell-tri','cornell-volume','terrain')][string]$Scene='cornell',
      [ValidateSet('static','light','sky','occluder','cut','medium','thick','zero','dynamic','shadow','overlap')][string]$Change='static',
      [ValidateSet('gi','visibility','volume','combined')][string]$Feature='gi',
      [Parameter(Mandatory)][string]$Out,[switch]$Diagnostics,[int]$Warmup=8,
      [int]$Frames=16,[int]$Trials=3,[string]$Exe='target/debug/transport_scene_probe.exe')
$ErrorActionPreference='Stop'
if($Warmup -lt 3 -or $Frames -lt 4 -or $Trials -lt 1){throw 'Invalid measurement counts'}
if(@(Get-ChildItem Env:GRAPHON_*).Count -or @(Get-ChildItem Env:TRANSPORT_*).Count){throw 'Clear inherited GRAPHON_* and TRANSPORT_* overrides before paired runs'}
if(Test-Path $Out){throw 'Existing output directory; refusing to overwrite evidence'}
$exePath=(Resolve-Path $Exe).Path
$base=(New-Item $Out -ItemType Directory).FullName
$ges=if($Scene -eq 'terrain'){'assets/scenes/test_terrain.ges'}else{'assets/scenes/directional_gi_cornell.ges'}
$inputs=@($exePath,$ges,'Cargo.lock')+@(Get-ChildItem shaders -Filter '*.wgsl' -Recurse|Sort-Object FullName|ForEach-Object {$_.FullName})
# Preserve named input signatures for replay, not only an anonymous combined hash.
$inputs | ForEach-Object { [pscustomobject]@{path=$_;sha256=(Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash} } | Export-Csv "$base/inputs.csv" -NoTypeInformation -Encoding UTF8
function signature {($inputs | ForEach-Object {(Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash}) -join ' '}
$start=signature
$start|Out-File -Encoding ascii "$base/inputs.sha256"
git rev-parse HEAD |Out-File -Encoding ascii "$base/git-head.txt"
git status --porcelain --untracked-files=normal | Out-File -Encoding utf8 "$base/git-status.txt"
$env:TRANSPORT_WARM="$Warmup";$env:TRANSPORT_FRAMES="$Frames"
$env:GRAPHON_TRANSPORT_DIAGNOSTICS=$(if($Diagnostics){'1'}else{'0'})
$env:TRANSPORT_RESIDENCY_HOLD=$(if($Diagnostics){'0'}else{'3'})
for($trial=1;$trial -le $Trials;$trial++){
  $order=if($trial%2 -eq 1){@(0,1)}else{@(1,0)}
  foreach($mode in $order){
    if((signature) -ne $start){throw 'Executable or authored inputs changed during measurement'}
    $env:GRAPHON_TRANSPORT_REUSE=$(if($Feature -in @('gi','combined')){"$mode"}else{'0'})
    $env:GRAPHON_VOLUME_TRANSPORT_REUSE=$(if($Feature -in @('volume','combined')){"$mode"}else{'0'})
    $env:GRAPHON_RT_SEGMENT_MASKS=$(if($Feature -in @('visibility','combined')){"$mode"}else{'0'})
    $tag="trial-$trial-mode-$mode";$d=Join-Path $base $tag
    $p=Start-Process -FilePath $exePath -ArgumentList "$Scene $Change `"$d`"" -PassThru -NoNewWindow -RedirectStandardOutput "$base/$tag.stdout.log" -RedirectStandardError "$base/$tag.stderr.log"
    $handle=$p.Handle;$rows=[Collections.Generic.List[object]]::new()
    $marker=Join-Path $d 'resident.pid'
    while(-not $p.HasExited){
      if(Test-Path $marker){try{
        $prefix="pid_$($p.Id)_"
        $samples=(Get-Counter ("\GPU Process Memory("+$prefix+"*)\Dedicated Usage") -MaxSamples 1 -ErrorAction Stop).CounterSamples
        if(Test-Path $marker){foreach($c in $samples){if($c.InstanceName.StartsWith($prefix) -and $c.Status -in @(0,1)){$rows.Add([pscustomobject]@{utc=$c.Timestamp.ToUniversalTime().ToString('o');instance=$c.InstanceName;dedicated_bytes=[int64]$c.CookedValue})}}}
      }catch{ $_.Exception.Message|Add-Content "$base/$tag.wddm-errors.log" }}
      Start-Sleep -Milliseconds 100
    }
    $p.WaitForExit();if($p.ExitCode -ne 0 -or -not(Test-Path "$d/manifest.txt")){Get-Content "$base/$tag.stderr.log" -Tail 35;throw "$tag failed: $($p.ExitCode)"}
    if($rows.Count){$rows|Export-Csv -Encoding utf8 -NoTypeInformation "$d/wddm.csv"}
    Write-Output "completed $tag $Scene $Change $Feature samples=$Frames wddm=$($rows.Count)"
  }
}
