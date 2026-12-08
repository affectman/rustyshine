# Security policy

## Reporting a vulnerability

Report security problems privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability** ([direct link](https://github.com/affectman/rustyshine/security/advisories/new)). Please do not open a public issue, discussion or pull request for them.

A useful report says:

- the Rustyshine version (the first line of any log, `Rustyshine 1.5.0+…`) and the operating system;
- what an attacker needs: a position on the LAN, a paired device, a local account, administrator rights;
- the steps to reproduce, and what happens compared with what should happen.

Do not attach `host-key.pem`, `panel-access.json`, `trust.toml` or `panel-url`: they give access to your host.

Rustyshine is maintained by volunteers. You should get a first reply within a week. Once a fix is released, the advisory is published with credit to the reporter, unless you ask otherwise.

## Supported versions

Security fixes go into the latest release. Older versions are not patched: install the newest release over them.

## Scope

The parts where a bug has the highest impact:

- **The Windows service.** The broker runs as SYSTEM and installs updates signed with the Ed25519 release key without a UAC prompt. Anything that makes it run unsigned code, downgrade, or act on behalf of a less privileged caller is in scope.
- **Pairing and the GameStream protocol.** PIN pairing, certificate pinning (`trust.toml`), the HTTPS and HTTP endpoints, RTSP, and the session binding of the UDP video, audio and control streams.
- **The panel.** The local panel on loopback with its per-start access key, and the remote panel over HTTPS with the owner password and session cookie.
- **What a remote user can reach.** Game launches outside the approved catalog, input into administrator windows without the granted right, the clipboard, file transfer and the client microphone when they are off.
- **The drivers.** The virtual display and gamepad drivers and their control interfaces. The installer adds the `CN=Rustyshine Driver Publisher` certificate to the Root and TrustedPublisher stores; anything that lets it sign or load code other than Rustyshine's drivers is in scope.

Out of scope: attacks that already need administrator or SYSTEM rights on the host, weaknesses of the GameStream protocol design that every compatible host shares (report those to the Moonlight project), and denial of service by flooding the network.

The full description of the security model is on the documentation site: [Security](https://affectman.github.io/rustyshine/en/about/security/).
