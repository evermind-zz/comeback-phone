//! Wire format and AEAD crypto shared by the control and audio channels.
//!
//! Both channels use the same binary frame:
//!
//! ```text
//! [version:1][session_id:16][seq:8 BE][ts:8 BE][ciphertext][tag:16]
//! ```
//!
//! On TCP this frame is carried as the payload of a netstring, so the existing
//! netstring parser is unchanged. On UDP the frame is sent as the whole datagram.
//!
//! Keys are never transmitted. They are derived from the shared password (PSK)
//! and the 16-byte `session_id` with HKDF-SHA256, one key per channel/direction,
//! so a fresh `session_id` allows `seq` to safely restart at 1.

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    ChaCha20Poly1305, Nonce,
};
use hkdf::Hkdf;
use hkdf::hmac::{Hmac, Mac};
use sha2::Sha256;
use x25519_dalek::{EphemeralSecret, PublicKey};
use zeroize::Zeroize;

pub const VERSION: u8 = 1;
pub const SESSION_ID_LEN: usize = 16;
pub const SEQ_LEN: usize = 8;
pub const TS_LEN: usize = 8;
pub const TAG_LEN: usize = 16;
pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const HEADER_LEN: usize = 1 + SESSION_ID_LEN + SEQ_LEN + TS_LEN;
pub const AUDIO_PAYLOAD: usize = 160;

/// HKDF `info` labels. Keep in sync with `include/crypto_frame.h` in the
/// Baresip fork. Each label yields an independent 256-bit key.
pub const LABEL_CTRL_C2S: &[u8] = b"ctrl_c2s";
pub const LABEL_CTRL_S2C: &[u8] = b"ctrl_s2c";
pub const LABEL_AUDIO_C2S: &[u8] = b"audio_c2s";
pub const LABEL_AUDIO_S2C: &[u8] = b"audio_s2c";

// X25519 bootstrap. The password is never used as a channel key; it only
// authenticates the server's ephemeral public key so a MITM cannot impersonate
// the server. Use a long, strong password: a captured handshake could
// otherwise be used for an offline guessing attack.
pub const KX_SALT: &[u8] = b"baresip-kx-salt";
pub const KX_INFO: &[u8] = b"kx_auth";
pub const KX_SERVER_CONTEXT: &[u8] = b"kx-server";
pub const KX_PUB_LEN: usize = 32;
pub const KX_TAG_LEN: usize = 32;

#[derive(Clone)]
pub struct SessionKeys {
    pub session_id: [u8; SESSION_ID_LEN],
    /// Client -> server key.
    pub tx_key: [u8; KEY_LEN],
    /// Server -> client key.
    pub rx_key: [u8; KEY_LEN],
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionKeys")
            .field("session_id", &self.session_id)
            .field("tx_key", &"<redacted>")
            .field("rx_key", &"<redacted>")
            .finish()
    }
}

impl Drop for SessionKeys {
    fn drop(&mut self) {
        self.tx_key.zeroize();
        self.rx_key.zeroize();
    }
}

/// Derive one 256-bit key from the password and a session id.
pub fn derive_key(psk: &[u8], session_id: &[u8; SESSION_ID_LEN], label: &[u8]) -> [u8; KEY_LEN] {
    let hk = Hkdf::<Sha256>::new(Some(session_id), psk);
    let mut out = [0u8; KEY_LEN];
    hk.expand(label, &mut out)
        .expect("HKDF output length is fixed at 32 bytes");
    out
}

/// Derive the bootstrap authentication key from the shared password.
pub fn derive_kx_auth_key(password: &[u8]) -> [u8; KEY_LEN] {
    let hk = Hkdf::<Sha256>::new(Some(KX_SALT), password);
    let mut out = [0u8; KEY_LEN];
    hk.expand(KX_INFO, &mut out).expect("HKDF output is 32 bytes");
    out
}

/// HMAC over the server's ephemeral key, proving it knows the password.
pub fn kx_server_tag(
    auth_key: &[u8; KEY_LEN],
    client_pub: &[u8; KX_PUB_LEN],
    server_pub: &[u8; KX_PUB_LEN],
) -> [u8; KX_TAG_LEN] {
    let mut mac = Hmac::<Sha256>::new_from_slice(auth_key).expect("HMAC key");
    mac.update(KX_SERVER_CONTEXT);
    mac.update(client_pub);
    mac.update(server_pub);
    mac.finalize().into_bytes().into()
}

