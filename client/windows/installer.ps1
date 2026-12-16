param(
    [Parameter(Mandatory)][string]$ArchivePath,
    [string]$OutputDirectory,
    [string]$IsccPath
)

$ErrorActionPreference = 'Stop'

# Inno Setup fills fixed-width VERSIONINFO strings with spaces. SignPath
# compares the literal strings. Keep the resource size and payload offsets
# intact and terminate the three values before signing or hashing the EXE.
function Set-GitHaloInstallerVersion([string]$Path, [string]$Version) {
    $info = (Get-Item -LiteralPath $Path).VersionInfo
    $bytes = [IO.File]::ReadAllBytes($Path)
    $reader = [System.Reflection.PortableExecutable.PEReader]::new([IO.MemoryStream]::new($bytes))
    try {
        $headers = $reader.PEHeaders
        $sections = @($headers.SectionHeaders | Where-Object Name -eq '.rsrc')
        if ($sections.Count -ne 1 -or $headers.PEHeader.CertificateTableDirectory.Size -ne 0) {
            throw 'Expected an unsigned Inno Setup binary with a single resource section.'
        }
        $start = $sections[0].PointerToRawData
        $resource = [Text.Encoding]::Unicode.GetString($bytes, $start, $sections[0].SizeOfRawData)
        $expected = @{ ProductName = 'GitHalo'; ProductVersion = $Version; FileVersion = $Version }
        foreach ($key in $expected.Keys) {
            $value = $info.$key
            $exact = $expected[$key]
            if ($value -ceq $exact) { continue }
            $name = $key + [char]0
            $index = $resource.IndexOf($name, [StringComparison]::Ordinal)
            if ($value.TrimEnd(' ') -cne $exact -or $index -lt 3 -or
                $resource.LastIndexOf($name, [StringComparison]::Ordinal) -ne $index) {
                throw "Unexpected installer metadata for $key."
            }
            $entry = $start + 2 * $index - 6
            $offset = ($entry + 6 + 2 * $name.Length + 3) -band (-bnot 3)
            $size = 2 * ($value.Length + 1)
            if ([BitConverter]::ToUInt16($bytes, $entry + 2) -ne ($value.Length + 1) -or
                [BitConverter]::ToUInt16($bytes, $entry + 4) -ne 1 -or
                $offset + $size -gt $entry + [BitConverter]::ToUInt16($bytes, $entry) -or
                [Text.Encoding]::Unicode.GetString($bytes, $offset, $size) -cne ($value + [char]0)) {
                throw "Invalid VERSIONINFO entry for $key."
            }
            [BitConverter]::GetBytes([uint16]($exact.Length + 1)).CopyTo($bytes, $entry + 2)
            [Array]::Clear($bytes, $offset + 2 * $exact.Length, $size - 2 * $exact.Length)
        }
    } finally { $reader.Dispose() }
    [IO.File]::WriteAllBytes($Path, $bytes)
    $updated = (Get-Item -LiteralPath $Path).VersionInfo
    foreach ($key in $expected.Keys) {
        if ($updated.$key -cne $expected[$key]) { throw "Could not set installer $key." }
    }
}

$archive = Get-Item -LiteralPath $ArchivePath
if ($archive.Name -notmatch '^GitHalo-(\d+\.\d+\.\d+)-windows-(x86_64|aarch64)\.zip$') {
    throw 'Expected a versioned GitHalo Windows portable ZIP.'
}
$version = $Matches[1]
$architecture = $Matches[2]
if (-not $IsccPath) {
    $compiler = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($compiler) { $IsccPath = $compiler.Source }
    else { $IsccPath = Join-Path $env:ProgramFiles 'Inno Setup 7\ISCC.exe' }
}
if (-not (Test-Path -LiteralPath $IsccPath -PathType Leaf)) {
    throw 'Install Inno Setup 7.1.1 and pass -IsccPath (or add ISCC.exe to PATH).'
}
if (-not $OutputDirectory) { $OutputDirectory = $archive.DirectoryName }
$out = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
$stage = [IO.Directory]::CreateDirectory((Join-Path $out ('.installer-' + [Guid]::NewGuid()))).FullName
try {
    Expand-Archive -LiteralPath $archive.FullName -DestinationPath $stage
    foreach ($required in @('GitHalo.exe', 'LICENSE', 'NOTICE')) {
        if (-not (Test-Path -LiteralPath (Join-Path $stage $required) -PathType Leaf)) {
            throw "The portable ZIP is missing $required."
        }
    }
    & $IsccPath "/DAppVersion=$version" "/DAppArchitecture=$architecture" "/DPayloadDir=$stage" "/O$out" (Join-Path $PSScriptRoot 'setup.iss')
    if ($LASTEXITCODE -ne 0) { throw 'The Windows installer build failed.' }
    $filename = "GitHalo-$version-windows-$architecture-setup.exe"
    $setup = Join-Path $out $filename
    Set-GitHaloInstallerVersion -Path $setup -Version $version
    $hash = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$setup.sha256", "$hash  $filename`n", [Text.Encoding]::ASCII)
    Get-Item -LiteralPath $setup, "$setup.sha256"
} finally {
    # Only remove the staging directory created by this invocation.
    if (Test-Path -LiteralPath $stage) {
        if ([IO.Directory]::GetParent($stage).FullName -ne (Get-Item -LiteralPath $out).FullName) {
            throw 'Refusing to remove a staging directory outside the output directory.'
        }
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
