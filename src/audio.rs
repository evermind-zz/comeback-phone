//! Audio capture/playback via CPAL, decoupled from network/crypto via channels.

use crate::audio_devices;
use crate::codec;
use crate::denoise::NoiseSuppressor;
use crate::recorder::{self, SharedRecorder};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::Sample;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Sample rate of the call path.
pub const AUDIO_RATE: u32 = 8000;
/// One 20 ms frame at AUDIO_RATE.
pub const FRAME_SAMPLES: usize = crate::crypto::AUDIO_PAYLOAD;
/// Bytes per second of 8 kHz mono 16-bit PCM.
pub const AUDIO_BYTES_PER_SEC: f64 = (AUDIO_RATE as f64) * 2.0;
/// ~200 ms of playback buffering.
const PLAYBACK_MAX_SAMPLES: usize = (AUDIO_RATE as usize) / 5;
const QUEUE_CAPACITY: usize = 2048;
const RECORDER_CHANNEL_CAPACITY: usize = 64;
const RESAMPLER_SLACK: usize = 16;
/// Upper bound for one device callback: one second of input. A broken driver
/// must not be able to make us allocate an unbounded conversion buffer.
const MAX_CALLBACK_SECONDS: usize = 1;
/// Headroom for the 10 ms DSP framing plus the samples left over from the
/// previous callback. Keeps the scratch buffers large enough without growing.
const DSP_HEADROOM_SAMPLES: usize = FRAME_SAMPLES;
const MIC_FRAME_CHANNEL_CAPACITY: usize = 4;
const PCM_SCALE: f32 = 32767.0;
const PCM_CLIP: f32 = 32768.0;
const MIX_DIVISOR: i32 = 2;
const ANTI_ALIAS_CUTOFF_RATIO: f32 = 0.45;
const BUTTERWORTH_Q1: f32 = 0.5412;
const BUTTERWORTH_Q2: f32 = 1.3066;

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

/// Best-effort page locking for real-time buffers. Prevents minor page faults
/// in the audio callbacks; needs enough RLIMIT_MEMLOCK or CAP_IPC_LOCK.
#[cfg(unix)]
fn lock_pages<T>(ptr: *const T, bytes: usize) {
    if bytes == 0 {
        return;
    }
    // SAFETY: callers pass the base of a live allocation of at least `bytes`.
    if unsafe { libc::mlock(ptr as *const libc::c_void, bytes) } != 0 {
        tracing::debug!("audio: mlock failed: {}", std::io::Error::last_os_error());
    }
}

#[cfg(not(unix))]
fn lock_pages<T>(_ptr: *const T, _bytes: usize) {}

/// Lock every page of a Vec's allocation (after it has been touched).
fn lock_vec<T>(v: &Vec<T>) {
    lock_pages(v.as_ptr(), v.capacity() * std::mem::size_of::<T>());
}

/// Second-order section (RBJ cookbook low-pass).
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn lowpass(fc: f32, fs: f32, q: f32) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * fc / fs;
        let cos = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 - cos) / 2.0 / a0,
            b1: (1.0 - cos) / a0,
            b2: (1.0 - cos) / 2.0 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Simple linear resampler for callback use (downsampling mic -> 8kHz).
/// When decimating, a 4th-order Butterworth low-pass at 0.45x the output rate
/// band-limits the signal first, otherwise everything above 4 kHz would alias
/// into the voice band.
struct CallbackResampler {
    ratio: f32,
    pos: f32,
    last_sample: f32,
    anti_alias: Option<[Biquad; 2]>,
}

