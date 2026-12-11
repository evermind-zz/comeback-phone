# Specification: Production-Ready Baresip VoIP System with Native Rust Dialer

> Technical reference for the current implementation. User setup and operation
> are in [`README.md`](README.md); the original requirements brief is
> [`phone-trap-spec.md`](phone-trap-spec.md). For protocol and configuration
> semantics, this file is authoritative.

## 1. Project Overview

Two components:
- **Server**: Baresip (C) extensions — password-protected TCP control + authenticated/encrypted UDP audio.
- **Client**: `comeback-phone` — native Rust desktop app (eframe/egui + wgpu).

Baresip remains the SIP User Agent. Rust client handles remote control + audio transport.

## 2. Mandatory Architecture Decisions (FINAL)

| Area | Decision |
|---|---|
| Simultaneous clients | Exactly one authenticated client initially |
| Network access | VPN only (IPv4/IPv6) |
| Address families | IPv4 and IPv6; dual-stack listeners optional |
| UDP audio security | Authenticated encryption with per-session keys |
| Audio codec | G.711 A-law (PCMA) |
| Sample rate | 8,000 Hz |
| Channels | Mono |
| Frame duration | 20 ms |
| Audio payload | 160 samples / 160 bytes per packet |
| Audio transport | Dedicated UDP/TCP port, separate from Baresip RTP range; IPv4/IPv6 |
| Password storage | Native OS credential store (client); restricted file (server) |
| Control loss | Preserve SIP call during configurable grace period |
| Reconnection | Automatic TCP reauth + new audio session |

## 3. Control Protocol (TCP)

- Transport: TCP, netstring-framed JSON.
- Netstring format: `<length>:<json>,`
- First message after connect MUST be `kx_hello` (AEAD mode) or `auth`
  (legacy plaintext mode).
- Auth message: `{"command":"auth","params":"<password>","token":"<id>"}`
- Response: `{"response":true,"ok":bool,"data":"...","token":"..."}`
- No commands/events before auth.
- Invalid creds → connection closed.
- Config: `ctrl_tcp_listen` (default `0.0.0.0:4444`; use `[::]:4444`
  for a dual-stack IPv6 listener), `ctrl_tcp_pass`, `ctrl_tcp_aead`.
- Commands: dial, answer, hangup, hold, resume, get_status, get_audio_session, auth.
- Events: call incoming/outgoing/connected/ended/on_hold, audio_session.

## 4. Audio Session Negotiation

After TCP auth, client sends `get_audio_session`. The server generates a
fresh 16-byte `session_id` and derives the audio keys locally from the
X25519 shared secret (HKDF-SHA256, labels `audio_c2s`/`audio_s2c`); keys are
never transmitted. The response carries the session id, the UDP port and the
TCP audio port (0 when TCP audio is disabled on the server):
```
{"response":true,"ok":true,
 "session_id":"<32 hex chars>",
 "udp_port":<port>,
 "tcp_port":<port>}
```
(Legacy plaintext mode instead returns `session_key_tx`/`session_key_rx` as
hex; both ends must use the same mode.)

The audio address family follows the authenticated control connection; the
dialer resolves the audio host once per session and prefers that family. No
address is carried in the control protocol.

### Key exchange and framing

Control and audio share the same AEAD frame:

```
[version:1][session_id:16][seq:8 BE][timestamp:8 BE][ciphertext][tag:16]
```

On TCP the frame is the netstring payload; on UDP it is the whole datagram.
AAD is the 33-byte header; the nonce is `seq` plus four zero bytes.

Before auth, client and server exchange ephemeral X25519 public keys in
plaintext. The server proves knowledge of the password with
HMAC-SHA256(HKDF(password), `"kx-server" || client_pub || server_pub`). After
that, the password and all commands travel inside the encrypted channel.

Four 256-bit keys are derived with HKDF-SHA256 from the X25519 shared secret
and the session id, using labels `ctrl_c2s`, `ctrl_s2c`, `audio_c2s`,
`audio_s2c`. A new session id per connection lets sequence numbers restart;
TCP requires strictly increasing sequence numbers, UDP uses a 128-packet
replay window.

> Use a long, strong control password: a captured handshake permits offline
> guessing if the password is weak.

## 5. Audio Packet Format (UDP datagram or TCP frame payload)

