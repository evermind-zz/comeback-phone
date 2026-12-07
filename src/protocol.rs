//! Netstring framing and JSON control messages.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct CtrlMessage {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub event: Option<bool>,
    #[serde(default)]
    pub class: Option<String>,
    #[serde(rename = "type", default)]
    pub event_type: Option<String>,
    #[serde(default)]
    pub param: Option<String>,
    #[serde(default)]
    pub peeruri: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub ok: Option<bool>,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_key_tx: Option<String>, // hex
    #[serde(default)]
    pub session_key_rx: Option<String>,
    #[serde(default)]
    pub udp_port: Option<u16>,
    #[serde(default)]
    pub tcp_port: Option<u16>,
    #[serde(default)]
    pub has_call: Option<bool>,
    #[serde(default)]
    pub call_state: Option<String>,
    #[serde(default)]
    pub call_incoming: Option<bool>,
    #[serde(default)]
    pub call_id: Option<String>,
    #[serde(default)]
    pub on_hold: Option<bool>,
    #[serde(default)]
    pub kx_pub: Option<String>,
    #[serde(default)]
    pub kx_tag: Option<String>,
}

impl CtrlMessage {
    pub fn new(command: &str) -> Self {
        Self { command: command.to_string(), ..Default::default() }
    }
    pub fn with_params(command: &str, params: Value) -> Self {
        Self { command: command.to_string(), params, ..Default::default() }
    }
}

/// Serialize a control message to JSON bytes (without netstring framing).
pub fn to_json(msg: &CtrlMessage) -> Vec<u8> {
    serde_json::to_vec(msg).unwrap_or_default()
}

/// Parse control message JSON bytes (without netstring framing).
pub fn from_json(data: &[u8]) -> Option<CtrlMessage> {
    serde_json::from_slice(data).ok()
}

/// Encode arbitrary bytes as a netstring.
pub fn encode_bytes(payload: &[u8]) -> Vec<u8> {
    let mut out = format!("{}:", payload.len()).into_bytes();
    out.extend_from_slice(payload);
    out.push(b',');
    out
}

/// Upper bound for one control netstring. Mirrors NETSTRING_RECV_MAX in the
/// Baresip fork so a peer cannot make either side buffer without limit.
pub const MAX_CTRL_FRAME: usize = 1024 * 1024;

/// Decode one netstring into its raw payload bytes.
pub fn decode_one_bytes(buf: &[u8]) -> Option<(&[u8], usize)> {
    let colon = buf.iter().position(|&b| b == b':')?;
    let len_str = std::str::from_utf8(&buf[..colon]).ok()?;
    let len: usize = len_str.parse().ok()?;
    if len > MAX_CTRL_FRAME {
        return None;
    }
    let total = colon
        .checked_add(1)?
        .checked_add(len)?
        .checked_add(1)?; // digits, colon, payload, comma
    if buf.len() < total {
        return None;
    }
    if buf[colon + 1 + len] != b',' {
        return None;
    }
    Some((&buf[colon + 1..colon + 1 + len], total))
}

/// Length prefix for TCP audio frames: 2-byte big-endian frame length,
/// followed by one AEAD audio frame (same layout as a UDP datagram).
pub const TCP_AUDIO_LEN_LEN: usize = 2;
/// Upper bound for a single TCP audio frame (audio frames are ~209 bytes).
pub const TCP_AUDIO_MAX_FRAME: usize = 2048;

/// Encode one length-prefixed TCP audio frame. Returns None if oversized.
pub fn encode_tcp_audio_frame(frame: &[u8]) -> Option<Vec<u8>> {
    if frame.is_empty() || frame.len() > TCP_AUDIO_MAX_FRAME {
        return None;
    }
    let mut out = Vec::with_capacity(TCP_AUDIO_LEN_LEN + frame.len());
    out.extend_from_slice(&(frame.len() as u16).to_be_bytes());
    out.extend_from_slice(frame);
    Some(out)
}

