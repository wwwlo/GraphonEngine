# Run from the repository root in an isolated PowerShell process. This never
# edits a scene/profile or starts the editor. Output directories must be new.
param(
    [ValidateSet('routes','colour','lifecycle','control','perf','perf1','filling','smoke','ready','motion','oracle','fullcache')]
    [string]$Stage='smoke',
    [string]$Match='*',
    [string]$Root='target/ssrtgi-hybrid-acceptance/acceptance',
    [string]$Exe='target/debug/ssrtgi_ycocg_bench.exe'
)
$ErrorActionPreference='Stop'
if(Get-Process graphon_app,ssrtgi_ycocg_bench -ErrorAction SilentlyContinue){throw 'Editor/benchmark running: A/B would not be isolated'}
[void](New-Item $Root -ItemType Directory -Force)
$base=Join-Path $Root 'settings.yaml'
if(!(Test-Path -LiteralPath $base)){ Copy-Item -LiteralPath (Join-Path $env:APPDATA 'graphon/editor_settings.yaml') -Destination $base }
$neutral=Join-Path $Root 'settings-cacheless.yaml'
$noFallback=Join-Path $Root 'settings-screen-only.yaml'
$data=[IO.File]::ReadAllText((Resolve-Path $base))
function New-Profile([string]$path,[string]$body){
    if(Test-Path -LiteralPath $path) {
        if([IO.File]::ReadAllText((Resolve-Path $path)) -cne $body){throw "Existing control profile differs: $path"}
    } else { [IO.File]::WriteAllText((Join-Path $PWD $path),$body,[Text.UTF8Encoding]::new($false)) }
}
$control=$data -replace '(?m)^(    world_cascade:) true','$1 false' -replace '(?m)^(    ambient_cube:) true','$1 false'
if($control -notmatch '(?m)^    world_cascade: false' -or $control -notmatch '(?m)^    ambient_cube: false'){throw 'Unrecognised source SSRTGI settings object'}
New-Profile $neutral $control
New-Profile $noFallback ($control -replace '(?m)^(    proxy_fallback:) true','$1 false')
# Warm-native lifecycle starts with compiled Exact/Clipmap programs, then toggles
# each setting live. This is separate from the honest first-enable/cold test.
$hotBoth=Join-Path $Root 'settings-native-warm.yaml'
$hot=$data
foreach($k in @('GRAPHON_SSRTGI_HYBRID','GRAPHON_SDF_CLIPMAP')){
    $existing="(?m)^  ${k}:.*$"
    if($hot -match $existing){$hot=$hot -replace $existing,"  ${k}: true"}
    else{$hot=$hot -replace '(?m)^runtime:\r?$',("runtime:"+[Environment]::NewLine+"  ${k}: true")}
}
New-Profile $hotBoth $hot
function Run([string]$name,[string]$scene,[string]$mode,[int]$rays,[string]$hyb,[int]$clip,[string]$prefs,[int]$w,[int]$h,[int]$warm,[int]$samples,[hashtable]$options) {
    if($name -notlike $Match){return}
    $clear=@('GRAPHON_SSRTGI_HYBRID','GRAPHON_SSRTGI_AUDIT','GRAPHON_TERRAIN_BENCH_WAIT','GRAPHON_GI_BENCH_CAPTURE','GRAPHON_GI_BENCH_PAN_STEP','GRAPHON_GI_BENCH_CUBE_READBACK','GRAPHON_HYBRID_BENCH_CAPTURE','GRAPHON_HYBRID_BENCH_HISTORY','GRAPHON_HYBRID_BENCH_PREFILL','GRAPHON_HYBRID_BENCH_SWITCH','GRAPHON_HYBRID_BENCH_WARM_PHASE','GRAPHON_CLIPMAP_BENCH_WAIT','GRAPHON_CLIPMAP_BENCH_CAPTURE','GRAPHON_CLIPMAP_BENCH_TIMESTAMPS','GRAPHON_CLIPMAP_BENCH_PAN','GRAPHON_CLIPMAP_BENCH_EDIT','GRAPHON_CLIPMAP_BENCH_SWITCH','GRAPHON_CLIPMAP_BENCH_OWNER','GRAPHON_CLIPMAP_BENCH_BUDGET')
    foreach($k in $clear){Remove-Item -LiteralPath "Env:$k" -ErrorAction SilentlyContinue}
    $env:RUST_LOG='warn,graphon_render::resources::ssrtgi_hybrid=info'
    $env:GRAPHON_SETTINGS='off'
    $env:GRAPHON_TERRAIN_SDF='0'
    if($clip -ge 0){$env:GRAPHON_SDF_CLIPMAP="$clip"}else{Remove-Item -LiteralPath Env:GRAPHON_SDF_CLIPMAP -ErrorAction SilentlyContinue}
    $env:GRAPHON_HYBRID_BENCH_STATUS='1'
    $env:GRAPHON_HYBRID_BENCH_COMPACT='1'
    if($hyb -ne ''){$env:GRAPHON_SSRTGI_HYBRID=$hyb}
    $env:GRAPHON_GI_BENCH_SCENE="assets/scenes/$scene.ges"
    if($hyb -eq '1' -and $prefs -ne $noFallback -and $mode -ne 'directional_sh' -and $Stage -notin @('perf','perf1','filling','lifecycle')){
        $env:GRAPHON_HYBRID_BENCH_WARM_PHASE=if($scene -eq 'test_terrain' -and $clip -eq 1){'clip'}else{'exact'}
    }
    foreach($k in $options.Keys){Set-Item -LiteralPath "Env:$k" -Value $options[$k]}
    if($Stage -in @('routes','colour','control')){$warm=96}
    $out=Join-Path $Root $name
    if(Test-Path -LiteralPath $out){throw "Existing output $out"}
    Write-Output ("START {0:o} {1}" -f (Get-Date),$name)
    & $Exe $mode $prefs $out 4 $rays $w $h $warm $samples *> "$out.log"
    if($LASTEXITCODE -ne 0){Get-Content "$out.log" -Tail 30;throw "benchmark failed: $name"}
    Write-Output ("COMPLETE {0:o} {1}" -f (Get-Date),$name)
}
$terrain='test_terrain'; $cornell='directional_gi_cornell'
if($Stage -eq 'smoke'){
    Run 'int-smoke' $terrain 'ssrtgi_ycocg' 1 '1' 0 $base 320 180 16 4 @{GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_SSRTGI_AUDIT='hybrid-routes'}
}
if($Stage -eq 'routes'){
    foreach($mode in @('ssrtgi','ssrtgi_ycocg')){foreach($r in @(1,8)){
        foreach($p in @('hybrid-routes','hybrid-results','hybrid-work')){
            Run "routes-$mode-$r-$p" $terrain $mode $r '1' 1 $neutral 640 360 28 4 @{GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_SSRTGI_AUDIT=$p}
        }
    }}
    foreach($p in @('hybrid-routes','hybrid-results')){
        Run "no-distance-$p" $terrain 'ssrtgi' 8 '1' 0 $noFallback 640 360 28 4 @{GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_SSRTGI_AUDIT=$p}
    }
}
if($Stage -eq 'colour'){
    foreach($mode in @('ssrtgi','ssrtgi_ycocg')){foreach($phase in @('legacy','exact','clip')){
        $hyb=if($phase -eq 'legacy'){'0'}else{'1'}; $clip=[int]($phase -eq 'clip')
        foreach($p in @('off','hybrid-routes')){
            Run "colour-$mode-$phase-$p" $terrain $mode 1 $hyb $clip $neutral 640 360 28 4 @{GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_SSRTGI_AUDIT=$p}
        }
    }}
}
# First enable on an uncompiled device: pending Legacy may span the entire short sequence.
# 'ready' separately verifies publication on a device with already compiled pipelines.
if($Stage -eq 'lifecycle'){
    foreach($mode in @('ssrtgi','ssrtgi_ycocg')){
        Run "life-$mode" $terrain $mode 1 '' 1 $base 640 360 24 96 @{
            GRAPHON_HYBRID_BENCH_SWITCH='2:1,84:0,89:1'; GRAPHON_HYBRID_BENCH_HISTORY='1';
            GRAPHON_CLIPMAP_BENCH_OWNER='_Terrain.008'; GRAPHON_CLIPMAP_BENCH_EDIT='12:2,48:0';
            GRAPHON_CLIPMAP_BENCH_PAN='65:0.03,66:0.06,67:0.09,68:0.12,71:8,77:0'}
    }
}
if($Stage -eq 'ready'){
    foreach($mode in @('ssrtgi','ssrtgi_ycocg')){
        Run "life-ready-$mode" $terrain $mode 1 '' 1 $hotBoth 640 360 64 96 @{
            GRAPHON_HYBRID_BENCH_WARM_PHASE='clip'; GRAPHON_HYBRID_BENCH_SWITCH='0:0,2:1,84:0,89:1'; GRAPHON_HYBRID_BENCH_HISTORY='1';
            GRAPHON_CLIPMAP_BENCH_OWNER='_Terrain.008'; GRAPHON_CLIPMAP_BENCH_EDIT='12:2,48:0';
            GRAPHON_CLIPMAP_BENCH_PAN='65:0.03,66:0.06,67:0.09,68:0.12,71:8,77:0'}
        Run "accel-ready-$mode" $terrain $mode 1 '1' -1 $hotBoth 640 360 64 40 @{
            GRAPHON_HYBRID_BENCH_WARM_PHASE='clip'; GRAPHON_CLIPMAP_BENCH_SWITCH='0:0,2:1,24:0,28:1'; GRAPHON_HYBRID_BENCH_HISTORY='1'}
    }
}
if($Stage -eq 'motion'){
    foreach($mode in @('ssrtgi','ssrtgi_ycocg')){
        Run "motion-ready-$mode" $terrain $mode 1 '1' 1 $base 640 360 96 24 @{
            GRAPHON_HYBRID_BENCH_WARM_PHASE='clip'; GRAPHON_HYBRID_BENCH_HISTORY='1';
            GRAPHON_CLIPMAP_BENCH_PAN='3:0.03,4:0.06,5:0.09,6:0.12,10:8,15:0'}
    }
}
if($Stage -eq 'oracle'){
    foreach($p in @('paths','hybrid-routes')){
        foreach($v in 0,1){ Run "cornell-oracle-$p-$v" $cornell 'ssrtgi' 1 "$v" $v $neutral 640 360 96 4 @{GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_SSRTGI_AUDIT=$p} }
    }
    Run 'cornell-exact-clip-off' $cornell 'ssrtgi' 1 '1' 0 $neutral 640 360 96 4 @{GRAPHON_HYBRID_BENCH_CAPTURE='1'}
}
if($Stage -eq 'control'){
    foreach($mode in @('ssrtgi','ssrtgi_ycocg','directional_sh')){foreach($v in 0,1){
        $options=@{};if($mode -ne 'directional_sh'){$options['GRAPHON_HYBRID_BENCH_CAPTURE']='1'}else{$options['GRAPHON_HYBRID_BENCH_COMPACT']='0'}
        Run "cornell-$mode-$v" $cornell $mode 1 "$v" $v $neutral 640 360 28 4 $options
    }}
}
if($Stage -eq 'perf' -or $Stage -eq 'perf1'){
    $r=if($Stage -eq 'perf'){8}else{1}; $samples=if($r -eq 8){128}else{64};
    # All arms run the same prefill frame count/pose/normal 8-page budget at
    # reduced resolution. Only fully warm, resized frames are timed.
    $arms=if($r -eq 8){@('legacy-a','exact-b','clip-c','clip-d','exact-e','legacy-f')}else{@('legacy-a','exact-b','clip-c')}
    foreach($arm in $arms){$hyb=if($arm -like 'legacy*'){'0'}else{'1'}; $clip=[int]($arm -like 'clip*')
        Run "steady-$r-$arm" $terrain 'ssrtgi_ycocg' $r $hyb $clip $base 2560 1440 48 $samples @{GRAPHON_HYBRID_BENCH_PREFILL='1600'}
    }
}
if($Stage -eq 'fullcache'){
    foreach($page in @('hybrid-routes','hybrid-results','hybrid-work')){
        Run "fullcache-clip-$page" $terrain 'ssrtgi_ycocg' 8 '1' 1 $base 2560 1440 48 4 @{
            GRAPHON_HYBRID_BENCH_PREFILL='1600';GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_SSRTGI_AUDIT=$page}
    }
    Run 'fullcache-exact-hybrid-work' $terrain 'ssrtgi_ycocg' 8 '1' 0 $base 2560 1440 48 4 @{
        GRAPHON_HYBRID_BENCH_PREFILL='1600';GRAPHON_HYBRID_BENCH_CAPTURE='1';GRAPHON_SSRTGI_AUDIT='hybrid-work'}
}
if($Stage -eq 'filling'){
    Run 'filling-8' $terrain 'ssrtgi_ycocg' 8 '1' 1 $base 2560 1440 4 128 @{GRAPHON_CLIPMAP_BENCH_TIMESTAMPS='1';GRAPHON_CLIPMAP_BENCH_STATUS='1'}
}
