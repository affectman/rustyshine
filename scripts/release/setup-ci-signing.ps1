<#
.SYNOPSIS
Gives GitHub Actions its own release key, so that release.yml signs Rustyshine-Setup.exe.

.DESCRIPTION
Run once by the maintainer, with `gh` signed in to an account that administers the repository:

  1. creates a new Ed25519 key with OpenSSL (Git for Windows ships one) in a temporary folder only
     the current user can read, and deletes it at the end;
  2. stores the private key (PKCS#8 DER in hex) as the secret RUSTYSHINE_CI_SIGNING_KEY of the
     environment `release-signing`, which only `v*` and `preview-*` tags may use;
  3. sets the repository variable RUSTYSHINE_CI_SIGN_RELEASES to 1;
  4. appends the public half to src/platform/windows/setup/release-keys.txt and prints it.

The key never reaches the screen, the repository or this machine's disk after the run. Commit
release-keys.txt afterwards: brokers trust the new key from the first release that carries it,
and that release must still be signed with the maintainer's key (scripts/package.ps1), or an
installed host updates to it only with administrator rights.

  pwsh -File scripts/release/setup-ci-signing.ps1
#>
[CmdletBinding()]
param(
    [string]$Repository = 'affectman/rustyshine',
    [string]$OpenSsl = (Join-Path $env:ProgramFiles 'Git/usr/bin/openssl.exe')
)
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$keys = Join-Path $root 'src/platform/windows/setup/release-keys.txt'
if (!(Test-Path -LiteralPath $OpenSsl)) { throw "No OpenSSL at $OpenSsl" }

function Invoke-Gh {
    & gh @args
    if ($LASTEXITCODE) { throw "gh $($args -join ' ') failed" }
}

# The environment: only release and preview tags may read its secret.
Invoke-Gh api --silent -X PUT "repos/$Repository/environments/release-signing" `
    -F 'deployment_branch_policy[protected_branches]=false' -F 'deployment_branch_policy[custom_branch_policies]=true'
$existing = @(gh api "repos/$Repository/environments/release-signing/deployment-branch-policies" --jq '.branch_policies[] | .type + ":" + .name')
foreach ($pattern in 'v*', 'preview-*') {
    if ("tag:$pattern" -notin $existing) {
        Invoke-Gh api --silent -X POST "repos/$Repository/environments/release-signing/deployment-branch-policies" -f "name=$pattern" -f type=tag
    }
}

$work = Join-Path ([IO.Path]::GetTempPath()) "rustyshine-ci-key-$([Guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $work | Out-Null
try {
    # Only the current user may read the folder while the key is in it.
    icacls $work /inheritance:r /grant:r "$($env:USERNAME):(OI)(CI)F" | Out-Null
    $private = Join-Path $work 'ci.der'
    $public = Join-Path $work 'ci.pub.der'
    & $OpenSsl genpkey -algorithm ed25519 -outform DER -out $private
    if ($LASTEXITCODE) { throw 'OpenSSL could not create the key' }
    & $OpenSsl pkey -inform DER -in $private -pubout -outform DER -out $public
    if ($LASTEXITCODE) { throw 'OpenSSL could not derive the public key' }
    $publicHex = [Convert]::ToHexString(([IO.File]::ReadAllBytes($public))[-32..-1]).ToLower()
    [Convert]::ToHexString([IO.File]::ReadAllBytes($private)) |
        gh secret set RUSTYSHINE_CI_SIGNING_KEY --env release-signing --repo $Repository
    if ($LASTEXITCODE) { throw 'Could not store the secret' }
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
Invoke-Gh variable set RUSTYSHINE_CI_SIGN_RELEASES --body 1 --repo $Repository

Add-Content -LiteralPath $keys -Value @(
    "# GitHub Actions (release.yml, environment release-signing), created $(Get-Date -Format yyyy-MM-dd).",
    $publicHex
)
"The CI release key is stored. Its public half, now in release-keys.txt:"
$publicHex
