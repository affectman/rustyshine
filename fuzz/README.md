# Fuzzing

The targets cover the host code that reads bytes from the network before or right after authentication. They are built with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) and libFuzzer, and need the nightly toolchain:

```powershell
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
./scripts/fuzz.ps1                 # every target for a minute
./scripts/fuzz.ps1 -Target control -Seconds 1800
```

On Windows the targets link the MSVC AddressSanitizer runtime. `scripts/fuzz.ps1` finds it through `vswhere`. On Linux and macOS, run `cargo +nightly fuzz run <target>` from the repository root.

## Targets

The entry points live in `protocol/src/fuzzing.rs`. That module is compiled only under `--cfg fuzzing`, which cargo-fuzz sets, so the targets reach private parsers without widening the crate's API. Every hook checks invariants and panics when one breaks.

| Target | Code | What the hook checks |
|---|---|---|
| `http_request` | `wire::Request::read`, HTTP and plain RTSP | The same bytes split into any TCP reads give the same request or the same error. Header and body limits, `Content-Length` matches the body. |
| `sdp` | `wire::Negotiation::parse`, the ANNOUNCE body | An accepted session stays within the resolution, frame rate, bitrate, MTU, FEC and audio limits. HDR is always BT.2020 limited range. |
| `rtsp_envelope` | `encryption::read_request`, then `Request::read` | A sealed request round-trips exactly. Flipping any bit of the envelope fails authentication. |
| `control` | `control::Decoder::read`, input decoding, extension handlers | Messages are sealed with the session key, so the fuzzer gets past AES-GCM. A model of the replay window checks every verdict. Damaged messages never authenticate and never consume a sequence number. Decoded input stays in range. |
| `extensions` | Rustylight extensions: adaptive bitrate, clipboard, probes, display, microphone | The bitrate controller stays between its floor and ceiling. Clipboard chunks round-trip. Probe acknowledgements are bounded. |
| `enet` | `enet::Peer::connect` and `Peer::accept` | Receive-buffer accounting matches the queued data after every datagram. The peer never delivers more bytes than it received. Delivered messages stay within the ENet limit. |
| `pairing_fields` | Pairing certificate and salt parsing | Checks the decoded 16-byte salt and accepted certificate material without creating a pairing or opening sockets. |
| `launch_fields` | Shared launch/resume wire options | The key ID stays within the 32-bit wire domain with signed and unsigned encodings. The audio layout fits the selected output. |
| `pointer_refresh` | Bounded pen and touch refresh state | Checks unique tracked contacts, refresh scheduling, and state reset on desktop epoch changes. |

In CI, `.github/workflows/fuzz.yml` gives every target 20 seconds on a pull request that touches `protocol/` or `fuzz/`, and 10 minutes every night on `main`, one target per core. The nightly corpus is kept in the Actions cache for the next night.

Seed inputs are in `fuzz/seeds/<target>`. The pairing seed includes a synthetic public certificate. The corpus libFuzzer grows (`fuzz/corpus`) and crash inputs (`fuzz/artifacts`) stay local.

## A crash

```powershell
cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>
cargo +nightly fuzz tmin <target> fuzz/artifacts/<target>/<file>
```

Turn the minimized input into a unit test next to the parser, then fix the parser. The first find was an overflow in `BitrateController::report` on a client-reported RTT near `u32::MAX`, see `huge_client_rtt_is_not_congestion`.
