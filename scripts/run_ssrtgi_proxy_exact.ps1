[CmdletBinding()]
param([string]$Editor = 'target/debug/graphon_app.exe')

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
Push-Location -LiteralPath $root
$old = @{}
try {
    $exe = (Resolve-Path -LiteralPath $Editor).Path
    # Match the measured median + vector-box preset. Do not edit any
    # render preferences (choose SSRTGI RGB + Proxy BVH in the editor).
    $preset = @{
        GRAPHON_PROXY_BVH_NEAR_FIRST = '0'
        GRAPHON_PROXY_BVH_SAH = '0'
        GRAPHON_PROXY_BVH_THREADED = '0'
        GRAPHON_PROXY_BVH_VECTOR_BOX = '1'
    }
    foreach ($key in $preset.Keys) {
        $old[$key] = [Environment]::GetEnvironmentVariable($key,'Process')
        Set-Item -LiteralPath "Env:$key" -Value $preset[$key]
    }
    & $exe
    if ($LASTEXITCODE -ne 0) { throw "Editor exited with code $LASTEXITCODE." }
} finally {
    foreach ($key in $old.Keys) {
        if ($null -eq $old[$key]) {
            Remove-Item -LiteralPath "Env:$key" -ErrorAction SilentlyContinue
        } else {
            Set-Item -LiteralPath "Env:$key" -Value $old[$key]
        }
    }
    Pop-Location
}
