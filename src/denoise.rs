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

use sonora::config::{EchoCanceller, HighPassFilter, NoiseSuppression, NoiseSuppressionLevel};
use sonora::{AudioProcessing, Config, StreamConfig};
use std::collections::VecDeque;

/// One WebRTC processing frame: 10 ms at 8 kHz.
const FRAME: usize = 80;

pub struct NoiseSuppressor {
    apm: AudioProcessing,
    in_buf: VecDeque<f32>,
    out_buf: VecDeque<f32>,
    render_buf: VecDeque<f32>,
    level: NoiseSuppressionLevel,
    echo_cancel: bool,
}

impl NoiseSuppressor {
    pub fn new() -> Self {
        Self::with_level(NoiseSuppressionLevel::Moderate)
    }

    pub fn with_level(level: NoiseSuppressionLevel) -> Self {
        Self {
            apm: build_engine(level),
            in_buf: VecDeque::with_capacity(FRAME * 4),
            out_buf: VecDeque::with_capacity(FRAME * 4),
            render_buf: VecDeque::with_capacity(FRAME * 4),
            level,
            echo_cancel: true,
        }
    }

    /// Enable/disable the acoustic echo canceller. The engine is built with
    /// AEC enabled; when disabled we simply stop feeding it the far-end
    /// (render) reference, so no echo path is estimated or subtracted.
    pub fn set_echo_cancel(&mut self, enabled: bool) {
        self.echo_cancel = enabled;
        if !enabled {
            self.render_buf.clear();
        }
    }

    fn set_level(&mut self, level: NoiseSuppressionLevel) {
        if level == self.level {
            return;
        }
        self.level = level;
        self.apm.apply_config(engine_config(level));
    }

    /// Feed the far-end (speaker / playback) signal as the AEC reference.
    /// Mono 8 kHz samples, in arrival order.
    pub fn feed_render(&mut self, input: &[f32]) {
        if !self.echo_cancel {
            return;
        }
        self.render_buf.extend(input.iter().copied());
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

    /// Feed mono 8 kHz capture samples; return the denoised, echo-cancelled
    /// samples that are ready. `strength` in 0.0..=1.0 selects the suppression
    /// level.
    pub fn process(&mut self, input: &[f32], strength: f32) -> Vec<f32> {
        self.set_level(level_from_strength(strength));
        self.in_buf.extend(input.iter().copied());

        while self.in_buf.len() >= FRAME {
            let mut frame = [0.0f32; FRAME];
            for s in frame.iter_mut() {
                *s = self.in_buf.pop_front().unwrap();
            }
            let mut out = [0.0f32; FRAME];
            let src: [&[f32]; 1] = [&frame[..]];
            let mut dest: [&mut [f32]; 1] = [&mut out[..]];
            if self.apm.process_capture_f32(&src, &mut dest).is_err() {
                // On any processing error, pass the input through untouched
                // rather than dropping audio.
                out = frame;
            }
            self.out_buf.extend(out.iter().copied());
        }

        self.out_buf.drain(..).collect()
    }
}

impl Default for NoiseSuppressor {
    fn default() -> Self {
        Self::new()
    }
}

/// Map the UI strength slider to one of WebRTC's four suppression levels.
fn level_from_strength(strength: f32) -> NoiseSuppressionLevel {
    match strength.clamp(0.0, 1.0) {
        s if s < 0.2 => NoiseSuppressionLevel::Low,
        s if s < 0.45 => NoiseSuppressionLevel::Moderate,
        s if s < 0.75 => NoiseSuppressionLevel::High,
        _ => NoiseSuppressionLevel::VeryHigh,
    }
}

fn engine_config(level: NoiseSuppressionLevel) -> Config {
    Config {
        high_pass_filter: Some(HighPassFilter::default()),
        echo_canceller: Some(EchoCanceller::default()),
        noise_suppression: Some(NoiseSuppression {
            level,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn build_engine(level: NoiseSuppressionLevel) -> AudioProcessing {
    let stream = StreamConfig::new(8000, 1);
    AudioProcessing::builder()
        .config(engine_config(level))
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
        let input = vec![0.1f32; 8000];
        let out = ns.process(&input, 1.0);
        // Output is emitted in whole 80-sample frames.
        assert_eq!(out.len(), 8000);
    }

    #[test]
    fn output_stays_finite() {
        let mut ns = NoiseSuppressor::with_level(NoiseSuppressionLevel::High);
        let mut out = Vec::new();
        for n in 0..16000 {
            let t = n as f32 / 8000.0;
            let noise = 0.02 * (2.0 * std::f32::consts::PI * 300.0 * t).sin();
            let speech = if (0.5..1.5).contains(&t) {
                0.4 * (2.0 * std::f32::consts::PI * 1200.0 * t).sin()
            } else {
                0.0
            };
            out.extend(ns.process(&[noise + speech], 1.0));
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
            let t = n as f32 / 8000.0;
            let s = 0.05 * (2.0 * std::f32::consts::PI * 200.0 * t).sin();
            let o = ns.process(&[s], 1.0);
            if n > 16000 {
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
        for n in 0..8000 {
            let t = n as f32 / 8000.0;
            let far = 0.3 * (2.0 * std::f32::consts::PI * 500.0 * t).sin();
            let near = 0.2 * (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
            ns.feed_render(&[far]);
            out.extend(ns.process(&[near], 0.35));
        }
        assert_eq!(out.len(), 8000);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn disabled_echo_cancel_ignores_render() {
        let mut ns = NoiseSuppressor::new();
        ns.set_echo_cancel(false);
        ns.feed_render(&[0.5f32; 800]);
        // Should simply pass through capture without panicking.
        let out = ns.process(&[0.1f32; 800], 0.0);
        assert_eq!(out.len(), 800);
    }
}
