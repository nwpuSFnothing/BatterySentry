#requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)]$Metadata,
    [Parameter(Mandatory)][string]$Destination
)
$ErrorActionPreference = 'Stop'
$local = $Metadata.workspace_members
$packages = @{}
$graph = @{}
foreach ($package in $Metadata.packages) { $packages[$package.id] = $package }
foreach ($node in $Metadata.resolve.nodes) { $graph[$node.id] = $node }
$roots = @($Metadata.packages | Where-Object { $_.id -in $local -and $_.name -in 'BatterySentry','battery-ui' })
if ($roots.Count -ne 2) { throw 'Expected both application packages in Cargo metadata.' }
$pending = [Collections.Generic.Stack[string]]::new()
$seen = [Collections.Generic.HashSet[string]]::new()
foreach ($package in $roots) { $pending.Push($package.id) }
while ($pending.Count) {
    $id = $pending.Pop()
    if (!$seen.Add($id)) { continue }
    if (!$graph.ContainsKey($id)) { throw "Unresolved dependency: $id" }
    foreach ($dep in $graph[$id].deps) {
        if (@($dep.dep_kinds | Where-Object { $null -eq $_.kind }).Count) { $pending.Push($dep.pkg) }
    }
}

# These exact crate releases declare Apache-2.0 as an option but omit the
# code license text from their crates.io tarballs. Ship that option's full
# text and retain any upstream README/attribution. Review on version bumps.
$useApache = @(
    'accesskit-0.24.1', 'constify-0.0.1', 'ecolor-0.34.3', 'egui-0.34.3',
    'egui-winit-0.34.3', 'emath-0.34.3', 'epaint-0.34.3',
    'epaint_default_fonts-0.34.3', 'profiling-1.0.18'
)
$licenseRoot = Join-Path $Destination licenses/rust
New-Item -ItemType Directory -Path $licenseRoot | Out-Null
$apache = Join-Path $Destination licenses/Apache-2.0.txt
$index = [Collections.Generic.List[string]]::new()
$index.Add('# BatterySentry Rust dependencies (Windows x86_64 MSVC)')
$index.Add('These are the resolved normal dependencies of the two programs, including proc macros. Cargo license expressions for upstream source may include alternatives. See individual directories for license files and declared sources.')
$index.Add('Bundled font license files are also kept separately in ../egui-fonts/.')
$external = @($seen | Where-Object { $_ -notin $local } | ForEach-Object { $packages[$_] } | Sort-Object name,version)
if (!$external.Count) { throw 'Empty Rust dependency inventory.' }
foreach ($package in $external) {
    if (!$package.source -or !$package.manifest_path -or (!$package.license -and !$package.license_file)) {
        throw "Missing distribution metadata for $($package.name) $($package.version)"
    }
    $name = "$($package.name)-$($package.version)"
    $dir = Split-Path -Parent $package.manifest_path
    $out = Join-Path $licenseRoot $name
    New-Item -ItemType Directory -Path $out | Out-Null
    $files = @(Get-ChildItem -LiteralPath $dir -File -Recurse | Where-Object {
        $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|UNLICENSE)([._-].*)?$'
    })
    if ($package.license_file) {
        $files += Get-Item -LiteralPath (Join-Path $dir $package.license_file)
    }
    $apacheSelected = $name -in $useApache
    if ($apacheSelected) {
        if ($package.license -notmatch '\bApache-2\.0\b') { throw "Review Apache notice for $name" }
        Copy-Item -LiteralPath $apache -Destination (Join-Path $out LICENSE-APACHE.txt)
        $files += @(Get-ChildItem -LiteralPath $dir -File -Filter 'README*')
    } elseif (!$files.Count) {
        throw "No license text present for $name; review the upstream crate before releasing."
    }
    foreach ($file in $files | Sort-Object FullName -Unique) {
        $relative = [IO.Path]::GetRelativePath($dir, $file.FullName)
        if ($relative -eq '..' -or $relative.StartsWith('..\') -or [IO.Path]::IsPathRooted($relative)) {
            throw "License file is outside its crate: $name"
        }
        $target = Join-Path $out $relative
        [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target)) | Out-Null
        Copy-Item -LiteralPath $file.FullName -Destination $target
    }
    @(
        $name
        "Source: $($package.source)"
        "Repository: $($package.repository)"
        "Upstream license: $($package.license)"
        if ($package.authors.Count) { "Authors: $($package.authors -join ', ')" }
        if ($apacheSelected) { 'For the code in this distribution, the Apache-2.0 option is used.' }
    ) | Set-Content -LiteralPath (Join-Path $out Package.txt) -Encoding utf8NoBOM
    $index.Add("- $name — $($package.license)")
}
$index | Set-Content -LiteralPath (Join-Path $licenseRoot README.md) -Encoding utf8NoBOM
