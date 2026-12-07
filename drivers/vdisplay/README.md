# Rustyshine Virtual Display

An IddCx UMDF driver for Windows 11 x64. Rustyshine uses it to create a virtual monitor for the length of a stream. The driver logic is written in Rust: EDID and modes, monitor leases, the frame loop. The C++ glue in `wdk.cpp` calls WDF and IddCx through the WDK headers. The version is set only in `Cargo.toml`; `DriverVer`, the DLL's VERSIONINFO resource and the `QUERY` reply all come from it.

## What Windows sees

- After installation the `Root\RustyshineVDisplay` adapter creates no monitor at all. `RSV0002` monitors appear only for a lease, at most four at a time.
- A persistent `RSV0001` monitor is created only when the DWORD `PersistentMonitor=1` is set in the device's hardware key. It is meant for a computer without a physical screen. Without that key Windows does not extend the desktop onto a virtual screen.
- HDR10 is on by default when the system has the IddCx 1.10 DDI. SDR or HDR is chosen per lease. The DWORD `ModeProfile` remains for diagnostics: 0 is Standard (SDR), 1 is Compatibility (the original 128-byte EDID with two modes), 2 is HDR10. The profile is read when the adapter starts.

## Modes and EDID

The mode list IddCx receives is always parsed from this monitor's EDID, so the driver never publishes a mode the description lacks. The parsing callbacks accept only EDIDs the driver generated itself (manufacturer `RSV`, checksums verified). Windows EDID overrides are rejected.

- **Catalog.** 25 SDR modes: 16:9 and 16:10, 1080p up to 240 Hz, 3440×1440 up to 100 Hz, 4K up to 120 Hz, and the fractional variants of the standard CTA formats. Modes are carried by DTDs, and 4K120 by VIC 118.
- **The client's mode.** A protocol 2 lease carries the client's mode. The driver builds the timing by the CVT-RB v2 rules and picks the total sizes so that the pixel clock is an exact multiple of the field step. The refresh rate Windows shows is therefore exactly the one requested, fractional rates included. The requested mode comes first and is preferred; the catalog follows it.
  - A mode that fits a DTD (up to 4095 pixels per side and up to 655.35 MHz) goes into the EDID base block.
  - Otherwise it goes into a DisplayID 2.0 Type VII block. That is how 3024×1964@120 and 4K120, for example, are described.
  - Limits: from 64×64 to 7680×4320, up to 240 Hz, pixel clock up to 4 GHz. Both sides must be even.

## Lease protocol

The interface `{c1fd9fa0-3c27-4ca2-be83-14ad0b09e8b8}` is open only to SYSTEM and administrators. Commands are buffered; every field is little-endian.

| Command | Code | Request | Reply |
|---|---|---|---|
| ACQUIRE v1 | `0x22e400` | 24 bytes: version 1, flags (1 = HDR), client GUID | 24 bytes: version, TargetId, lease (u64), adapter LUID |
| ACQUIRE v2 | `0x22e400` | 48 bytes: as v1 with version 2, then width, height, refresh numerator and denominator, render GPU LUID (low, high). Zeros in the mode or the LUID mean "catalog" and "no preference" | as v1, version 2 |
| RENEW, RELEASE | `0x22e404`, `0x22e408` | 16 bytes: version 1 or 2, flags 0, lease | none |
| QUERY | `0x22e40c` | 8 bytes: version, flags 0 | 40 bytes: protocol version, flags (ready, HDR, GPU choice, persistent monitor), number of slots and free slots, maximum width, height and refresh, driver version |

- A lease expires after 10 seconds without renewal. Closing the handle cancels the lease.
- One handle holds one lease. Repeating the same request returns the same lease.
- The render GPU is set for the whole adapter with `IddCxAdapterSetRenderAdapter` before a monitor appears. While a lease with a different preference is alive, a new one gets `STATUS_SHARING_VIOLATION` (Win32 `ERROR_SHARING_VIOLATION`). Windows treats the GPU choice as a hint.
- The frame loop runs in the MMCSS task "Distribution", as in Microsoft's sample.

## Building

