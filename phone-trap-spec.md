# Project: Production-Ready Baresip VoIP System with Native Cross-Platform Rust Dialer

## 1. Project Overview and Architecture

I need a complete, secure, production-ready VoIP solution consisting of two components:

**Component 1 – Server (Embedded Linux / FRITZ!Box)**

An existing Baresip installation must be extended with:
- Password-protected TCP control access.
- An authenticated and encrypted UDP audio transport.
- Secure session management.
- Automatic session recovery after temporary network interruptions.
- Full integration with the existing Baresip audio and SIP infrastructure.

**Component 2 – Desktop Client (`comeback-phone`)**

A native cross-platform Rust desktop application for:
- Windows
- macOS
- Linux

The application must provide a modern telephone dialer with direct number entry, a virtual keypad, call controls, audio-device management, and automatic reconnection.

The GUI must use a pure native Rust stack based on `eframe` / `egui` with the `wgpu` rendering backend.

No Electron, WebView, browser-based UI, or external frontend framework.

Baresip remains the actual SIP User Agent. The Rust client handles remote control and audio transmission.

---

# PART A – FIXED ARCHITECTURE DECISIONS

## 2. Mandatory Architecture Decisions

The following decisions are final and must not be changed without a technical reason explicitly documented beforehand.

| Area | Decision |
|---|---|
| Simultaneous clients | Exactly one authenticated client initially |
| Network access | VPN only (IPv4/IPv6) |
| Address families | IPv4 and IPv6; dual-stack listeners where available |
| Alternative transport security | TLS for TCP if operation without VPN is required |
| UDP audio security | Authenticated encryption using individual session keys |
| Audio codec | G.711 A-law (PCMA) |
| Audio sample rate | 8,000 Hz |
| Audio channels | Mono |
| Audio frame duration | 20 ms |
| Audio payload size | 160 samples / 160 bytes per packet |
| Audio transport | Dedicated UDP port (optional TCP fallback), separate from the Baresip RTP port range; IPv4/IPv6 |
| Password storage | Native operating system credential store |
| Control connection loss | Preserve the SIP call during a configurable grace period |
| Reconnection | Automatic TCP reauthentication and negotiation of a new audio session |

The implementation must be designed for potentially unstable long-distance connections, including connections from Canada over a VPN.

Temporary network interruptions must not automatically terminate an ongoing SIP call.

A temporary audio interruption during a network outage is acceptable and unavoidable. The system must not claim uninterrupted audio when connectivity is unavailable.

If TLS is used, certificate validation must be implemented correctly. Insecure certificate validation or acceptance of arbitrary certificates is not permitted.

---

# PART B – BAREsip SERVER IMPLEMENTATION

## 3. TCP Control Authentication (`ctrl_tcp`)

Extend the existing Baresip `modules/ctrl_tcp` module.

First, inspect the exact Baresip version and source code.

Verify the existing control protocol, message framing, command processing, event handling, and connection lifecycle before implementing modifications.

Do not assume that the protocol uses raw text lines.

Preserve the existing protocol framing. If the installed implementation uses JSON messages with Netstring framing, authentication must use that same framing.

### Configuration

Add the following configuration parameters:

- `ctrl_tcp_listen`
- `ctrl_tcp_pass`

`ctrl_tcp_listen` takes `address:port`; the default `0.0.0.0:4444` is IPv4-only,
while `[::]:4444` is a dual-stack IPv6 listener.

### Authentication protocol

Authentication must be mandatory immediately after establishing a TCP connection.

The first message must be an authentication request.

Example logical JSON message:

`{"command":"auth","params":"<password>","token":"<request-id>"}`

The actual message must be encoded using the existing control protocol framing.

Requirements:

1. No control commands may be executed before successful authentication.
2. No control events may be sent before successful authentication.
3. Invalid credentials must cause the connection to be rejected and closed.
4. Authentication must have a configurable timeout.
5. Limit repeated failed authentication attempts.
6. Never expose passwords or authentication secrets in log output.
7. Authentication state must belong to the individual TCP connection.
8. Connection termination must reliably clean up the associated authentication state.
9. Only one authenticated client connection is allowed initially.
10. A new connection must not silently replace an existing authenticated session.

Password verification must use a secure approach.

