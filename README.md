# ComeBack-Phone

A native cross-platform VoIP dialer: a Rust desktop/headless client that drives
a Baresip fork over an encrypted TCP control channel and exchanges G.711 A-law
voice over an encrypted UDP or TCP audio channel. Baresip remains the SIP user
agent; the dialer handles remote control, audio transport, recording, and DSP
(noise suppression, echo cancellation, AGC, silence gate). Control and audio
work over IPv4 and IPv6.

This is the user guide. For the protocol, build, deployment and CI details see
[`SPEC.md`](SPEC.md); the original requirements brief is
[`phone-trap-spec.md`](phone-trap-spec.md).

## Quick start

1. Install the Baresip fork from
   [evermind-zz/baresip](https://github.com/evermind-zz/baresip) with the
   `ctrl_tcp` and `netaudio` modules, or use a prebuilt
   [ComeBack-Phone release](https://github.com/evermind-zz/comeback-phone/releases).
2. Add this to the Baresip config (and keep the password strong):

   ```text
   ctrl_tcp_listen 0.0.0.0:4444
   ctrl_tcp_pass <strong-password>
   ctrl_tcp_aead yes
   netaudio_listen 0.0.0.0
   netaudio_port 5000
   netaudio_tcp_port 5000
   ```

   Keep `netaudio_port` outside the Baresip RTP range. Set
   `netaudio_tcp_port` to `0` or remove it to disable TCP audio; TCP and UDP
   share the port number safely.
3. Start Baresip.
4. Start ComeBack-Phone and open **Connection & settings**. Set the server
   host, control port and password, choose the microphone/speaker, and click
   **Save settings** then **Connect**. Auto-connect can do this on startup.
5. Dial a number with the keypad or keyboard, or answer an incoming call.

The password is stored in the OS keyring when available. If the keyring is
unavailable, a user-readable-only fallback file is used.

## Ports and encryption

| Channel | Port | Security |
|---|---|---|
| Dialer ↔ Baresip control | TCP `4444` | ChaCha20-Poly1305 AEAD with X25519 bootstrap when `ctrl_tcp_aead yes` |
| Dialer ↔ Baresip audio | UDP or TCP `5000` | ChaCha20-Poly1305 AEAD, fresh keys per session |
| Baresip ↔ SIP provider | SIP/RTP | Handled by Baresip and the PBX |

Both sides must agree on `ctrl_tcp_aead`. Use the VPN and a long password;
a captured handshake can be used for offline guessing if the password is weak.

## IPv6

Use dual-stack listeners on Baresip:

```text
ctrl_tcp_listen [::]:4444
netaudio_listen ::
```

Then use an IPv6 address (`server_host = "::1"`) or a hostname with an AAAA
record in the dialer. The client resolves the audio endpoint in the family of
the established control connection and falls back to the other family only
when needed. The defaults above remain IPv4-only; the wire protocol is
unchanged.

## Audio processing

The dialer uses WebRTC's classic DSP (no neural network). The stages are
independent in Settings:

- **Noise suppression** with a strength slider.
- **Echo cancellation** (AEC3), fed by the far-end playback stream.
- **Automatic gain control** (AGC2), enabled by default.
- **Silence gate**, enabled by default: a VAD fades non-speech to about
  −20 dB with a 300 ms hold and ~200 ms release, so word endings are not
  chopped.

WebRTC applies a fixed internal order: high-pass → echo cancellation → noise
suppression → AGC2, with the silence gate afterwards. Microphone recordings
contain the processed signal; speaker recordings contain the decoded far-end
audio.

## Recording format

Recordings (`rec-<timestamp>-spk.wav`, `-mic.wav`, `-mix.wav`) are 8 kHz mono
16-bit PCM, matching the call path. Speaker and microphone files are
sample-aligned. Some players ignore the WAV sample-rate field and play 8 kHz
audio too fast; up-convert if needed:

```text
ffmpeg -i rec-1796205199-mic.wav -ar 48000 rec-1796205199-mic-48k.wav
```
