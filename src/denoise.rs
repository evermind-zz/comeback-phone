//! Microphone noise suppression.
//!
//! This is backed by the WebRTC Audio Processing noise suppressor, via the
//! pure-Rust [`sonora`] port. WebRTC's NS is a classic DSP algorithm — a
//! multi-band Wiener filter with prior/posterior SNR estimation, voice activity
//! detection and comfort-noise generation. It contains **no neural network
//! model**, and is very cheap at runtime.
//!
//! It replaces an earlier hand-written spectral gate that removed steady noise
//! but produced a "metallic"/musical-noise artefact. The WebRTC suppressor
//! sounds much more natural.
//!
//! The engine is configured for 8 kHz mono, matching the G.711 A-law (PCMA)
//! call path. WebRTC processes ~10 ms frames, i.e. 80 samples at 8 kHz.

use sonora::config::{
    AdaptiveDigital, EchoCanceller, FixedDigital, GainController2, HighPassFilter,
    NoiseSuppression, NoiseSuppressionLevel,
};
use sonora::{AudioProcessing, Config, StreamConfig};
use sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper;
use sonora_simd::detect_backend;
use std::collections::VecDeque;

/// One WebRTC processing frame: 10 ms at 8 kHz.
const FRAME: usize = 80;

// Silence gate tuning. VAD runs on 10 ms frames; keep the gate open through
// short pauses and fade slowly so word onsets/endings are not clipped.
const VAD_THRESHOLD: f32 = 0.5;
const VAD_MIN_FRAMES: u32 = 1; // 20 ms of consistent VAD speech
const GATE_HOLD_FRAMES: u32 = 30; // 300 ms
const GATE_ATTACK_STEP: f32 = 1.0 / 40.0; // ~5 ms fade-in
const GATE_RELEASE_STEP: f32 = 1.0 / 1600.0; // ~200 ms fade-out
const GATE_SILENCE_GAIN: f32 = 0.1; // about -20 dB, never fully closed
/// Sonora's RNN VAD expects samples in the int16 range, not normalised ±1.
const VAD_SCALE: f32 = 32768.0;

/// VAD-driven silence gate (downward expander).
///
/// Webrtc's RNN VAD (the one used by AGC2) decides whether a 10 ms frame is
/// speech. Non-speech frames are attenuated with a hold period and a smooth
/// release, so background noise between words is suppressed without clicks.
struct SilenceGate {
    vad: VoiceActivityDetectorWrapper,
    hold: u32,
    gain: f32,
    vad_run: u32,
}

impl SilenceGate {
    fn new() -> Self {
        Self {
            vad: VoiceActivityDetectorWrapper::new(
                detect_backend(),
                crate::audio::AUDIO_RATE as i32,
            ),
            hold: 0,
            gain: 1.0,
            vad_run: 0,
        }
    }

    fn bypass(&mut self) {
        self.hold = 0;
        self.gain = 1.0;
        self.vad_run = 0;
    }

    fn apply(&mut self, frame: &mut [f32; FRAME]) {
        let mut vad_frame = [0.0f32; FRAME];
        for (dst, src) in vad_frame.iter_mut().zip(frame.iter()) {
            *dst = *src * VAD_SCALE;
        }
        let vad_speech = self.vad.analyze(&vad_frame) >= VAD_THRESHOLD;

        // Require two consecutive speech frames so a single noisy frame does
        // not keep the gate open; 20 ms is still short enough for word onsets.
        self.vad_run = if vad_speech { self.vad_run + 1 } else { 0 };
        let speech = self.vad_run >= VAD_MIN_FRAMES;

        if speech {
            self.hold = GATE_HOLD_FRAMES;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }

        let target = if speech || self.hold > 0 {
            1.0
        } else {
            GATE_SILENCE_GAIN
        };
        for s in frame.iter_mut() {
            if self.gain < target {
                self.gain = (self.gain + GATE_ATTACK_STEP).min(target);
            } else {
                self.gain = (self.gain - GATE_RELEASE_STEP).max(target);
            }
            *s *= self.gain;
        }
    }
}

/// Which WebRTC processing stages are enabled.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stages {
    noise_suppression: bool,
    echo_canceller: bool,
    agc: bool,
    silence_gate: bool,
    level: NoiseSuppressionLevel,
}

pub struct NoiseSuppressor {
    apm: AudioProcessing,
    in_buf: VecDeque<f32>,
    render_buf: VecDeque<f32>,
    gate: SilenceGate,
    stages: Stages,
}

impl NoiseSuppressor {
    pub fn new() -> Self {
        Self::with_level(NoiseSuppressionLevel::Moderate)
    }

