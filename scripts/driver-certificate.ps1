<#
.SYNOPSIS
The publisher certificate of Rustyshine Virtual Display.

.DESCRIPTION
Setup adds this certificate to the Root and TrustedPublisher stores of every
computer it installs on, so Windows accepts the driver catalog signed with it.
Whoever holds the private key can sign code those computers trust: keep it on
the release machine only.

The certificate follows the profile of the SudoVDA certificate that Windows
already accepted with Secure Boot on: Key Usage is digital signature only, so
it cannot sign other certificates, and the extended key usage is Code Signing.
The key is RSA-3072 and lives in the CurrentUser\My store, where Windows keeps
it under DPAPI. Signing uses it by thumbprint.

  -Create  makes the certificate once and writes its public part to
           drivers/vdisplay/rustyshine-driver.cer for the repository.
  -Backup  exports the key with a password, for a second copy offline.
  (none)   prints the thumbprint that build-drivers.ps1 will use.
#>
[CmdletBinding(DefaultParameterSetName = 'Show')]
param(
    [Parameter(ParameterSetName = 'Create', Mandatory)][switch]$Create,
    [Parameter(ParameterSetName = 'Backup', Mandatory)][string]$Backup
)
$ErrorActionPreference = 'Stop'
$subject = 'CN=Rustyshine Driver Publisher'
$public = Join-Path (Split-Path $PSScriptRoot -Parent) 'drivers/vdisplay/rustyshine-driver.cer'

function Find-Publisher {
    @(Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
        Where-Object { $_.Subject -eq $subject -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date) })
}

switch ($PSCmdlet.ParameterSetName) {
    'Create' {
        if (Find-Publisher) { throw "$subject already exists. Use it, or remove it first on purpose." }
        $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject `
            -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 `
            -KeyExportPolicy Exportable -CertStoreLocation Cert:\CurrentUser\My `
            -NotAfter (Get-Date).AddYears(10)
        [IO.File]::WriteAllBytes($public, $cert.Export([Security.Cryptography.X509Certificates.X509ContentType]::Cert))
        Write-Output "Created $subject, thumbprint $($cert.Thumbprint), valid until $($cert.NotAfter.ToString('yyyy-MM-dd'))."
        Write-Output "Public part: $public. Commit it; Setup installs it with the driver."
    }
    'Backup' {
        $found = Find-Publisher
        if ($found.Count -ne 1) { throw "Expected one $subject with a private key, found $($found.Count)." }
        $password = Read-Host -AsSecureString 'Password for the backup'
        Export-PfxCertificate -Cert $found[0] -FilePath $Backup -Password $password | Out-Null
        Write-Output "Exported to $Backup. Keep it offline."
    }
    'Show' {
        $found = Find-Publisher
        if ($found.Count -ne 1) { throw "Expected one $subject with a private key, found $($found.Count). Run with -Create once." }
        $found[0].Thumbprint
    }
}
