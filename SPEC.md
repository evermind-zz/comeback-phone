# Specification: Production-Ready Baresip VoIP System with Native Rust Dialer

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
| Alternative transport security | TLS for TCP if no VPN |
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
- Audio: cpal, rubato, pure Rust PCMA, ringbuf.
- Network: tokio TCP+UDP, reconnection with backoff+jitter.
- Config: serde+toml, directories, keyring.
- Crypto: chacha20poly1305.

Modules: main, app, ui, audio, audio_devices, resampler, codec, network, control, protocol, crypto, config, state.

## 9. Headless Testability

Core logic exposed via library crate; integration tests in `tests/integration_headless.rs` run without display/audio.

## 10. Build

Client:
```
cd comeback-phone
cargo build --release
cargo test
cargo test --test integration_headless
```

Server: build Baresip with ctrl_tcp + netaudio modules; install libsodium; configure; restart.

## 11. Firewall

- TCP 4444 (control) — VPN only, IPv4 and/or IPv6.
- UDP/TCP 5000 (audio) — VPN only, IPv4 and/or IPv6.
- Preserve existing Docker chains.

## 12. Maturity Status

- Rust client: compiled + unit-tested + headless integration-tested on Linux.
- C server: compiled + integration-tested (auth/session) on Linux; IPv6
  loopback/dual-stack listeners tested; audio round-trip not tested.
- Cross-platform (Windows/macOS): not built.
- Embedded hardware: not tested.