impl CallbackResampler {
    fn new(from_rate: u32, to_rate: u32) -> Self {
        let anti_alias = (from_rate > to_rate).then(|| {
            let fc = ANTI_ALIAS_CUTOFF_RATIO * to_rate as f32;
            let fs = from_rate as f32;
            // Butterworth 4th order: two sections with these Q values.
            [
                Biquad::lowpass(fc, fs, BUTTERWORTH_Q1),
                Biquad::lowpass(fc, fs, BUTTERWORTH_Q2),
            ]
        });
        Self {
            ratio: to_rate as f32 / from_rate as f32,
            pos: 0.0,
            last_sample: 0.0,
            anti_alias,
        }
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        let mut out_idx = 0;
        for &raw in input {
            let sample = match &mut self.anti_alias {
                Some([first, second]) => second.process(first.process(raw)),
                None => raw,
            };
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
            step: AUDIO_RATE as f64 / (out_rate.max(1) as f64),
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

/// Callback-owned microphone pipeline. Every buffer is allocated once in
/// `new()` and reused; `process()` never allocates.
struct MicPipeline {
    in_channels: usize,
    controls: AudioControls,
    resampler: CallbackResampler,
    denoiser: NoiseSuppressor,
    accum: Vec<f32>,
    mono_buf: Vec<f32>,
    resampled_buf: Vec<f32>,
    cleaned_buf: Vec<f32>,
    spk_rec_local: VecDeque<i16>,
    spk_rec_rx: crossbeam_channel::Receiver<Vec<i16>>,
    render_rx: crossbeam_channel::Receiver<Vec<f32>>,
    pcma_tx: crossbeam_channel::Sender<[u8; FRAME_SAMPLES]>,
    rec_tx: crossbeam_channel::Sender<(RecTarget, [i16; FRAME_SAMPLES])>,
    max_in_frames: usize,
}

impl MicPipeline {
    #[allow(clippy::too_many_arguments)]
    fn new(
        in_rate: u32,
        in_channels: usize,
        max_in_frames: usize,
        controls: AudioControls,
        spk_rec_rx: crossbeam_channel::Receiver<Vec<i16>>,
        render_rx: crossbeam_channel::Receiver<Vec<f32>>,
        pcma_tx: crossbeam_channel::Sender<[u8; FRAME_SAMPLES]>,
        rec_tx: crossbeam_channel::Sender<(RecTarget, [i16; FRAME_SAMPLES])>,
    ) -> Self {
        let max_resampled = ((max_in_frames as f64 * AUDIO_RATE as f64
            / in_rate.max(1) as f64)
            .ceil() as usize)
            + RESAMPLER_SLACK;
        let mut mono_buf = Vec::with_capacity(max_in_frames);
        let mut resampled_buf = Vec::with_capacity(max_resampled);
        // The DSP emits whole 10 ms frames, so a callback can produce up to
        // one extra frame beyond `max_resampled`. `accum` additionally keeps
        // less than one 20 ms frame between callbacks.
        let mut cleaned_buf = Vec::with_capacity(max_resampled + DSP_HEADROOM_SAMPLES);
        let mut accum = Vec::with_capacity(max_resampled + 2 * DSP_HEADROOM_SAMPLES);
        mono_buf.resize(max_in_frames, 0.0);
        resampled_buf.resize(max_resampled, 0.0);
        cleaned_buf.resize(max_resampled + DSP_HEADROOM_SAMPLES, 0.0);
        accum.resize(max_resampled + 2 * DSP_HEADROOM_SAMPLES, 0.0);
        for v in [&mono_buf, &resampled_buf, &cleaned_buf, &accum] {
            lock_vec(v);
        }
        mono_buf.clear();
        cleaned_buf.clear();
        accum.clear();

        let mut denoiser = NoiseSuppressor::new();
        denoiser.reserve(max_resampled + DSP_HEADROOM_SAMPLES);
        // Prime the DSP state so its internal buffers are faulted in too.
        let _ = denoiser.process(
            &[0.0f32; FRAME_SAMPLES],
            true,
            crate::config::DEFAULT_NOISE_STRENGTH,
            true,
            true,
            true,
        );

        let mut spk_rec_local = VecDeque::with_capacity(QUEUE_CAPACITY);
        spk_rec_local.extend(std::iter::repeat_n(0i16, QUEUE_CAPACITY));
        {
            let (a, b) = spk_rec_local.as_slices();
            lock_pages(a.as_ptr(), std::mem::size_of_val(a));
            lock_pages(b.as_ptr(), std::mem::size_of_val(b));
        }
        spk_rec_local.clear();

        Self {
            in_channels: in_channels.max(1),
            controls,
            resampler: CallbackResampler::new(in_rate, AUDIO_RATE),
            denoiser,
            accum,
            mono_buf,
            resampled_buf,
            cleaned_buf,
            spk_rec_local,
            spk_rec_rx,
            render_rx,
            pcma_tx,
            rec_tx,
            max_in_frames,
        }
    }

    fn process(&mut self, data: &[f32]) {
        // Feed pending far-end frames to the AEC reference, in order.
        while let Ok(render) = self.render_rx.try_recv() {
            self.denoiser.feed_render(&render);
        }

        let muted = self.controls.mute.load(Ordering::Relaxed);
        let gain = if muted { 0.0 } else { self.controls.mic_volume() };

        // Downmix to mono + apply gain, reusing the scratch buffer.
        self.mono_buf.clear();
        let mut peak = 0.0f32;
        for ch in data.chunks(self.in_channels) {
            let sum: f32 = ch.iter().sum();
            let s = (sum / self.in_channels as f32 * gain).clamp(-1.0, 1.0);
            peak = peak.max(s.abs());
            self.mono_buf.push(s);
        }
        self.controls.mic_level.store(peak.to_bits(), Ordering::Relaxed);

        // Resample to AUDIO_RATE into the preallocated scratch buffer. The
        // buffer was sized from the device's maximum callback, so this never
        // needs to grow (and never allocates) here.
        let out_len = self.resampler.process(&self.mono_buf, &mut self.resampled_buf);
        let resampled = &self.resampled_buf[..out_len];

        // Optional WebRTC stages; each can be toggled independently.
        let noise = self.controls.noise_cancel();
        let echo = self.controls.echo_cancel();
        let agc = self.controls.agc();
        let gate = self.controls.silence_gate();
        if noise || echo || agc || gate {
            let strength = self.controls.noise_strength();
            self.denoiser.process_into(
                resampled,
                noise,
                strength,
                echo,
                agc,
                gate,
                &mut self.cleaned_buf,
            );
            self.accum.extend_from_slice(&self.cleaned_buf);
        } else {
            self.accum.extend_from_slice(resampled);
        }

        // Drain the speaker-recording copy produced since the last callback.
        while let Ok(chunk) = self.spk_rec_rx.try_recv() {
            if self.spk_rec_local.len() + chunk.len() <= QUEUE_CAPACITY {
                self.spk_rec_local.extend(chunk);
            }
        }
        while self.spk_rec_local.len() > PLAYBACK_MAX_SAMPLES {
            self.spk_rec_local.pop_front();
        }

        // Emit every complete frame in one pass, then compact the scratch
        // buffer once. Draining the front per frame would repeatedly move the
        // remaining samples.
        let complete = self.accum.len() / FRAME_SAMPLES * FRAME_SAMPLES;
        for start in (0..complete).step_by(FRAME_SAMPLES) {
            let mut pcm = [0i16; FRAME_SAMPLES];
            for (i, &s) in self.accum[start..start + FRAME_SAMPLES].iter().enumerate() {
                let v = (s * PCM_SCALE).clamp(-PCM_CLIP, PCM_SCALE);
                pcm[i] = v as i16;
            }
            let mut spk_pcm = [0i16; FRAME_SAMPLES];
            for s in spk_pcm.iter_mut() {
                *s = self.spk_rec_local.pop_front().unwrap_or(0);
            }
            let mut mix = [0i16; FRAME_SAMPLES];
            for i in 0..FRAME_SAMPLES {
                let sum = (pcm[i] as i32 + spk_pcm[i] as i32) / MIX_DIVISOR;
                mix[i] = sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
            // Never block the callback: drop on a full queue.
            let _ = self.rec_tx.try_send((RecTarget::Mic, pcm));
            let _ = self.rec_tx.try_send((RecTarget::Spk, spk_pcm));
            let _ = self.rec_tx.try_send((RecTarget::Mix, mix));

            let mut alaw = [0u8; FRAME_SAMPLES];
            codec::encode_pcm_to_alaw(&pcm, &mut alaw);
            let _ = self.pcma_tx.try_send(alaw);
        }
        if complete > 0 {
            self.accum.drain(..complete);
        }
    }
}

/// Callback-owned speaker pipeline; `fill()` never allocates.
struct SpeakerPipeline {
    out_channels: usize,
    max_out_frames: usize,
    controls: AudioControls,
    resampler: OutputResampler,
    q: VecDeque<f32>,
    spk_q_rx: crossbeam_channel::Receiver<Vec<f32>>,
}

impl SpeakerPipeline {
    fn new(
        out_rate: u32,
        out_channels: usize,
        max_out_frames: usize,
        controls: AudioControls,
        spk_q_rx: crossbeam_channel::Receiver<Vec<f32>>,
    ) -> Self {
        let mut q = VecDeque::with_capacity(QUEUE_CAPACITY);
        q.extend(std::iter::repeat_n(0.0f32, QUEUE_CAPACITY));
        {
            let (a, b) = q.as_slices();
            lock_pages(a.as_ptr(), std::mem::size_of_val(a));
            lock_pages(b.as_ptr(), std::mem::size_of_val(b));
        }
        q.clear();
        Self {
            out_channels: out_channels.max(1),
            max_out_frames,
            controls,
            resampler: OutputResampler::new(out_rate),
            q,
            spk_q_rx,
        }
    }

    fn fill(&mut self, out: &mut [f32]) {
        while let Ok(chunk) = self.spk_q_rx.try_recv() {
            if self.q.len() + chunk.len() <= QUEUE_CAPACITY {
                self.q.extend(chunk);
            }
        }
        while self.q.len() > PLAYBACK_MAX_SAMPLES {
            self.q.pop_front();
        }
        let gain = self.controls.spk_volume();
        let mut peak = 0.0f32;
        for frame in out.chunks_mut(self.out_channels) {
            let s = (self.resampler.next_sample(&mut self.q) * gain).clamp(-1.0, 1.0);
            peak = peak.max(s.abs());
            for sample in frame.iter_mut() {
                *sample = s;
            }
        }
        self.controls.spk_level.store(peak.to_bits(), Ordering::Relaxed);
    }
}

fn build_input_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut pipeline: MicPipeline,
) -> Result<cpal::Stream, AudioError>
where
    T: cpal::SizedSample + 'static,
    f32: cpal::FromSample<T>,
{
    let mut converted: Vec<f32> =
        Vec::with_capacity(pipeline.max_in_frames * pipeline.in_channels);
    lock_vec(&converted);
    let capacity = converted.capacity();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                let n = data.len().min(capacity);
                converted.clear();
                converted.extend(data[..n].iter().map(|&s| f32::from_sample(s)));
                pipeline.process(&converted);
            },
            |e| tracing::error!("input stream error: {}", e),
            None,
        )
        .map_err(|e| AudioError::Stream(e.to_string()))
}

fn build_output_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut pipeline: SpeakerPipeline,
) -> Result<cpal::Stream, AudioError>
where
    T: cpal::SizedSample + cpal::FromSample<f32> + 'static,
{
    let mut converted: Vec<f32> =
        Vec::with_capacity(pipeline.max_out_frames * pipeline.out_channels);
    lock_vec(&converted);
    let capacity = converted.capacity();
    device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _| {
                let n = data.len().min(capacity);
                converted.resize(n, 0.0);
                pipeline.fill(&mut converted);
                for (dst, src) in data[..n].iter_mut().zip(converted.iter()) {
                    *dst = T::from_sample(*src);
                }
                for dst in &mut data[n..] {
                    *dst = T::from_sample(0.0);
                }
            },
            |e| tracing::error!("output stream error: {}", e),
            None,
        )
        .map_err(|e| AudioError::Stream(e.to_string()))
}

