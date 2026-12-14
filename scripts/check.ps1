#!/usr/bin/env pwsh
# Local merge gate with the steps of .github/workflows/check.yml. Actions minutes are scarce,
# so a branch is checked here before it is pushed and the result goes into the PR description.
#
#   pwsh -File scripts/check.ps1                          # fmt, clippy, Rust, Python and panel tests
#   pwsh -File scripts/check.ps1 -Hardware                # + offscreen encoder tests on this PC's GPU
#   pwsh -File scripts/check.ps1 -Hardware -CompareWith target/gpu-qa/<baseline>
#   pwsh -File scripts/check.ps1 -Interop ../rustylight   # + the Rustylight client against this protocol crate
#   pwsh -File scripts/check.ps1 -Moonlight C:/path/Moonlight.exe   # + official Moonlight Qt on loopback
#
# The panel's TypeScript is checked by the Cargo build itself: build.rs runs
# `npm run build`, which is `tsc --noEmit && vite build`, whenever ui/ changed.
# The website step checks the settings reference against the code, the translations
# and the Astro build; -SkipWebsite leaves it out.
#
# Steps stop at the first failure. The summary lists what ran and how long it took.
param(
    [switch]$Hardware,
    # A directory written by an earlier -Hardware run: frame hashes and bitstreams must match it.
    [string]$CompareWith,
    # The Rustylight checkout whose interop stand builds a host from protocol/.
    [string]$Interop,
    # Moonlight.exe of the official Qt client.
    [string]$Moonlight,
    [switch]$SkipPanel,
    [switch]$SkipWebsite
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $repo
$windows = $IsWindows -or $env:OS -eq 'Windows_NT'
if ($windows) {
    . (Join-Path $PSScriptRoot 'env.ps1') *> $null
}

$results = [System.Collections.Generic.List[object]]::new()
function Invoke-Step([string]$Name, [scriptblock]$Body) {
    Write-Host "==> $Name" -ForegroundColor Cyan
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $global:LASTEXITCODE = 0
    & $Body
    $code = $global:LASTEXITCODE
    $watch.Stop()
    $results.Add([pscustomobject]@{ Step = $Name; Seconds = [math]::Round($watch.Elapsed.TotalSeconds); Result = $(if ($code) { "exit $code" } else { 'ok' }) })
    if ($code) {
        $results | Format-Table -AutoSize | Out-Host
        throw "$Name failed with exit code $code"
    }
}

Invoke-Step 'cargo fmt' { cargo fmt --all -- --check }
Invoke-Step 'log language' { python -B scripts/check-log-language.py }
Invoke-Step 'cargo clippy (workspace, all targets)' { cargo clippy --workspace --all-targets --locked -- -D warnings }
Invoke-Step 'cargo test (workspace)' { cargo test --workspace --locked }
Invoke-Step 'cargo fmt (display driver)' { cargo fmt --manifest-path drivers/vdisplay/Cargo.toml -- --check }
Invoke-Step 'cargo test (display driver, no WDK)' { cargo test --locked --manifest-path drivers/vdisplay/Cargo.toml }
Invoke-Step 'cargo fmt (gamepad driver)' { cargo fmt --manifest-path drivers/vgamepad/Cargo.toml --all -- --check }
Invoke-Step 'cargo test (gamepad driver, no WDK)' { cargo test --locked --manifest-path drivers/vgamepad/Cargo.toml }
Invoke-Step 'python scripts/tests' { python -B -m unittest discover -s scripts/tests -q }
if (-not $SkipWebsite) {
    # The stamp is the lock file the dependencies were installed from, as build.rs keeps it for
    # ui/. A missing folder, an emptied one (a removed worktree once took its contents through a
    # junction) or a changed lock file installs them again.
    $lock = Join-Path $repo 'website/package-lock.json'
    $stamp = Join-Path $repo 'website/node_modules/.rustyshine-lock'
    $installed = (Test-Path -LiteralPath $stamp) -and
        ((Get-FileHash -LiteralPath $stamp).Hash -eq (Get-FileHash -LiteralPath $lock).Hash)
    if (-not $installed) {
        Invoke-Step 'website dependencies (npm ci)' {
            npm ci --prefix website --no-audit --no-fund
            if (-not $LASTEXITCODE) { Copy-Item -LiteralPath $lock -Destination $stamp }
        }
    }
    Invoke-Step 'website (reference, translations, build)' { npm --prefix website run check }
}
if ($windows) {
    Invoke-Step 'python release tools' { python -B scripts/release/test_release.py }
    if (-not $SkipPanel) {
        # The Rust build above produced ui/dist. The tests need `pip install playwright` and
        # `python -m playwright install --only-shell chromium`.
        Invoke-Step 'panel in Chromium (ui/tests)' { python -B -m unittest discover -s ui/tests -p '*.py' -q }
    }
}

if ($Hardware) {
    $commit = (git rev-parse --short HEAD).Trim()
    $dirty = if (git status --porcelain) { '-dirty' } else { '' }
    $out = Join-Path $repo "target/gpu-qa/$commit$dirty"
    New-Item -ItemType Directory -Force $out | Out-Null
    $env:RUSTYSHINE_GPU_QA_DIR = $out
    # Offscreen only: no display mode changes, no audio endpoint changes, no virtual gamepads.
    $tests = @(
        'offscreen_hardware_parity',
        'offscreen_encoder_reopens',
        'async_nvenc_parity_and_teardown',
        'nvenc_retargets_bitrate_without_an_idr',
        'bgra_pilot_registers_distinct_surfaces_and_preserves_idr_order',
        'stationary_cursor_updates_shader_mode_and_rebinds_after_texture_change',
        'a_new_shape_without_a_mouse_update_is_drawn_where_the_pointer_was',
        'fused_cursor_matches_separate_nv12_pass',
        'screen_of_another_shape_keeps_its_proportions',
        'nvenc_reference_invalidation_recovers_without_lost_frames',
        # The AMF tests need a Radeon next to the GeForce: the integrated one will do.
        'amf_h264_declares_the_high_profile_and_a_level_for_the_frame_rate',
        'amf_emits_key_frames_only_on_request',
        'amf_retargets_bitrate_without_an_idr',
        'amf_takes_every_quality_choice',
        'amf_hevc_declares_main_and_the_level_nvenc_declares',
        'amf_hevc_emits_key_frames_only_on_request',
        'amf_hevc_retargets_bitrate_without_an_idr',
        'amf_hevc_takes_every_quality_choice',
        'amf_hdr10_encodes_main10_with_the_hdr_description',
        'amf_full_range_streams_declare_the_full_range',
        'amf_av1_encodes_on_request_or_is_refused_with_a_reason'
    )
    Invoke-Step "GPU tests ($($tests.Count), results in $out)" {
        cargo test --release --locked -p rustyshine -- --ignored --test-threads=1 @tests
    }
    # Injects keys on the interactive desktop; a low-level hook takes them before any window.
    # It proves the fix only with Num Lock on, and prints the state; with the console locked or
    # disconnected it prints that it was skipped.
    Invoke-Step 'navigation keys with Num Lock' {
        cargo test --release --locked -p rustyshine -- --ignored --nocapture navigation_keys_stay_navigation_keys_with_num_lock_on
    }
    # Needs PyAV, like the other decoders in scripts/fixtures.
    Invoke-Step 'RFI recovery decoded by FFmpeg' {
        python -B scripts/fixtures/verify_rfi.py $out
    }
    Invoke-Step 'AMF HDR10 decoded by FFmpeg' {
        python -B scripts/fixtures/verify_hdr10.py (Join-Path $out 'amf-hdr10.hevc')
    }
    Invoke-Step 'AMF full range decoded by FFmpeg' {
        python -B scripts/fixtures/verify_full_range.py (Join-Path $out 'amf-full-range.h264') (Join-Path $out 'amf-full-range.hevc')
    }
    if ($CompareWith) {
        Invoke-Step "GPU results match $CompareWith" {
            python -B scripts/fixtures/compare_native_video.py $CompareWith $out
        }
    }
}

if ($Interop) {
    $gate = Join-Path $Interop 'scripts/check.ps1'
    if (-not (Test-Path -LiteralPath $gate)) { throw "No scripts/check.ps1 in $Interop" }
    Invoke-Step 'Rustylight interop (viewer, surround, 5 % loss, reference invalidation)' {
        pwsh -NoProfile -File $gate -Interop -Rustyshine $repo -SkipGradle
    }
}

if ($Moonlight) {
    Invoke-Step 'release build for Moonlight Qt' { cargo build --release --locked }
    $hostExe = Join-Path $repo ($windows ? 'target/release/rustyshine.exe' : 'target/release/rustyshine')
    Invoke-Step 'official Moonlight Qt on loopback' {
        python -B scripts/verify-moonlight.py $hostExe $Moonlight
    }
}

$results | Format-Table -AutoSize | Out-Host
Write-Host 'All checks passed.' -ForegroundColor Green