pub struct KxClient {
    secret: EphemeralSecret,
    pub public: [u8; KX_PUB_LEN],
}

impl KxClient {
    pub fn generate() -> Self {
        let secret = EphemeralSecret::random();
        let public = PublicKey::from(&secret).to_bytes();
        Self { secret, public }
    }

    /// Returns `None` for a low-order server key (all-zero shared secret).
    pub fn shared_with(self, server_pub: [u8; KX_PUB_LEN]) -> Option<[u8; KEY_LEN]> {
        let shared = self.secret.diffie_hellman(&PublicKey::from(server_pub));
        shared.was_contributory().then(|| shared.to_bytes())
    }
}

/// Derive all four channel keys at once.
pub fn derive_all_keys(
    psk: &[u8],
    session_id: &[u8; SESSION_ID_LEN],
) -> DerivedKeys {
    DerivedKeys {
        ctrl_c2s: derive_key(psk, session_id, LABEL_CTRL_C2S),
        ctrl_s2c: derive_key(psk, session_id, LABEL_CTRL_S2C),
        audio_c2s: derive_key(psk, session_id, LABEL_AUDIO_C2S),
        audio_s2c: derive_key(psk, session_id, LABEL_AUDIO_S2C),
    }
}

#[derive(Clone)]
pub struct DerivedKeys {
    pub ctrl_c2s: [u8; KEY_LEN],
    pub ctrl_s2c: [u8; KEY_LEN],
    pub audio_c2s: [u8; KEY_LEN],
    pub audio_s2c: [u8; KEY_LEN],
}

impl Drop for DerivedKeys {
    fn drop(&mut self) {
        self.ctrl_c2s.zeroize();
        self.ctrl_s2c.zeroize();
        self.audio_c2s.zeroize();
        self.audio_s2c.zeroize();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("packet too short")]
    TooShort,
    #[error("bad version")]
    BadVersion,
    #[error("session mismatch")]
    SessionMismatch,
    #[error("decryption failed")]
    DecryptFailed,
    #[error("replay rejected")]
    Replay,
    #[error("duplicate packet")]
    Duplicate,
}

/// Replay protection window (128 packets) for the unordered UDP channel.
pub struct ReplayWindow {
    highest: Option<u64>,
    bitmap: u128,
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self { highest: None, bitmap: 0 }
    }
    /// Returns true if seq is acceptable (new). Marks it.
    pub fn accept(&mut self, seq: u64) -> bool {
        match self.highest {
            None => {
                self.highest = Some(seq);
                self.bitmap = 1;
                true
            }
            Some(h) if seq > h => {
                // Compare in u64: casting a large difference to usize would
                // truncate on 32-bit targets and corrupt the window.
                let shift = seq - h;
                if shift >= u128::BITS as u64 {
                    self.bitmap = 1;
                } else {
                    self.bitmap <<= shift as usize;
                    self.bitmap |= 1;
                }
                self.highest = Some(seq);
                true
            }
            Some(h) => {
                let diff = h - seq;
                if diff >= u128::BITS as u64 {
                    return false;
                }
                let bit = 1u128 << diff as usize;
                if self.bitmap & bit != 0 {
                    return false; // duplicate
                }
                self.bitmap |= bit;
                true
            }
        }
    }
    pub fn reset(&mut self) {
        self.highest = None;
        self.bitmap = 0;
    }
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

/// Strict sequence tracker for the ordered TCP control channel.
#[derive(Debug, Default)]
pub struct StrictSeq {
    last: u64,
}

impl StrictSeq {
    pub fn new() -> Self {
        Self { last: 0 }
    }
    pub fn accept(&mut self, seq: u64) -> bool {
        if seq <= self.last {
            return false;
        }
        self.last = seq;
        true
    }
    pub fn reset(&mut self) {
        self.last = 0;
    }
}

fn nonce_from_seq(seq: u64) -> Nonce {
    let mut n = [0u8; NONCE_LEN];
    n[..SEQ_LEN].copy_from_slice(&seq.to_be_bytes());
    // remaining 4 bytes stay zero
    Nonce::from(n)
}

fn build_header(session_id: &[u8; SESSION_ID_LEN], seq: u64, ts: u64) -> Vec<u8> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.push(VERSION);
    header.extend_from_slice(session_id);
    header.extend_from_slice(&seq.to_be_bytes());
    header.extend_from_slice(&ts.to_be_bytes());
    header
}

