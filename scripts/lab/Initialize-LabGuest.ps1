<#
.SYNOPSIS
Prepare a Windows lab guest for unattended Rustyshine tests. Run it in the guest as administrator.

.DESCRIPTION
Creates the local administrator `rslab` and signs it in automatically at boot, so the
guest always has an interactive desktop: Setup, the lock screen, XInput, Windows.Gaming.Input
and every other check that needs a signed-in user run there through Invoke-InSession.ps1.

The password is random, generated here and handed to Winlogon as the LSA secret
DefaultPassword, as Sysinternals Autologon does. It is never printed or written to a file.
Running the script again keeps the account and draws a new password.

-Remove turns automatic sign-in off and deletes the account and its profile.
#>
[CmdletBinding()]
param(
    [string]$User = 'rslab',
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
$winlogon = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'

if (-not ('RustyshineLab.LsaSecret' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace RustyshineLab {
    public static class LsaSecret {
        [StructLayout(LayoutKind.Sequential)]
        struct LSA_UNICODE_STRING { public ushort Length; public ushort MaximumLength; public IntPtr Buffer; }
        [StructLayout(LayoutKind.Sequential)]
        struct LSA_OBJECT_ATTRIBUTES {
            public int Length; public IntPtr RootDirectory; public IntPtr ObjectName;
            public uint Attributes; public IntPtr SecurityDescriptor; public IntPtr SecurityQualityOfService;
        }
        [DllImport("advapi32.dll")] static extern uint LsaOpenPolicy(IntPtr system, ref LSA_OBJECT_ATTRIBUTES attributes, uint access, out IntPtr policy);
        [DllImport("advapi32.dll")] static extern uint LsaStorePrivateData(IntPtr policy, ref LSA_UNICODE_STRING key, IntPtr data);
        [DllImport("advapi32.dll")] static extern uint LsaClose(IntPtr policy);
        [DllImport("advapi32.dll")] static extern int LsaNtStatusToWinError(uint status);
        const uint POLICY_CREATE_SECRET = 0x20;

        static LSA_UNICODE_STRING Text(string value) {
            var text = new LSA_UNICODE_STRING();
            text.Buffer = Marshal.StringToHGlobalUni(value);
            text.Length = (ushort)(value.Length * 2);
            text.MaximumLength = (ushort)(value.Length * 2 + 2);
            return text;
        }

        // null deletes the secret.
        public static void Store(string name, string value) {
            var attributes = new LSA_OBJECT_ATTRIBUTES();
            attributes.Length = Marshal.SizeOf(attributes);
            IntPtr policy;
            uint status = LsaOpenPolicy(IntPtr.Zero, ref attributes, POLICY_CREATE_SECRET, out policy);
            if (status != 0) throw new System.ComponentModel.Win32Exception(LsaNtStatusToWinError(status));
            var key = Text(name);
            IntPtr data = IntPtr.Zero;
            try {
                if (value != null) {
                    var secret = Text(value);
                    data = Marshal.AllocHGlobal(Marshal.SizeOf(secret));
                    Marshal.StructureToPtr(secret, data, false);
                }
                status = LsaStorePrivateData(policy, ref key, data);
                if (status != 0) throw new System.ComponentModel.Win32Exception(LsaNtStatusToWinError(status));
            } finally {
                if (data != IntPtr.Zero) {
                    var secret = (LSA_UNICODE_STRING)Marshal.PtrToStructure(data, typeof(LSA_UNICODE_STRING));
                    Marshal.ZeroFreeGlobalAllocUnicode(secret.Buffer);
                    Marshal.FreeHGlobal(data);
                }
                Marshal.FreeHGlobal(key.Buffer);
                LsaClose(policy);
            }
        }
    }
}
'@
}

if ($Remove) {
    Set-ItemProperty -LiteralPath $winlogon -Name AutoAdminLogon -Value '0'
    Remove-ItemProperty -LiteralPath $winlogon -Name DefaultUserName, DefaultDomainName, DefaultPassword -ErrorAction SilentlyContinue
    [RustyshineLab.LsaSecret]::Store('DefaultPassword', $null)
    $account = Get-LocalUser -Name $User -ErrorAction SilentlyContinue
    if ($account) {
        Get-CimInstance Win32_UserProfile | Where-Object SID -eq $account.SID.Value | Remove-CimInstance
        Remove-LocalUser -Name $User
    }
    Write-Output "Automatic sign-in is off and $User is gone."
    return
}

# 32 characters from a CSPRNG; the alphabet avoids characters that need quoting.
$alphabet = [char[]]'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789-_.!'
$bytes = [byte[]]::new(32)
[Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$plain = -join ($bytes | ForEach-Object { $alphabet[$_ % $alphabet.Length] })
$secure = ConvertTo-SecureString $plain -AsPlainText -Force

$account = Get-LocalUser -Name $User -ErrorAction SilentlyContinue
if ($account) {
    $account | Set-LocalUser -Password $secure -PasswordNeverExpires $true
} else {
    $account = New-LocalUser -Name $User -Password $secure -PasswordNeverExpires `
        -FullName 'Rustyshine lab' -Description 'Signs in at boot for unattended Rustyshine tests'
}
if (-not (Get-LocalGroupMember -SID S-1-5-32-544 | Where-Object SID -eq $account.SID)) {
    Add-LocalGroupMember -SID S-1-5-32-544 -Member $account
}

# Winlogon reads the password from the LSA secret; the registry holds only the name.
[RustyshineLab.LsaSecret]::Store('DefaultPassword', $plain)
Remove-Variable plain
Set-ItemProperty -LiteralPath $winlogon -Name AutoAdminLogon -Value '1'
Set-ItemProperty -LiteralPath $winlogon -Name DefaultUserName -Value $User
Set-ItemProperty -LiteralPath $winlogon -Name DefaultDomainName -Value $env:COMPUTERNAME
Remove-ItemProperty -LiteralPath $winlogon -Name DefaultPassword, AutoLogonCount -ErrorAction SilentlyContinue

# Windows Hello passwordless mode hides password sign-in, automatic sign-in included.
$passwordless = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\PasswordLess\Device'
New-Item -Path $passwordless -Force | Out-Null
Set-ItemProperty -LiteralPath $passwordless -Name DevicePasswordLessBuildVersion -Value 0 -Type DWord

# A new profile would otherwise stop at the first sign-in animation and the privacy questions.
$system = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
Set-ItemProperty -LiteralPath $system -Name EnableFirstLogonAnimation -Value 0 -Type DWord
$oobe = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE'
New-Item -Path $oobe -Force | Out-Null
Set-ItemProperty -LiteralPath $oobe -Name DisablePrivacyExperience -Value 1 -Type DWord

# The desktop stays awake and unlocked until a scenario locks it on purpose.
& powercfg.exe /change monitor-timeout-ac 0
& powercfg.exe /change standby-timeout-ac 0
& powercfg.exe /change hibernate-timeout-ac 0
Set-ItemProperty -LiteralPath $system -Name InactivityTimeoutSecs -Value 0 -Type DWord

# Setup adds no firewall rule: an owner allows the app at Windows' first prompt, which no one
# sees in the lab. The installed service gets the same program rule here.
$rule = 'Rustyshine lab: installed service'
if (-not (Get-NetFirewallRule -DisplayName $rule -ErrorAction SilentlyContinue)) {
    New-NetFirewallRule -DisplayName $rule -Direction Inbound -Action Allow -Profile Any `
        -Program 'C:\Program Files\Rustyshine\rustyshine.exe' | Out-Null
}

New-Item -ItemType Directory -Force -Path C:\lab\jobs | Out-Null
Write-Output "$User signs in at the next boot. Restart the guest to start its desktop."
