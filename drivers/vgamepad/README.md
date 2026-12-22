# Rustyshine Virtual Gamepads

A UMDF driver for Windows 11 x64 on top of the built-in Virtual HID Framework (VHF). It replaced ViGEmBus. Rustyshine plugs virtual gamepads in through it for the length of a stream.

The driver logic is written in Rust: pads and their owners, the report queue, the 250 Hz stream of the PlayStation pads, feature requests and output reports. The control protocol and the HID reports of all three pads live in the shared crate [`drivers/gamepad-wire`](../gamepad-wire), which the host uses too. The C++ glue in `wdk.cpp` calls WDF through the WDK headers. The version is set only in `Cargo.toml`; `DriverVer`, the DLL's VERSIONINFO and the `QUERY` reply come from it.

## Why it is built this way

With Secure Boot on, a kernel driver loads only with Microsoft's signature, and Rustyshine's drivers are signed with their own certificate, `CN=Rustyshine Driver Publisher`. So the driver runs in user mode: `vhf.sys`, `hidclass` and `xinputhid` are stock Windows drivers. A real Xbox 360 pad cannot be made this way: `xusb22.sys` serves it on top of a USB device, and VHF creates only HID devices.

## What Windows sees

- After installation the `Root\RustyshineGamepad` device (class System) creates no pad. Pads appear on the `PLUG` command, at most 16 at a time.
- **Xbox.** A Bluetooth Xbox Wireless Controller HID device (045E:0B13) with the real pad's descriptor byte for byte. Hardware ID `HID\VID_045E&PID_0B13&IG_00`, with `HID\VID_045E&PID_02FF&IG_00` as the fallback. By these the built-in `xinputhid.sys` (`C:\Windows\INF\xinputhid.inf`) turns the pad into an XInput controller. XInput, Windows.Gaming.Input, GameInput and DirectInput all see it, and Windows assigns the player number. For the first 1.5 s the driver repeats the last state every 10 ms; after that reports go only on changes. Otherwise `xinputhid`, which opens the device late, would miss a button held at the moment of plugging in. A constant stream would look like gamepad activity to games.
- **DS4.** A wired DualShock 4 (054C:05C4, CUH-ZCT1), as ViGEmBus made it: the 467-byte descriptor and answers to all 43 feature reports. 0x02 is the ViGEmBus calibration, 0x12 and 0x81 the pad address, 0xA3 the firmware, the rest zeros of the right length. The device path is `HID#VID_054C&PID_05C4#…`, as with a USB pad. The driver repeats the last state every 4 ms with its own clock (unit 5.33 µs) and counter, as a real pad does.
- **DualSense.** A wired DualSense (054C:0CE6): the 273-byte descriptor of a real pad and answers to its feature reports: 0x05 is the calibration, 0x09 the pad address, 0x20 the firmware (update version 2.24), the rest zeros of the right length. Windows, SDL and Steam know it by the vendor and product ID. The last state repeats every 4 ms with the pad's own clock (unit 0.33 µs) and counter. A game's trigger effects arrive in output report 0x02 and go to the host as they are.
- The Xbox hardware IDs can be replaced without a rebuild: REG_MULTI_SZ `XboxHardwareIds` in the device's hardware key, `Lab.ps1 XboxIds`. This is for testing, in case Microsoft changes `xinputhid.inf`.

## Control protocol

Interface `{1d5d2e82-e546-47b6-aec9-45f94d135c9d}`. The device SDDL: `SY` and `BA` have full access, `IU` (any signed-in user) read and write, `UD` is the UMDF host.

Pads belong to the handle that opened the interface. Closing the handle or a crash of the process removes them. Commands are buffered, every field is little-endian, and the first field of a request is protocol version 1.

| Command | Code | Request | Reply |
|---|---|---|---|
| QUERY | `0x22e440` | 4 bytes: version | 16 bytes: protocol version, number of slots and free slots, a bit mask of the profiles this driver has, driver version |
| PLUG | `0x22e444` | 12 bytes: version, profile (1 = Xbox, 2 = DS4, 3 = DualSense), client controller number, pad address (6 bytes) | 4 bytes: pad id |
| UNPLUG | `0x22e448` | 4 bytes: version, id | none |
| REPORT | `0x22e44c` | a 6-byte header (version, id, length) and the profile's full input report with its report ID | none |
| FEEDBACK | `0x22e450` | 4 bytes: version | 68 bytes: id, length, output report. The request waits until a game writes something |