```
[version:1][session_id:16][seq:8 BE][timestamp:8 BE][ciphertext:160][tag:16]
```
- Total: 209 bytes.
- Nonce: seq (8 bytes BE) + 4 zero bytes.
- AAD: header (version+sid+seq+timestamp) = 33 bytes.
- Algorithm: ChaCha20-Poly1305 (IETF).
- Replay window: 128 packets (UDP) / strictly increasing (TCP).
- TCP framing: `[len:2 BE]` prefix per frame on a dedicated connection
  (`netaudio_tcp_port`, 0 = disabled); `TCP_NODELAY`, small socket buffers.
  The dialer selects the transport; it falls back to UDP when the server
  offers no TCP port.

## 6. Audio Format

| Param | Value |
|---|---|
| Codec | G.711 A-law (PCMA) |
| Sample rate | 8,000 Hz |
| Channels | Mono |
| Frame | 20 ms / 160 samples / 160 bytes |
| Packet rate | 50 pps |
| Bandwidth (payload) | 64 kbps |

## 7. Server Modules

- `ctrl_tcp`: auth gate, session, events.
- `netaudio`: UDP listener on dedicated port, optional TCP audio listener,
  session keys, PCMA conversion, AEAD.

Config:
```
# IPv4-only defaults; use [::]:4444 and :: for dual-stack IPv6.
ctrl_tcp_listen 0.0.0.0:4444
ctrl_tcp_pass   <password>
netaudio_listen 0.0.0.0
netaudio_port   5000
netaudio_tcp_port 5000
netaudio_session_grace_sec 30
```

`netaudio_listen` is address-only (`0.0.0.0` or `::`); the ports are configured
separately. A `::` wildcard uses a dual-stack IPv6 socket with an IPv4 fallback.

## 8. Rust Client

- Cargo project `comeback-phone`.
- GUI: eframe/egui + wgpu.
- Audio: cpal, sonora (WebRTC DSP), pure Rust PCMA, bounded crossbeam queues.
- Network: tokio TCP+UDP, reconnection with backoff+jitter.
- Config: serde+toml, directories, keyring.
- Crypto: chacha20poly1305, x25519-dalek, hkdf/sha2.

Modules: main, app, ui, audio, audio_devices, codec, config, control, crypto,
denoise, network, protocol, recorder, state, timefmt.

## 9. Headless Testability

Core logic exposed via library crate; integration tests in `tests/integration_headless.rs` run without display/audio.

## 10. Build and test

Client:
```
cd comeback-phone
cargo build --release
cargo test
cargo test --test integration_headless
```
Prerequisites: Rust 1.95+, ALSA dev on Linux. Windows/macOS use their native
toolchains.

Server: build the Baresip fork with `ctrl_tcp` and `netaudio` enabled and
libsodium available, then install the modules. The fork lives at
[evermind-zz/baresip](https://github.com/evermind-zz/baresip).

## 11. Deployment (embedded)

1. Build Baresip with `ctrl_tcp` and `netaudio`.
2. Install libsodium on the target.
3. Copy the module `.so` files and update the Baresip config (see section 7).
4. Restrict the config file permissions (`chmod 600`).
5. Restart Baresip.

The server binary/scripts are distributed as `baresip-<commit>-<target>-<variant>.tar.gz`;
dynamic archives bundle libre, libsodium and mbedTLS with an `$ORIGIN` rpath,
static archives are self-contained. `baresip.sh` starts Baresip with the
bundled config and modules.

## 12. CI and releases

- `.github/workflows/ci.yml` builds and tests the dialer on Linux, macOS and
  Windows for every push/PR.
- `.github/workflows/release.yml` runs on a `v*` tag or manually and publishes
  Linux `.tar.gz`/`.deb`/`.rpm`, Windows `.zip`, and macOS `.app.tar.gz`/`.dmg`.
- `.github/workflows/baresip-build.yml` cross-builds the Baresip fork for
  `x86_64`, `i686`, `aarch64`, `armv7hf`, big/little-endian MIPS and the static
  FRITZ!Box 7590 target, in dynamic and static variants. The tarballs are
  attached to the same release as the dialer packages.

## 13. Maturity status

- Rust client: compiled + unit-tested + headless integration-tested on Linux.
- C server: compiled + integration-tested (auth/session) on Linux; IPv6
  loopback/dual-stack listeners tested; audio round-trip not tested.
- Cross-platform (Windows/macOS): not built.
- Embedded hardware: not tested.