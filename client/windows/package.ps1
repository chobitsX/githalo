param(
    [string]$OutputDirectory,
    [switch]$Installer,
    [string]$IsccPath
)

$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '..\Cargo.toml'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$metadataJson = & cargo metadata --format-version 1 --no-deps --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw 'Cargo could not read the project manifest.' }
$metadata = $metadataJson | ConvertFrom-Json
$version = ($metadata.packages | Where-Object name -eq 'githalo').version
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $metadata.target_directory 'packages' }
$out = [IO.Directory]::CreateDirectory($OutputDirectory).FullName

$messages = & cargo build --locked --release --bin githalo --message-format=json-render-diagnostics --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw 'The Windows release build failed.' }
$binary = ($messages | ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.executable -and $_.target.name -eq 'githalo' }).executable
$pe = [IO.BinaryReader]::new([IO.File]::OpenRead($binary))
try {
    $pe.BaseStream.Position = 0x3c
    $pe.BaseStream.Position = $pe.ReadInt32()
    if ($pe.ReadUInt32() -ne 0x4550) { throw 'Expected a Windows executable.' }
    $architecture = switch ($pe.ReadUInt16()) {
        0x8664 { 'x86_64' }
        0xaa64 { 'aarch64' }
        default { throw 'Unsupported Windows executable architecture.' }
    }
} finally { $pe.Dispose() }

$files = [ordered]@{'GitHalo.exe' = $binary; 'LICENSE' = (Join-Path $repo 'LICENSE'); 'NOTICE' = (Join-Path $repo 'NOTICE')}
$imports = & dumpbin.exe /nologo /dependents $binary
if ($LASTEXITCODE -ne 0) { throw 'Could not inspect the Windows runtime dependencies.' }
if ($imports -match '^\s*(vcruntime|msvcp|concrt)\d+.*\.dll\s*$') {
    $crtArch = if ($architecture -eq 'x86_64') { 'x64' } else { 'arm64' }
    if (-not $env:VCToolsRedistDir) { throw 'Run from a Visual Studio Developer PowerShell with the C++ redistributable installed.' }
    $crt = Get-ChildItem -LiteralPath (Join-Path $env:VCToolsRedistDir $crtArch) -Directory -Filter 'Microsoft.VC*.CRT' |
        Sort-Object Name -Descending | Select-Object -First 1
    if (-not $crt) { throw "Missing the Visual C++ $crtArch redistributable." }
    foreach ($dll in (Get-ChildItem -LiteralPath $crt.FullName -Filter '*.dll' -File)) { $files[$dll.Name] = $dll.FullName }
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$filename = "GitHalo-$version-windows-$architecture.zip"
$archive = Join-Path $out $filename
$tempZip = Join-Path $out ([Guid]::NewGuid().ToString() + '.zip')
try {
    $zip = [IO.Compression.ZipFile]::Open($tempZip, [IO.Compression.ZipArchiveMode]::Create)
    try {
        # Distribution marker only. The installer uses an explicit file list.
        # Never ship GitHalo.data.ini or replace an existing workspace.
        $marker = $zip.CreateEntry('GitHalo.zip-info').Open()
        try {
            $bytes = [Text.Encoding]::ASCII.GetBytes("GitHalo ZIP v1")
            $marker.Write($bytes, 0, $bytes.Length)
        } finally { $marker.Dispose() }
        foreach ($entry in $files.GetEnumerator()) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $entry.Value, $entry.Key)
        }
    } finally { $zip.Dispose() }

    # Verify the published archive, including when CI reuses it for a release.
    $check = [IO.Compression.ZipFile]::OpenRead($tempZip)
    try {
        $entry = $check.GetEntry('GitHalo.zip-info')
        if (-not $entry) { throw 'The portable ZIP has no distribution marker.' }
        $reader = [IO.StreamReader]::new($entry.Open(), [Text.Encoding]::ASCII)
        try {
            if ($reader.ReadToEnd() -cne 'GitHalo ZIP v1') { throw 'Unexpected ZIP marker.' }
        } finally { $reader.Dispose() }
        foreach ($file in $check.Entries) {
            if ($file.FullName -cne 'GitHalo.zip-info' -and -not $files.Contains($file.FullName)) {
                throw "Unexpected portable ZIP entry: $($file.FullName)"
            }
        }
    } finally { $check.Dispose() }
    $hash = (Get-FileHash -LiteralPath $tempZip -Algorithm SHA256).Hash.ToLowerInvariant()
    Move-Item -LiteralPath $tempZip -Destination $archive -Force
    [IO.File]::WriteAllText("$archive.sha256", "$hash  $filename`n", [Text.Encoding]::ASCII)
    Get-Item -LiteralPath $archive, "$archive.sha256"
    if ($Installer) {
        & (Join-Path $PSScriptRoot 'installer.ps1') -ArchivePath $archive -OutputDirectory $out -IsccPath $IsccPath
    }
} finally {
    if (Test-Path -LiteralPath $tempZip) { Remove-Item -LiteralPath $tempZip }
}
