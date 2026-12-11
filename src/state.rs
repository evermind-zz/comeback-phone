//! Shared application state.

use crate::config::{AppConfig, AudioTransport};
use crate::control::ControlEvent;
use crate::crypto::SessionKeys;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Resolved UDP audio endpoint.
    pub server_udp_addr: SocketAddr,
    /// Resolved TCP audio endpoint, if the server advertised one.
    pub server_tcp_addr: Option<SocketAddr>,
    /// Effective audio transport for this session (TCP only if both
    /// the config requests it and the server advertised a TCP port).
    pub transport: AudioTransport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeypadMode {
    Dial,
    Dtmf,
    Disabled,
}

pub struct AppState {
    pub config: AppConfig,
    pub password: String,
    pub conn_status: ConnStatus,
    pub call_status: CallStatus,
    pub number_input: String,
    pub mute: Arc<AtomicBool>,
    /// Lock-free copy of the media state for the audio send path. The UI
    /// holds the state lock while drawing, so the 50 Hz mic task must not
    /// need it.
    pub mic_active: Arc<AtomicBool>,
    pub mic_level: f32,
    pub spk_level: f32,
    pub call_start: Option<Instant>,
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
        Self::with_password(config, password)
    }

    /// Build state with an explicit password, bypassing the OS keyring.
    pub fn with_password(config: AppConfig, password: String) -> Self {
        let mute = config.mute;
        Self {
            config,
            password,
            conn_status: ConnStatus::Disconnected,
            call_status: CallStatus::Ready,
            number_input: String::new(),
            mute: Arc::new(AtomicBool::new(mute)),
            mic_active: Arc::new(AtomicBool::new(false)),
            mic_level: 0.0,
            spk_level: 0.0,
            call_start: None,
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

    /// Apply a network/UI event to the shared state.
    ///
    /// This is the single event-application path used by both the GUI and
    /// headless front ends.
    pub fn apply_event(&mut self, ev: &ControlEvent) {
        match ev {
            ControlEvent::ConnStatus(status) => {
                self.conn_status = *status;
                // Drop the audio session and its keys as soon as the control
                // link is gone; a stale transport must not be shown as active.
                if matches!(status, ConnStatus::Disconnected | ConnStatus::AuthFailed) {
                    self.session = None;
                    self.mic_active.store(false, Ordering::Relaxed);
                }
            }
            ControlEvent::CallStatus(status) => {
                if matches!(status, CallStatus::Connected) {
                    self.call_start = Some(Instant::now());
                }
                if matches!(status, CallStatus::Ended | CallStatus::Ready) {
                    self.call_start = None;
                }
                self.call_status = status.clone();
                // Keep TCP audio aligned with actual microphone media: an
                // established call streams, hold/ringing do not. This avoids
                // filling the TCP socket while the server is not reading.
                self.mic_active
                    .store(matches!(status, CallStatus::Connected), Ordering::Relaxed);
            }
            ControlEvent::Session(session) => {
                self.session = Some(session.clone());
            }
            ControlEvent::Log(message) => self.log(message.clone()),
            ControlEvent::Levels(mic, spk) => {
                self.mic_level = *mic;
                self.spk_level = *spk;
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.conn_status == ConnStatus::Connected
    }

    pub fn is_incoming_call(&self) -> bool {
        matches!(self.call_status, CallStatus::Incoming(_))
    }

    pub fn is_talking(&self) -> bool {
        matches!(self.call_status, CallStatus::Connected)
    }

    pub fn is_on_hold(&self) -> bool {
        matches!(self.call_status, CallStatus::OnHold)
    }

    pub fn effective_audio_transport(&self) -> AudioTransport {
        self.session
            .as_ref()
            .map(|session| session.transport)
            .unwrap_or(self.config.audio_transport)
    }

    pub fn call_duration_secs(&self) -> Option<u64> {
        self.call_start
            .filter(|_| self.in_call())
            .map(|started| started.elapsed().as_secs())
    }

    pub fn keypad_mode(&self) -> KeypadMode {
        match self.call_status {
            CallStatus::Connected if self.is_connected() => KeypadMode::Dtmf,
            CallStatus::Ready | CallStatus::Ended | CallStatus::Error(_) => {
                if self.conn_status == ConnStatus::Connecting {
                    KeypadMode::Disabled
                } else {
                    KeypadMode::Dial
                }
            }
            _ => KeypadMode::Disabled,
        }
    }

    pub fn can_dial(&self, number: &str) -> bool {
        self.is_connected()
            && !self.in_call()
            && self.keypad_mode() == KeypadMode::Dial
            && !number.trim().is_empty()
    }

    pub fn can_hangup(&self) -> bool {
        self.is_connected() && self.in_call()
    }

    pub fn can_answer(&self) -> bool {
        self.is_connected() && self.is_incoming_call()
    }

    pub fn can_hold(&self) -> bool {
        self.is_connected() && self.is_talking()
    }

    pub fn can_resume(&self) -> bool {
        self.is_connected() && self.is_on_hold()
    }

    pub fn can_dtmf(&self) -> bool {
        self.keypad_mode() == KeypadMode::Dtmf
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
    fn control_predicates_follow_call_state() {
        let mut st = AppState::new(crate::config::AppConfig::default());
        assert!(!st.can_dial("**601"));

        st.conn_status = ConnStatus::Connected;
        st.call_status = CallStatus::Ready;
        assert_eq!(st.keypad_mode(), KeypadMode::Dial);
        assert!(st.can_dial("**601"));
        assert!(!st.can_dial("  "));

        st.apply_event(&ControlEvent::CallStatus(CallStatus::Incoming(
            "**612".to_string(),
        )));
        assert!(st.can_answer());
        assert_eq!(st.keypad_mode(), KeypadMode::Disabled);
        assert!(!st.can_dial("**601"));

        st.apply_event(&ControlEvent::CallStatus(CallStatus::Connected));
        assert!(st.mic_active.load(Ordering::Relaxed));
        assert_eq!(st.keypad_mode(), KeypadMode::Dtmf);
        assert!(st.can_hold());
        assert!(!st.can_resume());

        st.apply_event(&ControlEvent::CallStatus(CallStatus::OnHold));
        assert!(!st.mic_active.load(Ordering::Relaxed));
        assert!(st.can_resume());
        assert_eq!(st.keypad_mode(), KeypadMode::Disabled);
    }

    #[test]
    fn mute_state_restores_from_config() {
        let config = crate::config::AppConfig {
            mute: true,
            ..Default::default()
        };
        let st = AppState::new(config);
        assert!(st.mute.load(std::sync::atomic::Ordering::Relaxed));
    }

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
