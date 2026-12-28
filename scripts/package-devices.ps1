#requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$exePath = (Resolve-Path -LiteralPath $Exe).Path
$zip = [IO.Path]::GetFullPath($Output, $PWD.Path)
if ([IO.Path]::GetExtension($zip) -ne '.zip' -or (Test-Path -LiteralPath $zip)) {
    throw 'Specify a new .zip path; existing files are not overwritten.'
}
$stage = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    $packs = Join-Path $stage devices
    $files = @(Get-ChildItem -Path "$root/devices/*/*.toml" -File)
    if (!$files.Count) { throw 'No vendor TOML files found.' }
    foreach ($file in $files) {
        $vendor = Join-Path $packs $file.Directory.Name
        [IO.Directory]::CreateDirectory($vendor) | Out-Null
        Copy-Item -LiteralPath $file.FullName -Destination $vendor
    }
    foreach ($item in 'LICENSE','THIRD_PARTY_NOTICES.md','licenses','docs/device-pack-usage.md') {
        Copy-Item -LiteralPath (Join-Path $root $item) -Destination $stage -Recurse
    }
    # Wait explicitly for the Windows GUI subsystem executable.
    $check = Start-Process -FilePath $exePath -ArgumentList "--check-devices `"$packs`"" -NoNewWindow -Wait -PassThru
    if ($check.ExitCode -ne 0) { throw 'Pack validation failed.' }
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($zip)) | Out-Null
    [IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip)
    Get-FileHash -LiteralPath $zip -Algorithm SHA256
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