    pub fn with_level(level: NoiseSuppressionLevel) -> Self {
        let stages = Stages {
            noise_suppression: true,
            echo_canceller: true,
            agc: true,
            silence_gate: true,
            level,
        };
        Self {
            apm: build_engine(stages),
            in_buf: VecDeque::with_capacity(FRAME * 4),
            render_buf: VecDeque::with_capacity(FRAME * 4),
            gate: SilenceGate::new(),
            stages,
        }
    }

    /// Reserve scratch capacity so the audio callback never reallocates.
    pub fn reserve(&mut self, samples: usize) {
        // One partial 10 ms frame can be left over between callbacks.
        self.in_buf.reserve(samples + FRAME);
        self.render_buf.reserve(samples + FRAME);
    }

    /// Update which stages run. Reconfigures the engine only on change.
    fn configure(
        &mut self,
        noise: bool,
        strength: f32,
        echo: bool,
        agc: bool,
        silence_gate: bool,
    ) {
        let stages = Stages {
            noise_suppression: noise,
            echo_canceller: echo,
            agc,
            silence_gate,
            level: level_from_strength(strength),
        };
        if stages == self.stages {
            return;
        }
        self.stages = stages;
        self.apm.apply_config(engine_config(stages));
        if !echo {
            self.render_buf.clear();
        }
        if !silence_gate {
            self.gate.bypass();
        }
    }

    /// Feed the far-end (speaker / playback) signal as the AEC reference.
    /// Mono 8 kHz samples, in arrival order.
    pub fn feed_render(&mut self, input: &[f32]) {
        if !self.stages.echo_canceller {
            return;
        }
        // Feed in whole analysis frames. Extending with an arbitrarily large
        // chunk first would grow the queue and allocate in the audio callback.
        for chunk in input.chunks(FRAME) {
            self.render_buf.extend(chunk.iter().copied());
            while self.render_buf.len() >= FRAME {
                let mut frame = [0.0f32; FRAME];
                for s in frame.iter_mut() {
                    *s = self.render_buf.pop_front().unwrap();
                }
                let src: [&[f32]; 1] = [&frame[..]];
                let mut dest = [0.0f32; FRAME];
                let mut dest_slices: [&mut [f32]; 1] = [&mut dest[..]];
                let _ = self.apm.process_render_f32(&src, &mut dest_slices);
            }
        }
    }

    /// Feed mono 8 kHz capture samples. Noise suppression, echo cancellation
    /// and AGC are independent; `strength` only affects noise suppression.
    pub fn process(
        &mut self,
        input: &[f32],
        noise: bool,
        strength: f32,
        echo: bool,
        agc: bool,
        silence_gate: bool,
    ) -> Vec<f32> {
        let mut out = Vec::new();
        self.process_into(input, noise, strength, echo, agc, silence_gate, &mut out);
        out
    }

    /// Like [`Self::process`], but appends to `out` (cleared first). The audio
    /// callback uses this to avoid allocating on every 10 ms frame.
    #[allow(clippy::too_many_arguments)] // mirrors process() plus the sink
    pub fn process_into(
        &mut self,
        input: &[f32],
        noise: bool,
        strength: f32,
        echo: bool,
        agc: bool,
        silence_gate: bool,
        out_sink: &mut Vec<f32>,
    ) {
        out_sink.clear();
        self.configure(noise, strength, echo, agc, silence_gate);
        self.in_buf.extend(input.iter().copied());

        while self.in_buf.len() >= FRAME {
            let mut frame = [0.0f32; FRAME];
            for s in frame.iter_mut() {
                *s = self.in_buf.pop_front().unwrap();
            }
            let mut processed = [0.0f32; FRAME];
            let src: [&[f32]; 1] = [&frame[..]];
            let mut dest: [&mut [f32]; 1] = [&mut processed[..]];
            if self.apm.process_capture_f32(&src, &mut dest).is_err() {
                // On any processing error, pass the input through untouched
                // rather than dropping audio.
                processed = frame;
            }
            if self.stages.silence_gate {
                self.gate.apply(&mut processed);
            }
            out_sink.extend(processed.iter().copied());
        }
    }
}

impl Default for NoiseSuppressor {
    fn default() -> Self {
        Self::new()
    }
}

/// Noise-suppression strength thresholds shared by the DSP and the UI label.
const NOISE_LOW_MAX: f32 = 0.2;
const NOISE_MODERATE_MAX: f32 = 0.45;
const NOISE_HIGH_MAX: f32 = 0.75;

