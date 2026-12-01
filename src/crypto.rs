//! Packet format and AEAD crypto for UDP audio.

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    ChaCha20Poly1305, Nonce,
};
use std::collections::VecDeque;

pub const VERSION: u8 = 1;
pub const SESSION_ID_LEN: usize = 16;
pub const SEQ_LEN: usize = 8;
pub const TS_LEN: usize = 8;
pub const TAG_LEN: usize = 16;
pub const AUDIO_PAYLOAD: usize = 160;

#[derive(Debug, Clone)]
pub struct SessionKeys {
    pub session_id: [u8; SESSION_ID_LEN],
    pub tx_key: [u8; 32],
    pub rx_key: [u8; 32],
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

/// Replay protection window (128 packets).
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
                let shift = (seq - h) as usize;
                if shift >= 128 {
                    self.bitmap = 1;
                } else {
                    self.bitmap <<= shift;
                    self.bitmap |= 1;
                }
                self.highest = Some(seq);
                true
            }
            Some(h) => {
                let diff = (h - seq) as usize;
                if diff >= 128 {
                    return false;
                }
                if self.bitmap & (1u128 << diff) != 0 {
                    return false; // duplicate
                }
                self.bitmap |= 1u128 << diff;
                true
            }
        }
    }
    pub fn reset(&mut self) {
        self.highest = None;
        self.bitmap = 0;
    }
}

fn nonce_from_seq(seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&seq.to_be_bytes());
    // remaining 4 bytes zero
    Nonce::from_slice(&n).clone()
}

pub fn encrypt_packet(keys: &SessionKeys, seq: u64, timestamp: u64, payload: &[u8; AUDIO_PAYLOAD]) -> Vec<u8> {
    let mut header = Vec::with_capacity(1 + SESSION_ID_LEN + SEQ_LEN + TS_LEN);
    header.push(VERSION);
    header.extend_from_slice(&keys.session_id);
    header.extend_from_slice(&seq.to_be_bytes());
    header.extend_from_slice(&timestamp.to_be_bytes());

    let cipher = ChaCha20Poly1305::new_from_slice(&keys.tx_key).expect("key len");
    let nonce = nonce_from_seq(seq);
    let ct = cipher
        .encrypt(&nonce, Payload { msg: payload, aad: &header })
        .expect("encrypt");

    let mut out = header;
    out.extend_from_slice(&ct); // ct includes tag at end
    out
}

pub fn decrypt_packet(
    keys: &SessionKeys,
    expected_session: &[u8; SESSION_ID_LEN],
    data: &[u8],
    replay: &mut ReplayWindow,
) -> Result<(u64, u64, [u8; AUDIO_PAYLOAD]), CryptoError> {
    let header_len = 1 + SESSION_ID_LEN + SEQ_LEN + TS_LEN;
    if data.len() < header_len + TAG_LEN {
        return Err(CryptoError::TooShort);
    }
    if data[0] != VERSION {
        return Err(CryptoError::BadVersion);
    }
    let mut sid = [0u8; SESSION_ID_LEN];
    sid.copy_from_slice(&data[1..1 + SESSION_ID_LEN]);
    if sid != *expected_session {
        return Err(CryptoError::SessionMismatch);
    }
    let mut seq_bytes = [0u8; SEQ_LEN];
    seq_bytes.copy_from_slice(&data[1 + SESSION_ID_LEN..1 + SESSION_ID_LEN + SEQ_LEN]);
    let seq = u64::from_be_bytes(seq_bytes);
    let mut ts_bytes = [0u8; TS_LEN];
    ts_bytes.copy_from_slice(&data[1 + SESSION_ID_LEN + SEQ_LEN..header_len]);
    let ts = u64::from_be_bytes(ts_bytes);

    if !replay.accept(seq) {
        return Err(CryptoError::Replay);
    }

    let ct = &data[header_len..];
    let cipher = ChaCha20Poly1305::new_from_slice(&keys.rx_key).expect("key len");
    let nonce = nonce_from_seq(seq);
    let pt = cipher
        .decrypt(&nonce, Payload { msg: ct, aad: &data[..header_len] })
        .map_err(|_| CryptoError::DecryptFailed)?;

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
            session_id: [7u8; 16],
            tx_key: [1u8; 32],
            rx_key: [2u8; 32],
        }
    }

    #[test]
    fn roundtrip() {
        let k = keys();
        let payload = [42u8; 160];
        let pkt = encrypt_packet(&k, 5, 1000, &payload);
        // decrypt uses rx_key; but keys.tx_key != rx_key. Use separate keys for rx. Simulate by making rx==tx? 
        // For test, set rx_key = tx_key
        let mut k2 = k.clone();
        k2.rx_key = k.tx_key;
        k2.session_id = k.session_id;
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
        let payload = [1u8; 160];
        let pkt = encrypt_packet(&k, 5, 1, &payload);
        let mut replay = ReplayWindow::new();
        assert!(decrypt_packet(&k, &k.session_id, &pkt, &mut replay).is_ok());
        // duplicate
        assert!(decrypt_packet(&k, &k.session_id, &pkt, &mut replay).is_err());
    }

    #[test]
    fn bad_tag() {
        let mut k = keys();
        k.rx_key = k.tx_key;
        let payload = [1u8; 160];
        let mut pkt = encrypt_packet(&k, 5, 1, &payload);
        pkt[50] ^= 1;
        let mut replay = ReplayWindow::new();
        assert!(decrypt_packet(&k, &k.session_id, &pkt, &mut replay).is_err());
    }
}
