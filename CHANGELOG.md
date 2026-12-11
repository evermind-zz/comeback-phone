# Changelog

## 0.4.0 (unreleased)

### Networking
- IPv6 audio: resolve the audio endpoints in the family of the established
  control connection (falling back to the other family) and keep one UDP
  socket per family. TCP audio already supported both families; the control
  channel and the netaudio module now do too.

### Security
- Recordings are created with 0600 permissions, malformed control/audio frames
  are rejected instead of growing buffers, and sensitive payloads are never
  logged.
- Dedicated security review follow-ups: headless mode updates the shared call
  state (voice was never transmitted headless), and the audio streams accept
  every common device sample format.
- Final audit hardening: the 128-packet replay window handles 64-bit sequence
  gaps without 32-bit truncation, peer URIs are length-bounded, decrypted
  control JSON and AUTH password copies are wiped after use, and the server
  plaintext control buffer is zeroized after parsing.
- The fork now advertises the TCP audio port that netaudio actually listens
  on, and TCP audio reads have a bounded frame deadline so an unauthenticated
  pending connection cannot stall the receive path.

### Performance
- Audio callbacks allocate nothing after warm-up: device buffers, DSP scratch
  and queues are sized once, page-locked and reused, including the sonora
  buffers. The input conversion and DSP buffers now carry explicit headroom
  for the device maximum callback size and partial analysis frames.
- Audio endpoints are resolved once per session (host name or IP), playback
  queues drop deterministically when full instead of blocking the network
  receive task, and the microphone send path uses an atomic call flag instead
  of taking the UI state lock at 50 Hz.
- Recording writes reuse a preallocated byte buffer, and the control/audio
  wire encoding helpers are shared instead of duplicated across the fork.

## 0.3.0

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

### Security
- Hardened the control channel after a full audit: the server installs audio
  keys only after a client authenticates (previously any peer could derive them
  from an unauthenticated X25519 exchange), password and handshake-tag
  comparisons are constant time, failed logins are throttled across
  connections, AEAD refuses to start without a password, and the password is
  no longer logged.
- Bounded control-frame sizes and fixed an out-of-bounds read in the netstring
  parser; the dialer rejects oversized or overflowing length fields.
- Removed peer-triggerable panics in hex decoding and short microphone frames.
- Key material is zeroized on drop, and the credential fallback file is created
  with 0600 permissions.

### Performance
- Audio callbacks are lock-free and allocation-free after warm-up: buffers are
  preallocated, page-locked and reused, recordings are written by a dedicated
  thread, and the speaker/recording queues use bounded channels.
- Microphone downsampling applies a 4th-order anti-alias low-pass filter.
- Network tasks wait on watch channels instead of polling every 100 ms.

### Build and packaging
- Release archives are named `comeback-phone-<version>-<platform>` and extract
  into a folder of the same name (macOS keeps the `.app` at the root).
- Baresip tarballs are named `baresip-<commit>-<target>-<variant>` and contain
  `baresip.sh` (a location-independent launcher that points the bundled config
  at the bundled modules), a sanitized config example and both READMEs.
- The C dependency chain is built in Release mode from source (libsodium,
  mbedTLS, pinned libre), with mirrored downloads and a shared source cache.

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
