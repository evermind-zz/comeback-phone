//! Control command/event enums bridging UI and async network task.

use crate::state::{CallStatus, ConnStatus, SessionInfo};

#[derive(Debug, Clone)]
pub enum ControlCmd {
    Connect,
    Disconnect,
    Dial(String),
    Answer,
    Hangup,
    Hold,
    Resume,
    SendDtmf(String),
    GetStatus,
    GetCallState,
    RequestAudioSession,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum ControlEvent {
    ConnStatus(ConnStatus),
    CallStatus(CallStatus),
    Incoming(String),
    Session(SessionInfo),
    Log(String),
    /// VU levels (mic, spk)
    Levels(f32, f32),
}
