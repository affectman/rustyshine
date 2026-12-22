# Building Rustyshine for macOS and Linux locally

These scripts produce artifacts on disk. They need installed tools and local inputs. Run the commands in PowerShell 7 from the repository root or by absolute path.

## Windows → macOS arm64

Prepare the Rust target `aarch64-apple-darwin`, Python 3, CMake, Ninja, a full Zig 0.14.1 kit and a local macOS SDK. The tested kit uses MacOSX14.5.sdk and LLVM Clang with `ld64.lld.exe` from Visual Studio. Cargo may also build the panel, which needs Node.js and npm.

```powershell
$root = 'C:/build-tools'   # wherever the tools are unpacked
$tools = @{
    Sdk = "$root/MacOSX14.5.sdk"
    Zig = "$root/zig/zig.exe"
    Clang = "$root/llvm/bin/clang.exe"
    CMake = "$root/cmake/bin/cmake.exe"
    Ninja = "$root/ninja/ninja.exe"
}
./scripts/release/build-macos.ps1 @tools
```

C and C++ are compiled with Zig. Rust hands Mach-O linking to Clang and LLD. The target is Apple Silicon with macOS 13 as the minimum. The binary lands in `target/cross-macos/aarch64-apple-darwin/release/rustyshine`. `-TargetDirectory` picks another artifact folder, `-Offline` keeps Cargo away from the registry, `-CheckOnly` checks that the inputs exist.

For a local ZIP, add `-Package` to the same call and pass the paths to Bash from Git for Windows and to `rcodesign.exe`.

```powershell
./scripts/release/build-macos.ps1 @tools -Package `
    -Bash 'C:/Program Files/Git/bin/bash.exe' `
    -Rcodesign "$root/apple-codesign/rcodesign.exe"
```

The packager creates `package/Rustyshine-macos-arm64.zip` in the target folder and signs the app ad hoc. The SDK, tool binaries and keys stay outside the repository. For a full check, run the app on Apple Silicon with macOS 13 or later.

## Linux x86-64 in a container

The build machine needs Git, Node.js with npm, and Docker with access to a local Linux container engine. Prepare a local `linux/amd64` image with Rust and a C/C++ toolchain, CMake, Git, Python 3, Bash and tar, for example your own Debian bookworm image with these tools. The Rust in the image must match `rust-toolchain.toml` of the commit being built.

```powershell
./scripts/release/build-linux.ps1 -Image rustyshine-builder:local -OutputDirectory target/release-linux
```

The script builds exactly `HEAD`, including the commit SHA and date for the embedded version. On the host it builds the panel from a separate copy of the same commit, then hands the bundle and the panel to a new container with the inputs mounted read-only. The container uses the existing image and is removed afterwards. The `Rustyshine-linux-x64.tar.gz` archive is copied to the output folder. Building the dependencies needs registry caches or access to the registries. `-CheckOnly` checks the commands and the output path without starting Docker.

The wrapper tests run with `python scripts/release/test_release.py`.

## A release candidate in GitHub Actions

A release starts with its version: `pwsh -File scripts/release/bump-version.ps1 <version>` sets `[package]` of `Cargo.toml` and its `Cargo.lock` entry, the only place the host keeps it. Rustylight has the same script for its packages.

`.github/workflows/release.yml` builds the four packages, `manifest.json` and `SHA256SUMS` on GitHub's runners: for a `v*` tag, for a pull request that changes the release build, and by hand (`gh workflow run Release --ref <branch or tag>`). It publishes nothing: the result is the artifact `release-<version>`, laid out like a release, which the owner checks and publishes.

The drivers are not built there. `reuse-drivers.ps1` takes the signed packages of the latest release, checks that they are signed by the certificate committed in `drivers/vdisplay` and carry the INF's version, and stops the build if anything under `drivers/` changed since that release: then rebuild and sign the driver that changed (`scripts/build-drivers.ps1 -Only vgamepad`), copy the other one's package from the latest release (`Rustyshine/drivers/vdisplay` in its zip) to `target/vdisplay/package` and publish from the owner's machine. `manifest.ps1` writes `manifest.json` and `SHA256SUMS` for a release folder (`windows/`, `macos/`, `linux/`) and serves local releases the same way:

