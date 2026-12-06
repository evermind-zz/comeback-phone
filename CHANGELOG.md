# Changelog

## 0.3.0 (unreleased)

- Optional TCP audio transport: `[len:2 BE]`-prefixed AEAD frames on a
  dedicated connection (`netaudio_tcp_port`, `TCP_NODELAY`, small buffers).
  Selected per dialer via `audio_transport` (`udp` default, `tcp`), with
  automatic fallback to UDP when the server offers no TCP port. Both
  directions share one length-prefixed stream; reconnects keep seq state per
  session.

- Unified AEAD framing for control and audio: the netstring payload on TCP is
  now the same `[version][session_id][seq][ts][ciphertext][tag]` frame used for
  UDP audio, so the netstring parser itself is unchanged.
- Added `ctrl_tcp_aead` on both sides. The password is no longer transmitted in
  clear: an ephemeral X25519 bootstrap (authenticated by a password-derived
  HMAC) establishes the session, then all control traffic including the `auth`
  command is encrypted. Channel keys for control and audio (both directions)
  are derived from the X25519 secret and a fresh session id with HKDF-SHA256.
  TCP uses strictly increasing sequence numbers; UDP uses a replay window and
  re-latches the peer on every authenticated packet.
- Microphone DSP stages are now fully independent: noise suppression, echo
  cancellation and AGC2 can each be toggled without disabling the others.
  AGC2 is enabled by default (GUI checkbox / `--no-agc` to disable).
- Added a VAD-driven silence gate (using WebRTC's RNN VAD from AGC2) with a
  300 ms hold and smooth release, fading non-speech to −20 dB rather than
  muting it. Enabled by default; disable with the Settings checkbox or
  `--no-silence-gate`.
- Fixed the G.711 A-law encoder/decoder on both sides: the hand-rolled version
  biased negative samples and reconstructed at the wrong quantisation edge,
  which distorted quiet far-end audio (round-trip SNR ~23 dB). Both now use
  the standard Sun/ITU-T algorithm (~37-39 dB).
- Use a long, strong control password: it also keys the handshake authentication
  and is therefore subject to offline guessing if a handshake is captured.

## 0.2.0

### Dialer
- Added WebRTC noise suppression and echo cancellation via the pure-Rust `sonora` port (8 kHz mono).
- Added speaker, microphone and mixed WAV recording; tracks are written from one 20 ms clock so they are sample-aligned and equal length.
- Recording resumes after an app restart to fresh timestamped files; optional auto-stop on hangup.
- Added DTMF sending during calls (`0-9`, `*`, `#`) from the GUI keypad and `dtmf <digits>` in headless mode.
- Call state (including on-hold) is restored on reconnect; Hold/Resume now works with a local hold.
- Headless mode now has a line editor with command history and a `help` command.
- All debug output is behind `--debug`.
- Recordings remain 8 kHz / mono / 16-bit PCM; see the README for the ffmpeg up-convert workaround for players that ignore the WAV sample rate.

### Baresip server modules
- `ctrl_tcp`: password authentication, deferred close on auth failure, `get_call_state` with `on_hold` reporting, and direct `netaudio_set_session` call for static builds.
- `netaudio`: dedicated encrypted UDP audio transport (ChaCha20-Poly1305), socket reuse, receive timeout, and working static linking against libsodium.
- `main.c`: `ua_stop_all(true)` on SIGINT to avoid a hangup deadlock.

### CI / packaging
- GitHub Actions workflow to cross-build the Baresip fork for x86_64, i686, aarch64, armv7hf, mips (BE) and mipsel (LE), each in dynamic and static variants.
- Release workflow producing Windows `.zip`, macOS `.app`/`.dmg`, Linux tarballs, universal `.deb` and `.rpm`.

## 0.1.0
- Initial documented protocol and headless test harness.
