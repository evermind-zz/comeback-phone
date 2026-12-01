use crate::control::{ControlCmd, ControlEvent};
use crate::state::{AppState, CallStatus, ConnStatus};
use crossbeam_channel::{Receiver, Sender};
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

pub struct ComeBackPhoneApp {
    pub cmd_tx: Sender<ControlCmd>,
    pub event_rx: Receiver<ControlEvent>,
    pub mic_tx: mpsc::Sender<Vec<u8>>,
    pub spk_rx: Option<mpsc::Receiver<Vec<u8>>>,
    pub state: Arc<tokio::sync::Mutex<AppState>>,
    pub rt: Handle,
    pub audio_started: bool,
}

impl ComeBackPhoneApp {
    pub fn new(
        cmd_tx: Sender<ControlCmd>,
        event_rx: Receiver<ControlEvent>,
        mic_tx: mpsc::Sender<Vec<u8>>,
        spk_rx: mpsc::Receiver<Vec<u8>>,
        state: Arc<tokio::sync::Mutex<AppState>>,
        rt: Handle,
    ) -> Self {
        Self {
            cmd_tx,
            event_rx,
            mic_tx,
            spk_rx: Some(spk_rx),
            state,
            rt,
            audio_started: false,
        }
    }
}

impl eframe::App for ComeBackPhoneApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // drain events
        while let Ok(ev) = self.event_rx.try_recv() {
            let mut st = self.rt.block_on(self.state.lock());
            match ev {
                ControlEvent::ConnStatus(s) => st.conn_status = s,
                ControlEvent::CallStatus(s) => {
                    if matches!(s, CallStatus::Connected) {
                        st.call_start = Some(std::time::Instant::now());
                    }
                    if matches!(s, CallStatus::Ended | CallStatus::Ready) {
                        st.call_start = None;
                    }
                    st.call_status = s;
                }
                ControlEvent::Incoming(c) => {
                    st.incoming_caller = Some(c);
                }
                ControlEvent::Session(sess) => {
                    st.session = Some(sess);
                }
                ControlEvent::Log(m) => st.log(m),
                ControlEvent::Levels(m, s) => {
                    st.mic_level = m;
                    st.spk_level = s;
                }
            }
        }

        // start audio lazily when connected
        {
            let mut st = self.rt.block_on(self.state.lock());
            if st.conn_status == ConnStatus::Connected && !self.audio_started {
                let mic_name = st.config.mic_device.clone();
                let spk_name = st.config.spk_device.clone();
                let mic_tx = self.mic_tx.clone();
                let mute = st.mute.clone();
                if let Some(spk_rx) = self.spk_rx.take() {
                    match crate::audio::start(mic_name.as_deref(), spk_name.as_deref(), mic_tx, spk_rx, mute) {
                        Ok(_) => {
                            st.audio_running = true;
                            self.audio_started = true;
                        }
                        Err(e) => {
                            st.log(format!("audio start failed: {}", e));
                        }
                    }
                }
            }
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::ui::draw(self, ui);
    }
}
