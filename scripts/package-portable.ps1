#requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Output,
    [string]$TargetDir,
    [switch]$Offline
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Build the Windows portable ZIP on Windows.' }
$root = Split-Path -Parent $PSScriptRoot
$zip = [IO.Path]::GetFullPath($Output, (Get-Location).ProviderPath)
if ([IO.Path]::GetExtension($zip) -ne '.zip' -or (Test-Path -LiteralPath $zip)) {
    throw 'Specify a new .zip path; existing files are not overwritten.'
}
if ($TargetDir) {
    $TargetDir = [IO.Path]::GetFullPath($TargetDir, (Get-Location).ProviderPath)
} else {
    $TargetDir = Join-Path $root target/portable-release
}
$target = 'x86_64-pc-windows-msvc'
$manifest = Join-Path $root Cargo.toml
$cargoOptions = @('--locked', '--manifest-path', $manifest)
if ($Offline) { $cargoOptions += '--offline' }
$stage = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$parent = [IO.Path]::GetDirectoryName($zip)
$pending = Join-Path $parent ('.BatterySentry-' + [guid]::NewGuid() + '.tmp')
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    & cargo build @cargoOptions --release --target $target --target-dir $TargetDir -p BatterySentry -p battery-ui
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }
    foreach ($binary in 'BatterySentry.exe', 'BatterySentry-ui.exe') {
        Copy-Item -LiteralPath (Join-Path $TargetDir "$target/release/$binary") -Destination $stage
    }
    foreach ($item in 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'licenses', 'docs/portable-release.md', 'docs/device-pack-usage.md') {
        Copy-Item -LiteralPath (Join-Path $root $item) -Destination $stage -Recurse
    }
    $metadata = & cargo metadata @cargoOptions --format-version 1 --filter-platform $target
    if ($LASTEXITCODE -ne 0) { throw 'Cargo dependency inventory failed.' }
    & (Join-Path $PSScriptRoot 'write-portable-notices.ps1') -Metadata ($metadata | Out-String | ConvertFrom-Json) -Destination $stage

    [IO.Directory]::CreateDirectory($parent) | Out-Null
    [IO.Compression.ZipFile]::CreateFromDirectory($stage, $pending)
    # Publish only a completed archive and never overwrite a competing output.
    [IO.File]::Move($pending, $zip)
    Get-FileHash -LiteralPath $zip -Algorithm SHA256
} finally {
    if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending -Force }
    Remove-Item -LiteralPath $stage -Recurse -Force
}
