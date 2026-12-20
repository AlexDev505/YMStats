$ErrorActionPreference = 'Stop'

$desktop = Split-Path -Parent $PSScriptRoot
$project = Split-Path -Parent $desktop
$target = Join-Path $project 'target'
$stage = Join-Path $target 'windows-installer'
$payload = Join-Path $stage 'payload'
$tools = Join-Path $stage 'tools'
$tauriCli = Join-Path $tools 'node_modules/@tauri-apps/cli/tauri.js'
$tauriVersion = '2.13.1'

$previousTarget = $env:CARGO_TARGET_DIR
Push-Location $project
try {
    $env:CARGO_TARGET_DIR = $target
    cargo build --release --locked --bin ym-stats-daemon
    if ($LASTEXITCODE -ne 0) { throw 'Failed to build the daemon.' }

    New-Item -ItemType Directory -Force $payload | Out-Null
    Copy-Item -LiteralPath (Join-Path $target 'release/ym-stats-daemon.exe') -Destination $payload -Force

    if (-not (Test-Path -LiteralPath $tauriCli)) {
        npm.cmd install --prefix $tools --no-save --no-package-lock --ignore-scripts --no-audit --no-fund "@tauri-apps/cli@$tauriVersion"
        if ($LASTEXITCODE -ne 0) { throw 'Failed to install the Tauri CLI.' }
    }

    Set-Location $desktop
    node $tauriCli build --ci --config windows/installer.conf.json -- --locked
    if ($LASTEXITCODE -ne 0) { throw 'Failed to build the Windows installer.' }
}
finally {
    $env:CARGO_TARGET_DIR = $previousTarget
    Pop-Location
}
