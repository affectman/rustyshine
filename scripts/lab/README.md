# Rustyshine lab

Runs that need a Windows desktop and a real stream happen without a person on the Hyper-V VM `Rustyshine-Win11-Lab`. One command installs a build, checks the gamepad driver the way games see it, and runs end-to-end scenarios over the network: client → host in the VM → game → feedback to the client. The scenarios cover both gamepads, keyboard and mouse, and the picture itself. Keyboard, mouse and picture run twice: with the headless `labclient` and with the real Rustylight player.

```powershell
# The full cycle, on demand: a clean install and an update from release 1.0.1, each from its own snapshot.
pwsh -File scripts/lab/Test-LabCycle.ps1 -Setup target/preview-x/Rustyshine-Setup.exe

pwsh -File scripts/lab/Test-Lab.ps1                                              # the build already installed
pwsh -File scripts/lab/Test-Lab.ps1 -Setup target/preview-x/Rustyshine-Setup.exe # install on top and check
pwsh -File scripts/lab/Test-Lab.ps1 -Checkpoint lab-clean -Setup …               # after a rollback to a snapshot

# The update a release reaches its users by: the published release in the guest takes a signed
# Setup from its owner's double-click, through the service and without administrator rights.
pwsh -File scripts/lab/Test-LabUpdate.ps1 -Setup target/release-x/Rustyshine-Setup.exe

# The portable host without the services (rustyshine --console-host from the archive), from lab-clean.
pwsh -File scripts/lab/Test-LabPortable.ps1 -Zip target/package/Rustyshine-windows-x64.zip

# A long run: stream after stream, and whether a process of the host grows (handles by object type,
# threads, memory). -Kind desktop streams with no input at all, for a control series.
pwsh -File scripts/lab/Test-LabSoak.ps1 -Rounds 100
pwsh -File scripts/lab/Test-LabSoak.ps1 -Rounds 100 -Kind desktop
pwsh -File scripts/lab/Test-LabSoak.ps1 -Hours 2

# How often the installed host wakes up while nothing streams. A minute after a run, not sooner.
pwsh -File scripts/lab/Measure-LabIdle.ps1 -Seconds 60 -MaxWakeups 120

# The priority class the datagrams of a stream leave the installed host with, read on the guest's
# network card. -FromThisPc: the class a host that marks by itself gives them, with this PC as that host.
pwsh -File scripts/lab/Test-LabPriority.ps1

# The commands an owner attached to a game: their order, their rights and when they run.
pwsh -File scripts/lab/Test-LabCommands.ps1 -Checkpoint lab-release-X -Setup target/preview-x/Rustyshine-Setup.exe
```

VM snapshots:

| Snapshot | What it holds |
|---|---|
| `lab-clean` | Windows, `rslab` with automatic sign-in, the lab tools. No Rustyshine at all: no profile, no certificate, no driver packages (`Clear-LabRustyshine`). A snapshot made before 1.9 also carries the lab's own firewall rule for the installed service: `Test-Lab.ps1 -Setup` takes it away, so that the scenarios reach the host only through the rule Setup adds. `-KeepLabFirewallRule` leaves it for a Setup that is older and adds none |
| `lab-release-1.0.1` | The same plus the published Rustyshine 1.0.1 with display driver 0.5.0 and no gamepad driver |
| `lab-release-<version>` | `lab-clean` plus a later published release, installed by the lab user and paired with the lab's clients. `Test-LabUpdate.ps1` starts from the newest of them unless `-Checkpoint` names another. The release before the one being made is enough: 1.9.0 was the first whose service trusts the key of the release build in GitHub Actions |

Hyper-V does not take snapshots of a VM with a GPU-P adapter, even a stopped one. `Save-LabCheckpoint` and `Restore-LabCheckpoint` remove the adapter for the operation and give it back with the same video card. Its path is kept in `%LOCALAPPDATA%\RustyshineLab\gpu-partition.txt` in case the operation is interrupted. Snapshots are taken with the VM off.