Prefer a salted password hash such as Argon2id where practical on the embedded platform. If the existing configuration requires a plaintext secret, restrict file permissions and document the limitation.

Expose a clearly defined internal interface that allows `ctrl_tcp` to communicate the authenticated session state to `netaudio`.

Session revocation must immediately invalidate the associated audio session.

### Control API

Provide stable, explicit control actions instead of relying on interactive Baresip console shortcuts.

The API should support at least:

- `dial`
- `answer`
- `hangup`
- `hold`
- `resume`
- `get_status`

Map these actions to the actual functions supported by the installed Baresip version.

Preserve compatibility with existing control commands and event formats wherever possible.

---

## 4. Authenticated UDP Audio Transport (`netaudio`)

Extend or implement the custom Baresip `netaudio` module.

### Configuration

Add:

- `netaudio_listen`
- `netaudio_port`
- `netaudio_session_grace_sec`

`netaudio_listen` is address-only (`0.0.0.0` or `::`) because the ports are
configured separately. `::` binds a dual-stack IPv6 wildcard with an IPv4
fallback; `0.0.0.0` remains IPv4-only. The UDP listener must use a dedicated
port outside the configured Baresip RTP port range. TCP audio is an optional
fallback (`netaudio_tcp_port`; 0 or unset disables it) on the same port number.

Do not rely on:
- Static token prefixes.
- A shared unchanging authentication token.
- Source IP address verification alone.

### Session establishment

After successful TCP authentication:

1. Generate a cryptographically secure random session identifier.
2. Generate independent cryptographic keys for both transmission directions.
3. Deliver the session identifier and keys through the authenticated control channel.
4. Bind the audio session to the authenticated client.
5. Accept UDP audio only after successful cryptographic authentication.
6. Bind or update the UDP endpoint only after a packet has been successfully authenticated.
7. Reject unknown, expired, or invalid sessions.

A client must be able to reconnect from a different IP address or NAT endpoint after successfully authenticating again.

### UDP encryption

Use an established authenticated encryption algorithm.

Preferred option:

**ChaCha20-Poly1305**

Requirements:

- Independent keys for each transmission direction.
- Correct nonce construction.
- Unique nonces for every packet under a given key.
- Session identifiers.
- Sequence numbers.
- Replay protection.
- Packet authentication.
- Rejection of corrupted, duplicated, outdated, or unauthenticated packets.
- New keys for every newly established session.

The packet format must include sufficient information to identify and validate the session, sequence number, packet version, timestamp, and authentication tag.

Do not implement custom cryptographic algorithms.

First verify which established cryptographic libraries are available on the target Embedded Linux platform. Libraries such as libsodium or OpenSSL may be considered where supported and appropriate.

Account for the memory and CPU limitations of the embedded device.

The 160-byte PCMA payload is the audio payload size, not the total encrypted UDP packet size.

---

## 5. Baresip Audio Pipeline Integration

The `netaudio` implementation must integrate properly with Baresip's existing audio interfaces.

A simple UDP listener that receives 160-byte packets is not a sufficient implementation.

The module must provide both:

- An audio source for incoming microphone audio.
- An audio playback/output path for audio received from Baresip.

Investigate the actual Baresip audio-driver and audio-module interfaces before implementing the integration.

If the architecture requires two separate audio modules, implement them cleanly and share session management through a well-defined internal C interface.

### Audio format

Use the following fixed format:

| Parameter | Value |
|---|---|
| Codec | G.711 A-law / PCMA |
| Sample rate | 8,000 Hz |
| Channels | Mono |
| Samples per frame | 160 |
| Payload size | 160 bytes |
| Frame duration | 20 ms |
| Packet rate | 50 packets per second |

Incoming packets must be authenticated and decrypted before the PCMA payload is passed into Baresip.

Outgoing audio must be encoded as PCMA and encrypted before UDP transmission.

Do not interfere with existing SIP signaling or Baresip RTP functionality.

---

## 6. Server-Side Session Recovery

A temporary TCP control connection failure must not immediately terminate an ongoing SIP call.

Implement a configurable session grace period.

During this period:

- Preserve the existing SIP call on the Baresip server.
- Allow the authenticated client to reconnect.
- Reject unauthorized attempts to resume the old session.
- Do not continue using expired or revoked audio keys.