```powershell
pwsh -File scripts/release/manifest.ps1 -Release target/release-1.9.0 -Tag v1.9.0 -Commit (git rev-parse HEAD)
```

The last job attests the candidate's packages: GitHub signs a record that these exact files were built by this workflow from this commit, and keeps it with the repository. The files of a published release are the candidate's, byte for byte, so anyone who downloads one checks it with `gh attestation verify Rustyshine-Setup.exe --repo affectman/rustyshine`. A pull request from a fork gets no attestation.

Without the variable `RUSTYSHINE_CI_SIGN_RELEASES` set to 1 and the release key in the `release-signing` environment (next section), `Rustyshine-Setup.exe` is unsigned: an installed host then updates to it only with administrator rights.

## Windows signing in CI

Check the public half of a separate Ed25519 key before adding it to `src/platform/windows/setup/release-keys.txt`. That line gives the key the right to sign updates the broker installs with SYSTEM rights. Brokers of earlier versions get the updated trust list from a release signed with an earlier key, or from an installation an administrator confirms.

`setup-ci-signing.ps1` does all of this once: it creates the CI key, stores it in the `release-signing` environment (only `v*` and `preview-*` tags may use it), sets `RUSTYSHINE_CI_SIGN_RELEASES=1` for `release.yml` and appends the public half to `release-keys.txt`. The first release that carries the new public key is still signed with the maintainer's key: installed brokers learn the CI key from it, and later releases built by `release.yml` update them without UAC.

Allow only trusted release users to create `preview-*` tags. In the Actions environment `release-signing`, allow only `preview-*` tags from reviewed code and add the environment secret `RUSTYSHINE_CI_SIGNING_KEY` with the Ed25519 PKCS#8 DER key in hex. After adding the public key and the secret, set `RUSTYSHINE_CI_SIGN_PREVIEWS=1` in the repository variables. A separate runner signs with the system OpenSSL and `sign-windows.ps1`. The downloaded installer is handled as data, and the secret is available only to that step. Only a verified installer goes into the `preview-Windows` artifact. Local signing with DPAPI keeps working through `scripts/package.ps1`.

## winget

`winget.ps1` writes the three manifests of a published release to `target/winget/<version>/` and checks them with `winget validate`. The SHA-256 of `Rustyshine-Setup.exe` comes from the release's `SHA256SUMS`.

```powershell
pwsh -File scripts/release/winget.ps1 -Version <version>
```

winget installs with `Rustyshine-Setup.exe setup install`, which runs without a window when it has administrator rights, and removes the host with the `QuietUninstallString` that Setup writes in releases after 1.9.0: `setup uninstall`, which opens no window either and, without administrator rights, has Windows ask for them. An installed host registers itself as `<version>+<commit>`, so the manifest names that string as the `DisplayVersion` of the package version; the commit comes from the release's `manifest.json`.

`winget install --manifest target/winget/<version>` in the lab VM does not finish unattended, and that says nothing about the installer. winget treats a local manifest as an untrusted source and leaves the downloaded file marked as coming from the internet. An installer without an Authenticode signature then stops at SmartScreen ("Windows protected your PC") or, with SmartScreen off, at the "Open File – Security Warning" of Windows, and winget waits for an answer (1.10.0 in the lab). By winget's release notes, an installer whose hash matched a manifest of a trusted source, such as the community repository, is marked as trusted instead; a local manifest cannot show that.

What the lab does check is each half by itself, from a guest rolled back to `lab-clean`:

```powershell
& 'C:\lab\builds\current\Rustyshine-Setup.exe' setup install     # the command of the manifest, elevated
winget list --name Rustyshine                                     # Rustyshine  ARP\Machine\X64\Rustyshine  1.10.0+699b822
winget uninstall --name Rustyshine --silent --disable-interactivity
```

For 1.10.0 the installation ended with code 0, and the removal through winget took 4 s and left no services, no program files, no entry in the list of programs and no firewall rule of Setup; the profile stays, as it does without winget. The pull request to `microsoft/winget-pkgs` is the maintainer's to open.
