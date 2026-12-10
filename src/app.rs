use crate::audio::{AudioControls, AudioHandles, AUDIO_BYTES_PER_SEC, AUDIO_RATE, FRAME_SAMPLES};
use crate::control::{ControlCmd, ControlEvent};
use crate::recorder::{self, SharedRecorder, WavRecorder};
use crate::state::{AppState, CallStatus, ConnStatus};
use crossbeam_channel::{Receiver, Sender};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

const REPAINT_MS: u64 = 50;

pub struct ComeBackPhoneApp {
    pub cmd_tx: Sender<ControlCmd>,
    pub event_rx: Receiver<ControlEvent>,
    pub mic_tx: mpsc::Sender<[u8; FRAME_SAMPLES]>,
    pub spk_rx: Option<mpsc::Receiver<Vec<u8>>>,
    pub state: Arc<tokio::sync::Mutex<AppState>>,
    pub rt: Handle,
    pub audio_controls: AudioControls,
    pub audio_handles: Option<AudioHandles>,
    pub auto_connect_attempted: bool,
    pub auto_record_attempted: bool,
    pub recording: bool,
    pub spk_rec: Option<SharedRecorder>,
    pub mic_rec: Option<SharedRecorder>,
    pub mix_rec: Option<SharedRecorder>,
    pub last_rec_dir: Option<String>,
}

impl ComeBackPhoneApp {
    pub fn new(
        cmd_tx: Sender<ControlCmd>,
        event_rx: Receiver<ControlEvent>,
        mic_tx: mpsc::Sender<[u8; FRAME_SAMPLES]>,
        spk_rx: mpsc::Receiver<Vec<u8>>,
        state: Arc<tokio::sync::Mutex<AppState>>,
        rt: Handle,
    ) -> Self {
        let (mute, mic_vol, spk_vol, noise_cancel, noise_strength, echo_cancel, agc, silence_gate) = {
            let st = rt.block_on(state.lock());
            (
                st.mute.clone(),
                st.config.mic_volume,
                st.config.spk_volume,
                st.config.noise_cancel,
                st.config.noise_strength,
                st.config.echo_cancel,
                st.config.agc,
                st.config.silence_gate,
            )
        };
        let audio_controls = AudioControls::new(mute, mic_vol, spk_vol)
            .with_noise_cancel(noise_cancel, noise_strength)
            .with_echo_cancel(echo_cancel)
            .with_agc(agc)
            .with_silence_gate(silence_gate);
        Self {
            cmd_tx,
            event_rx,
            mic_tx,
            spk_rx: Some(spk_rx),
            state,
            rt,
            audio_controls,
            audio_handles: None,
            auto_connect_attempted: false,
            auto_record_attempted: false,
            recording: false,
            spk_rec: None,
            mic_rec: None,
            mix_rec: None,
            last_rec_dir: None,
        }
    }

