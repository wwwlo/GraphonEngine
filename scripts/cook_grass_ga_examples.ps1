# Run from any directory. The opt-in examples never edit the original grass or scene.
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    cargo build -p graphon_app --bin grass_ga_cook -j 1
    if ($LASTEXITCODE -ne 0) { throw 'grass_ga_cook: debug build failed' }
    foreach ($bits in 12, 24) {
        & target/debug/grass_ga_cook.exe assets/Grass/Grass_export_Color.png "assets/Grass/GrassGA${bits}.ggrass" $bits 0.25
        if ($LASTEXITCODE -ne 0) { throw "GrassGA$bits cook failed" }
    }
} finally { Pop-Location }