After successful reauthentication:

1. Establish a new authenticated control connection.
2. Generate a new audio session.
3. Exchange new session identifiers and cryptographic keys.
4. Replace the old UDP session.
5. Resume audio transmission.

Old session keys and associated resources must be securely invalidated.

The audio connection must recover even if the client's IP address or NAT mapping changes.

---

# PART C – RUST DESKTOP CLIENT

## 7. Technology Stack

Create a clean Cargo project named:

`comeback-phone`

Use the following technologies:

### GUI

- `eframe`
- `egui`
- `wgpu` backend

### Audio

- `cpal` for microphone and speaker access.
- `rubato` for audio resampling.
- A pure Rust G.711 A-law (PCMA) encoder and decoder.
- `ringbuf` for lock-free audio buffering.

### Networking

- `tokio` for asynchronous networking.
- TCP control connection.
- UDP audio transport.
- Automatic reconnection with exponential backoff and jitter.

### Configuration and persistence

- `serde`
- `toml`
- `directories`
- `keyring` or an equivalent native operating system credential-store integration.

### Cryptography

Use an established Rust implementation of ChaCha20-Poly1305 or another compatible AEAD algorithm.

The Rust implementation must be compatible with the server-side packet format and cryptographic protocol.

Pin compatible dependency versions and provide a complete `Cargo.lock`.

The application must not store passwords as plaintext in its TOML configuration file.

Use the native credential storage provided by:

- Windows Credential Manager.
- macOS Keychain.
- Linux Secret Service or an appropriate supported credential backend.

---

## 8. GUI Design and Application Layout

Build a modern, dark, clean, functional telephone interface inspired by the reduced design language of the ArtCraft applications.

The interface must be native Rust using egui.

Prioritize usability, clear visual hierarchy, compact layout, and responsive resizing.

### 8.1 Connection and Settings Panel

Provide configurable fields for:

- Server hostname / IP address.
- TCP control port (default: `4444`).
- UDP audio port.
- Password (masked).
- Microphone selection.
- Speaker selection.

Provide:

- Connect button.
- Disconnect button.
- Clear connection status.
- Input and output audio level indicators (VU meters).

### Connection status

Use the following visual states:

- Green: Connected and authenticated.
- Yellow: Connecting or reconnecting.
- Red: Disconnected or authentication failed.

Connection status must reflect the actual network and authentication state, not just whether a TCP socket exists.

### Persistent settings

Persist non-sensitive application settings, including:

- Server hostname / IP.
- TCP port.
- UDP port.
- Selected microphone.
- Selected speaker.
- UI preferences.

Store the password exclusively in the operating system credential store.

---

## 9. Dialer and Direct Phone Number Entry

The dialer must support two equally important input methods:

1. Direct keyboard entry.
2. Virtual on-screen keypad.

The user must never be forced to use the virtual keypad to enter a telephone number.

### 9.1 Direct number input

Provide a large, fully editable telephone number input field above the virtual keypad.

Required functionality:

- Type an entire phone number using the physical keyboard.
- Paste a phone number using Ctrl+V / Cmd+V.
- Select the entire number.
- Replace the entire number.
- Edit individual characters.
- Delete the last character using Backspace.
- Clear the entire field using a dedicated Clear button.
- Start a call by pressing Enter.
- Support common international telephone number formats.
- Support international prefixes such as `+1`, `+44`, and `+49`.
- Preserve the entered number without silently changing it.
- Do not automatically add an unknown country code.
- Validate input before initiating a call and provide understandable error messages.

Number validation must not unnecessarily reject valid dialing characters such as `+`, `*`, or `#`.

The input field must remain fully editable.

### 9.2 Virtual Dialpad

Implement a classic 3x4 telephone keypad:

| 1 | 2 | 3 |
|---|---|---|
| 4 | 5 | 6 |
| 7 | 8 | 9 |
| * | 0 | # |

Requirements:

- Large, easy-to-click buttons.
- Clear visual feedback when pressed.
- Each button adds its character to the same number input field used by direct keyboard entry.
- Keyboard and mouse input must share the same internal number state.
- A Backspace button and a Clear button must be available.

### 9.3 Keyboard Support

Implement:

