# ComeBack-Phone

A native cross-platform VoIP dialer: a Rust desktop/headless client (`comeback-phone/`) that drives a Baresip fork over an encrypted TCP control channel and exchanges G.711 A-law voice over an encrypted UDP channel. Baresip remains the SIP user agent; the dialer handles remote control, audio transport, recording, and DSP (noise suppression, echo cancellation, AGC, silence gate). Control and audio work over IPv4 and IPv6.

The Baresip side lives in a separate fork ([evermind-zz/baresip](https://github.com/evermind-zz/baresip)): a password-gated `ctrl_tcp` module and a `netaudio` module that replaces the local sound card with the encrypted UDP/TCP transport (ChaCha20-Poly1305).

## Communication, Ports & Encryption

| Channel | Protocol & Port | Encryption | Notes |
|---|---|---|---|
| **ComeBack-Phone ↔ Baresip control** | TCP `4444` (configurable), IPv4 or IPv6 | **ChaCha20-Poly1305 AEAD** when `ctrl_tcp_aead yes` (default: plaintext netstring) | X25519 handshake, then password `auth` inside the encrypted channel. VPN still recommended. See "Unified AEAD framing" below. |
| **ComeBack-Phone ↔ Baresip audio** | UDP or TCP on port `5000` (configurable), IPv4 or IPv6 | **ChaCha20-Poly1305 AEAD** | 20 ms PCMA (G.711 A-law, 8 kHz mono, 160 B). Keys derived from the X25519 bootstrap secret, never sent over the wire. Header is AAD; sequence numbers prevent replay (128-packet window on UDP, strictly increasing on TCP). Select via `audio_transport` (`udp`/`tcp`); TCP and UDP port namespaces are independent, so both share the same port number. TCP carries `[len:2 BE]`-prefixed frames with `TCP_NODELAY` and small buffers. The audio address family follows the control connection. |
| **Baresip ↔ SIP PBX/Provider** | SIP (UDP/TCP `5060`) + RTP | Depends on PBX (unencrypted UDP/RTP by default on LAN) | Handled directly by Baresip; `netaudio_port` must stay outside Baresip's RTP port range. |

### Control message example

```
{"command":"auth","params":"<password>","token":"req-1"}
```

Netstring framed: `<len>:{json},`.

### Audio packet format (UDP datagram or TCP frame payload)

```
[version:1][session_id:16][seq:8 BE][timestamp:8 BE][ciphertext:160][tag:16]
```
Nonce = `seq` (8 bytes BE) + 4 zero bytes. AAD = header (`version` + `session_id` + `seq` + `timestamp`).

On UDP the frame is the whole datagram. On TCP each frame is prefixed with its
length (`[len:2 BE]`) and sent over a dedicated connection with `TCP_NODELAY`.
The dialer selects the transport with `audio_transport = "udp"|"tcp"`
(`config.toml`, Settings, or `--audio-transport`); the server listens on TCP
only if `netaudio_tcp_port` is set (0 = disabled). If TCP is requested but the
server offers no TCP port, the dialer falls back to UDP.

### Unified AEAD framing (`ctrl_tcp_aead`)

Both channels now use the **same binary frame**. On TCP the frame is simply the
netstring payload, so Baresip's netstring parser and framing are unchanged:

```
<len>:[version:1][session_id:16][seq:8 BE][ts:8 BE][ciphertext = JSON][tag:16],
```

On UDP the frame is the whole datagram with a fixed 160-byte ciphertext.
AAD is the 33-byte header in both cases.

Four independent 256-bit keys are derived from an **ephemeral X25519 shared
secret** and the 16-byte `session_id` using HKDF-SHA256 with labels
`ctrl_c2s`, `ctrl_s2c`, `audio_c2s`, `audio_s2c` (C: libsodium, Rust:
`x25519-dalek` + `hkdf`/`sha2`). **No key and no password is ever transmitted
in clear.**

Before auth, client and server do a plaintext X25519 handshake: only ephemeral
public keys are exchanged. The server's key is authenticated with
`HMAC-SHA256(HKDF(password), "kx-server" || client_pub || server_pub)`, so a
man-in-the-middle cannot impersonate the server. The password is then sent
**inside the encrypted channel**. A new session id on every connection lets
`seq` restart safely; TCP requires strictly increasing sequence numbers, UDP
uses a 128-packet replay window.

> **Use a long, strong password.** Because the handshake tag is derived from
> it, a captured handshake could be used for an offline guessing attack if the
> password is weak. The password is still stored in plaintext in the Baresip
> config (like the SIP account passwords), so protect that file with permissions
> (`chmod 600`).

Setup — both sides must agree:

- Baresip: `ctrl_tcp_aead yes` in the baresip config.
- ComeBack-Phone: `ctrl_tcp_aead = true` in `config.toml`, the **Encrypt control channel**
  checkbox in Settings, or `--ctrl-aead` on the CLI.
- Legacy plaintext mode remains available by leaving the option disabled on both
  sides. During migration the two ends must be switched together.

The Baresip implementation lives in `modules/ctrl_tcp/ctrl_tcp.c` (hooks) and
`modules/ctrl_tcp/comeback_phone/` (auth, audio bridge, wire helpers); the
netaudio module is in `modules/netaudio/netaudio.c`. Shared C
constants/helpers are in `include/crypto_frame.h`, and the Rust equivalents in
`comeback-phone/src/crypto.rs`.

## Build (client)

Prerequisites: Rust 1.95+, ALSA dev (Linux). For Windows/macOS use native toolchains.

```
cd comeback-phone
cargo build --release
cargo test
```

## Baresip configuration example

```
# IPv4-only (default):
ctrl_tcp_listen 0.0.0.0:4444
# Or dual-stack IPv6 (also accepts IPv4-mapped clients):
# ctrl_tcp_listen [::]:4444
ctrl_tcp_pass <strong-password>
netaudio_listen 0.0.0.0
# Or dual-stack IPv6:
# netaudio_listen ::
netaudio_port 5000
netaudio_tcp_port 5000
netaudio_session_grace_sec 30
```

Ensure `netaudio_port` is outside the Baresip RTP port range. `netaudio_tcp_port`
shares the same port number (TCP and UDP namespaces are independent); 0 or
unset disables TCP audio. The dialer selects the transport via
`audio_transport` and falls back to UDP when the server offers no TCP port.

### IPv6

Set `ctrl_tcp_listen [::]:4444` and `netaudio_listen ::` on Baresip, then use an
IPv6 address (`server_host = "::1"`) or a hostname with an AAAA record in the
dialer. The client resolves the audio endpoint in the same family as the
established control connection and falls back to the other family only when
needed. The wire protocol is unchanged; `0.0.0.0` keeps IPv4-only listeners.

## Deployment (embedded)

1. Build Baresip with ctrl_tcp and netaudio modules enabled.
2. Install libsodium (crypto) on target.
3. Copy modules; update baresip config with above.
4. Restrict config file permissions (`chmod 600`).
5. Restart Baresip.

## Firewall

- TCP 4444 (control) — VPN interface only, IPv4 and/or IPv6.
- TCP+UDP 5000 (audio; both transports share the port number) — VPN interface only, IPv4 and/or IPv6.
- Preserve existing Docker chains; do not flush.

## Audio processing

Microphone processing uses WebRTC's DSP (classic algorithms, no neural network) and the three stages are independent:

- **Noise suppression** (`sonora` NS) with a strength slider.
- **Echo cancellation** (AEC3), fed by the far-end playback stream.
- **Automatic gain control** (AGC2), enabled by default; disable it if it lifts background noise during silence.
- **Silence gate**, enabled by default: WebRTC's RNN VAD (the one used internally by AGC2) detects non-speech 10 ms frames and fades them to −20 dB (never fully silent), with a 300 ms hold and ~200 ms release so word onsets and endings are not chopped.

All four are toggled independently in Settings; headless flags are `--agc` / `--no-agc` and `--no-silence-gate`. WebRTC applies a fixed internal order regardless of which stages are enabled: **high-pass filter → echo cancellation → noise suppression → AGC2** (the AGC limiter runs last). The silence gate runs **after** AGC2, so it also suppresses noise that AGC has lifted. This order is intentional: AEC removes echo before NS can mistake it for noise, NS runs before AGC so gain does not amplify noise, and AGC's limiter prevents clipping before encoding. The microphone recording contains the processed signal (post-gain, post-resample, post-DSP), while the speaker recording contains the decoded far-end audio.

## Recording format

Recordings (`rec-<timestamp>-spk.wav`, `-mic.wav`, `-mix.wav`) are **8 kHz mono 16-bit PCM**, matching the G.711 A-law call path. Speaker and microphone are written from the same 20 ms clock, so the files are sample-aligned and have identical length; silence is padded when no far-end audio has arrived yet.

A few players ignore the WAV `sample_rate` field and render the file at their fixed device rate, making 8 kHz audio sound ~6x too fast. If that happens, up-convert first:

```
ffmpeg -i rec-1796205199-mic.wav -ar 48000 rec-1796205199-mic-48k.wav
```

The WAV files themselves are correct — `ffprobe` reports `8000 Hz, 1 channels, s16` with a duration matching wall-clock time.

## CI / Releases

`.github/workflows/ci.yml` builds and tests the dialer on Linux, macOS and Windows for every push/PR.

`.github/workflows/release.yml` runs on a `v*` tag (or manually) and publishes:

| Platform | Artifacts |
|---|---|
| Linux x86_64 | `.tar.gz`, universal `.deb` (Ubuntu 24.04/26.04, Debian 12/13), `.rpm` (Fedora/RHEL) |
| Windows x86_64 | `.zip` |
| macOS x86_64 + aarch64 | `.app.tar.gz` and `.dmg` |

The `.deb`/`.rpm` packages are produced with [nfpm](https://nfpm.goreleaser.com/) from `packaging/nfpm/nfpm.yaml`.

Standalone archives are named `comeback-phone-<version>-<platform>` (for example `comeback-phone-0.2.0-linux-x86_64.tar.gz`) and extract into a directory of the same name containing the binary and the README. The macOS `.app.tar.gz` and `.dmg` keep the `ComeBack Phone.app` bundle at the root.

`.github/workflows/baresip-build.yml` cross-builds the Baresip fork. It runs on demand and is called by the release workflow, so the tarballs are attached to the same GitHub release as the dialer packages. Set the `baresip_repo` input to your fork URL and `baresip_ref` to the branch/tag. It builds six architectures × two variants, plus a static-only FRITZ!Box 7590 build:

| Target | Toolchain prefix | Notes |
|---|---|---|
| `x86_64` | native gcc | smoke-tested on CI |
| `i686` | `i686-linux-gnu-gcc` | 32-bit x86 |
| `aarch64` | `aarch64-linux-gnu-gcc` | 64-bit ARM |
| `armv7hf` | `arm-linux-gnueabihf-gcc` | 32-bit ARM hard-float |
| `mips_be` | `mips-linux-gnu-gcc` | big-endian MIPS (FRITZ!Box) |
| `mipsel_le` | `mipsel-linux-gnu-gcc` | little-endian MIPS |
| `fritz7590` | OpenWrt xrx500 SDK | FRITZ!Box 7590 (GRX550, MIPS32r2 InterAptiv, no FPU), static only: soft-float musl toolchain |

Each variant is built `dynamic` (shared libs + module `.so` files) and `static` (single static binary). The build chain compiles zlib, libsodium, mbedTLS (instead of OpenSSL) and libre from source into a per-target sysroot, then builds baresip with only `ctrl_tcp`, `netaudio`, `g711`, `stdio`, `menu`, `account`, `stun`, `ice` and `uuid`.

Dynamic tarballs bundle libre, libsodium and mbedTLS next to the binary and use an `$ORIGIN`-relative rpath, so they run after being unpacked anywhere; static tarballs contain one self-contained executable. The dependency build pins a libre commit and applies `scripts/patches/re-mbedtls.patch`, because libre's mbedTLS support does not link its own libraries.

Every baresip tarball is named `baresip-<commit>-<target>-<variant>.tar.gz` and extracts into a directory of the same name. It contains `baresip.sh` (a location-independent launcher that also points the bundled config at the bundled modules), a sanitized `config/` example, `README-baresip-fork.md` and `README-comeback-phone.md`.

## Testing status

- Rust client: compiles and unit tests pass on Linux (audio backend verified via ALSA).
- Headless integration tests: `cargo test --test integration_headless` runs protocol, crypto, and TCP auth/session flow tests without a display or audio device.
- C server: compiles against libsodium on Linux; integrated and tested against actual Baresip (auth + session negotiation, IPv4 and IPv6 loopback/dual-stack listeners).
- Cross-platform (Windows/macOS): not built in this environment.

## Headless testing

The core logic (protocol, crypto, network, state) is exposed via the `comeback_phone` library crate, so integration tests can run without a display or audio hardware:

```
cd comeback-phone
cargo test --test integration_headless
```

GUI-only code lives in `src/ui.rs` and `src/app.rs`; the binary target (`src/main.rs`) is the only component requiring a display.
