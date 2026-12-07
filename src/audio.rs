//! Audio capture/playback via CPAL, decoupled from network/crypto via channels.

use crate::audio_devices;
use crate::codec;
use crate::denoise::NoiseSuppressor;
use crate::recorder::{self, SharedRecorder};
use cpal::traits::{DeviceTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Which recording sink a sample block belongs to.
#[derive(Clone, Copy)]
enum RecTarget {
    Mic,
    Spk,
    Mix,
}

/// Shared real-time audio controls (volume, mute, levels, optional recorders).
#[derive(Clone)]
pub struct AudioControls {
    pub mute: Arc<AtomicBool>,
    mic_gain: Arc<AtomicU32>,
    spk_gain: Arc<AtomicU32>,
    mic_level: Arc<AtomicU32>,
    spk_level: Arc<AtomicU32>,
    noise_cancel: Arc<AtomicBool>,
    noise_strength: Arc<AtomicU32>,
    echo_cancel: Arc<AtomicBool>,
    agc: Arc<AtomicBool>,
    silence_gate: Arc<AtomicBool>,
    pub spk_recorder: Arc<Mutex<Option<SharedRecorder>>>,
    pub mic_recorder: Arc<Mutex<Option<SharedRecorder>>>,
    pub mix_recorder: Arc<Mutex<Option<SharedRecorder>>>,
}

impl AudioControls {
    pub fn new(mute: Arc<AtomicBool>, mic_vol: f32, spk_vol: f32) -> Self {
        Self {
            mute,
            mic_gain: Arc::new(AtomicU32::new(mic_vol.clamp(0.0, 2.0).to_bits())),
            spk_gain: Arc::new(AtomicU32::new(spk_vol.clamp(0.0, 2.0).to_bits())),
            mic_level: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            spk_level: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            noise_cancel: Arc::new(AtomicBool::new(true)),
            noise_strength: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            echo_cancel: Arc::new(AtomicBool::new(true)),
            agc: Arc::new(AtomicBool::new(false)),
            silence_gate: Arc::new(AtomicBool::new(true)),
            spk_recorder: Arc::new(Mutex::new(None)),
            mic_recorder: Arc::new(Mutex::new(None)),
            mix_recorder: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_noise_cancel(self, enabled: bool, strength: f32) -> Self {
        self.noise_cancel.store(enabled, Ordering::Relaxed);
        self.noise_strength
            .store(strength.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self
    }

    pub fn with_echo_cancel(self, enabled: bool) -> Self {
        self.echo_cancel.store(enabled, Ordering::Relaxed);
        self
    }

    pub fn set_echo_cancel(&self, enabled: bool) {
        self.echo_cancel.store(enabled, Ordering::Relaxed);
    }

    pub fn echo_cancel(&self) -> bool {
        self.echo_cancel.load(Ordering::Relaxed)
    }

    pub fn with_agc(self, enabled: bool) -> Self {
        self.agc.store(enabled, Ordering::Relaxed);
        self
    }

    pub fn set_agc(&self, enabled: bool) {
        self.agc.store(enabled, Ordering::Relaxed);
    }

    pub fn agc(&self) -> bool {
        self.agc.load(Ordering::Relaxed)
    }

    pub fn with_silence_gate(self, enabled: bool) -> Self {
        self.silence_gate.store(enabled, Ordering::Relaxed);
        self
    }

    pub fn set_silence_gate(&self, enabled: bool) {
        self.silence_gate.store(enabled, Ordering::Relaxed);
    }

    pub fn silence_gate(&self) -> bool {
        self.silence_gate.load(Ordering::Relaxed)
    }

    pub fn set_noise_cancel(&self, enabled: bool) {
        self.noise_cancel.store(enabled, Ordering::Relaxed);
    }

    pub fn noise_cancel(&self) -> bool {
        self.noise_cancel.load(Ordering::Relaxed)
    }

    pub fn set_noise_strength(&self, v: f32) {
        self.noise_strength
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn noise_strength(&self) -> f32 {
        f32::from_bits(self.noise_strength.load(Ordering::Relaxed))
    }

    pub fn set_mic_volume(&self, v: f32) {
        self.mic_gain.store(v.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn mic_volume(&self) -> f32 {
        f32::from_bits(self.mic_gain.load(Ordering::Relaxed))
    }

    pub fn set_spk_volume(&self, v: f32) {
        self.spk_gain.store(v.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn spk_volume(&self) -> f32 {
        f32::from_bits(self.spk_gain.load(Ordering::Relaxed))
    }

    pub fn mic_level(&self) -> f32 {
        f32::from_bits(self.mic_level.load(Ordering::Relaxed))
    }

    pub fn spk_level(&self) -> f32 {
        f32::from_bits(self.spk_level.load(Ordering::Relaxed))
    }
}

pub struct AudioHandles {
    _input_stream: cpal::Stream,
    _output_stream: cpal::Stream,
    pub mic_rate: u32,
    pub spk_rate: u32,
    pub mic_name: String,
    pub spk_name: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("no device: {0}")]
    NoDevice(String),
    #[error("cpal error: {0}")]
    Cpal(String),
    #[error("stream error: {0}")]
    Stream(String),
}

/// Simple linear resampler for callback use (downsampling mic -> 8kHz).
struct CallbackResampler {
    ratio: f32,
    pos: f32,
    last_sample: f32,
}

impl CallbackResampler {
    fn new(from_rate: u32, to_rate: u32) -> Self {
        Self {
            ratio: to_rate as f32 / from_rate as f32,
            pos: 0.0,
            last_sample: 0.0,
        }
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        let mut out_idx = 0;
        for &sample in input {
            self.pos += self.ratio;
            while self.pos >= 1.0 && out_idx < output.len() {
                let t = self.pos - 1.0;
                let interpolated = self.last_sample + t * (sample - self.last_sample);
                output[out_idx] = interpolated;
                out_idx += 1;
                self.pos -= 1.0;
            }
            self.last_sample = sample;
        }
        out_idx
    }
}

/// Smooth linear upsampler pulling from a continuous 8kHz mono FIFO queue.
struct OutputResampler {
    step: f64, // 8000.0 / out_rate
    phase: f64,
    prev: f32,
    curr: f32,
    has_curr: bool,
}

impl OutputResampler {
    fn new(out_rate: u32) -> Self {
        Self {
            step: 8000.0 / (out_rate.max(1) as f64),
            phase: 0.0,
            prev: 0.0,
            curr: 0.0,
            has_curr: false,
        }
    }

    fn next_sample(&mut self, queue: &mut VecDeque<f32>) -> f32 {
        if !self.has_curr {
            if let Some(s) = queue.pop_front() {
                self.prev = s;
                self.curr = s;
                self.has_curr = true;
            } else {
                return 0.0;
            }
        }
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            self.prev = self.curr;
            if let Some(s) = queue.pop_front() {
                self.curr = s;
            } else {
                // Underrun: decay smoothly toward zero
                self.curr = 0.0;
                self.has_curr = false;
                return 0.0;
            }
        }
        let t = self.phase as f32;
        let out = self.prev + t * (self.curr - self.prev);
        self.phase += self.step;
        out
    }
}

/// Start audio. Mic PCMA frames (160 bytes) are sent on `mic_tx`. Incoming PCMA frames
/// are received on `spk_rx` and played.
pub fn start(
    mic_name: Option<&str>,
    spk_name: Option<&str>,
    mic_tx: mpsc::Sender<Vec<u8>>,
    mut spk_rx: mpsc::Receiver<Vec<u8>>,
    controls: AudioControls,
) -> Result<AudioHandles, AudioError> {
    let _host = cpal::default_host();

    // Input device
    let in_dev = match mic_name.filter(|s| !s.is_empty()) {
        Some(n) => audio_devices::find_input(n)
            .or_else(audio_devices::pick_reasonable_input)
            .ok_or_else(|| AudioError::NoDevice(n.into()))?,
        None => audio_devices::pick_reasonable_input()
            .ok_or_else(|| AudioError::NoDevice("default input".into()))?,
    };
    let resolved_mic_name = audio_devices::device_name(&in_dev);
    let in_cfg = in_dev
        .default_input_config()
        .map_err(|e| AudioError::Cpal(e.to_string()))?;
    let in_rate = in_cfg.sample_rate();
    let in_channels = in_cfg.channels() as usize;

    // Output device
    let out_dev = match spk_name.filter(|s| !s.is_empty()) {
        Some(n) => audio_devices::find_output(n)
            .or_else(audio_devices::pick_reasonable_output)
            .ok_or_else(|| AudioError::NoDevice(n.into()))?,
        None => audio_devices::pick_reasonable_output()
            .ok_or_else(|| AudioError::NoDevice("default output".into()))?,
    };
    let resolved_spk_name = audio_devices::device_name(&out_dev);
    let out_cfg = out_dev
        .default_output_config()
        .map_err(|e| AudioError::Cpal(e.to_string()))?;
    let out_rate = out_cfg.sample_rate();
    let out_channels = out_cfg.channels() as usize;

    // Channel for PCMA frames from mic callback to network thread
    let (pcma_tx, pcma_rx): (
        crossbeam_channel::Sender<Vec<u8>>,
        crossbeam_channel::Receiver<Vec<u8>>,
    ) = crossbeam_channel::bounded(100);

    // Continuous 8kHz mono float queue for speaker playback (max ~400ms = 3200 samples)
    let spk_queue: Arc<Mutex<VecDeque<f32>>> = Arc::new(Mutex::new(VecDeque::with_capacity(3200)));
    let spk_queue_cb = Arc::clone(&spk_queue);

    // 8kHz mono i16 queue for sample-accurate speaker/mix recording, drained in
    // lockstep with the 20ms (160-sample) mic frames (padded with silence when
    // no speaker audio is arriving yet).
    let spk_rec_queue: Arc<Mutex<VecDeque<i16>>> = Arc::new(Mutex::new(VecDeque::with_capacity(3200)));
    let spk_rec_queue_mic = Arc::clone(&spk_rec_queue);

    // Recording writes are blocking file I/O; keep them out of the audio
    // callback by handing samples to a writer thread.
    let (rec_tx, rec_rx) = crossbeam_channel::bounded::<(RecTarget, [i16; 160])>(256);
    {
        let rec_controls = controls.clone();
        std::thread::spawn(move || {
            while let Ok((target, samples)) = rec_rx.recv() {
                let rec = match target {
                    RecTarget::Mic => &rec_controls.mic_recorder,
                    RecTarget::Spk => &rec_controls.spk_recorder,
                    RecTarget::Mix => &rec_controls.mix_recorder,
                };
                if let Ok(guard) = rec.lock()
                    && let Some(shared) = guard.as_ref()
                {
                    recorder::write_shared(shared, &samples);
                }
            }
        });
    }

    // Callback-local state: owned by the audio callback, no locks needed.
    let mut resampler = CallbackResampler::new(in_rate, 8000);
    let mut accum: Vec<f32> = Vec::with_capacity(320);
    let mut mono_buf: Vec<f32> = Vec::new();
    let mut resampled_buf: Vec<f32> = Vec::new();
    // The denoiser is shared with the speaker thread (AEC render reference).
    let denoiser = Arc::new(Mutex::new(NoiseSuppressor::new()));
    let denoiser_cb = Arc::clone(&denoiser);

    let mic_controls = controls.clone();
    let in_stream = in_dev
        .build_input_stream(
            in_cfg.config(),
            move |data: &[f32], _| {
                let muted = mic_controls.mute.load(Ordering::Relaxed);
                let gain = if muted { 0.0 } else { mic_controls.mic_volume() };

                // Downmix to mono + apply gain (reusing the scratch buffer)
                mono_buf.clear();
                let mut peak = 0.0f32;
                for ch in data.chunks(in_channels.max(1)) {
                    let sum: f32 = ch.iter().sum();
                    let s = (sum / in_channels.max(1) as f32 * gain).clamp(-1.0, 1.0);
                    peak = peak.max(s.abs());
                    mono_buf.push(s);
                }
                mic_controls.mic_level.store(peak.to_bits(), Ordering::Relaxed);

                // Resample to 8kHz into the preallocated scratch buffer
                let est = ((mono_buf.len() as f64 * 8000.0 / in_rate.max(1) as f64).ceil() as usize) + 16;
                if resampled_buf.len() < est {
                    resampled_buf.resize(est, 0.0);
                }
                let out_len = resampler.process(&mono_buf, &mut resampled_buf);
                let resampled = &resampled_buf[..out_len];

                // Noise suppression, echo cancellation and AGC are independent
                // WebRTC stages; run the pipeline if any of them is enabled.
                let noise = mic_controls.noise_cancel();
                let echo = mic_controls.echo_cancel();
                let agc = mic_controls.agc();
                let gate = mic_controls.silence_gate();
                if noise || echo || agc || gate {
                    let strength = mic_controls.noise_strength();
                    let mut ns = denoiser_cb.lock().unwrap();
                    accum.extend_from_slice(&ns.process(resampled, noise, strength, echo, agc, gate));
                } else {
                    accum.extend_from_slice(resampled);
                }

                // Emit 160-sample (20ms) PCMA frames
                while accum.len() >= 160 {
                    let mut frame = [0.0f32; 160];
                    for (dst, src) in frame.iter_mut().zip(accum.drain(..160)) {
                        *dst = src;
                    }
                    let mut pcm = [0i16; 160];
                    for (i, s) in frame.iter().enumerate() {
                        let v = (s * 32767.0).clamp(-32768.0, 32767.0);
                        pcm[i] = v as i16;
                    }
                    let mut spk_pcm = [0i16; 160];
                    if let Ok(mut rq) = spk_rec_queue_mic.lock() {
                        for s in spk_pcm.iter_mut() {
                            *s = rq.pop_front().unwrap_or(0);
                        }
                    }
                    let mut mix = [0i16; 160];
                    for i in 0..160 {
                        let sum = (pcm[i] as i32 + spk_pcm[i] as i32) / 2;
                        mix[i] = sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                    }
                    // Never block the callback: drop on a full queue.
                    let _ = rec_tx.try_send((RecTarget::Mic, pcm));
                    let _ = rec_tx.try_send((RecTarget::Spk, spk_pcm));
                    let _ = rec_tx.try_send((RecTarget::Mix, mix));
                    let mut alaw = [0u8; 160];
                    codec::encode_pcm_to_alaw(&pcm, &mut alaw);
                    let _ = pcma_tx.try_send(alaw.to_vec());
                }
            },
            |e| tracing::error!("input stream error: {}", e),
            None,
        )
        .map_err(|e| AudioError::Stream(e.to_string()))?;
    in_stream.play().map_err(|e| AudioError::Stream(e.to_string()))?;

    // Output stream: smooth resampling from 8kHz mono queue to out_rate * out_channels
    let mut out_resampler = OutputResampler::new(out_rate);
    let spk_controls = controls.clone();
    let out_stream = out_dev
        .build_output_stream(
            out_cfg.config(),
            move |data: &mut [f32], _| {
                let gain = spk_controls.spk_volume();
                let ch = out_channels.max(1);
                let mut q = spk_queue_cb.lock().unwrap();
                let mut peak = 0.0f32;
                for frame in data.chunks_mut(ch) {
                    let s = (out_resampler.next_sample(&mut q) * gain).clamp(-1.0, 1.0);
                    peak = peak.max(s.abs());
                    for sample in frame.iter_mut() {
                        *sample = s;
                    }
                }
                spk_controls.spk_level.store(peak.to_bits(), Ordering::Relaxed);
            },
            |e| tracing::error!("output stream error: {}", e),
            None,
        )
        .map_err(|e| AudioError::Stream(e.to_string()))?;
    out_stream.play().map_err(|e| AudioError::Stream(e.to_string()))?;

    // Network forwarding thread: mic PCMA -> tokio channel
    let mic_tx_c = mic_tx.clone();
    std::thread::spawn(move || {
        while let Ok(frame) = pcma_rx.recv() {
            if mic_tx_c.blocking_send(frame).is_err() {
                return;
            }
        }
    });

    // Speaker thread: receive PCMA frames from network -> decode -> push to 8kHz queue (and record)
    let spk_rec_controls = controls.clone();
    let denoiser_spk = Arc::clone(&denoiser);
    std::thread::spawn(move || {
        while let Some(frame) = spk_rx.blocking_recv() {
            let n = frame.len().min(160);
            let mut pcm = [0i16; 160];
            codec::decode_alaw_to_pcm(&frame[..n], &mut pcm[..n]);
            if let Ok(mut rq) = spk_rec_queue.lock() {
                while rq.len() + n > 1600 {
                    rq.pop_front();
                }
                for &s in &pcm[..n] {
                    rq.push_back(s);
                }
            }
            // Feed the far-end signal to the AEC as its reference. This is the
            // audio the remote party is sending, i.e. what will come out of the
            // speaker and leak back into the microphone.
            let render: Vec<f32> = pcm[..n].iter().map(|&s| s as f32 / 32768.0).collect();
            if spk_rec_controls.echo_cancel() {
                let mut ns = denoiser_spk.lock().unwrap();
                ns.feed_render(&render);
            }
            let mut q = spk_queue.lock().unwrap();
            // Cap queue at ~200ms (1600 samples) to bound latency
            while q.len() + n > 1600 {
                q.pop_front();
            }
            for s in render {
                q.push_back(s);
            }
        }
    });

    Ok(AudioHandles {
        _input_stream: in_stream,
        _output_stream: out_stream,
        mic_rate: in_rate,
        spk_rate: out_rate,
        mic_name: resolved_mic_name,
        spk_name: resolved_spk_name,
    })
}