/// Encrypt an arbitrary-length payload with the common frame layout.
pub fn encrypt_frame(
    key: &[u8; KEY_LEN],
    session_id: &[u8; SESSION_ID_LEN],
    seq: u64,
    ts: u64,
    payload: &[u8],
) -> Vec<u8> {
    let header = build_header(session_id, seq, ts);
    let cipher = ChaCha20Poly1305::new_from_slice(key).expect("key length");
    let nonce = nonce_from_seq(seq);
    let ct = cipher
        .encrypt(&nonce, Payload { msg: payload, aad: &header })
        .expect("encryption");
    let mut out = header;
    out.extend_from_slice(&ct); // includes the 16-byte Poly1305 tag
    out
}

/// Decrypt a frame and return `(seq, timestamp, plaintext)`.
pub fn decrypt_frame(
    key: &[u8; KEY_LEN],
    expected_session: &[u8; SESSION_ID_LEN],
    data: &[u8],
) -> Result<(u64, u64, Vec<u8>), CryptoError> {
    if data.len() < HEADER_LEN + TAG_LEN {
        return Err(CryptoError::TooShort);
    }
    if data[0] != VERSION {
        return Err(CryptoError::BadVersion);
    }
    let mut sid = [0u8; SESSION_ID_LEN];
    sid.copy_from_slice(&data[1..1 + SESSION_ID_LEN]);
    if &sid != expected_session {
        return Err(CryptoError::SessionMismatch);
    }
    let seq = u64::from_be_bytes(
        data[1 + SESSION_ID_LEN..1 + SESSION_ID_LEN + SEQ_LEN]
            .try_into()
            .unwrap(),
    );
    let ts = u64::from_be_bytes(
        data[1 + SESSION_ID_LEN + SEQ_LEN..HEADER_LEN]
            .try_into()
            .unwrap(),
    );

    let cipher = ChaCha20Poly1305::new_from_slice(key).expect("key length");
    let nonce = nonce_from_seq(seq);
    let pt = cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &data[HEADER_LEN..],
                aad: &data[..HEADER_LEN],
            },
        )
        .map_err(|_| CryptoError::DecryptFailed)?;
    Ok((seq, ts, pt))
}

/// Audio-only convenience wrapper around [`encrypt_frame`].
pub fn encrypt_packet(
    keys: &SessionKeys,
    seq: u64,
    timestamp: u64,
    payload: &[u8; AUDIO_PAYLOAD],
) -> Vec<u8> {
    encrypt_frame(&keys.tx_key, &keys.session_id, seq, timestamp, payload)
}