/// Try to decode one length-prefixed TCP audio frame.
/// Returns (frame, consumed bytes) if a complete frame is buffered.
pub fn decode_one_tcp_audio_frame(buf: &[u8]) -> Option<(&[u8], usize)> {
    if buf.len() < TCP_AUDIO_LEN_LEN {
        return None;
    }
    let len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
    if len == 0 || len > TCP_AUDIO_MAX_FRAME {
        return None;
    }
    let total = TCP_AUDIO_LEN_LEN + len;
    if buf.len() < total {
        return None;
    }
    Some((&buf[TCP_AUDIO_LEN_LEN..total], total))
}

/// Encode a message as a netstring.
pub fn encode(msg: &CtrlMessage) -> Vec<u8> {
    encode_bytes(&to_json(msg))
}

/// Try to decode one netstring message from buf. Returns (msg, consumed bytes) if complete.
pub fn decode_one(buf: &[u8]) -> Option<(CtrlMessage, usize)> {
    let (payload, consumed) = decode_one_bytes(buf)?;
    let msg = from_json(payload)?;
    Some((msg, consumed))
}

    #[test]
    fn tcp_audio_frame_roundtrip() {
        let frame = vec![0xABu8; 209];
        let enc = encode_tcp_audio_frame(&frame).unwrap();
        assert_eq!(enc.len(), 2 + 209);
        assert_eq!(&enc[..2], &[0x00, 0xD1]);
        let (dec, consumed) = decode_one_tcp_audio_frame(&enc).unwrap();
        assert_eq!(consumed, enc.len());
        assert_eq!(dec, &frame[..]);
    }

    #[test]
    fn tcp_audio_frame_partial_and_invalid() {
        let frame = vec![1u8; 100];
        let enc = encode_tcp_audio_frame(&frame).unwrap();
        assert!(decode_one_tcp_audio_frame(&enc[..50]).is_none());
        assert!(decode_one_tcp_audio_frame(&[0x00, 0x00, 0x01]).is_none());
        assert!(decode_one_tcp_audio_frame(&[0x10, 0x00]).is_none());
        assert!(encode_tcp_audio_frame(&[]).is_none());
        assert!(encode_tcp_audio_frame(&vec![0u8; TCP_AUDIO_MAX_FRAME + 1]).is_none());
    }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let m = CtrlMessage::with_params("dial", serde_json::json!("123"));
        let enc = encode(&m);
        let (dec, consumed) = decode_one(&enc).unwrap();
        assert_eq!(consumed, enc.len());
        assert_eq!(dec.command, "dial");
    }

    #[test]
    fn oversized_and_overflowing_lengths_rejected() {
        // Above MAX_CTRL_FRAME.
        assert!(decode_one_bytes(b"1048577:x").is_none());
        // Would overflow the total size computation.
        assert!(decode_one_bytes(b"18446744073709551615:").is_none());
        // Does not even fit in usize.
        assert!(decode_one_bytes(b"999999999999999999999:").is_none());
    }

    #[test]
    fn partial() {
        let m = CtrlMessage::new("auth");
        let enc = encode(&m);
        assert!(decode_one(&enc[..enc.len() - 2]).is_none());
    }

    #[test]
    fn invalid() {
        let data = b"5:hello,"; // valid netstring but bad json
        // hello is not valid json object -> None
        assert!(decode_one(data).is_none());
    }

    #[test]
    fn multiple() {
        let a = encode(&CtrlMessage::new("a"));
        let b = encode(&CtrlMessage::new("b"));
        let mut buf = a.clone();
        buf.extend_from_slice(&b);
        let (m1, c1) = decode_one(&buf).unwrap();
        assert_eq!(m1.command, "a");
        let (m2, _) = decode_one(&buf[c1..]).unwrap();
        assert_eq!(m2.command, "b");
    }
}