- Number keys: Enter digits into the number field.
- Enter: Initiate the outgoing call.
- Backspace: Delete the last entered character.
- Escape: Hang up an active call.

Ensure that keyboard shortcuts do not conflict with normal text editing.

While a call is active, distinguish number entry from call-control actions and prevent accidental call termination.

### 9.4 Call Controls

Provide clearly distinguishable buttons for:

- Call.
- Answer.
- Hang up.
- Mute.
- Hold.
- Resume.

Use a large green Call button and a clearly visible red Hang Up button.

The Answer button must be available for incoming calls.

Use the actual server-side control API instead of assuming that Baresip console shortcuts correspond directly to network commands.

### 9.5 Call Status

Display clear call states:

- Ready.
- Outgoing call.
- Incoming call.
- Connecting.
- Connected.
- On hold.
- Call ended.
- Connection error.

For incoming calls, display the caller number when available.

The call-duration timer must start only after the actual call connection event is received from Baresip.

---

## 10. Audio Architecture

The audio subsystem must be completely decoupled from the GUI and network tasks.

Use dedicated asynchronous tasks and lock-free SPSC ring buffers.

### 10.1 Microphone Pipeline

Implement the following processing chain:

`CPAL Microphone`

→ `SPSC Ring Buffer`

→ `Channel Downmix`

→ `Resampling to 8,000 Hz`

→ `20 ms Audio Frames`

→ `PCMA Encoding`

→ `Packet Construction`

→ `AEAD Encryption`

→ `UDP Transmission`

### 10.2 Speaker Pipeline

Implement the reverse processing chain:

`UDP Reception`

→ `Session Validation`

→ `AEAD Authentication and Decryption`

→ `Sequence Number / Replay Validation`

→ `Jitter Buffer`

→ `PCMA Decoding`

→ `Resampling to Hardware Sample Rate`

→ `SPSC Ring Buffer`

→ `CPAL Speaker Output`

### 10.3 Audio Device Support

Handle different hardware sample rates and formats.

Typical hardware rates include:

- 44,100 Hz.
- 48,000 Hz.
- Other supported rates reported by CPAL.

Support mono/stereo conversion and appropriate downmixing.

Provide device selection and robust recovery if an audio device becomes unavailable or is replaced.

### 10.4 Real-Time Audio Requirements

CPAL audio callbacks must never:

- Block.
- Wait for network operations.
- Perform synchronous file I/O.
- Allocate memory dynamically during normal callback processing.
- Acquire mutex locks.
- Call GUI functions.
- Perform cryptographic or network operations.

Use lock-free SPSC ring buffers for audio exchange.

Resampling, codec processing, packet construction, encryption, and network operations must run outside the hardware callbacks.

Implement safe handling of:

- Ring buffer overflows.
- Ring buffer underflows.
- Missing audio devices.
- Delayed UDP packets.
- Lost UDP packets.
- Out-of-order packets.
- Audio jitter.
- Clock drift between the hardware audio device and the network.
- Audio buffer underruns and overruns.

Provide a basic Packet Loss Concealment (PLC) strategy to avoid unpleasant audio artifacts during short packet losses.

### 10.5 Mute Behavior

Mute must disable microphone audio transmission without stopping the audio stream.

When muted:

- Continue producing a valid audio frame every 20 ms.
- Encode silence as PCMA.
- Continue encrypting packets.
- Continue incrementing packet sequence numbers.
- Continue transmitting encrypted silence packets.

The server must continue receiving a valid stream.

---

## 11. Network and Reconnection Architecture

Implement a dedicated Tokio task for TCP control and another dedicated task for UDP audio.

### 11.1 TCP Control Task

Responsibilities:

- Establish TCP connections.
- Authenticate with the server.
- Process the existing control protocol.
- Send call-control commands.
- Receive call and state events.
- Handle connection loss.
- Perform automatic reconnection.
- Negotiate new audio sessions.

The client must not consider itself connected until authentication has succeeded.

### 11.2 UDP Audio Task

Responsibilities:

- Receive and transmit audio packets.
- Manage session identifiers.
- Encrypt and decrypt packets.
- Validate authentication tags.
- Track packet sequence numbers.
- Reject replayed packets.
- Handle UDP packet loss.
- Manage audio packet timing.
- Feed the audio pipeline.