- The profiles in the QUERY reply let a newer host work with an older driver: without DualSense in the mask it plugs in a DS4.
- The pad address sets its identity in the system: instance ID, container ID and the address in the feature reports of the PlayStation pads. The host passes the same address for the same profile and controller number, so games and Steam keep a pad's settings between sessions.
- **Report queue.** Reports go to Windows one at a time, when VHF is ready for the next. Button and touch transitions are kept in order. From 32 queued reports on, a report that differs only in analog values replaces the last one. The queue holds at most 256 reports.
- **Feedback.** A newer output report replaces a waiting one of the same pad only if it sets the same parts: one that sets only the color does not push out the rumble before it. Xbox gets report 0x03 (grip and trigger motors, 0–100 %), DS4 gets 0x05 (motors, color, blinking), DualSense gets 0x02 (motors, trigger effects, color, LEDs).

The driver writes to the ETW provider `{95aafe6d-df50-49f0-82e1-8b103bc02c1d}`: WDF statuses and VHF errors. There are no per-report events.

## Building

You need Rust from the repository root, MSVC x64, Windows SDK `10.0.26100.0` and the [WDK NuGet `10.0.26100.6584`](https://www.nuget.org/packages/Microsoft.Windows.WDK.x64/10.0.26100.6584). For a release `scripts/build-drivers.ps1` builds both drivers.

```powershell
cargo test --locked                       # pads, queue, the pads' clock, no WDK needed
$env:RUSTYSHINE_WDK_ROOT = 'C:/WDK-extracted/c'
cargo clippy --locked --features driver --all-targets -- -D warnings
./Build.ps1 -WdkRoot 'C:/WDK-extracted/c' -ValidateOnly
```

`Build.ps1` works as the monitor's does: `stampinf`, InfVerif, Inf2Cat, signtool. A lab package also gets `devgen.exe`, `Lab.ps1` and `pad.exe`, the client from `lab/`.

## Lab

Signing the lab package and trusting it on the VM work as in the [monitor's README](../vdisplay/README.md#lab-signing). Then, in an administrator PowerShell in the guest:

```powershell
./Lab.ps1 Add        # installs the device, compares the DLL in the Driver Store
./pad.exe query      # driver version and free slots
./pad.exe xbox       # XInput: sticks, triggers, buttons, Guide, rumble, latency, unplug
./pad.exe ds4        # HID: feature reports, 250 Hz and the clock, buttons, sensors, touchpad, rumble and color
./pad.exe dualsense  # the same as ds4, with the microphone button and an effect on the right trigger
./pad.exe hold ds4 60   # a pad for a minute of manual checks: joy.cpl, SDL3 testcontroller, Steam
./Lab.ps1 Smoke      # twice Add → pad xbox → pad ds4 → pad dualsense → Remove
./Lab.ps1 Purge      # remove the device and every copy of the package
```

The host's hardware tests (`cargo test -- --ignored gamepad`) check the same paths through `Gamepads`, as a real session does.

## Known differences from real pads

- VHF does not pass `HidD_SetOutputReport` to the driver. Output reports arrive only through WriteFile, which SDL, Steam and browsers use.
- The Bluetooth Xbox Series descriptor has no battery report, so `XInputGetBatteryInformation` answers "no battery".
- When a DS4 appears, the Windows GameInput service writes "motors off, light black" to it by itself. The same happens with a real pad.
- A real DualSense on a cable is also a sound card, and its finest vibration is sound. VHF makes only HID devices, so a game that vibrates only through that sound card stays silent. Ordinary rumble and trigger effects work.
- Kernel-level anti-cheats see the virtual devices, as they saw ViGEmBus.
- ARM64 is not supported: a self-signed UMDF driver does not install there.