You need Rust from the repository root, MSVC x64, Windows SDK `10.0.26100.0` and the [WDK NuGet `10.0.26100.6584`](https://www.nuget.org/packages/Microsoft.Windows.WDK.x64/10.0.26100.6584). Unpack the NuGet package and pass the path to its `c` folder.

```powershell
cargo test --locked                       # EDID, leases and session logic, no WDK needed
$env:RUSTYSHINE_WDK_ROOT = 'C:/WDK-extracted/c'
cargo test --locked --features driver
cargo clippy --locked --features driver --all-targets -- -D warnings
./Build.ps1 -WdkRoot 'C:/WDK-extracted/c' -ValidateOnly
```

`Build.ps1` builds the DLL, stamps `DriverVer` with `stampinf`, checks the INF with InfVerif and builds the catalog with Inf2Cat. With `-SigningThumbprint` it signs the DLL and the catalog. With `-TimestampUrl` it adds an RFC 3161 timestamp to the signature. A lab package also gets `devgen.exe`, `Lab.ps1` and `Session.ps1`.

### Lab signing

```powershell
$cert = New-SelfSignedCertificate -Subject 'CN=Rustyshine VDisplay Lab' `
    -Type CodeSigningCert -KeyExportPolicy NonExportable -CertStoreLocation Cert:/CurrentUser/My `
    -NotAfter (Get-Date).AddDays(2)
./Build.ps1 -WdkRoot 'C:/WDK-extracted/c' -SigningThumbprint $cert.Thumbprint
Export-Certificate -Cert $cert -FilePath '../../target/vdisplay/lab-package/lab-signer.cer'
```

Copy the contents of `package` to the lab VM. Then, in an administrator PowerShell in the guest:

```powershell
$publicCert = (Resolve-Path ./lab-signer.cer).Path
Import-Certificate -FilePath $publicCert -CertStoreLocation Cert:/LocalMachine/Root
Import-Certificate -FilePath $publicCert -CertStoreLocation Cert:/LocalMachine/TrustedPublisher
./Lab.ps1 Smoke
```

`Lab.ps1`:
- `Add` installs the adapter, compares the DLL in the Driver Store with the package and checks that no monitor appeared without a lease.
- `Profile [-Standard|-Compatibility|-Hdr] [-Persistent]` writes the settings and restarts the adapter. Without a profile key the driver picks the default profile.
- `Smoke` runs the `Add` → `Remove` cycle twice. Each cycle turns on `RSV0001` and checks the catalog, the EDID checksums and 4K120 in the CTA block through WMI. SudoVDA, if installed, must stay untouched.
- `Check` shows the adapter and the monitors, `Modes` the modes of `RSV0001`.

`Remove` removes only the device. Delete the `oem*.inf` package with `pnputil /delete-driver`; the temporary trust is removed from both stores by the certificate thumbprint.

## A lease from the command line

```powershell
./Session.ps1 -Query                                   # driver capabilities
./Session.ps1 -Width 3024 -Height 1964 -Refresh 120    # a monitor in the client's mode for 30 s
./Session.ps1 -Hdr -Width 2560 -Height 1440 -Refresh 120
./Session.ps1 -RenderLuid 0:1a2b3c -Width 1920 -Height 1080 -Refresh 60
./Session.ps1 -Protocol1                               # a host request from before protocol 2
```

The command prints the owner PID, the client GUID, the lease and the CCD pair `LUID/TargetId`. To reconnect the same client, pass the same `-ClientId`: the monitor's container and the EDID serial number are derived from it.

### Acceptance scenarios on the VM

Keep `./Lab.ps1 Check` running in a separate window during the scenarios.

| Scenario | Action and expected result |
|---|---|
| Installation | `./Lab.ps1 Add`. The adapter is healthy, there are no monitors, the desktop does not change. |
| The client's mode | `./Session.ps1 -Width 3024 -Height 1964 -Refresh 120`. One `RSV0002` appears. In the console session CCD shows this mode as preferred and available. |
| Normal exit | `./Session.ps1 -Seconds 15`. The `RSV0002` monitor appears and goes away when the command ends. |
| The owner crashes | Start `./Session.ps1 -Seconds 60` in a separate process and kill it by `OwnerPid`. The monitor goes away on the next timer pass. |
| Missed renewal | `./Session.ps1 -Seconds 25 -NoRenew`. The monitor goes away after 10 seconds while the process is still waiting. |
| Parallel leases | Four processes with different GUIDs. A fifth request, and the same GUID from another handle, are refused. |
| GPU choice | Two leases with different `-RenderLuid`. The second is refused while the first is alive. |
| Adapter restart | Run `./Lab.ps1 Profile` with a lease active. The lease ends; a new one gets a new monitor. |
| Access control | `Session.ps1` from a standard account. Opening the interface is refused. |
| Protocol 1 | `./Session.ps1 -Protocol1`. The monitor gets the catalog with 1080p60 as the preferred mode. |

The driver writes to the ETW provider `{94fa1d35-769a-48e4-8f4f-a0633f67fd79}`:
- WDF and IddCx statuses;
- the selected profile and the persistent monitor;
- the preferred and the actual GPU;
- the first processed frame;
- why the frame loop exited.

There are no per-frame events.