The UDP audio transport must use the exact same packet specification and cryptographic protocol as the server.

### 11.3 Automatic Reconnection

Implement automatic TCP reconnection with:

- Exponential backoff.
- Randomized jitter.
- Configurable maximum retry delay.
- Clear GUI connection status.

After reconnecting:

1. Reestablish the TCP connection.
2. Authenticate again.
3. Request a new audio session.
4. Receive new session credentials.
5. Replace the expired audio session.
6. Resume UDP audio transmission.

A short control connection failure must not automatically terminate an ongoing SIP call on the server.

The client must distinguish between:

- Control connection failure.
- Audio connection failure.
- Authentication failure.
- SIP call termination.
- Complete server unavailability.

---

# PART D – PROJECT STRUCTURE

## 12. Rust Project Structure

Provide a complete and maintainable project structure.

At minimum:

`Cargo.toml`

`Cargo.lock`

`src/main.rs`

`src/app.rs`

`src/ui.rs`

`src/audio.rs`

`src/audio_devices.rs`

`src/resampler.rs`

`src/codec.rs`

`src/network.rs`

`src/control.rs`

`src/protocol.rs`

`src/crypto.rs`

`src/config.rs`

`src/state.rs`

Additional modules may be introduced if they improve separation of concerns and maintainability.

All modules must have clearly defined responsibilities.

Avoid unnecessarily large source files and tightly coupled components.

---

# PART E – TESTING AND PRODUCTION QUALITY

## 13. Testing Requirements

Provide meaningful unit and integration tests.

At minimum, test:

### Audio

- PCMA encoding.
- PCMA decoding.
- Encoder/decoder consistency.
- Resampling.
- Mono/stereo conversion.
- 20 ms frame handling.
- Ring buffer behavior.
- Mute behavior.

### Networking

- Netstring framing.
- JSON parsing.
- Partial TCP messages.
- Invalid protocol messages.
- TCP disconnects.
- TCP reconnection.
- Authentication failures.
- Audio session negotiation.
- UDP packet validation.
- Invalid authentication tags.
- Replay protection.
- Duplicate packets.
- Out-of-order packets.
- Malformed and incomplete packets.

### Application state

- Incoming call events.
- Outgoing call events.
- Call status transitions.
- Hold and resume.
- Disconnect during an active call.
- Reconnection during an active call.
- Audio-device failures.

## 14. Production Quality and Security

The solution must include:

- Proper resource management in C.
- Safe memory allocation and cleanup.
- Secure session-key handling.
- No passwords or cryptographic secrets in logs.
- Robust handling of network interruptions.
- Graceful application shutdown.
- Reliable cleanup of sockets and background tasks.
- Explicit error handling.
- Configurable timeouts.
- Protection against malformed network messages.
- Secure default configuration.
- Clear operational logging without exposing secrets.

Do not use placeholder implementations for critical functionality.

Do not claim production readiness merely because code compiles.

Clearly distinguish between:
- Compiled.
- Unit-tested.
- Integration-tested.
- Tested on the actual embedded hardware.
- Tested on each desktop target platform.

---

# PART F – BUILD, DEPLOYMENT AND FIREWALL

## 15. Cross-Platform Builds

Provide build instructions for:

- Windows.
- macOS.
- Linux.

Include a CI configuration that builds the project for all three platforms.

Verify that the selected dependencies and the `wgpu` backend are compatible with the relevant targets.

Do not claim a platform has been successfully tested unless an actual build was performed.

## 16. Embedded Server Deployment

Provide:

- Complete C source changes.
- Header files.
- Build-system modifications.
- Baresip configuration examples.
- Installation instructions.
- Startup and shutdown behavior.
- Logging configuration.
- Troubleshooting instructions.

Inspect the actual embedded architecture and available system libraries before selecting cryptographic dependencies.

Account for the memory, storage, and CPU limitations of the target device.

## 17. Firewall and Network Integration

The server services must only be reachable through the intended network interfaces.

Requirements:

- TCP control port configurable, default `4444`.
- UDP audio port configurable (optional TCP fallback on the same number).
- UDP audio port outside the actual Baresip RTP port range.
- IPv4 support.
- IPv6 support.
- VPN-only access by default.

