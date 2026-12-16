# Verify the test signature without trusting or installing the self-signed certificate.
# This is only for the single-signature, contiguous PE files built by this job.
param(
    [Parameter(Mandatory)][string]$Path,
    [Parameter(Mandatory)][string]$Version
)
$ErrorActionPreference = 'Stop'
$file = Get-Item -LiteralPath $Path
$info = $file.VersionInfo
if ($info.ProductName -cne 'GitHalo' -or $info.ProductVersion -cne $Version) {
    throw 'Product name or version mismatch'
}

# CheckSignature verifies the signed CMS data. Hash the actual PE separately,
# excluding the checksum, security directory entry and trailing certificate table.
$pe = [IO.File]::ReadAllBytes($file.FullName)
$header = [BitConverter]::ToInt32($pe, 0x3c)
$optional = $header + 24
if ([BitConverter]::ToUInt32($pe, $header) -ne 0x4550) { throw 'Expected a PE file' }
$machine = [BitConverter]::ToUInt16($pe, $header + 4)
$magic = [BitConverter]::ToUInt16($pe, $optional)
if ($machine -eq 0x8664 -and $magic -eq 0x20b) {
    $directories = $optional + 112
} elseif ($machine -eq 0x14c -and $magic -eq 0x10b -and
    $file.Name -eq "GitHalo-$Version-windows-x86_64-setup.exe") {
    # Inno Setup's bootstrap executable is PE32 even for the x64 payload.
    $directories = $optional + 96
} else { throw 'Unexpected PE architecture' }
$checksum = $optional + 64
$directory = $directories + 4 * 8
$offset = [BitConverter]::ToInt32($pe, $directory)
$length = [BitConverter]::ToInt32($pe, $directory + 4)
if ($offset -lt ($directory + 8) -or $length -le 8 -or ($offset + $length) -ne $pe.Length -or
    [BitConverter]::ToUInt16($pe, $offset + 6) -ne 2) { throw 'Missing or invalid PE certificate table' }

$cms = [System.Security.Cryptography.Pkcs.SignedCms]::new()
$cms.Decode([byte[]]$pe[($offset + 8)..($pe.Length - 1)])
$cms.CheckSignature($true)
if ($cms.SignerInfos.Count -ne 1 -or $cms.ContentInfo.ContentType.Value -ne '1.3.6.1.4.1.311.2.1.4') {
    throw 'Expected one Authenticode signature'
}
$signer = $cms.SignerInfos[0].Certificate
if ($signer.Thumbprint -ne '7D81BF3495F5451434B5467DBFC189A7116EF02B' -or
    $signer.NotBefore -gt (Get-Date) -or $signer.NotAfter -lt (Get-Date)) {
    throw 'Unexpected or expired GitHalo test certificate'
}
$reader = [System.Formats.Asn1.AsnReader]::new($cms.ContentInfo.Content, 'BER')
$indirect = $reader.ReadSequence()
$null = $indirect.ReadEncodedValue()
$digest = $indirect.ReadSequence()
if ($digest.ReadSequence().ReadObjectIdentifier() -ne '2.16.840.1.101.3.4.2.1') { throw 'Expected SHA-256' }
$sha = [Security.Cryptography.IncrementalHash]::CreateHash('SHA256')
try {
    $sha.AppendData($pe, 0, $checksum)
    $sha.AppendData($pe, $checksum + 4, $directory - $checksum - 4)
    $sha.AppendData($pe, $directory + 8, $offset - $directory - 8)
    if ([Convert]::ToHexString($sha.GetHashAndReset()) -ne [Convert]::ToHexString($digest.ReadOctetString())) {
        throw 'Signed PE digest mismatch'
    }
} finally { $sha.Dispose() }

$win = Get-AuthenticodeSignature -LiteralPath $file.FullName
if ($win.SignerCertificate.Thumbprint -ne $signer.Thumbprint -or !$win.TimeStamperCertificate) {
    throw 'Windows could not identify the expected signer and timestamp'
}
$stamps = @($cms.SignerInfos[0].UnsignedAttributes | Where-Object {
    $_.Oid.Value -in '1.3.6.1.4.1.311.3.3.1', '1.2.840.113549.1.9.16.2.14'
})
if ($stamps.Count -ne 1) { throw 'Expected one RFC 3161 timestamp' }
$stamp = $null
$tsa = $null
$used = 0
[ReadOnlyMemory[byte]]$raw = $stamps[0].Values[0].RawData
if (![Security.Cryptography.Pkcs.Rfc3161TimestampToken]::TryDecode($raw, [ref]$stamp, [ref]$used) -or
    $used -ne $raw.Length -or !$stamp.VerifySignatureForSignerInfo($cms.SignerInfos[0], [ref]$tsa, $null) -or
    $tsa.Thumbprint -ne $win.TimeStamperCertificate.Thumbprint) {
    throw 'Timestamp does not authenticate this signature'
}
$time = $stamp.TokenInfo.Timestamp.UtcDateTime
if ($time -lt $signer.NotBefore.ToUniversalTime() -or $time -gt $signer.NotAfter.ToUniversalTime()) {
    throw 'Timestamp is outside the certificate validity period'
}
"Verified $($file.Name) $Version (test certificate only), Windows trust: $($win.Status)"
"RFC 3161 timestamp: $($time.ToString('o')) from $($tsa.Subject)"
"SHA-256: $((Get-FileHash $file.FullName).Hash)"