After the PC reboots, the Default Switch hands out a new subnet. `Start-LabVm` gets the guest's new address from Hyper-V and writes it into the SSH configuration. In the guest SSH accepts private addresses rather than one old address of the PC: the `LocalSubnet` firewall rule and `from=` in `C:\ProgramData\ssh\rustyshine-lab_authorized_keys` are set up that way.

A VPN on the PC can claim the subnet the switch took. Everything the lab sends to its guest then leaves through the VPN, to whatever has that address there, and the only sign is a guest that "was not ready". `Start-LabVm` and `Wait-LabGuest` therefore check the route first (`Assert-LabRoute`) and refuse when this PC would reach the guest's address through any interface but the VM's switch. If the route is right and a guest that shows its desktop still answers on no port, the PC's own network stack is in the way, a VPN client's filter for one: the next boot of the PC gives the switch another subnet.

The report goes to `target/lab/<time>/`: `summary.json`, the client's scenario reports, `input-probe.json`, `frame-h264/` and `frame-hevc/` with `frame-check.json` and the `frame-pattern.png` and `frame-pressed.png` frames from the stream, and a screenshot of the guest desktop. The player steps write `viewer-input/`, `viewer-frame-h264/` and `viewer-frame-hevc/`: the same plus the input script (`input-script.txt`), the player's per-second statistics (`viewer-stats.txt`) and its session log (`viewer-session.jsonl`). The exit code is 0 only when every step is green.

`-SkipViewer` skips the player steps, `-VisibleViewer` shows its window (by default it is hidden and does not touch the PC's cursor and keyboard).

## What it is made of

| File | Where it runs | What it does |
|---|---|---|
| `Initialize-LabGuest.ps1` | guest, administrator | The `rslab` user with automatic sign-in: a random password, stored only as an LSA secret. No first sign-in wizard and no idle lock. `-Remove` undoes all of it |
| `Invoke-InSession.ps1` | guest | A command on the `rslab` desktop through a one-off Task Scheduler task, with the full token and no UAC. `-Limited` runs it with the filtered token |
| `LabHost.psm1` | PC | SSH and copying, desktop tasks, screenshots, VM snapshots. Client pairing and scenarios |
| `client/` (`labclient`) | PC | A headless Moonlight client on Rustylight's core: `pair`, `check`, `launch <title>... [leave]` (open a catalog entry and wait for its picture, or print the host's refusal; quit it and open the next at once; `leave` drops the last connection instead of quitting its session) and `scenario xbox\|ds4\|dualsense\|input\|frame\|login` |
| `rustylight.exe` from the Rustylight checkout next to this one (`../rustylight`) | PC | The real Rustylight player (`target/release`, or the path in `RUSTYLIGHT_VIEWER`). Profile, pairing and logs live in `%LOCALAPPDATA%\RustyshineLab\viewer` |
| `SessionProbe.ps1` | guest, administrator | What a `Test-LabSignIn.ps1` pass left behind: who is on the console, Rustyshine events, how many times the service leased a monitor, whether the monitor and the layout journal remain |
| `HandleProbe.ps1` | guest, administrator | What every `rustyshine.exe` holds: handles by object type from the kernel's handle table, threads and private memory. `Test-LabSoak.ps1` reads it after every round and judges each process on its trend (Theil-Sen slope per round after the warm-up), so one handle a stream fails the run however noisy the readings are; a restarted or vanished process fails it too, since it proves nothing. `-Detail <type> -Role <role>` lists the handles of one type with what they point at |
| `IdleProbe.ps1` | guest, administrator | How often the installed host wakes up while nothing streams: wakeups a second and the share of a core for every `rustyshine.exe`, with the threads behind them by name. `Measure-LabIdle.ps1` runs it from the PC and, with `-MaxWakeups`, fails above a limit |
| `DscpProbe.ps1` | guest, administrator | The DSCP class of the stream datagrams that pass the guest's network card: a `pktmon` capture of UDP ports 47998 and 48000, counted by class. `Test-LabPriority.ps1` runs it from the PC around a stream of the Rustylight player from the host installed in the guest, with the experiment turned on for that stream, and fails unless video left as DSCP 40 and audio as DSCP 56. The network service of that host may not ask qWAVE itself, so this is the check of the broker marking for it. With `-FromThisPc` the capture runs around the ignored test `marked_datagrams_leave_with_their_class`, which sends marked datagrams from this PC the way a portable host marks its own |
| `UpdateProbe.ps1` | guest, standard token | The owner's double-click on a `Rustyshine-Setup.exe`: starts it, presses **Update** in its window through UI Automation, waits for the last page and closes it. It never presses **Install**, whose UAC prompt nobody would answer. `Test-LabUpdate.ps1` runs it after rolling the guest back to a release and fails unless Setup offered the update, Windows showed no UAC prompt and the installed version became the Setup's. With `-StartupEntry` a copy of the old program holds its file in the middle of the update, as the startup entry may right after sign-in |
| `InputProbe.ps1`, `FrameProbe.ps1` | guest, standard token | Full-screen probe windows: a record of what arrived from keyboard and mouse, and a pattern that changes on Space |
| `frame_check.py` | PC | Decodes the recorded stream (PyAV), finds the pattern and measures the time from key press to frame |
| `drivers/vgamepad/lab` (`pad.exe`) | guest | Driver checks (`xbox`, `ds4`, `dualsense`), the scenario probe (`probe xbox\|ds4\|dualsense`) and `hold <pad> <seconds>`, which keeps a pad plugged in and prints every output report it gets |

