# Production-Ready Baresip VoIP System with Native Cross-Platform Rust Dialer

This project consists of two components:

1. **baresip extensions** (C) for an existing Baresip installation:
   - `ctrl_tcp_auth` — password-protected TCP control authentication.
   - `netaudio modul` — authenticated/encrypted UDP audio transport (ChaCha20-Poly1305).

See separate repo [https://github.com/evermind-zz/baresip]

2. **Desktop client** `comeback-phone/` — native Rust (eframe/egui + wgpu) dialer.

## Communication, Ports & Encryption

| Channel | Protocol & Port | Encryption | Notes |
|---|---|---|---|
| **ComeBack-Phone ↔ Baresip control** | TCP `4444` (configurable) | **Unencrypted** (netstring JSON) | Password-authenticated (`auth` must be first message). **Must run over VPN** (e.g. WireGuard/Tailscale). |
| **ComeBack-Phone ↔ Baresip audio** | UDP `5000` (configurable) | **ChaCha20-Poly1305 AEAD** | 20 ms PCMA (G.711 A-law, 8 kHz mono, 160 B). Per-session 256-bit TX/RX keys + 128-bit `session_id` negotiated via `get_audio_session` over TCP. Header is AAD; 64-bit sequence number prevents replay. |
| **Baresip ↔ SIP PBX/Provider** | SIP (UDP/TCP `5060`) + RTP | Depends on PBX (unencrypted UDP/RTP by default on LAN) | Handled directly by Baresip; `netaudio_port` must stay outside Baresip's RTP port range. |

### Control message example

```
{"command":"auth","params":"<password>","token":"req-1"}
```

Netstring framed: `<len>:{json},`.

### Audio packet format (UDP)

```
[version:1][session_id:16][seq:8 BE][timestamp:8 BE][ciphertext:160][tag:16]
```
Nonce = `seq` (8 bytes BE) + 4 zero bytes. AAD = header (`version` + `session_id` + `seq` + `timestamp`).

## Build (client)

Prerequisites: Rust 1.95+, ALSA dev (Linux). For Windows/macOS use native toolchains.

```
cd comeback-phone
cargo build --release
cargo test
```

## Baresip configuration example

```
ctrl_tcp_listen 0.0.0.0:4444
ctrl_tcp_pass <strong-password>
netaudio_listen 0.0.0.0
netaudio_port 5000
netaudio_session_grace_sec 30
```

Ensure `netaudio_port` is outside the Baresip RTP port range.

## Deployment (embedded)

1. Build Baresip with ctrl_tcp and netaudio modules enabled.
2. Install libsodium (crypto) on target.
3. Copy modules; update baresip config with above.
4. Restrict config file permissions (`chmod 600`).
5. Restart Baresip.

## Firewall

- TCP 4444 (control) — VPN interface only.
- UDP 5000 (audio) — VPN interface only.
- Preserve existing Docker chains; do not flush.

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

`.github/workflows/baresip-build.yml` cross-builds the Baresip fork. Set the `baresip_repo` input to your fork URL (the checked-in default is a placeholder) and `baresip_ref` to the branch/tag. It builds six architectures × two variants:

| Target | Toolchain prefix | Notes |
|---|---|---|
| `x86_64` | native gcc | smoke-tested on CI |
| `i686` | `i686-linux-gnu-gcc` | 32-bit x86 |
| `aarch64` | `aarch64-linux-gnu-gcc` | 64-bit ARM |
| `armv7hf` | `arm-linux-gnueabihf-gcc` | 32-bit ARM hard-float |
| `mips_be` | `mips-linux-gnu-gcc` | big-endian MIPS (FRITZ!Box) |
| `mipsel_le` | `mipsel-linux-gnu-gcc` | little-endian MIPS |

Each variant is built `dynamic` (shared libs + module `.so` files) and `static` (single static binary). The build chain compiles zlib, libsodium, mbedTLS (instead of OpenSSL) and libre from source into a per-target sysroot, then builds baresip with only `ctrl_tcp`, `netaudio`, `g711`, `stdio`, `menu`, `account`, `stun`, `ice` and `uuid`.

## Testing status

- Rust client: compiles and unit tests pass on Linux (audio backend verified via ALSA).
- Headless integration tests: `cargo test --test integration_headless` runs protocol, crypto, and TCP auth/session flow tests without a display or audio device.
- C server: compiles against libsodium on Linux; integrated and tested against actual Baresip (auth + session negotiation).
- Cross-platform (Windows/macOS): not built in this environment.

## Headless testing

The core logic (protocol, crypto, network, state) is exposed via the `comeback_phone` library crate, so integration tests can run without a display or audio hardware:

```
cd comeback-phone
cargo test --test integration_headless
```

GUI-only code lives in `src/ui.rs` and `src/app.rs`; the binary target (`src/main.rs`) is the only component requiring a display.
