$ErrorActionPreference = 'Continue'
$rustBin = 'C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$env:PATH = "$rustBin;$env:PATH"
$env:CARGO_BUILD_JOBS = '2'
Set-Location (Split-Path -Parent $PSScriptRoot)
$steps = @(
    @{Name='billboard_unit';Args=@('test','--locked','-p','graphon_app','--lib','materialized_uniform_slots_allow_billboard_but_custom_surface_does_not','-j','2')},
    @{Name='billboard_smoke';Args=@('run','--locked','-p','graphon_app','--bin','alife_scene_smoke','-j','2')},
    @{Name='app_check';Args=@('check','--locked','-p','graphon_app','--all-targets','-j','2')}
)
$summary = 'logs\simulation_lod_billboard_fix_summary.log'
'started' | Set-Content -Encoding utf8 $summary
$failed=0
foreach($step in $steps) {
  $log = "logs\simulation_lod_billboard_fix_$($step.Name).log"
  & "$rustBin\cargo.exe" @($step.Args) *> $log
  $code=$LASTEXITCODE
  "$($step.Name)=$code log=$log" | Add-Content -Encoding utf8 $summary
  if($code -ne 0){$failed++}
}
"failed=$failed" | Add-Content -Encoding utf8 $summary
if($failed -ne 0){exit 1}