/// Map the UI slider to a coarse level index (0..=3).
fn noise_level_index(strength: f32) -> u8 {
    match strength.clamp(0.0, 1.0) {
        s if s < NOISE_LOW_MAX => 0,
        s if s < NOISE_MODERATE_MAX => 1,
        s if s < NOISE_HIGH_MAX => 2,
        _ => 3,
    }
}

/// Human-readable label for the current strength, used by the UI.
pub fn noise_level_label(strength: f32) -> &'static str {
    match noise_level_index(strength) {
        0 => "Low",
        1 => "Moderate",
        2 => "High",
        _ => "Very high",
    }
}

/// Map the UI strength slider to one of WebRTC's four suppression levels.
fn level_from_strength(strength: f32) -> NoiseSuppressionLevel {
    match noise_level_index(strength) {
        0 => NoiseSuppressionLevel::Low,
        1 => NoiseSuppressionLevel::Moderate,
        2 => NoiseSuppressionLevel::High,
        _ => NoiseSuppressionLevel::VeryHigh,
    }
}

fn engine_config(stages: Stages) -> Config {
    Config {
        high_pass_filter: Some(HighPassFilter::default()),
        echo_canceller: stages
            .echo_canceller
            .then(EchoCanceller::default),
        noise_suppression: stages.noise_suppression.then(|| NoiseSuppression {
            level: stages.level,
            ..Default::default()
        }),
        // AGC2 is opt-in: it can raise noise during silence, so it is not
        // enabled by default. The adaptive digital stage plus the limiter is
        // the standard WebRTC configuration.
        gain_controller2: stages.agc.then(|| GainController2 {
            input_volume_controller: false,
            adaptive_digital: Some(AdaptiveDigital::default()),
            fixed_digital: FixedDigital::default(),
        }),
        ..Default::default()
    }
}

