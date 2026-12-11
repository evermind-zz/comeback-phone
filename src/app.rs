use crate::audio::{AudioControls, AudioHandles, AUDIO_BYTES_PER_SEC, AUDIO_RATE, FRAME_SAMPLES};
use crate::audio_devices::DeviceInfo;
use crate::config::{AppConfig, AudioTransport};
use crate::control::{ControlCmd, ControlEvent};
use crate::recorder::{self, SharedRecorder, WavRecorder};
use crate::state::{AppState, CallStatus, ConnStatus};
use crossbeam_channel::{Receiver, Sender};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use zeroize::Zeroize;

const REPAINT_MS: u64 = 50;
const RESULT_CHANNEL_CAPACITY: usize = 1;

/// Result of a background audio start. On failure the playback receiver is
/// returned so a later attempt can retry without losing the network side.
type AudioStartResult = Result<AudioHandles, (String, Option<mpsc::Receiver<Vec<u8>>>)>;

#[derive(Clone, PartialEq)]
pub struct SettingsDraft {
    pub server_host: String,
    pub tcp_port: u16,
    pub password: String,
    pub audio_transport: AudioTransport,
    pub ctrl_tcp_aead: bool,
    pub auto_connect: bool,
    pub record_mix: bool,
    pub stop_record_on_hangup: bool,
    pub mic_device: Option<String>,
    pub spk_device: Option<String>,
}

impl SettingsDraft {
    pub fn from_state(st: &AppState) -> Self {
        Self {
            server_host: st.config.server_host.clone(),
            tcp_port: st.config.tcp_port,
            password: st.password.clone(),
            audio_transport: st.config.audio_transport,
            ctrl_tcp_aead: st.config.ctrl_tcp_aead,
            auto_connect: st.config.auto_connect,
            record_mix: st.config.record_mix,
            stop_record_on_hangup: st.config.stop_record_on_hangup,
            mic_device: st.config.mic_device.clone(),
            spk_device: st.config.spk_device.clone(),
        }
    }

    pub fn apply_to(&self, config: &mut AppConfig) {
        config.server_host = self.server_host.clone();
        config.tcp_port = self.tcp_port;
        config.audio_transport = self.audio_transport;
        config.ctrl_tcp_aead = self.ctrl_tcp_aead;
        config.auto_connect = self.auto_connect;
        config.record_mix = self.record_mix;
        config.stop_record_on_hangup = self.stop_record_on_hangup;
        config.mic_device = self.mic_device.clone();
        config.spk_device = self.spk_device.clone();
    }

    /// Compare the draft with the live state without cloning either side.
    pub fn matches_state(&self, st: &AppState) -> bool {
        self.server_host == st.config.server_host
            && self.tcp_port == st.config.tcp_port
            && self.password == st.password
            && self.audio_transport == st.config.audio_transport
            && self.ctrl_tcp_aead == st.config.ctrl_tcp_aead
            && self.auto_connect == st.config.auto_connect
            && self.record_mix == st.config.record_mix
            && self.stop_record_on_hangup == st.config.stop_record_on_hangup
            && self.mic_device == st.config.mic_device
            && self.spk_device == st.config.spk_device
    }
}

