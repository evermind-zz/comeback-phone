# AGENTS.md

Rules for work in comeback-phone. The corresponding baresip fork has its
own `AGENTS.md` with the upstream-separation rules.

## Real-time and memory rules

- No heap allocation after initialization in audio callbacks or the audio
  processing path.
- Audio callbacks must not block, lock with a potentially contended mutex,
  perform disk I/O, or log to files.
- Preallocate every real-time scratch buffer, queue, and conversion buffer
  before streams start. Use fixed capacities derived from the device maximum
  callback size rather than letting buffers grow during a call.
- Real-time buffers must be contiguous allocations. Touch/page-lock them
  before starting the streams when the platform supports it.
- Hand data between threads with bounded, non-blocking channels. When a
  queue is full, drop deterministically; never block an audio callback.
- Recordings are written by a dedicated thread, not from a callback.
- DSP reconfiguration is a user/configuration event. Normal per-frame DSP
  processing must not allocate or rebuild its engine.

## Constants and strings

- Do not introduce magic numbers or duplicated protocol strings in
  application code.
- Name sample rates, frame sizes, buffer capacities, queue limits, timeouts,
  retry delays, DSP coefficients, and channel capacities.
- Keep protocol command names and ports in `src/protocol.rs` / `src/crypto.rs`
  and mirror the C fork constants in `include/crypto_frame.h`.
- GUI dimensions and other layout literals belong in named constants at the
  owning module level when they are reused or semantically meaningful.

## Structure

- Keep capture/playback processing in callback-owned pipeline objects.
- Keep device-format conversion outside the sample-processing logic, but
  allocate its buffers during construction.
- Avoid duplicated setup and dispatch code; extract a named helper when the
  same operation appears multiple times.
- Control/network code must distinguish incomplete frames from malformed
  frames and bound every receive accumulation.

## Endianness and wire format

- Encode multi-byte wire fields explicitly as big-endian.
- Use protocol field lengths for sequence/timestamp/length-prefix encoding;
  do not substitute host word sizes.
- Keep hex decoding byte-oriented and panic-free for untrusted input.

## Security

- Never log passwords or session keys.
- Compare authentication material in constant time.
- Zeroize key material when dropped where practical.
- Store secrets only in the OS keyring or the 0600 fallback file.
- Bound all peer-controlled allocations and reject malformed lengths early.
