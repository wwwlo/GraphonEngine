# Run in a separate PowerShell from repo root. Only new output directories are accepted.
param([ValidateSet('smoke','quality','routes','life','timing','fast-timing','cornell-time','near','full','physical','transition','update-time')][string]$Stage='smoke',[string]$Match='*',[string]$Root='target/ambient-hybrid-acceptance',[string]$Exe='target/debug/ssrtgi_ycocg_bench.exe')
$ErrorActionPreference='Stop'
if(Get-Process graphon_app,ssrtgi_ycocg_bench,ambient-bench,ambient-fast,v2-acceptance -ErrorAction SilentlyContinue){throw 'Another renderer is active'}
[void](New-Item $Root -ItemType Directory -Force)
$src=Join-Path $Root 'settings.yaml'
if(!(Test-Path -LiteralPath $src)){Copy-Item -LiteralPath (Join-Path $env:APPDATA graphon/editor_settings.yaml) $src}
$data=[IO.File]::ReadAllText((Resolve-Path $src))
if($data -notmatch '(?m)^    ambient_cube: true\r?$'){throw 'Expected enabled Ambient Cube in source profile'}
function Profile([string]$name,[string]$data){
    $p=Join-Path $Root "$name.yaml"
    if(!(Test-Path -LiteralPath $p)){[IO.File]::WriteAllText((Join-Path $PWD $p),$data,[Text.UTF8Encoding]::new($false))}
    if([IO.File]::ReadAllText((Resolve-Path $p)) -cne $data){throw "Existing control profile differs: $p"}
    return $p
}
$off=Profile 'settings-ac-off' ($data -replace '(?m)^(    ambient_cube:) true','$1 false')
$near=Profile 'settings-near-64' ($data -replace '(?m)^(    ambient_cube_near:) [^\r\n]+','$1 64.0')
$hot=$data
foreach($k in @('GRAPHON_SSRTGI_HYBRID','GRAPHON_SDF_CLIPMAP')){
    $needle='(?m)^  '+[regex]::Escape($k)+':[^\r\n]*'
    $entry='  '+$k+': true'
    if($hot -match $needle){$hot=$hot -replace $needle,$entry}else{$hot=$hot -replace '(?m)^runtime:\r?$',('runtime:'+[Environment]::NewLine+$entry)}
}
$hot=Profile 'settings-start-both' $hot
function Case([string]$name,[string]$scene,[string]$mode,[int]$rays,[string]$hyb,[string]$clip,[string]$prefs,[int]$w,[int]$h,[int]$warm,[int]$samples,[hashtable]$opts) {
    if($name -notlike $Match){return}
    $out=Join-Path $Root $name
    if(Test-Path -LiteralPath $out){throw "New output required: $out"}
    foreach($e in @(Get-ChildItem Env: | Where-Object { $_.Name -match '^GRAPHON_(AMBIENT_BENCH|HYBRID_BENCH|GI_BENCH|CLIPMAP_BENCH|SSRTGI_AUDIT|SSRTGI_HYBRID|TERRAIN_BENCH_WAIT|SDF_CLIPMAP)' })){Remove-Item -LiteralPath ("Env:"+$e.Name)}
    $env:GRAPHON_SETTINGS='off';$env:GRAPHON_TERRAIN_SDF='0'
    $env:GRAPHON_AMBIENT_BENCH_STATUS='1';$env:GRAPHON_HYBRID_BENCH_STATUS='1'
    $env:GRAPHON_HYBRID_BENCH_COMPACT='1';$env:GRAPHON_GI_BENCH_SCENE="assets/scenes/$scene.ges"
    $env:RUST_LOG='warn,graphon_render::resources::ssrtgi_hybrid=info'
    if($hyb -ne ''){$env:GRAPHON_SSRTGI_HYBRID=$hyb};if($clip -ne ''){$env:GRAPHON_SDF_CLIPMAP=$clip}
    foreach($k in $opts.Keys){Set-Item -LiteralPath ("Env:"+$k) -Value $opts[$k]}
    Write-Output ("START {0:o} {1}" -f (Get-Date),$name)
    if($Stage -in @('timing','fast-timing','cornell-time','update-time')){
        if(Get-Process 'graphon_render-*',graphon_app,ssrtgi_ycocg_bench,ambient-smoke,ambient-bench,ambient-fast,v2-acceptance -ErrorAction SilentlyContinue){throw 'Another renderer/graphics test is active before clean timing'}
        $smi=Get-Command nvidia-smi -ErrorAction SilentlyContinue
        if($smi){& $smi.Source --query-gpu=timestamp,name,driver_version,pstate,clocks.gr,clocks.mem,temperature.gpu,power.draw,utilization.gpu --format=csv | Set-Content "$out-gpu-before.txt" -Encoding UTF8}
    }
    $ErrorActionPreference='Continue' # stderr from native process goes to a separate diagnostic log
    & $Exe $mode $prefs $out 4 $rays $w $h $warm $samples > "$out.stdout" 2> "$out.stderr"
    $exitCode=$LASTEXITCODE;$ErrorActionPreference='Stop'
    if($exitCode){Get-Content "$out.stderr" -Tail 18;throw "Exit $exitCode for $name"}
    if($Stage -in @('timing','fast-timing','cornell-time')){
        $phase=if($hyb -eq '0'){'Disabled'}elseif($clip -eq '1'){'Clipmap'}else{'Exact'}
        $cube=($hyb -eq '1' -and $prefs -ne $off).ToString()
        $bad=@(Import-Csv "$out/ambient-status.csv" | Where-Object { $_.period -eq 'sample' -and ($_.route -ne $phase -or $_.hybrid_ambient -ne $cube -or $_.update_planned -ne 'false') })
        if($bad.Count){throw "$name sampled the wrong/pending Ambient phase ($($bad.Count) frames)"}
        if($phase -eq 'Clipmap' -and @(Import-Csv "$out/hybrid-status.csv" | Where-Object { $_.phase -eq 'sample' -and [int]$_.clip_pages -ne 12288 }).Count){throw "$name sampled before full clipmap residency"}
    }
    if($Stage -in @('timing','fast-timing','cornell-time','update-time') -and $smi){
        & $smi.Source --query-gpu=timestamp,name,driver_version,pstate,clocks.gr,clocks.mem,temperature.gpu,power.draw,utilization.gpu --format=csv | Set-Content "$out-gpu-after.txt" -Encoding UTF8
    }
    Write-Output ("FINISH {0:o} {1}" -f (Get-Date),$name)
}
$c='directional_gi_cornell';$t='test_terrain';$rgb='ssrtgi';$yc='ssrtgi_ycocg'
function Readback([string]$phase,[string]$page,[bool]$arena=$false){
    return @{GRAPHON_HYBRID_BENCH_WARM_PHASE=$phase;GRAPHON_AMBIENT_BENCH_CAPTURE='1';GRAPHON_GI_BENCH_CUBE_READBACK='1';GRAPHON_HYBRID_BENCH_COMPACT='0';GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_AMBIENT_BENCH_ARENA=[int]$arena;GRAPHON_SSRTGI_AUDIT=$page}
}
if($Stage -eq 'smoke'){
    Case 'green-cornell-smoke' $c $yc 1 '1' '0' $src 320 180 260 4 (Readback 'exact' 'ambient-cube' $true)
}
if($Stage -eq 'quality'){
    foreach($scene in @($c,$t)){foreach($p in @('exact','clip')){
        if($scene -eq $c -and $p -eq 'clip'){continue}
        $name=if($scene -eq $c){'cornell'}else{'terrain'}
        $o=Readback $p 'ambient-cube' $true
        $warm=384;if($scene -eq $t){$o.GRAPHON_HYBRID_BENCH_PREFILL='1600';$warm=224}
        Case "quality-$name-$p" $scene $yc 8 '1' ([int]($p -eq 'clip')) $src 640 360 $warm 4 $o
    }}
}
if($Stage -eq 'routes'){
    foreach($scene in @($c,$t)){foreach($state in @('off','on')){
        $name=if($scene -eq $c){'cornell'}else{'terrain'};$p=if($scene -eq $c){'exact'}else{'clip'}
        $o=Readback $p 'ambient-hybrid-routes'
        $warm=384;if($scene -eq $t){$o.GRAPHON_HYBRID_BENCH_PREFILL='1600';$warm=224}
        $prefs=if($state -eq 'on'){$src}else{$off}
        Case "routes-$name-$state" $scene $yc 8 '1' ([int]($p -eq 'clip')) $prefs 640 360 $warm 4 $o
    }}
}
if($Stage -eq 'near'){
    foreach($scene in @($c,$t)){foreach($mode in @($rgb,$yc)){foreach($state in @('off','near64','near3')){
        $name=if($scene -eq $c){'cornell'}else{'terrain'};$p=if($scene -eq $c){'exact'}else{'clip'}
        $o=Readback $p 'off'
        $warm=384;if($scene -eq $t){$o.GRAPHON_HYBRID_BENCH_PREFILL='1600';$warm=224}
        $prefs=switch($state){'off'{$off};'near64'{$near};'near3'{$src}}
        Case "near-$name-$mode-$state" $scene $mode 8 '1' ([int]($p -eq 'clip')) $prefs 640 360 $warm 4 $o
    }}}
}
if($Stage -eq 'transition'){
    # Stored Cornell camera sees no surfaces inside 5m. Move only this fixture
    # forward in world space to populate all bands (not the published timing pose).
    foreach($page in @('ambient-cube','off','off-control')){
        $audit=if($page -eq 'off-control'){'off'}else{$page}
        $prefs=if($page -eq 'off-control'){$off}else{$src}
        $o=Readback 'exact' $audit; $o.GRAPHON_AMBIENT_BENCH_ADVANCE='4.2'
        Case "transition-cornell-$page" $c $yc 8 '1' '0' $prefs 640 360 384 4 $o
    }
}
if($Stage -eq 'life'){
    $o=Readback 'exact' 'ambient-cube';$o.GRAPHON_CLIPMAP_BENCH_PAN='2:0.03,4:1.0,12:192.0,18:0';$o.GRAPHON_GI_BENCH_CAPTURE='320,321,322,323,324,325,331,332,333,337,338,339,346,359'
    Case 'life-cornell-pan' $c $yc 1 '1' '0' $src 320 180 320 40 $o
    $o=Readback 'clip' 'ambient-cube';$o.GRAPHON_HYBRID_BENCH_PREFILL='1600';$o.GRAPHON_CLIPMAP_BENCH_OWNER='_Terrain.008';$o.GRAPHON_CLIPMAP_BENCH_EDIT='2:2,164:0';$o.GRAPHON_GI_BENCH_CAPTURE='224,225,226,228,256,282,336,387,388,389,420,452,515,543'
    Case 'life-terrain-edit-extended' $t $yc 1 '1' '1' $src 320 180 224 320 $o
    $o=Readback 'clip' 'ambient-cube';$o.GRAPHON_HYBRID_BENCH_PREFILL='1600';$o.GRAPHON_AMBIENT_BENCH_PREWARM_REGULAR='1';$o.GRAPHON_CLIPMAP_BENCH_SWITCH='2:0,12:1';$o.GRAPHON_AMBIENT_BENCH_SWITCH='32:0,42:1';$o.GRAPHON_HYBRID_BENCH_SWITCH='60:0,70:1';$o.GRAPHON_GI_BENCH_CAPTURE='224,225,226,227,235,236,255,256,265,266,283,284,293,294,312,351'
    Case 'life-terrain-switches-extended' $t $yc 1 '' '' $hot 320 180 224 128 $o
    $o=Readback 'clip' 'ambient-cube';$o.GRAPHON_HYBRID_BENCH_PREFILL='1600';$o.GRAPHON_CLIPMAP_BENCH_PAN='2:0.03,4:1.0,36:192.0,46:0';$o.GRAPHON_GI_BENCH_CAPTURE='224,225,226,227,228,229,242,259,260,261,269,270,271,303,351'
    Case 'life-terrain-pan' $t $yc 1 '1' '1' $src 320 180 224 128 $o
}
if($Stage -in @('timing','fast-timing','cornell-time')){
    $scene=if($Stage -eq 'cornell-time'){$c}else{$t};$prefix=if($scene -eq $t){'terrain'}else{'cornell'}
    $arms=if($Stage -eq 'fast-timing'){@('exactold-a','exactac-b','clipac-c','clipold-d','clipac-e','exactac-f')}elseif($scene -eq $t){@('legacy-a','exactold-b','clipold-c','exactac-d','clipac-e','clipac-f','exactac-g','clipold-h','exactold-i','legacy-j')}else{@('exactold-a','exactac-b','exactac-c','exactold-d')}
    foreach($arm in $arms){
        $useHybrid=[int]($arm -notlike 'legacy*');$useClip=[int]($arm -like 'clip*')
        $prefs=if($arm -like '*old*'){$off}else{$src}
        # No GPU readback/screenshot, no extra instrumentation during timed samples.
        $o=@{};$warm=384;if($scene -eq $t){$o.GRAPHON_HYBRID_BENCH_PREFILL='1600';$warm=224}
        Case "time-$prefix-$arm" $scene $yc 8 $useHybrid $useClip $prefs 2560 1440 $warm 128 $o
    }
}
if($Stage -eq 'full'){
    foreach($pg in @('ambient-cube','ambient-hybrid-routes')){
        $o=Readback 'clip' $pg;$o.GRAPHON_HYBRID_BENCH_PREFILL='1600'
        Case "full-terrain-$pg" $t $yc 8 '1' '1' $src 2560 1440 224 4 $o
    }
}
if($Stage -eq 'physical'){
    # Same frame/pose, audit disabled: the early sphere certificate is required
    # to leave real lighting, depth and final output (not only audit masks) intact.
    $o=Readback 'clip' 'off';$o.GRAPHON_HYBRID_BENCH_PREFILL='1600'
    Case 'physical-terrain-clip-1440' $t $yc 8 '1' '1' $src 2560 1440 224 4 $o
    $o=Readback 'exact' 'off'
    Case 'physical-cornell-exact' $c $yc 8 '1' '0' $src 640 360 384 4 $o
}
if($Stage -eq 'update-time'){
    # Separate clean measurement of scrolling / cold-after-teleport GPU updates.
    # Keep readbacks OFF; these timestamp samples must not enter the stationary A/B.
    foreach($p in @('exact','clip')){
        $o=@{GRAPHON_HYBRID_BENCH_PREFILL='1600';GRAPHON_CLIPMAP_BENCH_PAN='4:1,20:2,40:192,80:0'}
        Case "update-terrain-$p" $t $yc 8 '1' ([int]($p -eq 'clip')) $src 2560 1440 224 128 $o
    }
}
