//! Shared application state.

use crate::config::{AppConfig, AudioTransport};
use crate::crypto::SessionKeys;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use zeroize::Zeroize;

const LOG_MAX_LINES: usize = 200;
const LOG_DRAIN_LINES: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnStatus {
    Disconnected,
    Connecting,
    Connected,
    AuthFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallStatus {
    Ready,
    Outgoing,
    Incoming(String),
    Connecting,
    Connected,
    OnHold,
    Ended,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub session_id: [u8; 16],
    pub keys: SessionKeys,
    pub server_udp_port: u16,
    pub server_tcp_port: Option<u16>,
    pub server_host: String,
    /// Effective audio transport for this session (TCP only if both
    /// the config requests it and the server advertised a TCP port).
    pub transport: AudioTransport,
}

pub struct AppState {
    pub config: AppConfig,
    pub password: String,
    pub conn_status: ConnStatus,
    pub call_status: CallStatus,
    pub number_input: String,
    pub mute: Arc<AtomicBool>,
    pub mic_level: f32,
    pub spk_level: f32,
    pub call_start: Option<Instant>,
    pub incoming_caller: Option<String>,
    pub session: Option<SessionInfo>,
    pub logs: Vec<String>,
    pub audio_running: bool,
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

impl AppState {
    pub fn new(config: AppConfig) -> Self {
        let password = crate::config::load_password().unwrap_or_default();
        Self {
            config,
            password,
            conn_status: ConnStatus::Disconnected,
            call_status: CallStatus::Ready,
            number_input: String::new(),
            mute: Arc::new(AtomicBool::new(false)),
            mic_level: 0.0,
            spk_level: 0.0,
            call_start: None,
            incoming_caller: None,
            session: None,
            logs: Vec::new(),
            audio_running: false,
        }
    }

    pub fn log(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.logs
            .push(format!("[{}] {}", crate::timefmt::log_timestamp_now(), msg));
        if self.logs.len() > LOG_MAX_LINES {
            self.logs.drain(0..LOG_DRAIN_LINES);
        }
    }

    /// True while a call is active (dialing, ringing, talking or held).
    pub fn in_call(&self) -> bool {
        !matches!(
            self.call_status,
            CallStatus::Ready | CallStatus::Ended | CallStatus::Error(_)
        )
    }
}

impl ConnStatus {
    pub fn label(&self) -> &'static str {
        match self {
            ConnStatus::Disconnected => "Disconnected",
            ConnStatus::Connecting => "Connecting…",
            ConnStatus::Connected => "Registered",
            ConnStatus::AuthFailed => "Auth failed",
        }
    }
}

impl CallStatus {
    pub fn label(&self) -> String {
        match self {
            CallStatus::Ready => "Ready".to_string(),
            CallStatus::Outgoing => "Calling…".to_string(),
            CallStatus::Incoming(who) => {
                if who.is_empty() {
                    "Incoming call".to_string()
                } else {
                    format!("Incoming: {}", who)
                }
            }
            CallStatus::Connecting => "Ringing…".to_string(),
            CallStatus::Connected => "In call".to_string(),
            CallStatus::OnHold => "On hold".to_string(),
            CallStatus::Ended => "Call ended".to_string(),
            CallStatus::Error(e) => format!("Error: {}", e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_prefixes_timestamp() {
        let mut st = AppState::new(crate::config::AppConfig::default());
        st.log("hello");
        assert_eq!(st.logs.len(), 1);
        let line = &st.logs[0];
        assert!(line.starts_with('['), "missing timestamp: {line}");
        assert!(line.ends_with("] hello"), "unexpected log line: {line}");
    }
}
