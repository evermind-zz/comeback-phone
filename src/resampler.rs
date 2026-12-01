//! Streaming resamplers built on `rubato`.

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler, Sample};
use std::error::Error;

#[derive(Debug, thiserror::Error)]
pub enum ResampleError {
    #[error("construction error: {0}")]
    Ctor(String),
    #[error("processing error: {0}")]
    Process(String),
}

pub fn downmix_to_mono(input: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return input.to_vec();
    }
    let frames = input.len() / channels;
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut acc = 0.0f32;
        for c in 0..channels {
            acc += input[f * channels + c];
        }
        out.push(acc / channels as f32);
    }
    out
}

pub struct StreamResampler {
    inner: Fft<f32>,
    input_size: usize,
    buf: Vec<f32>,
}

impl StreamResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Result<Self, ResampleError> {
        // FixedSync::Output: chunk_size is output frames. We want ~160 output frames at dst.
        // For down (src>dst), output 160. For up (src<dst), input 160 -> output larger; use FixedSync::Input with chunk_size 160.
        let (fixed, chunk_size) = if src_rate >= dst_rate {
            (FixedSync::Output, 160usize)
        } else {
            (FixedSync::Input, 160usize)
        };
        let inner = Fft::<f32>::new(src_rate as usize, dst_rate as usize, chunk_size, 1, fixed)
            .map_err(|e| ResampleError::Ctor(e.to_string()))?;
        let input_size = if src_rate >= dst_rate {
            // enough input for 160 output
            (160.0 * src_rate as f64 / dst_rate as f64).ceil() as usize
        } else {
            160usize
        };
        Ok(Self {
            inner,
            input_size,
            buf: Vec::with_capacity(input_size * 2),
        })
    }

    pub fn process(&mut self, input: &[f32]) -> Result<Vec<f32>, ResampleError> {
        self.buf.extend_from_slice(input);
        let mut out = Vec::new();
        while self.buf.len() >= self.input_size {
            let chunk: Vec<f32> = self.buf.drain(..self.input_size).collect();
            let adapter = InterleavedSlice::new(&chunk, 1, chunk.len())
                .map_err(|e| ResampleError::Process(e.to_string()))?;
            let produced = self
                .inner
                .process(&adapter, None)
                .map_err(|e| ResampleError::Process(e.to_string()))?;
            out.extend(produced.take_data());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix() {
        let input = [1.0, 2.0, 3.0, 4.0];
        let out = downmix_to_mono(&input, 2);
        assert_eq!(out, vec![1.5, 3.5]);
    }

    #[test]
    fn resample_down() {
        let mut r = StreamResampler::new(48000, 8000).unwrap();
        let input = vec![0.5f32; 960];
        let out = r.process(&input).unwrap();
        assert!(!out.is_empty(), "got {}", out.len());
    }

    #[test]
    fn resample_up() {
        let mut r = StreamResampler::new(8000, 48000).unwrap();
        let input = vec![0.5f32; 160];
        let out = r.process(&input).unwrap();
        assert!(!out.is_empty(), "got {}", out.len());
    }
}
