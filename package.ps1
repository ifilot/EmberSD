$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo build --locked --release --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw 'Build failed' }
    $metadata = cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Cannot read package metadata' }
    $target = $metadata.target_directory
    $version = $metadata.packages[0].version
    New-Item -ItemType Directory -Force dist | Out-Null
    Copy-Item "$target\x86_64-pc-windows-msvc\release\embersd.exe" dist\EmberSD.exe
    makensis "/DVERSION=$version" installer.nsi
    if ($LASTEXITCODE) { throw 'Installer build failed' }
} finally {
    Pop-Location
}
