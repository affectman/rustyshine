[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$InputSetup,
    [Parameter(Mandatory)][string]$OutputSetup,
    [Parameter(Mandatory)][string]$OpenSsl,
    [Parameter(Mandatory)][string]$TrustedKeys
)

$ErrorActionPreference = 'Stop'
$opensslPath = (Resolve-Path -LiteralPath $OpenSsl).Path
$setup = Get-Item -LiteralPath $InputSetup
$trailerLength = 116
$signatureLength = 64
if ($setup.Length -le $trailerLength -or $setup.Length -gt 192MB) {
    throw 'Invalid Windows installer size'
}
$setupBytes = [IO.File]::ReadAllBytes($setup.FullName)
$tail = $setupBytes.Length - $trailerLength
if ($setupBytes[0] -ne 0x4d -or $setupBytes[1] -ne 0x5a -or
    [Text.Encoding]::ASCII.GetString($setupBytes, $setupBytes.Length - 8, 8) -cne 'RSSETUP2') {
    throw 'Invalid Windows installer format'
}
if (($setupBytes[$tail..($tail + $signatureLength - 1)] | Where-Object { $_ -ne 0 }).Count -ne 0) {
    throw 'The Windows installer already has a signature'
}
$manifestLength = [BitConverter]::ToUInt32($setupBytes, $tail + 64)
$payloadLength = [BitConverter]::ToUInt64($setupBytes, $tail + 68)
if ($manifestLength -eq 0 -or $manifestLength -gt 64KB -or $payloadLength -lt 12 -or $payloadLength -gt 128MB -or
    ($manifestLength + $payloadLength) -ge $tail) {
    throw 'Invalid installer trailer lengths'
}
$manifestStart = $tail - [int]$manifestLength
$payloadStart = $manifestStart - [int]$payloadLength
if ([Text.Encoding]::ASCII.GetString($setupBytes, $payloadStart, 8) -cne 'RSPK0001') {
    throw 'Invalid installer payload format'
}
$hash = [Security.Cryptography.SHA256]::Create()
try {
    $payloadDigest = [Convert]::ToHexString($hash.ComputeHash($setupBytes, $payloadStart, [int]$payloadLength))
    $imageDigest = [Convert]::ToHexString($hash.ComputeHash($setupBytes, 0, $payloadStart))
    $payloadStream = [IO.MemoryStream]::new($setupBytes, $payloadStart, [int]$payloadLength, $false)
    $reader = [IO.BinaryReader]::new($payloadStream, [Text.UTF8Encoding]::new($false, $true))
    try {
        $payloadStream.Position = 8
        $count = $reader.ReadUInt32()
        if ($count -eq 0 -or $count -gt 4096) { throw 'Invalid installer file count' }
        $foundImage = $false
        $paths = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        for ($i = 0; $i -lt $count; $i++) {
            $pathLength = $reader.ReadUInt16()
            if ($pathLength -eq 0 -or $pathLength -gt 260) { throw 'Invalid installer entry path length' }
            $path = [Text.UTF8Encoding]::new($false, $true).GetString($reader.ReadBytes($pathLength))
            if ($path -match '[\\:"<>|?*\x00-\x1f]' -or ($path.Split('/') | Where-Object {
                    !$_.Length -or $_ -match '[ .]$' -or
                    $_ -match '^(CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|COM[1-9¹²³]|LPT[1-9¹²³]) *($|\.)'
                }) -or
                !$paths.Add($path)) {
                throw 'Invalid or duplicate installer entry path'
            }
            $size = $reader.ReadUInt64()
            $entryDigest = [Convert]::ToHexString($reader.ReadBytes(32))
            if ($size -gt [uint64]($payloadStream.Length - $payloadStream.Position)) {
                throw 'Truncated installer payload entry'
            }
            $entryStart = $payloadStart + [int]$payloadStream.Position
            $entryHash = [Convert]::ToHexString($hash.ComputeHash($setupBytes, $entryStart, [int]$size))
            if ($entryHash -cne $entryDigest) { throw 'Invalid installer entry digest' }
            if ($path -ieq 'rustyshine.exe') {
                if ($foundImage -or $path -cne 'rustyshine.exe' -or $size -ne $payloadStart -or $entryDigest -cne $imageDigest) {
                    throw 'Installer wrapper does not match the packaged host'
                }
                $foundImage = $true
            }
            $payloadStream.Position += [long]$size
        }
        if (!$foundImage -or $payloadStream.Position -ne $payloadStream.Length) {
            throw 'Invalid installer payload size or missing host executable'
        }
    } finally {
        $reader.Dispose()
    }
} finally {
    $hash.Dispose()
}
$manifestBytes = [byte[]]::new($manifestLength)
[Array]::Copy($setupBytes, $manifestStart, $manifestBytes, 0, $manifestBytes.Length)
$manifest = [Text.UTF8Encoding]::new($false, $true).GetString($manifestBytes) | ConvertFrom-Json
if ($manifest.serial -isnot [long] -or $manifest.serial -le 0) {
    throw 'A signed release requires a positive integer build serial'
}
if ($payloadDigest -ine [Convert]::ToHexString($setupBytes[($tail + 76)..($tail + 107)]) -or
    $payloadDigest -ine $manifest.payload_sha256) {
    throw 'Invalid Windows installer payload digest'
}

