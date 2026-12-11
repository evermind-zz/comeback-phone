# ComeBack-Phone

A native cross-platform VoIP dialer: a Rust desktop/headless client that drives
a Baresip fork over an encrypted TCP control channel and exchanges G.711 A-law
voice over encrypted UDP or TCP audio. Baresip remains the SIP user agent;
ComeBack-Phone handles remote control, audio transport, recording and DSP
(noise suppression, echo cancellation, AGC, silence gate). Control and audio
work over IPv4 and IPv6.

The most important feature is resilience: you can close ComeBack-Phone and
reconnect later without ending the ongoing call. On flaky networks the dialer
automatically re-establishes the control and audio link while Baresip keeps
the SIP call alive. Put simply, ComeBack-Phone is a remote frontend for
Baresip.

This is the user guide. See [`SPEC.md`](SPEC.md) for protocol, build,
deployment and CI details, and [`phone-trap-spec.md`](phone-trap-spec.md) for
the original requirements.

ComeBack-Phone is an independent project and is not affiliated with the
Baresip project or its authors in any way or form.

## Quick start

> A VPN is strongly recommended when connecting from a remote location.

### Baresip

1. **Install the fork.** Get
   [evermind-zz/baresip](https://github.com/evermind-zz/baresip) and install
   it on an embedded device such as a FRITZ!Box, or wherever you want to run
   it. It provides the modified `ctrl_tcp` module and the custom `netaudio`
   audio transport. Prebuilt Baresip tarballs and ComeBack-Phone packages are
   published on the
   [releases page](https://github.com/evermind-zz/comeback-phone/releases).

   Running Freetz-NG on your FRITZ!Box and want Baresip as an external
   package? See the
   [Freetz-NG package guide](freetz-ng-external/README-freetz-ng-package.sh.md).

2. **Configure Baresip.** Add these lines to the config (and keep the
   password strong):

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

   #### IPv6

   For IPv6, use dual-stack listeners on Baresip:

   ```text
   ctrl_tcp_listen [::]:4444
   netaudio_listen ::
   ```

   Then use an IPv6 address (`server_host = "::1"`) or a hostname with an
   AAAA record in the dialer. The client resolves the audio endpoint in the
   family of the established control connection and falls back to the other
   family only when needed. The defaults above remain IPv4-only; the wire
   protocol is unchanged.

3. **Configure your SIP provider.** Set up the SIP account Baresip should
   use, for example a FRITZ!Box account or whichever provider you use.

4. **Start Baresip.** Use the bundled `baresip.sh` or whichever way may be
   convenient.

### ComeBack-Phone

1. **Install ComeBack-Phone.** Download a package from the
   [releases page](https://github.com/evermind-zz/comeback-phone/releases).
   Packages are available for Windows, macOS and Linux; Linux is the only
   platform I've tested so far.

2. **Connect it.** Start ComeBack-Phone and open **Connection & settings**.
   Set the server host, control port, and password, choose the microphone and
   speaker, then click **Save settings** and **Connect**. Auto-connect can do
   this on startup.

   The password is stored in the OS keyring when available. If the keyring is
   unavailable, a user-readable-only fallback file is used.

3. **Make a call.** Dial a number with the keypad or keyboard, or answer an
   incoming call.

## Ports and encryption

| Channel | Port | Security |
|---|---|---|
| Dialer ↔ Baresip control | TCP `4444` | ChaCha20-Poly1305 AEAD with X25519 bootstrap when `ctrl_tcp_aead yes` |
| Dialer ↔ Baresip audio | UDP or TCP `5000` | ChaCha20-Poly1305 AEAD, fresh keys per session |
| Baresip ↔ SIP provider | SIP/RTP | Handled by Baresip and the PBX |

Both sides must agree on `ctrl_tcp_aead`. Use the VPN and a long password;
a captured handshake can be used for offline guessing if the password is weak.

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