    pub fn start_recording(&mut self) {
        if self.recording {
            return;
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

        let mut st = self.rt.block_on(self.state.lock());
        let record_mix = st.config.record_mix;
        st.config.record_enabled = true;
        let _ = st.config.save();

        if record_mix {
            let mix_path = base.join(format!("rec-{}-mix.wav", ts));
            match WavRecorder::create(&mix_path, AUDIO_RATE, 1) {
                Ok(mr) => {
                    let m_shared = recorder::shared(mr);
                    if let Ok(mut g) = self.audio_controls.mix_recorder.lock() {
                        *g = Some(m_shared.clone());
                    }
                    self.mix_rec = Some(m_shared);
                    self.recording = true;
                    self.last_rec_dir = Some(
                        mix_path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    );
                    st.log(format!("recording started (mix): {}", mix_path.display()));
                }
                Err(e) => {
                    st.log(format!("recording failed: {}", e));
                }
            }
            return;
        }

        let spk_path = base.join(format!("rec-{}-spk.wav", ts));
        let mic_path = base.join(format!("rec-{}-mic.wav", ts));

        match (
            WavRecorder::create(&spk_path, AUDIO_RATE, 1),
            WavRecorder::create(&mic_path, AUDIO_RATE, 1),
        ) {
            (Ok(sr), Ok(mr)) => {
                let s_shared = recorder::shared(sr);
                let m_shared = recorder::shared(mr);
                if let Ok(mut g) = self.audio_controls.spk_recorder.lock() {
                    *g = Some(s_shared.clone());
                }
                if let Ok(mut g) = self.audio_controls.mic_recorder.lock() {
                    *g = Some(m_shared.clone());
                }
                self.spk_rec = Some(s_shared);
                self.mic_rec = Some(m_shared);
                self.recording = true;
                self.last_rec_dir = Some(format!(
                    "{} & {}",
                    spk_path.file_name().unwrap_or_default().to_string_lossy(),
                    mic_path.file_name().unwrap_or_default().to_string_lossy()
                ));
                st.log(format!(
                    "recording started: {} / {}",
                    spk_path.display(),
                    mic_path.display()
                ));
            }
            (Err(e), _) | (_, Err(e)) => {
                st.log(format!("recording failed: {}", e));
            }
        }
    }

    pub fn stop_recording(&mut self) {
        self.finish_recording(true);
    }

    /// Finalize WAV files. `clear_persisted` controls whether the
    /// "record on startup" preference is turned off (true for an explicit user
    /// stop, false when merely shutting down so it is restored next launch).
    fn finish_recording(&mut self, clear_persisted: bool) {
        if !self.recording {
            return;
        }
        if let Ok(mut g) = self.audio_controls.spk_recorder.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.audio_controls.mic_recorder.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.audio_controls.mix_recorder.lock() {
            *g = None;
        }
        let sb = self.spk_rec.take().and_then(|r| recorder::finish_shared(&r));
        let mb = self.mic_rec.take().and_then(|r| recorder::finish_shared(&r));
        let xb = self.mix_rec.take().and_then(|r| recorder::finish_shared(&r));
        self.recording = false;
        let mut st = self.rt.block_on(self.state.lock());
        if clear_persisted {
            st.config.record_enabled = false;
            let _ = st.config.save();
        }
        if let Some(bytes) = xb {
            st.log(format!("recording stopped (mix {:.1}s)", bytes as f64 / AUDIO_BYTES_PER_SEC));
        } else {
            st.log(format!(
                "recording stopped (spk {:.1}s, mic {:.1}s)",
                sb.unwrap_or(0) as f64 / AUDIO_BYTES_PER_SEC,
                mb.unwrap_or(0) as f64 / AUDIO_BYTES_PER_SEC
            ));
        }
    }
}

impl Drop for ComeBackPhoneApp {
    fn drop(&mut self) {
        // Finalize files but keep the "record on startup" preference so the
        // next launch resumes recording to a new file.
        self.finish_recording(false);
        let _ = self.cmd_tx.send(ControlCmd::Shutdown);
    }
}

impl eframe::App for ComeBackPhoneApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // drain events
        let mut stop_rec_now = false;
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
                    if matches!(s, CallStatus::Ended) && st.config.stop_record_on_hangup && self.recording {
                        stop_rec_now = true;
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
        if stop_rec_now {
            self.stop_recording();
        }

        // Update live audio levels from AudioControls
        {
            let mut st = self.rt.block_on(self.state.lock());
            st.mic_level = self.audio_controls.mic_level();
            st.spk_level = self.audio_controls.spk_level();
        }

        // Start audio lazily when connected and KEEP AudioHandles alive!
        if self.audio_handles.is_none() {
            let mut st = self.rt.block_on(self.state.lock());
            if st.conn_status == ConnStatus::Connected {
                let mic_name = st.config.mic_device.clone();
                let spk_name = st.config.spk_device.clone();
                let mic_tx = self.mic_tx.clone();
                if let Some(spk_rx) = self.spk_rx.take() {
                    match crate::audio::start(
                        mic_name.as_deref(),
                        spk_name.as_deref(),
                        mic_tx,
                        spk_rx,
                        self.audio_controls.clone(),
                    ) {
                        Ok(handles) => {
                            st.config.mic_device = Some(handles.mic_name.clone());
                            st.config.spk_device = Some(handles.spk_name.clone());
                            st.log(format!(
                                "audio started: mic={} ({}Hz), spk={} ({}Hz)",
                                handles.mic_name, handles.mic_rate, handles.spk_name, handles.spk_rate
                            ));
                            st.audio_running = true;
                            self.audio_handles = Some(handles);
                        }
                        Err(e) => {
                            st.log(format!("audio start failed: {}", e));
                        }
                    }
                }
            }
        }

        // Restore recording if it was active when the app was last closed.
        if !self.auto_record_attempted {
            let should_record = {
                let st = self.rt.block_on(self.state.lock());
                st.config.record_enabled
            };
            if !should_record {
                self.auto_record_attempted = true;
            } else if self.audio_handles.is_some() {
                // Wait until the audio streams are up, then start a fresh file.
                self.auto_record_attempted = true;
                if !self.recording {
                    self.start_recording();
                }
            }
        }

        // Auto-connect on startup (once) if enabled and we have a password.
        if !self.auto_connect_attempted {
            let mut st = self.rt.block_on(self.state.lock());
            self.auto_connect_attempted = true;
            if st.config.auto_connect
                && st.conn_status == ConnStatus::Disconnected
                && !st.password.is_empty()
            {
                st.log("auto-connecting…");
                let _ = self.cmd_tx.send(ControlCmd::Connect);
            }
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(REPAINT_MS));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::ui::draw(self, ui);
    }
}