impl Drop for SettingsDraft {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

struct RecordStarted {
    spk_rec: Option<SharedRecorder>,
    mic_rec: Option<SharedRecorder>,
    mix_rec: Option<SharedRecorder>,
    label: String,
    started_at: Instant,
}

struct RecordStopJob {
    spk_rec: Option<SharedRecorder>,
    mic_rec: Option<SharedRecorder>,
    mix_rec: Option<SharedRecorder>,
    clear_persisted: bool,
}

struct RecordFinished {
    spk_bytes: u32,
    mic_bytes: u32,
    mix_bytes: u32,
    clear_persisted: bool,
}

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
    pub settings_draft: Option<SettingsDraft>,
    pub show_password: bool,
    pub audio_section_open: bool,
    pub connection_section_open: bool,
    pub last_conn_status: Option<ConnStatus>,
    pub cached_mics: Vec<DeviceInfo>,
    pub cached_spks: Vec<DeviceInfo>,
    device_tx: Sender<(Vec<DeviceInfo>, Vec<DeviceInfo>)>,
    device_rx: Receiver<(Vec<DeviceInfo>, Vec<DeviceInfo>)>,
    device_refresh_pending: bool,
    audio_start_rx: Option<Receiver<AudioStartResult>>,
    audio_start_pending: bool,
    pending_persist: Option<(AppConfig, String)>,
    persist_task: Option<tokio::task::JoinHandle<()>>,
    persist_enabled: bool,
    pending_record_action: Option<bool>,
    record_start_rx: Option<Receiver<Result<RecordStarted, String>>>,
    record_start_pending: bool,
    record_stop_after_start: bool,
    record_stop_rx: Option<Receiver<RecordFinished>>,
    record_stop_pending: bool,
    recording_started_at: Option<Instant>,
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
        Self::new_impl(cmd_tx, event_rx, mic_tx, spk_rx, state, rt, true)
    }

    /// Construct without device enumeration or config persistence, for UI tests.
    #[cfg(test)]
    pub(crate) fn new_for_test(
        cmd_tx: Sender<ControlCmd>,
        event_rx: Receiver<ControlEvent>,
        mic_tx: mpsc::Sender<[u8; FRAME_SAMPLES]>,
        spk_rx: mpsc::Receiver<Vec<u8>>,
        state: Arc<tokio::sync::Mutex<AppState>>,
        rt: Handle,
    ) -> Self {
        Self::new_impl(cmd_tx, event_rx, mic_tx, spk_rx, state, rt, false)
    }

    fn new_impl(
        cmd_tx: Sender<ControlCmd>,
        event_rx: Receiver<ControlEvent>,
        mic_tx: mpsc::Sender<[u8; FRAME_SAMPLES]>,
        spk_rx: mpsc::Receiver<Vec<u8>>,
        state: Arc<tokio::sync::Mutex<AppState>>,
        rt: Handle,
        persistent: bool,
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
        let (device_tx, device_rx) = crossbeam_channel::bounded(RESULT_CHANNEL_CAPACITY);
        if persistent {
            spawn_device_refresh(device_tx.clone());
        }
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
            settings_draft: None,
            show_password: false,
            audio_section_open: false,
            connection_section_open: false,
            last_conn_status: None,
            cached_mics: Vec::new(),
            cached_spks: Vec::new(),
            device_tx,
            device_rx,
            device_refresh_pending: persistent,
            audio_start_rx: None,
            audio_start_pending: false,
            pending_persist: None,
            persist_task: None,
            persist_enabled: persistent,
            pending_record_action: None,
            record_start_rx: None,
            record_start_pending: false,
            record_stop_after_start: false,
            record_stop_rx: None,
            record_stop_pending: false,
            recording_started_at: None,
        }
    }

    pub fn request_device_refresh(&mut self) {
        if self.device_refresh_pending {
            return;
        }
        self.device_refresh_pending = true;
        spawn_device_refresh(self.device_tx.clone());
    }

    pub fn device_refresh_pending(&self) -> bool {
        self.device_refresh_pending
    }

    pub fn audio_start_pending(&self) -> bool {
        self.audio_start_pending
    }

    pub fn record_start_pending(&self) -> bool {
        self.record_start_pending
    }

    pub fn record_stop_pending(&self) -> bool {
        self.record_stop_pending
    }

    pub fn recording_elapsed(&self) -> Option<std::time::Duration> {
        self.recording_started_at.map(|started| started.elapsed())
    }

    pub fn request_persist(&mut self, config: AppConfig, password: String) {
        if !self.persist_enabled {
            return;
        }
        if let Some((_, mut old_password)) = self.pending_persist.replace((config, password)) {
            old_password.zeroize();
        }
    }

    fn process_pending_persist(&mut self) {
        if self.pending_persist.is_none() {
            return;
        }
        if self
            .persist_task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        self.persist_task = None;
        let Some((config, password)) = self.pending_persist.take() else {
            return;
        };
        let state = self.state.clone();
        self.persist_task = Some(self.rt.spawn(async move {
            let password = zeroize::Zeroizing::new(password);
            let result = tokio::task::spawn_blocking(move || {
                persist_config_and_password(&config, password.as_str())
            })
            .await;
            let message = match result {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(e) => Some(format!("settings save task failed: {e}")),
            };
            if let Some(message) = message {
                let mut st = state.lock().await;
                st.log(message);
            }
        }));
    }

    /// Flush queued persistence synchronously during shutdown.
    fn flush_pending_persist(&mut self) {
        if let Some(task) = self.persist_task.take() {
            let _ = self.rt.block_on(task);
        }
        let Some((config, password)) = self.pending_persist.take() else {
            return;
        };
        let password = zeroize::Zeroizing::new(password);
        if let Err(e) = persist_config_and_password(&config, password.as_str()) {
            let mut st = self.rt.block_on(self.state.lock());
            st.log(e);
        }
    }

    pub fn request_record_toggle(&mut self) {
        if self.record_start_pending {
            self.record_stop_after_start = true;
            self.pending_record_action = Some(false);
            return;
        }
        if self.record_stop_pending {
            return;
        }
        self.pending_record_action = Some(!self.recording);
    }

    fn process_record_action(&mut self) {
        let Some(start) = self.pending_record_action.take() else {
            return;
        };
        if start {
            self.request_start_recording();
        } else {
            self.request_stop_recording(true);
        }
    }

    pub fn start_recording(&mut self) {
        self.request_start_recording();
    }

    pub fn request_start_recording(&mut self) {
        if self.recording || self.record_start_pending || self.record_stop_pending {
            return;
        }
        let record_mix = {
            let st = self.rt.block_on(self.state.lock());
            st.config.record_mix
        };
        let (tx, rx) = crossbeam_channel::bounded(RESULT_CHANNEL_CAPACITY);
        self.record_start_rx = Some(rx);
        self.record_start_pending = true;
        let controls = self.audio_controls.clone();
        std::thread::spawn(move || {
            let _ = tx.send(create_recording(&controls, record_mix));
        });
    }

    pub fn stop_recording(&mut self) {
        self.request_stop_recording(true);
    }

    pub fn request_stop_recording(&mut self, clear_persisted: bool) {
        if self.record_start_pending {
            self.record_stop_after_start = true;
            return;
        }
        if !self.recording || self.record_stop_pending {
            return;
        }
        clear_recorder_slots(&self.audio_controls);
        let job = RecordStopJob {
            spk_rec: self.spk_rec.take(),
            mic_rec: self.mic_rec.take(),
            mix_rec: self.mix_rec.take(),
            clear_persisted,
        };
        self.recording = false;
        self.recording_started_at = None;
        self.record_stop_pending = true;
        let (tx, rx) = crossbeam_channel::bounded(RESULT_CHANNEL_CAPACITY);
        self.record_stop_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(finish_recording_job(job));
        });
    }

    fn process_record_results(&mut self) {
        if let Some(rx) = &self.record_start_rx {
            match rx.try_recv() {
                Ok(Ok(started)) => {
                    self.record_start_pending = false;
                    self.record_start_rx = None;
                    self.spk_rec = started.spk_rec;
                    self.mic_rec = started.mic_rec;
                    self.mix_rec = started.mix_rec;
                    self.last_rec_dir = Some(started.label.clone());
                    self.recording = true;
                    self.recording_started_at = Some(started.started_at);
                    let persist = {
                        let mut st = self.rt.block_on(self.state.lock());
                        st.config.record_enabled = true;
                        st.log(format!("recording started: {}", started.label));
                        Some((st.config.clone(), st.password.clone()))
                    };
                    if let Some((config, password)) = persist {
                        self.request_persist(config, password);
                    }
                    if self.record_stop_after_start {
                        self.record_stop_after_start = false;
                        self.request_stop_recording(true);
                    }
                }
                Ok(Err(e)) => {
                    self.record_start_pending = false;
                    self.record_start_rx = None;
                    self.record_stop_after_start = false;
                    let mut st = self.rt.block_on(self.state.lock());
                    st.config.record_enabled = false;
                    st.log(format!("recording failed: {e}"));
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.record_start_pending = false;
                    self.record_start_rx = None;
                    self.record_stop_after_start = false;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.record_stop_rx {
            match rx.try_recv() {
                Ok(finished) => {
                    self.record_stop_pending = false;
                    self.record_stop_rx = None;
                    let persist = {
                        let mut st = self.rt.block_on(self.state.lock());
                        if finished.clear_persisted {
                            st.config.record_enabled = false;
                        }
                        st.log(recording_stopped_message(
                            finished.spk_bytes,
                            finished.mic_bytes,
                            finished.mix_bytes,
                        ));
                        finished
                            .clear_persisted
                            .then(|| (st.config.clone(), st.password.clone()))
                    };
                    if let Some((config, password)) = persist {
                        self.request_persist(config, password);
                    }
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.record_stop_pending = false;
                    self.record_stop_rx = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }
    }

    fn request_audio_start(&mut self) {
        if self.audio_handles.is_some() || self.audio_start_pending {
            return;
        }
        let mut spk_rx = self.spk_rx.take();
        if spk_rx.is_none() {
            return;
        }
        let (mic_name, spk_name) = {
            let st = self.rt.block_on(self.state.lock());
            (st.config.mic_device.clone(), st.config.spk_device.clone())
        };
        let (tx, rx) = crossbeam_channel::bounded(RESULT_CHANNEL_CAPACITY);
        self.audio_start_rx = Some(rx);
        self.audio_start_pending = true;
        let mic_tx = self.mic_tx.clone();
        let controls = self.audio_controls.clone();
        std::thread::spawn(move || {
            let result = match crate::audio::start(
                mic_name.as_deref(),
                spk_name.as_deref(),
                mic_tx,
                &mut spk_rx,
                controls,
            ) {
                Ok(handles) => Ok(handles),
                Err(e) => Err((e.to_string(), spk_rx)),
            };
            let _ = tx.send(result);
        });
    }

    fn process_audio_start_result(&mut self) {
        let Some(rx) = &self.audio_start_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(handles)) => {
                self.audio_start_pending = false;
                self.audio_start_rx = None;
                self.settings_draft = None;
                let mic_name = handles.mic_name.clone();
                let spk_name = handles.spk_name.clone();
                let (mic_rate, spk_rate) = (handles.mic_rate, handles.spk_rate);
                {
                    let mut st = self.rt.block_on(self.state.lock());
                    st.config.mic_device = Some(mic_name.clone());
                    st.config.spk_device = Some(spk_name.clone());
                    st.audio_running = true;
                    st.log(format!(
                        "audio started: mic={} ({}Hz), spk={} ({}Hz)",
                        mic_name, mic_rate, spk_name, spk_rate
                    ));
                }
                self.audio_handles = Some(handles);
            }
            Ok(Err((e, spk_rx))) => {
                self.audio_start_pending = false;
                self.audio_start_rx = None;
                self.spk_rx = spk_rx;
                let mut st = self.rt.block_on(self.state.lock());
                st.log(format!("audio start failed: {e}"));
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.audio_start_pending = false;
                self.audio_start_rx = None;
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
        }
    }

    fn process_device_result(&mut self) {
        match self.device_rx.try_recv() {
            Ok((mics, spks)) => {
                self.cached_mics = mics;
                self.cached_spks = spks;
                self.device_refresh_pending = false;
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.device_refresh_pending = false;
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
        }
    }

    /// Finalize WAV files synchronously. Used only from Drop, where the
    /// application is already shutting down.
    fn finish_recording(&mut self, clear_persisted: bool) {
        if self.record_stop_pending {
            // An explicit stop may still be finalizing. Wait for it so the
            // "record on startup" flag reflects the user's last action.
            if let Some(rx) = self.record_stop_rx.take()
                && let Ok(finished) = rx.recv()
            {
                self.record_stop_pending = false;
                if finished.clear_persisted {
                    let mut st = self.rt.block_on(self.state.lock());
                    st.config.record_enabled = false;
                    let _ = st.config.save();
                }
            }
            return;
        }
        if self.record_start_pending {
            // Background start owns the recorder state; do not race it.
            if self.recording {
                clear_recorder_slots(&self.audio_controls);
                self.recording = false;
                self.recording_started_at = None;
            }
            return;
        }
        if !self.recording {
            return;
        }
        self.request_stop_recording(clear_persisted);
        // Drop happens after the GUI loop, so wait for the worker result here
        // rather than losing the finalized files.
        if let Some(rx) = self.record_stop_rx.take() {
            if let Ok(finished) = rx.recv() {
                let mut st = self.rt.block_on(self.state.lock());
                if finished.clear_persisted {
                    st.config.record_enabled = false;
                    let _ = st.config.save();
                }
                st.log(recording_stopped_message(
                    finished.spk_bytes,
                    finished.mic_bytes,
                    finished.mix_bytes,
                ));
            }
            self.record_stop_pending = false;
        }
    }
}

fn recording_stopped_message(spk_bytes: u32, mic_bytes: u32, mix_bytes: u32) -> String {
    if mix_bytes > 0 {
        format!(
            "recording stopped (mix {:.1}s)",
            mix_bytes as f64 / AUDIO_BYTES_PER_SEC
        )
    } else {
        format!(
            "recording stopped (spk {:.1}s, mic {:.1}s)",
            spk_bytes as f64 / AUDIO_BYTES_PER_SEC,
            mic_bytes as f64 / AUDIO_BYTES_PER_SEC
        )
    }
}

fn persist_config_and_password(config: &AppConfig, password: &str) -> Result<(), String> {
    // Evaluate both unconditionally: a keyring failure must never prevent the
    // non-sensitive settings from being written.
    let config_result = config
        .save()
        .map_err(|e| format!("config save failed: {e}"));
    let password_result =
        crate::config::store_password(password).map_err(|e| format!("password store failed: {e}"));
    combine_persist_errors([config_result, password_result])
}

fn combine_persist_errors(
    results: impl IntoIterator<Item = Result<(), String>>,
) -> Result<(), String> {
    let errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn spawn_device_refresh(tx: Sender<(Vec<DeviceInfo>, Vec<DeviceInfo>)>) {
    std::thread::spawn(move || {
        let _ = tx.send((
            crate::audio_devices::input_devices(),
            crate::audio_devices::output_devices(),
        ));
    });
}

fn clear_recorder_slots(controls: &AudioControls) {
    if let Ok(mut g) = controls.spk_recorder.lock() {
        *g = None;
    }
    if let Ok(mut g) = controls.mic_recorder.lock() {
        *g = None;
    }
    if let Ok(mut g) = controls.mix_recorder.lock() {
        *g = None;
    }
}

fn install_recorder(
    slot: &Mutex<Option<SharedRecorder>>,
    shared: &SharedRecorder,
) {
    if let Ok(mut g) = slot.lock() {
        *g = Some(shared.clone());
    }
}

fn create_recording(
    controls: &AudioControls,
    record_mix: bool,
) -> Result<RecordStarted, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let started_at = Instant::now();

    if record_mix {
        let path = base.join(format!("rec-{ts}-mix.wav"));
        let rec = WavRecorder::create(&path, AUDIO_RATE, 1)
            .map_err(|e| e.to_string())?;
        let shared = recorder::shared(rec);
        install_recorder(&controls.mix_recorder, &shared);
        return Ok(RecordStarted {
            spk_rec: None,
            mic_rec: None,
            mix_rec: Some(shared),
            label: path.display().to_string(),
            started_at,
        });
    }

    let spk_path = base.join(format!("rec-{ts}-spk.wav"));
    let mic_path = base.join(format!("rec-{ts}-mic.wav"));
    let spk_rec = match WavRecorder::create(&spk_path, AUDIO_RATE, 1) {
        Ok(r) => recorder::shared(r),
        Err(e) => return Err(e.to_string()),
    };
    let mic_rec = match WavRecorder::create(&mic_path, AUDIO_RATE, 1) {
        Ok(r) => recorder::shared(r),
        Err(e) => {
            let _ = recorder::finish_shared(&spk_rec);
            return Err(e.to_string());
        }
    };
    install_recorder(&controls.spk_recorder, &spk_rec);
    install_recorder(&controls.mic_recorder, &mic_rec);
    Ok(RecordStarted {
        spk_rec: Some(spk_rec),
        mic_rec: Some(mic_rec),
        mix_rec: None,
        label: format!("{} / {}", spk_path.display(), mic_path.display()),
        started_at,
    })
}

fn finish_recording_job(job: RecordStopJob) -> RecordFinished {
    RecordFinished {
        spk_bytes: job.spk_rec.as_ref().and_then(recorder::finish_shared).unwrap_or(0),
        mic_bytes: job.mic_rec.as_ref().and_then(recorder::finish_shared).unwrap_or(0),
        mix_bytes: job.mix_rec.as_ref().and_then(recorder::finish_shared).unwrap_or(0),
        clear_persisted: job.clear_persisted,
    }
}

impl Drop for ComeBackPhoneApp {
    fn drop(&mut self) {
        // Flush queued settings before applying the final recording state, so
        // an older snapshot cannot overwrite it.
        self.flush_pending_persist();
        // Finalize files but keep the "record on startup" preference so the
        // next launch resumes recording to a new file.
        self.finish_recording(false);
        let _ = self.cmd_tx.send(ControlCmd::Shutdown);
    }
}

impl eframe::App for ComeBackPhoneApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Drain background results without waiting on worker threads.
        self.process_device_result();
        self.process_audio_start_result();
        self.process_record_results();
        self.process_record_action();

        // Apply queued network/UI events under one short lock. No device,
        // file, audio-stream, or keyring work happens in this section.
        let mut stop_recording = false;
        {
            let mut st = self.rt.block_on(self.state.lock());
            while let Ok(ev) = self.event_rx.try_recv() {
                if matches!(ev, ControlEvent::CallStatus(CallStatus::Ended))
                    && st.config.stop_record_on_hangup
                    && self.recording
                {
                    stop_recording = true;
                }
                st.apply_event(&ev);
            }
            st.mic_level = self.audio_controls.mic_level();
            st.spk_level = self.audio_controls.spk_level();
        }
        if stop_recording {
            self.pending_record_action = Some(false);
            self.process_record_action();
        }

        // Start audio on a worker thread once connected. The UI thread only
        // decides that a start is needed and later consumes the result.
        if self.audio_handles.is_none() && !self.audio_start_pending {
            let connected = {
                let st = self.rt.block_on(self.state.lock());
                st.conn_status == ConnStatus::Connected
            };
            if connected {
                self.request_audio_start();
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
                self.auto_record_attempted = true;
                self.request_start_recording();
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

        self.process_pending_persist();
        ctx.request_repaint_after(std::time::Duration::from_millis(REPAINT_MS));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::ui::draw(self, ui);
    }
}

#[cfg(test)]
mod tests {
    use super::combine_persist_errors;

    #[test]
    fn persist_errors_report_both_stores() {
        let error = combine_persist_errors([
            Err("config save failed: disk full".to_string()),
            Err("password store failed: locked".to_string()),
        ])
        .unwrap_err();
        assert!(error.contains("config save failed"));
        assert!(error.contains("password store failed"));

        assert_eq!(combine_persist_errors([Ok(()), Ok(())]), Ok(()));
    }
}
