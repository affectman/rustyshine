# Third-party components

Rustyshine is free software, licensed under the GNU General Public License version 3 only (GPL-3.0-only). The full text is in [LICENSE](../LICENSE). The components below keep their own licenses.

Rustyshine is not affiliated with or endorsed by NVIDIA or the Moonlight project. GameStream is a trademark of NVIDIA Corporation; Moonlight is named only to describe compatibility.

Rustyshine implements the server side of the GameStream protocol for Moonlight clients. Its session manager, control transport and erasure coding are Rustyshine code. The implementation supports the ENet wire operations used for the control channel. Moonlight Qt is used for interoperability tests.

- TLS is provided by rustls, and every cryptographic primitive by AWS-LC through aws-lc-rs. The server uses a self-signed RSA identity and ties access to paired client certificate fingerprints.
- Opus and its Rust bindings encode audio. Windows capture, device and input interfaces use the windows and wasapi crates.
- NVIDIA's NVENC declarations carry a permission notice in `src/platform/windows/native/nvEncodeAPI.h`. The Rust adapter connects the Rust capture loop to D3D11 and the encoder supplied by the installed NVIDIA driver.
- The release archives include Rust dependency notices under `licenses` (inside `Contents/Resources` on macOS). Cargo.lock records the resolved dependency versions.

- On macOS the host uses the ScreenCaptureKit, VideoToolbox and CoreGraphics APIs supplied by the operating system.
- On Linux the host uses the system XDG desktop portals, PipeWire, PyGObject and GStreamer. VA-API and OpenH264 encoding are provided by the installed GStreamer plugins. These runtime packages are installed separately by the distribution.

Protocol references include the [Moonlight client](https://github.com/moonlight-stream/moonlight-common-c), [ENet wire format](https://github.com/lsalzman/enet/blob/master/include/enet/protocol.h), [Sunshine](https://github.com/LizardByte/Sunshine), and [Moonshine](https://github.com/hgaiser/moonshine).


## Windows virtual display

Rustyshine Virtual Display (drivers/vdisplay) is part of Rustyshine. It is built against the WDF and IddCx headers and stub libraries of the Windows Driver Kit 10.0.26100, which are not redistributed. Its catalog and DLL are signed by CN=Rustyshine Driver Publisher, whose public certificate ships in the archive; its SHA-1 thumbprint is 06B2E8365F8DCC0BB7950CFE80EAEE150E393F8A. Earlier releases bundled SudoVDA; they no longer do.

## Windows virtual gamepads

Rustyshine Virtual Gamepads (drivers/vgamepad) is part of Rustyshine. It is a UMDF driver on Windows' Virtual HID Framework, built against the WDF headers and the VhfUm library of the Windows Driver Kit 10.0.26100, which are not redistributed. It is signed by the same CN=Rustyshine Driver Publisher certificate as the virtual display. Earlier releases relied on ViGEmBus, installed separately; they no longer do.

The DualShock 4 report descriptor and the calibration, firmware and pairing feature reports in `drivers/gamepad-wire/src/ds4.rs` reproduce a retail pad as ViGEmBus did. They are taken from ViGEmBus, distributed under the following license.

BSD 3-Clause License

Copyright (c) 2016-2020, Nefarius Software Solutions e.U.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

The DualSense report descriptor and the firmware feature report in `drivers/gamepad-wire/src/dualsense.rs` reproduce a retail pad on a cable. They are taken from [inputtino](https://github.com/games-on-whales/inputtino), distributed under the following license.

MIT License

Copyright (c) 2021-2024 Games on Whales https://github.com/games-on-whales/

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Windows virtual microphone

Rustyshine does not include VB-CABLE. When the owner presses the virtual microphone button in the panel, the host downloads the VB-CABLE driver package from VB-Audio (`download.vb-audio.com`), checks its pinned SHA-256 and runs VB-Audio's own installer. VB-CABLE is donationware by VB-Audio Software (www.vb-cable.com); it keeps its own license, and the panel and the installer console name it and link to its author.

## Windows video encoders

The Windows adapter uses AMD AMF v1.5.2 and Intel oneVPL v2.15.0 declarations. Their original notices are in the Windows archive and in the corresponding source directories under src/platform/windows/native/sdk.

## Panel fonts

The panel embeds subsets of Fira Sans (Regular, Medium, SemiBold) and Fira Sans Extra Condensed (SemiBold, Bold), the faces of the Rustylight client. They are licensed under the SIL Open Font License 1.1; the license text is in `ui/src/app/fonts/OFL.txt`. `scripts/subset-panel-fonts.py` builds the subsets.

## React panel

React, React DOM and Scheduler are distributed under the following MIT license.

MIT License

Copyright (c) Meta Platforms, Inc. and affiliates.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
