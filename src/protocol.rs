//! Netstring framing and JSON control messages.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Control command names. Keep in sync with ctrl_tcp.c.
pub mod cmd {
    pub const AUTH: &str = "auth";
    pub const KX_HELLO: &str = "kx_hello";
    pub const GET_AUDIO_SESSION: &str = "get_audio_session";
    pub const GET_CALL_STATE: &str = "get_call_state";
    pub const GET_STATUS: &str = "get_status";
    pub const DIAL: &str = "dial";
    pub const ACCEPT: &str = "accept";
    pub const HANGUP: &str = "hangup";
    pub const HOLD: &str = "hold";
    pub const RESUME: &str = "resume";
    pub const SNDCODE: &str = "sndcode";
}

/// Default ports. Control is TCP, audio is UDP and TCP on the same number.
pub const DEFAULT_CTRL_PORT: u16 = 4444;
pub const TCP_PORT_MIN: u16 = 1;
pub const TCP_PORT_MAX: u16 = 65535;
pub const DEFAULT_AUDIO_PORT: u16 = 5000;

/// Capacity of the audio frame channels between the audio and network tasks.
pub const MIC_CHANNEL_CAPACITY: usize = 8;
/// Capacity of the playback channel. Eight 20 ms frames bound the latency to
/// about 160 ms instead of letting a stalled consumer accumulate a backlog.
pub const SPEAKER_CHANNEL_CAPACITY: usize = 8;

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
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

impl std::fmt::Debug for CtrlMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CtrlMessage")
            .field("command", &self.command)
            .field("event", &self.event)
            .field("type", &self.event_type)
            .field("ok", &self.ok)
            .field(
                "session_key_tx",
                &self.session_key_tx.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "session_key_rx",
                &self.session_key_rx.as_ref().map(|_| "<redacted>"),
            )
            .finish_non_exhaustive()
    }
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

/// Call-state names reported by baresip's `get_call_state`.
pub mod call_state {
    pub const INCOMING: &str = "INCOMING";
    pub const OUTGOING: &str = "OUTGOING";
    pub const RINGING: &str = "RINGING";
    pub const EARLY: &str = "EARLY";
    pub const ESTABLISHED: &str = "ESTABLISHED";
    pub const TERMINATED: &str = "TERMINATED";
    pub const IDLE: &str = "IDLE";
}

/// Event names emitted by baresip and forwarded by ctrl_tcp.
pub mod call_event {
    pub const INCOMING: &str = "CALL_INCOMING";
    pub const OUTGOING: &str = "CALL_OUTGOING";
    pub const RINGING: &str = "CALL_RINGING";
    pub const PROGRESS: &str = "CALL_PROGRESS";
    pub const ANSWERED: &str = "CALL_ANSWERED";
    pub const ESTABLISHED: &str = "CALL_ESTABLISHED";
    pub const CLOSED: &str = "CALL_CLOSED";
    pub const HOLD: &str = "CALL_HOLD";
    pub const RESUME: &str = "CALL_RESUME";
}

/// Upper bound for one control netstring. Mirrors NETSTRING_RECV_MAX in the
/// Baresip fork so a peer cannot make either side buffer without limit.
pub const MAX_CTRL_FRAME: usize = 1024 * 1024;

/// Result of trying to decode one framed message from a byte stream.
#[derive(Debug, PartialEq)]
pub enum Frame<T> {
    /// A complete frame and the number of bytes it occupies.
    Complete(T, usize),
    /// More bytes are needed.
    Incomplete,
    /// The stream is malformed and cannot resynchronise.
    Invalid,
}

fn parse_len(len_str: &[u8]) -> Option<usize> {
    // Netstring rules: at least one digit, no leading zero, digits only.
    if len_str.is_empty() || (len_str[0] == b'0' && len_str.len() > 1) {
        return None;
    }
    let mut len = 0usize;
    for &b in len_str {
        if !b.is_ascii_digit() {
            return None;
        }
        len = len.checked_mul(10)?.checked_add((b - b'0') as usize)?;
    }
    Some(len)
}

/// Decode one netstring into its raw payload bytes.
pub fn decode_one_bytes(buf: &[u8]) -> Frame<&[u8]> {
    let Some(colon) = buf.iter().position(|&b| b == b':') else {
        return Frame::Incomplete;
    };
    let Some(len) = parse_len(&buf[..colon]) else {
        return Frame::Invalid;
    };
    if len > MAX_CTRL_FRAME {
        return Frame::Invalid;
    }
    let Some(total) = colon
        .checked_add(1)
        .and_then(|v| v.checked_add(len))
        .and_then(|v| v.checked_add(1))
    else {
        return Frame::Invalid;
    };
    if buf.len() < total {
        return Frame::Incomplete;
    }
    if buf[colon + 1 + len] != b',' {
        return Frame::Invalid;
    }
    Frame::Complete(&buf[colon + 1..colon + 1 + len], total)
}