IPv6 is implemented with dual-stack wildcard listeners (`[::]` for control,
`::` for audio). The dialer resolves the audio endpoint in the family of the
authenticated control connection and falls back to the other family only when
needed; the wire protocol is unchanged.

If the setup includes a Linux relay, Docker host, or custom firewall scripts, inspect the existing firewall architecture before proposing changes.

Explicitly account for:

- `DOCKER-USER` chain.
- Existing Docker firewall rules.
- Custom firewall scripts.
- Existing rule ordering.
- IPv4 and IPv6 firewall configurations.

Do not indiscriminately flush, delete, or replace existing firewall rules.

Document every required TCP and UDP rule, including the direction and purpose of the traffic.

Preserve existing container isolation and security policies.

---

# PART G – IMPLEMENTATION ORDER AND DELIVERABLES

## 18. Mandatory Implementation Sequence

Work through the project in this order.

### Phase 1 – Existing System Analysis

First inspect:

- The exact installed Baresip version.
- Existing `ctrl_tcp` implementation.
- Existing `netaudio` implementation.
- Baresip audio interfaces.
- Existing build configuration.
- Target Embedded Linux architecture.
- Available cryptographic libraries.
- Current network and firewall architecture, where relevant.

Do not invent APIs or assume functionality that has not been verified.

If source files or environmental information are missing, explicitly identify the missing inputs instead of fabricating patches.

### Phase 2 – Architecture and Project Overview

Provide:

- Complete architecture overview.
- Component diagram.
- Network protocol description.
- Authentication flow.
- Audio packet format.
- Session lifecycle.
- Reconnection flow.
- Rust project structure.
- C module structure.

### Phase 3 – Baresip Server Changes

Provide the complete implementation of:

1. `ctrl_tcp` authentication.
2. Session management.
3. Secure session handover to `netaudio`.
4. `netaudio` authentication and encryption.
5. Baresip audio pipeline integration.
6. Server-side reconnect and grace-period handling.
7. Required configuration and build changes.

### Phase 4 – Complete Rust Client

Provide:

1. `Cargo.toml`.
2. `Cargo.lock`.
3. Every required `src/*.rs` file.
4. Complete GUI implementation.
5. Direct telephone number entry.
6. Virtual keypad.
7. Call control.
8. Audio-device management.
9. Complete audio pipeline.
10. TCP control client.
11. UDP audio transport.
12. Cryptographic session handling.
13. Automatic reconnection.
14. Persistent configuration and secure credential storage.

### Phase 5 – Testing and Deployment

Provide:

- Unit tests.
- Integration tests.
- Build commands.
- Installation instructions.
- Cross-platform CI configuration.
- Embedded server deployment instructions.
- Baresip configuration examples.
- Firewall requirements.
- Troubleshooting documentation.

---

## 19. Mandatory Quality Requirements

The final result must be a complete, coherent, maintainable implementation.

Do not deliver:

- Pseudocode instead of working implementations.
- Unimplemented placeholders.
- Incomplete source files.
- Missing imports or dependencies.
- Invented Baresip APIs.
- Unverified assumptions about control protocol behavior.
- Simplified security mechanisms that do not meet the requirements.
- A standalone UDP example without proper Baresip audio integration.

All code must be consistent across components.

The Rust client and C server must implement exactly the same control protocol, authentication procedure, session negotiation, encrypted UDP packet format, nonce construction, and replay-protection behavior.

The implementation must be checked for API compatibility, correct dependency versions, and compilation errors.

Where possible, use automated tests to verify protocol compatibility between the C server and Rust client.

If the complete implementation exceeds the available output capacity, deliver it in clearly numbered, consecutive parts. Every part must contain complete files, and no file may be silently truncated or omitted.

Be transparent about anything that could not be built, tested, or verified.

**Final objective:**

Deliver a secure, fully integrated, production-oriented Baresip VoIP server extension and a native Rust desktop dialer for Windows, macOS, and Linux.

The application must allow the user to enter telephone numbers directly using the keyboard or clipboard, use an optional virtual keypad, initiate and control SIP calls, communicate through an authenticated and encrypted UDP audio stream, and recover automatically from temporary network interruptions without unnecessarily terminating ongoing SIP calls.