$encodedKey = [Environment]::GetEnvironmentVariable('RUSTYSHINE_CI_SIGNING_KEY')
[Environment]::SetEnvironmentVariable('RUSTYSHINE_CI_SIGNING_KEY', $null, 'Process')
if ($encodedKey -cnotmatch '^(?:[a-fA-F0-9]{2}){1,128}$') { throw 'Missing or malformed CI Ed25519 key' }
$keyBytes = [Convert]::FromHexString($encodedKey)
$encodedKey = $null

$scratch = [IO.Directory]::CreateTempSubdirectory('rustyshine-signing-')
try {
    $key = Join-Path $scratch.FullName 'key.der'
    $public = Join-Path $scratch.FullName 'public.der'
    $message = Join-Path $scratch.FullName 'manifest.bin'
    $signature = Join-Path $scratch.FullName 'signature.bin'
    [IO.File]::WriteAllBytes($key, $keyBytes)
    & $opensslPath pkey -in $key -inform DER -pubout -outform DER -out $public
    if ($LASTEXITCODE) { throw 'Could not derive the CI release public key' }
    $publicDer = [Convert]::ToHexString([IO.File]::ReadAllBytes($public))
    if ($publicDer -cnotmatch '^302A300506032B6570032100([0-9A-F]{64})$') {
        throw 'The CI release key must be Ed25519'
    }
    $rawPublic = $Matches[1]
    $trusted = Get-Content -LiteralPath $TrustedKeys | ForEach-Object { $_.Trim() } |
        Where-Object { $_ -match '^[0-9a-fA-F]{64}$' }
    if ($rawPublic -notin $trusted) { throw 'The CI release key is absent from release-keys.txt' }

    [byte[]]$messageBytes = [Text.Encoding]::ASCII.GetBytes("rustyshine-setup-manifest-v1`0") + $manifestBytes
    [IO.File]::WriteAllBytes($message, $messageBytes)
    & $opensslPath pkeyutl -sign -rawin -inkey $key -keyform DER -in $message -out $signature
    if ($LASTEXITCODE) { throw 'Could not sign the Windows installer' }
    Remove-Item -LiteralPath $key
    & $opensslPath pkeyutl -verify -rawin -pubin -inkey $public -keyform DER -in $message -sigfile $signature
    if ($LASTEXITCODE) { throw 'Installer signature verification failed' }
    $signatureBytes = [IO.File]::ReadAllBytes($signature)
    if ($signatureBytes.Length -ne $signatureLength) { throw 'Invalid signature length' }
    [Array]::Copy($signatureBytes, 0, $setupBytes, $tail, $signatureLength)

    $destination = [IO.File]::Open($OutputSetup, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    try {
        $destination.Write($setupBytes, 0, $setupBytes.Length)
    } finally {
        $destination.Dispose()
    }
} finally {
    [Array]::Clear($keyBytes)
    foreach ($part in @('key.der', 'public.der', 'manifest.bin', 'signature.bin')) {
        $temporary = Join-Path $scratch.FullName $part
        if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary }
    }
    Remove-Item -LiteralPath $scratch.FullName
}