A scenario is a handshake. The client repeats a marked controller state, the probe sees it in XInput or HID and answers with feedback that only that state explains, and the client moves to the next step. The clocks of the two machines play no part.
- **Xbox:**
  1. a mark in XInput → rumble 50/25 %;
  2. A+LB, LT=200 → 12/75 %;
  3. unplug.
- **DS4:**
  1. a request for sensors at 250 Hz;
  2. Cross, battery 40 % unplugged, a touch in the center, 90 °/s and 1 g in HID → light bar color 10,20,30;
  3. release → motors 120/60;
  4. unplug.
- **DualSense:** the steps of the DS4 with the microphone button held as well. Before the light bar color the probe puts a weapon effect on the right trigger, and the client waits for that effect. After the unplug it waits until that trigger is free again.
- **Keyboard and mouse** (`InputProbe.ps1`): a click in the center gives the window focus, then `abc123`, Enter, the text `Привет 🎮` (Unicode arrives as `VK_PACKET`), a move, a right click, the wheel up and down, and a middle click at point (400,180) of a 1280×720 frame, then F12. The middle click checks the coordinate mapping: on a screen of another shape it must land in the right quarter of the screen, clear of the bars. The probe records what arrived and the lab compares. Characters are compared by their UTF-16 codes: the guest console's OEM code page mangles Cyrillic on the way back.
- **Picture, H.264 and HEVC** (`FrameProbe.ps1`): four colored quadrants and a square in the center that switches from black to yellow and back on Space. The client records the stream and the send time of 40 presses, 400 ms apart (`LABCLIENT_PRESSES` changes the number). The report gets p50, p95 and the maximum. `frame_check.py` decodes the recording, finds the pattern and, for each press, the first frame that shows it. The time is taken on the client's clock: from sending the key to receiving the frame, without decoding or presenting. The threshold is 500 ms. The shape of the center square checks that the host kept the screen's proportions (the VM's 1024×768 screen in a 1280×720 stream comes with bars at the sides). A stretched picture is a failure.

- **Sign-in through the Windows screen and locking under a stream** is a separate run, `Test-LabSignIn.ps1`, outside `Test-Lab.ps1`. Each pass opens Desktop with a virtual monitor, types the `rslab` password through the stream (`labclient scenario <address> login`) and checks the guest (`SessionProbe.ps1`):
  - `move`: the `rslab` session is disconnected (`tsdiscon 1`), the stream opens on the sign-in screen of a session without a user, and typing the password brings the session back to the console. That is what signing in after closing RDP looks like;
  - `lock`: the lock screen of the user's own session;
  - `lock-in-stream`: the desktop locks while the stream runs; the same stream shows the lock screen and, after the password, the desktop again;
  - `lock-after`: the lab's devices ask for Windows to be locked when they leave (`lock_after_stream` in their profiles). A stream opens the desktop and ends; the host must lock Windows behind it, with the displays back first. The next stream signs in through that lock screen and takes the wish back in the owner's panel while it runs, so the desktop stays open behind it: the panel answers only on an unlocked desktop, and the profile is read when the device leaves.

  A pass fails if the host closed the stream, `rslab` did not come back to the console, the desktop opened on a monitor other than the stream's, or the network service leased a monitor more than once (`Stream monitor leased` lines in its log). Switches: `-WithoutSignInMonitor` turns off "Stream monitor on the sign-in screen" (on by default), `-Exclusive` selects exclusive mode, `-WithoutGuestMonitor` disconnects the guest's Hyper-V display so that the console keeps a single 1024×768 fallback path, like a PC with its monitor switched off. The `rslab` password is random, so the run sets a temporary one and restores automatic sign-in at the end by running `Initialize-LabGuest.ps1` again. The `login` scenario does not inspect the picture and passes even with a wrong password: only the guest can tell that the sign-in happened. `LABCLIENT_WATCH_SECONDS` sets how many seconds after Enter the client counts frames, `LABCLIENT_WAIT_SECONDS` the pause before typing the password, during which the run locks the desktop.

- **Commands before and after a game** are a separate run too, `Test-LabCommands.ps1`. It adds four games to the guest's catalog, approves them in the owner's panel and opens them with `labclient launch`. Every command and every game writes a line with its rights and the size of the screen it sees, so the order comes from the guest and not from the host's log:
  - `ordinary`: commands, game, commands; the first see the stream's monitor, the last the guest's own screen;
  - `again`: the game of the pass before still runs, and only its commands run once more;
  - `next`: the device quits that game and starts another at once, and the commands after the first come before those of the second;
  - `elevated`: the game runs as administrator and the commands around it do not. Windows answers the UAC prompt itself for the run (`ConsentPromptBehaviorAdmin`, put back at the end);
  - `slow`: a command that does not end holds the game for 5 seconds and no longer;
  - `lock`: the device asks for Windows to be locked when it leaves, and the commands run before the lock;
  - `locked`: the connection breaks and Windows is locked at once. A minute later the session is over, and the commands wait until the desktop is unlocked (`Restore-LabConsole`).

**The real Rustylight player.** `labclient` checks the protocol but bypasses everything a user has: the keyboard layout, pointer modes, the decoder, presentation, audio and the session log. So after the `labclient` scenarios, `rustylight stream <guest> Desktop` goes through the same probes:
- **Pairing:** `rustylight pair <guest> --pin NNNN`; the same `Approve-LabPairing` enters the PIN in the owner's panel. The "still paired" check is `rustylight list <guest>`.
- **The scripter.** The player reads a script from `RUSTYLIGHT_TEST_INPUT` (commands `frames`, `wait`, `pointer`, `move`, `click`, `wheel`, `key`, `down`/`up`, `mark`, `end`; see `clients/desktop/src/player/test_hooks.rs` in Rustylight). The events take the same path as SDL events: `Controls`, the layout, the pointer mode. The window in such a session counts as focused and does not capture the PC's mouse. The hooks work only with `RUSTYLIGHT_STREAM_SECONDS`; a normal session has none.
- **Keyboard and mouse:** the same checks as with `labclient`, except Unicode: a keyboard has no key for an emoji. The typed text must arrive as lowercase `abc123` and Enter, which catches a stuck modifier. Wheel up and wheel down are 100 ms apart: within one pass the player adds clicks up, and up plus down would give zero.
- **Picture:** the player writes every frame as it reached the decoder (`RUSTYLIGHT_TEST_RECORD`, the `labclient` format), and `frame_check.py` measures press → frame the same way. From the session log (`RUSTYLIGHT_RECORD_METRICS`) the report gets frames received and presented, decode time, the decoder queue, latency by the host's probe, losses and FEC, and the audio buffer. It fails if the player presented fewer than 95 % of the frames it received.

- **A/B of two player builds:** `Compare-LabViewer.ps1 -A <exe> -B <exe> [-Rounds N]` runs the picture scenario through each build in ABBA order and builds a table of press → frame (p50, p95), the player's CPU in percent of a core (all its threads), frames presented and decode time. The report is `target/lab/ab-<time>/compare.json`. The press → frame spread in this VM is about 10 ms: a difference under 2–3 ms shows only over many rounds.
- Player pairing always starts from a clean profile: after a rollback to a snapshot the host has a new certificate, and an old profile would refuse it as a "changed computer".

The probes run with a standard user token, as a game does. Windows (UIPI) does not pass input to elevated windows until the owner allows it in the panel. Checking that permission is a separate future scenario.

## Setup (once)

1. SSH to the guest is configured: `%LOCALAPPDATA%\RustyshineLab\ssh\config`, alias `rustyshine-lab`.
2. Guest: `Import-Module ./scripts/lab/LabHost.psm1; Install-LabTools; Invoke-LabGuest '& C:\lab\tools\Initialize-LabGuest.ps1'; Restart-LabGuest`.
3. Rustyshine is installed in the guest from the `rslab` session (`Test-Lab.ps1 -Setup …`). Setup allows an update only to the account that installed it.
4. Build the tools on the PC:
   ```powershell
   cargo build --release -p rustyshine-vgamepad-lab --manifest-path drivers/vgamepad/Cargo.toml --target-dir target/vgamepad
   ```
   `labclient` (`scripts/lab/client`) is built by every run that needs it (`Update-LabClient`): it takes Rustylight's core from the checkout next to this one (`../rustylight`), as `check.ps1 -Interop` does, so an older build in `target/labclient` would miss what the client gained since. For the player steps, build it there too: `cargo build --release -p rustylight`.
5. **Pairing.** The first `Test-Lab.ps1` does it by itself. The client asks to pair with a PIN, and the lab enters that PIN in the owner's panel in the guest: `GET /state` → `pending`, `POST /pin`. The client's identity is kept in `%LOCALAPPDATA%\RustyshineLab\labclient.json`.
6. **VM snapshots** (`Save-/Restore-LabCheckpoint`, `Test-Lab.ps1 -Checkpoint`) work only for a member of the Hyper-V Administrators group (S-1-5-32-578), and only after signing in to Windows again: the group enters the token at sign-in.
7. **Rebuilding the base snapshots:**
   1. `Restore-LabCheckpoint lab-clean`, `Clear-LabRustyshine` if needed, then `Save-LabCheckpoint lab-clean`;
   2. install a release from `gh release download vX -p Rustyshine-Setup.exe` through `Invoke-LabSession`, then `Save-LabCheckpoint lab-release-X`. After a release is published, `Test-Lab.ps1 -Checkpoint lab-clean -Setup <its Setup>` does the same and pairs the lab's clients; save the checkpoint and remove the one of the release before it (`Remove-VMSnapshot`): a checkpoint taken from a guest that ran for days holds every change since `lab-clean`, twenty gigabytes once.

## Limits

- **License.** The guest is Windows 11 Enterprise Evaluation, and the evaluation period is limited.
- **Steam, games with anti-cheat, real controllers and the Mac** remain manual acceptance.
