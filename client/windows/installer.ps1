param(
    [Parameter(Mandatory)][string]$ArchivePath,
    [string]$OutputDirectory,
    [string]$IsccPath
)

$ErrorActionPreference = 'Stop'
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
