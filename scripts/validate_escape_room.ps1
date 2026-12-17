# Run from the workspace root. Only the isolated player writes to data/saves.
param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$env:RUST_LOG = 'warn,graphon_app::app=info,graphon_app::render_thread=info'
$root = (Get-Location).Path
$out = Join-Path $root ("artifacts/escape-room-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
$data = Join-Path $out 'data'
New-Item -ItemType Directory -Path "$data/saves" -Force | Out-Null
if (!$SkipBuild) {
    cargo build --config 'profile.dev.package.graphon_app.opt-level=0' --config 'profile.dev.package.graphon_app.debug=0' --locked -p graphon_app --bin player_smoke --bin player --bin gameplay_audit
    if ($LASTEXITCODE) { throw 'Debug build failed' }
}
& ./target/debug/gameplay_audit.exe assets/scenes/escape_room.ges | Set-Content "$out/room.mmd" -Encoding utf8
if ($LASTEXITCODE) { throw 'Scene validation failed' }
$env:GRAPHON_ROOM_ARTIFACTS = $out
cargo test --config 'profile.test.package.graphon_app.incremental=true' --config 'profile.test.package.graphon_app.debug=0' --config 'profile.test.package.graphon_app.opt-level=0' --locked -p graphon_app --lib world::tests::escape_room_asset_playthrough -- --exact --test-threads=1
if ($LASTEXITCODE -or !(Test-Path "$out/finished.gesave")) { throw 'Room playthrough failed' }
foreach ($pattern in 'behaviors/escape_*','behaviors/first_person.geb*','behaviors/fps_controller.geb*',
    'gameplay_components/*','sequences/escape_*','prefabs/escape_*','scenes/escape_room.ges*',
    'ui/escape_*','ui/templates/escape_*','ui/viewmodels/escape_*','ui/loc/*.yaml','fonts/*','input/vehicle_test.geim*') {
    $dir = Join-Path "$data/assets" (Split-Path $pattern)
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    Copy-Item "assets/$pattern" -Destination $dir
}
"start_scene: {path: scenes/escape_room.ges}`ntags: [player, access.card, relay.left, relay.right, code.panel, code.blue, code.amber, hint, exit.door]`ninput_map: input/vehicle_test.geim" | Set-Content "$data/project.gproj" -Encoding utf8
"fullscreen: false`nwidth: 960`nheight: 540`ncontinue_last_save: true`nautosave_on_exit: true" | Set-Content "$data/player.cfg" -Encoding utf8
# Windows PowerShell 5.1 emits a UTF-8 BOM with Set-Content -Encoding utf8.
# Runtime YAML readers expect UTF-8 without a BOM.
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
foreach ($configPath in @("$data/project.gproj", "$data/player.cfg")) {
    $configText = [System.IO.File]::ReadAllText($configPath)
    [System.IO.File]::WriteAllText($configPath, $configText, $utf8NoBom)
}
Copy-Item target/debug/player.exe $out
if (Test-Path OpenAL32.dll) { Copy-Item OpenAL32.dll $out }
Push-Location $data
try {
    $env:GRAPHON_SCENE = "assets/scenes/escape_room.ges"
    $env:GRAPHON_SMOKE_FRAMES = '6'
    foreach ($phase in 'panel','start','resume','finished') {
        $env:GRAPHON_SMOKE_SAVE = "$out/$phase.gesave"
        # Windows PowerShell 5.1 promotes native stderr warnings to terminating errors
        # with ErrorActionPreference=Stop; capture each stream as a process output instead.
        $smoke = Start-Process -FilePath "$root/target/debug/player_smoke.exe" -WorkingDirectory $data `
            -PassThru -Wait -RedirectStandardOutput "$out/$phase.stdout.log" `
            -RedirectStandardError "$out/$phase.stderr.log"
        Get-Content "$out/$phase.stdout.log", "$out/$phase.stderr.log" |
            Set-Content "$out/$phase.log" -Encoding utf8
        if ($smoke.ExitCode -ne 0) { throw "GPU failure in $phase (exit $($smoke.ExitCode))" }
        Copy-Item artifacts/player_smoke.png "$out/$phase.png"
    }
} finally {
    $env:GRAPHON_SCENE = $null
    Pop-Location
}
Copy-Item "$out/resume.gesave" "$data/saves/opening.gesave"
foreach ($slot in 'opening','autosave') {
    $player = Start-Process -FilePath "$out/player.exe" -WorkingDirectory $out -WindowStyle Hidden -PassThru
    for ($i=0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 500
        $player.Refresh()
        if ($player.HasExited) { throw "Player failed at $slot" }
        if ($player.MainWindowHandle -ne 0 -and (Test-Path "$out/player.log") -and
            (Select-String -Quiet -SimpleMatch 'рендер-поток: GPU' -Path "$out/player.log")) { break }
    }
    Start-Sleep -Seconds 6
    if (!$player.CloseMainWindow() -or !$player.WaitForExit(20000) -or $player.ExitCode) { throw "Player exit failed at $slot" }
    Copy-Item "$out/player.log" "$out/$slot-player.log"
    if (!(Select-String -Quiet -Pattern "продолжение.*$slot\.gesave" -Path "$out/player.log")) { throw "Restore failed at $slot" }
    $save = Get-Content "$data/saves/autosave.gesave" -Raw
    if ($save -notmatch 'complete:\s+value:\s+type: bool\s+value: true' -or $save -match 'mechanism_sequences:\s+-') {
        throw "Door did not finish at $slot"
    }
    Copy-Item "$data/saves/autosave.gesave" "$out/$slot-result.gesave"
}
Write-Output $out