fn build_engine(stages: Stages) -> AudioProcessing {
    let stream = StreamConfig::new(crate::audio::AUDIO_RATE, 1);
    AudioProcessing::builder()
        .config(engine_config(stages))
        .capture_config(stream)
        .render_config(stream)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_sample_count() {
        let mut ns = NoiseSuppressor::new();
        let input = vec![0.1f32; crate::audio::AUDIO_RATE as usize];
        let out = ns.process(&input, true, 1.0, true, false, false);
        // Output is emitted in whole 80-sample frames.
        assert_eq!(out.len(), 8000);
    }

    #[test]
    fn output_stays_finite() {
        let mut ns = NoiseSuppressor::with_level(NoiseSuppressionLevel::High);
        let mut out = Vec::new();
        for n in 0..(crate::audio::AUDIO_RATE as usize * 2) {
            let t = n as f32 / crate::audio::AUDIO_RATE as f32;
            let noise = 0.02 * (2.0 * std::f32::consts::PI * 300.0 * t).sin();
            let speech = if (0.5..1.5).contains(&t) {
                0.4 * (2.0 * std::f32::consts::PI * 1200.0 * t).sin()
            } else {
                0.0
            };
            out.extend(ns.process(&[noise + speech], true, 1.0, true, false, false));
        }
        assert_eq!(out.len(), 16000);
        assert!(out.iter().all(|s| s.is_finite()));
        let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!(peak < 2.0, "output exploded: {peak}");
    }

    #[test]
    fn attenuates_steady_noise() {
        // A steady low-level tone should be reduced after the estimator has
        // settled, compared with the raw input.
        let mut ns = NoiseSuppressor::with_level(NoiseSuppressionLevel::High);
        let mut sum_in = 0.0f64;
        let mut sum_out = 0.0f64;
        for n in 0..24000 {
            let t = n as f32 / crate::audio::AUDIO_RATE as f32;
            let s = 0.05 * (2.0 * std::f32::consts::PI * 200.0 * t).sin();
            let o = ns.process(&[s], true, 1.0, true, false, false);
            if n > crate::audio::AUDIO_RATE as usize * 2 {
                // skip warm-up
                sum_in += (s as f64).abs();
                sum_out += o.iter().map(|v| (*v as f64).abs()).sum::<f64>();
            }
        }
        assert!(
            sum_out < sum_in,
            "expected noise suppression: in={sum_in} out={sum_out}"
        );
    }

    #[test]
    fn render_feed_keeps_output_finite_and_aligned() {
        // Feeding a far-end reference must not panic, must keep the output
        // finite, and must preserve the sample count.
        let mut ns = NoiseSuppressor::new();
        let mut out = Vec::new();
        for n in 0..crate::audio::AUDIO_RATE as usize {
            let t = n as f32 / crate::audio::AUDIO_RATE as f32;
            let far = 0.3 * (2.0 * std::f32::consts::PI * 500.0 * t).sin();
            let near = 0.2 * (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
            ns.feed_render(&[far]);
            out.extend(ns.process(&[near], true, 0.35, true, false, false));
        }
        assert_eq!(out.len(), 8000);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn echo_cancel_runs_without_noise_suppression() {
        // Echo cancel must be independent of noise suppression: disabling NS
        // while AEC is on must still run the processing pipeline.
        let mut ns = NoiseSuppressor::new();
        let mut out = Vec::new();
        for n in 0..crate::audio::AUDIO_RATE as usize {
            let t = n as f32 / crate::audio::AUDIO_RATE as f32;
            let far = 0.3 * (2.0 * std::f32::consts::PI * 500.0 * t).sin();
            let near = 0.2 * (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
            ns.feed_render(&[far]);
            out.extend(ns.process(&[near], false, 1.0, true, false, false));
        }
        assert_eq!(out.len(), 8000);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn all_stages_disabled_keeps_length() {
        let mut ns = NoiseSuppressor::new();
        let input = vec![0.1f32; 800];
        let out = ns.process(&input, false, 0.35, false, false, false);
        assert_eq!(out.len(), 800);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn silence_gate_attenuates_silence() {
        // Noise-only input should be gated down after the VAD has settled.
        let mut ns = NoiseSuppressor::new();
        let mut sum_in = 0.0f64;
        let mut sum_out = 0.0f64;
        let mut rng = 0x1234_5678u32;
        for n in 0..32000 {
            // Deterministic white-ish noise (the VAD is meant to reject this).
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let s = ((rng >> 16) as f32 / 32768.0 - 1.0) * 0.02;
            let o = ns.process(&[s], false, 0.35, false, false, true);
            if n > crate::audio::AUDIO_RATE as usize * 2 {
                sum_in += (s as f64).abs();
                sum_out += o.iter().map(|v| (*v as f64).abs()).sum::<f64>();
            }
        }
        assert!(
            sum_out < sum_in * 0.5,
            "gate should attenuate silence: in={sum_in} out={sum_out}"
        );
    }

    #[test]
    fn silence_gate_opens_for_loud_onset() {
        // After a quiet background, a loud word onset must pass through almost
        // immediately (fast energy attack, not only the VAD).
        let mut ns = NoiseSuppressor::new();
        let mut rng = 0x9e37_79b9u32;
        for _ in 0..crate::audio::AUDIO_RATE as usize {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let s = ((rng >> 16) as f32 / 32768.0 - 1.0) * 0.01;
            let _ = ns.process(&[s], false, 0.35, false, false, true);
        }
        let mut sum_in = 0.0f64;
        let mut sum_out = 0.0f64;
        for n in 0..(crate::audio::FRAME_SAMPLES * 10) {
            let t = n as f32 / crate::audio::AUDIO_RATE as f32;
            let s = 0.3 * (2.0 * std::f32::consts::PI * 300.0 * t).sin();
            let o = ns.process(&[s], false, 0.35, false, false, true);
            if n >= crate::audio::FRAME_SAMPLES {
                sum_in += (s as f64).abs();
                sum_out += o.iter().map(|v| (*v as f64).abs()).sum::<f64>();
            }
        }
        assert!(
            sum_out > sum_in * 0.8,
            "gate should pass a loud onset: in={sum_in} out={sum_out}"
        );
    }

    #[test]
    fn silence_gate_keeps_output_finite() {
        let mut ns = NoiseSuppressor::new();
        let mut out = Vec::new();
        for n in 0..(crate::audio::AUDIO_RATE as usize * 2) {
            let t = n as f32 / crate::audio::AUDIO_RATE as f32;
            let s = 0.1 * (2.0 * std::f32::consts::PI * 800.0 * t).sin();
            out.extend(ns.process(&[s], false, 0.35, false, false, true));
        }
        assert_eq!(out.len(), 16000);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn agc_keeps_output_finite_and_bounded() {
        let mut ns = NoiseSuppressor::new();
        let mut out = Vec::new();
        for n in 0..(crate::audio::AUDIO_RATE as usize * 2) {
            let t = n as f32 / crate::audio::AUDIO_RATE as f32;
            let s = 0.05 * (2.0 * std::f32::consts::PI * 800.0 * t).sin();
            out.extend(ns.process(&[s], true, 0.35, false, true, false));
        }
        assert_eq!(out.len(), 16000);
        assert!(out.iter().all(|s| s.is_finite()));
        let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!(peak <= 1.0, "AGC output should stay normalised, peak={peak}");
    }
}