/// Audio-only convenience wrapper around [`decrypt_frame`] with replay window.
pub fn decrypt_packet(
    keys: &SessionKeys,
    expected_session: &[u8; SESSION_ID_LEN],
    data: &[u8],
    replay: &mut ReplayWindow,
) -> Result<(u64, u64, [u8; AUDIO_PAYLOAD]), CryptoError> {
    let (seq, ts, pt) = decrypt_frame(&keys.rx_key, expected_session, data)?;
    if !replay.accept(seq) {
        return Err(CryptoError::Replay);
    }
    if pt.len() != AUDIO_PAYLOAD {
        return Err(CryptoError::TooShort);
    }
    let mut payload = [0u8; AUDIO_PAYLOAD];
    payload.copy_from_slice(&pt);
    Ok((seq, ts, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> SessionKeys {
        SessionKeys {
            session_id: [7u8; SESSION_ID_LEN],
            tx_key: [1u8; KEY_LEN],
            rx_key: [2u8; KEY_LEN],
        }
    }

    #[test]
    fn roundtrip() {
        let k = keys();
        let payload = [42u8; AUDIO_PAYLOAD];
        let pkt = encrypt_packet(&k, 5, 1000, &payload);
        let mut k2 = k.clone();
        k2.rx_key = k.tx_key;
        let mut replay = ReplayWindow::new();
        let (seq, ts, pt) = decrypt_packet(&k2, &k.session_id, &pkt, &mut replay).unwrap();
        assert_eq!(seq, 5);
        assert_eq!(ts, 1000);
        assert_eq!(pt, payload);
    }

    #[test]
    fn replay_rejected() {
        let mut k = keys();
        k.rx_key = k.tx_key;
        let pkt = encrypt_packet(&k, 5, 1, &[1u8; AUDIO_PAYLOAD]);
        let mut replay = ReplayWindow::new();
        assert!(decrypt_packet(&k, &k.session_id, &pkt, &mut replay).is_ok());
        assert!(decrypt_packet(&k, &k.session_id, &pkt, &mut replay).is_err());
    }

    #[test]
    fn bad_tag() {
        let mut k = keys();
        k.rx_key = k.tx_key;
        let mut pkt = encrypt_packet(&k, 5, 1, &[1u8; AUDIO_PAYLOAD]);
        pkt[50] ^= 1;
        let mut replay = ReplayWindow::new();
        assert!(decrypt_packet(&k, &k.session_id, &pkt, &mut replay).is_err());
    }

    #[test]
    fn variable_length_frame_roundtrip() {
        let sid = [9u8; SESSION_ID_LEN];
        let key = [3u8; KEY_LEN];
        let msg = b"{\"command\":\"dial\",\"params\":\"**601\"}";
        let frame = encrypt_frame(&key, &sid, 1, 0, msg);
        assert_eq!(frame.len(), HEADER_LEN + msg.len() + TAG_LEN);
        let (seq, ts, pt) = decrypt_frame(&key, &sid, &frame).unwrap();
        assert_eq!(seq, 1);
        assert_eq!(ts, 0);
        assert_eq!(pt, msg);
    }

    #[test]
    fn key_derivation_is_label_and_session_specific() {
        let psk = b"REPLACE_WITH_STRONG_PASSWORD";
        let sid = [4u8; SESSION_ID_LEN];
        let a = derive_key(psk, &sid, LABEL_CTRL_C2S);
        let b = derive_key(psk, &sid, LABEL_CTRL_S2C);
        let c = derive_key(psk, &sid, LABEL_AUDIO_C2S);
        let d = derive_key(psk, &sid, LABEL_AUDIO_S2C);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, d);
        assert_ne!(c, d);
        let d2 = derive_all_keys(psk, &sid);
        assert_eq!(d2.ctrl_c2s, a);
        assert_eq!(d2.audio_s2c, d);
    }

    #[test]
    fn replay_window_handles_large_gaps_without_truncation() {
        let mut w = ReplayWindow::new();
        assert!(w.accept(1));
        // A gap larger than the window resets the bitmap.
        assert!(w.accept(1 + u32::MAX as u64));
        assert!(!w.accept(1));
        // Far-future and ancient sequence numbers must not panic or wrap.
        assert!(w.accept(u64::MAX));
        assert!(!w.accept(0));
        assert!(!w.accept(u64::MAX));
    }

    #[test]
    fn replay_window_accepts_in_window_reordering() {
        let mut w = ReplayWindow::new();
        assert!(w.accept(100));
        assert!(w.accept(102));
        assert!(w.accept(101));
        assert!(!w.accept(101));
        // 100 is still inside the 128-packet window.
        assert!(!w.accept(100));
        // A sequence older than the 128-packet window is rejected.
        assert!(w.accept(300));
        assert!(!w.accept(100));
    }

    #[test]
    fn strict_seq_rules() {
        let mut s = StrictSeq::new();
        assert!(s.accept(1));
        assert!(s.accept(2));
        assert!(!s.accept(2));
        assert!(!s.accept(1));
        s.reset();
        assert!(s.accept(1));
    }

    #[test]
    fn kx_bootstrap_matches_on_both_sides() {
        use x25519_dalek::{PublicKey, StaticSecret};

        let password = b"correct horse battery staple";
        let auth = derive_kx_auth_key(password);

        let client = KxClient::generate();
        let client_pub = client.public;

        let server_secret = StaticSecret::from([7u8; KEY_LEN]);
        let server_pub = PublicKey::from(&server_secret).to_bytes();

        let client_shared = client.shared_with(server_pub).expect("contributory");
        let server_shared = server_secret
            .diffie_hellman(&PublicKey::from(client_pub))
            .to_bytes();
        assert_eq!(client_shared, server_shared);

        let tag = kx_server_tag(&auth, &client_pub, &server_pub);
        let other = kx_server_tag(&auth, &client_pub, &[9u8; KX_PUB_LEN]);
        assert_ne!(tag, other);

        // Keys derived from the same shared secret must match.
        let sid = [3u8; SESSION_ID_LEN];
        assert_eq!(
            derive_all_keys(&client_shared, &sid).ctrl_c2s,
            derive_all_keys(&server_shared, &sid).ctrl_c2s
        );
    }
}