/// Length prefix for TCP audio frames: 2-byte big-endian frame length,
/// followed by one AEAD audio frame (same layout as a UDP datagram).
/// Mirrors CF_TCP_AUDIO_LEN_PREFIX in include/crypto_frame.h.
pub const TCP_AUDIO_LEN_LEN: usize = 2;
/// Upper bound for a single TCP audio frame (audio frames are ~209 bytes).
/// Mirrors CF_TCP_AUDIO_MAX_FRAME in include/crypto_frame.h.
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
pub fn decode_one_tcp_audio_frame(buf: &[u8]) -> Frame<&[u8]> {
    if buf.len() < TCP_AUDIO_LEN_LEN {
        return Frame::Incomplete;
    }
    let len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
    if len == 0 || len > TCP_AUDIO_MAX_FRAME {
        return Frame::Invalid;
    }
    let total = TCP_AUDIO_LEN_LEN + len;
    if buf.len() < total {
        return Frame::Incomplete;
    }
    Frame::Complete(&buf[TCP_AUDIO_LEN_LEN..total], total)
}

/// Encode a message as a netstring.
pub fn encode(msg: &CtrlMessage) -> Vec<u8> {
    encode_bytes(&to_json(msg))
}

/// Try to decode one netstring message from buf.
pub fn decode_one(buf: &[u8]) -> Frame<CtrlMessage> {
    match decode_one_bytes(buf) {
        Frame::Complete(payload, consumed) => match from_json(payload) {
            Some(msg) => Frame::Complete(msg, consumed),
            None => Frame::Invalid,
        },
        Frame::Incomplete => Frame::Incomplete,
        Frame::Invalid => Frame::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_audio_frame_roundtrip() {
        let frame = vec![0xABu8; 209];
        let enc = encode_tcp_audio_frame(&frame).unwrap();
        assert_eq!(enc.len(), 2 + 209);
        assert_eq!(&enc[..2], &[0x00, 0xD1]);
        let Frame::Complete(dec, consumed) = decode_one_tcp_audio_frame(&enc) else {
            panic!("expected complete frame");
        };
        assert_eq!(consumed, enc.len());
        assert_eq!(dec, &frame[..]);
    }

    #[test]
    fn tcp_audio_frame_partial_and_invalid() {
        let frame = vec![1u8; 100];
        let enc = encode_tcp_audio_frame(&frame).unwrap();
        assert_eq!(decode_one_tcp_audio_frame(&enc[..50]), Frame::Incomplete);
        assert_eq!(decode_one_tcp_audio_frame(&[0x00, 0x00, 0x01]), Frame::Invalid);
        assert_eq!(decode_one_tcp_audio_frame(&[0x10, 0x00]), Frame::Invalid);
        assert!(encode_tcp_audio_frame(&[]).is_none());
        assert!(encode_tcp_audio_frame(&vec![0u8; TCP_AUDIO_MAX_FRAME + 1]).is_none());
    }

    #[test]
    fn roundtrip() {
        let m = CtrlMessage::with_params("dial", serde_json::json!("123"));
        let enc = encode(&m);
        let Frame::Complete(dec, consumed) = decode_one(&enc) else {
            panic!("expected complete frame");
        };
        assert_eq!(consumed, enc.len());
        assert_eq!(dec.command, "dial");
    }

    #[test]
    fn oversized_and_overflowing_lengths_rejected() {
        // Above MAX_CTRL_FRAME.
        assert_eq!(decode_one_bytes(b"1048577:x"), Frame::Invalid);
        // Would overflow the total size computation.
        assert_eq!(decode_one_bytes(b"18446744073709551615:"), Frame::Invalid);
        // Does not even fit in usize.
        assert_eq!(decode_one_bytes(b"999999999999999999999:"), Frame::Invalid);
        // Netstring rules: no leading zeros.
        assert_eq!(decode_one_bytes(b"05:hello,"), Frame::Invalid);
    }

    #[test]
    fn partial() {
        let m = CtrlMessage::new("auth");
        let enc = encode(&m);
        assert_eq!(decode_one(&enc[..enc.len() - 2]), Frame::Incomplete);
    }

    #[test]
    fn invalid() {
        let data = b"5:hello,"; // valid netstring but bad json
        // hello is not valid json object -> None
        assert_eq!(decode_one(data), Frame::Invalid);
    }

    #[test]
    fn multiple() {
        let a = encode(&CtrlMessage::new("a"));
        let b = encode(&CtrlMessage::new("b"));
        let mut buf = a.clone();
        buf.extend_from_slice(&b);
        let Frame::Complete(m1, c1) = decode_one(&buf) else {
            panic!("expected first frame");
        };
        assert_eq!(m1.command, "a");
        let Frame::Complete(m2, _) = decode_one(&buf[c1..]) else {
            panic!("expected second frame");
        };
        assert_eq!(m2.command, "b");
    }
}