/// Start audio. Mic PCMA frames are sent on `mic_tx`. Incoming PCMA frames
/// are received on `spk_rx` and played. The receiver is taken only after all
/// fallible device setup has succeeded, so a failed start can be retried.
pub fn start(
    mic_name: Option<&str>,
    spk_name: Option<&str>,
    mic_tx: mpsc::Sender<[u8; FRAME_SAMPLES]>,
    spk_rx: &mut Option<mpsc::Receiver<Vec<u8>>>,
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
    let in_format = in_cfg.sample_format();
    let in_rate = in_cfg.sample_rate();
    let in_channels = in_cfg.channels() as usize;
    let in_stream_cfg = in_cfg.config();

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
    let out_format = out_cfg.sample_format();
    let out_rate = out_cfg.sample_rate();
    let out_channels = out_cfg.channels() as usize;
    let out_stream_cfg = out_cfg.config();

    // Size every real-time buffer from the device's maximum callback size.
    let max_in_frames = match in_cfg.buffer_size() {
        cpal::SupportedBufferSize::Range { max, .. } => *max as usize,
        cpal::SupportedBufferSize::Unknown => (in_rate / 10) as usize, // 100 ms
    }
    .max((in_rate / 50) as usize) // at least one 20 ms period
    .min(in_rate as usize * MAX_CALLBACK_SECONDS);
    let max_out_frames = match out_cfg.buffer_size() {
        cpal::SupportedBufferSize::Range { max, .. } => *max as usize,
        cpal::SupportedBufferSize::Unknown => (out_rate / 10) as usize, // 100 ms
    }
    .max((out_rate / 50) as usize)
    .min(out_rate as usize * MAX_CALLBACK_SECONDS);

    let (pcma_tx, pcma_rx) = crossbeam_channel::bounded::<[u8; FRAME_SAMPLES]>(
        MIC_FRAME_CHANNEL_CAPACITY,
    );
    let (spk_q_tx, spk_q_rx) = crossbeam_channel::bounded::<Vec<f32>>(32);
    let (spk_rec_tx, spk_rec_rx) = crossbeam_channel::bounded::<Vec<i16>>(32);
    let (render_tx, render_rx) = crossbeam_channel::bounded::<Vec<f32>>(16);

    // Recording writes are blocking file I/O; keep them out of the callback.
    let (rec_tx, rec_rx) =
        crossbeam_channel::bounded::<(RecTarget, [i16; FRAME_SAMPLES])>(RECORDER_CHANNEL_CAPACITY);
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

    let mic_pipeline = MicPipeline::new(
        in_rate,
        in_channels,
        max_in_frames,
        controls.clone(),
        spk_rec_rx,
        render_rx,
        pcma_tx,
        rec_tx,
    );
    let speaker_pipeline = SpeakerPipeline::new(
        out_rate,
        out_channels,
        max_out_frames,
        controls.clone(),
        spk_q_rx,
    );

    let in_stream = match in_format {
        cpal::SampleFormat::F32 => build_input_stream::<f32>(&in_dev, in_stream_cfg, mic_pipeline),
        cpal::SampleFormat::I16 => build_input_stream::<i16>(&in_dev, in_stream_cfg, mic_pipeline),
        cpal::SampleFormat::U16 => build_input_stream::<u16>(&in_dev, in_stream_cfg, mic_pipeline),
        cpal::SampleFormat::I32 => build_input_stream::<i32>(&in_dev, in_stream_cfg, mic_pipeline),
        cpal::SampleFormat::U32 => build_input_stream::<u32>(&in_dev, in_stream_cfg, mic_pipeline),
        cpal::SampleFormat::I8 => build_input_stream::<i8>(&in_dev, in_stream_cfg, mic_pipeline),
        cpal::SampleFormat::U8 => build_input_stream::<u8>(&in_dev, in_stream_cfg, mic_pipeline),
        cpal::SampleFormat::F64 => build_input_stream::<f64>(&in_dev, in_stream_cfg, mic_pipeline),
        other => {
            return Err(AudioError::Stream(format!(
                "unsupported input sample format: {other:?}"
            )));
        }
    }?;
    in_stream
        .play()
        .map_err(|e| AudioError::Stream(e.to_string()))?;

    let out_stream = match out_format {
        cpal::SampleFormat::F32 => {
            build_output_stream::<f32>(&out_dev, out_stream_cfg, speaker_pipeline)
        }
        cpal::SampleFormat::I16 => {
            build_output_stream::<i16>(&out_dev, out_stream_cfg, speaker_pipeline)
        }
        cpal::SampleFormat::U16 => {
            build_output_stream::<u16>(&out_dev, out_stream_cfg, speaker_pipeline)
        }
        cpal::SampleFormat::I32 => {
            build_output_stream::<i32>(&out_dev, out_stream_cfg, speaker_pipeline)
        }
        cpal::SampleFormat::U32 => {
            build_output_stream::<u32>(&out_dev, out_stream_cfg, speaker_pipeline)
        }
        cpal::SampleFormat::I8 => build_output_stream::<i8>(&out_dev, out_stream_cfg, speaker_pipeline),
        cpal::SampleFormat::U8 => build_output_stream::<u8>(&out_dev, out_stream_cfg, speaker_pipeline),
        cpal::SampleFormat::F64 => {
            build_output_stream::<f64>(&out_dev, out_stream_cfg, speaker_pipeline)
        }
        other => {
            return Err(AudioError::Stream(format!(
                "unsupported output sample format: {other:?}"
            )));
        }
    }?;
    out_stream
        .play()
        .map_err(|e| AudioError::Stream(e.to_string()))?;

    // Network forwarding thread: mic PCMA -> tokio channel.
    let mic_tx_c = mic_tx.clone();
    std::thread::spawn(move || {
        while let Ok(frame) = pcma_rx.recv() {
            if mic_tx_c.blocking_send(frame).is_err() {
                return;
            }
        }
    });

    // Speaker thread: receive PCMA frames -> decode -> forward to playback,
    // the recorder and the AEC reference. Take the receiver only now, after
    // every fallible device operation has succeeded.
    let mut spk_rx = spk_rx
        .take()
        .ok_or_else(|| AudioError::Stream("speaker receiver already taken".into()))?;
    let spk_rec_controls = controls.clone();
    std::thread::spawn(move || {
        while let Some(frame) = spk_rx.blocking_recv() {
            let n = frame.len().min(FRAME_SAMPLES);
            let mut pcm = [0i16; FRAME_SAMPLES];
            codec::decode_alaw_to_pcm(&frame[..n], &mut pcm[..n]);
            let _ = spk_rec_tx.try_send(pcm[..n].to_vec());
            let render: Vec<f32> = pcm[..n].iter().map(|&s| s as f32 / 32768.0).collect();
            if spk_rec_controls.echo_cancel() {
                let _ = render_tx.try_send(render.clone());
            }
            let _ = spk_q_tx.try_send(render);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    /// A tone above the 4 kHz Nyquist limit must be filtered out before
    /// decimation instead of folding back into the voice band.
    #[test]
    fn downsample_suppresses_aliasing() {
        let fs = 48_000u32;
        let mut out = vec![0.0f32; 4800];
        let mut tone_rms = |freq: f32| {
            let mut r = CallbackResampler::new(fs, AUDIO_RATE);
            let input: Vec<f32> = (0..4800)
                .map(|n| (2.0 * std::f32::consts::PI * freq * n as f32 / fs as f32).sin())
                .collect();
            let n = r.process(&input, &mut out);
            // Skip the filter warm-up.
            rms(&out[100..n])
        };
        let low = tone_rms(1000.0);
        let high = tone_rms(6000.0);
        assert!(
            high < low * 0.25,
            "6 kHz should be attenuated: low={low} high={high}"
        );
    }
}
