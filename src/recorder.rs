//! Minimal WAV writer for recording received (speaker) audio to disk.
//!
//! Writes 16-bit little-endian PCM. The header is written up front with a zero
//! data length and patched on [`WavRecorder::finish`] so the file is always a
//! valid WAV even if the process is asked to stop mid-stream.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// A recorder that can be shared between the audio playback thread and the
/// driver, so the driver can finalize (patch the WAV header + flush) at the end
/// of a test regardless of how the audio stream is torn down.
pub type SharedRecorder = Arc<Mutex<Option<WavRecorder>>>;

const WAV_FMT_CHUNK_SIZE: u32 = 16;
const WAV_BITS_PER_SAMPLE: u16 = 16;
const WAV_RIFF_OVERHEAD: u32 = 36;
/// One 20 ms mono block at 8 kHz; the audio path writes this many samples at
/// a time.
const SCRATCH_SAMPLES: usize = crate::crypto::AUDIO_PAYLOAD;
#[cfg(test)]
const WAV_HEADER_BYTES: u32 = WAV_RIFF_OVERHEAD + 8;

pub fn shared(rec: WavRecorder) -> SharedRecorder {
    Arc::new(Mutex::new(Some(rec)))
}

/// Lock the shared recorder and append samples. No-op if already finalized.
pub fn write_shared(shared: &SharedRecorder, samples: &[i16]) {
    if let Ok(mut guard) = shared.lock()
        && let Some(rec) = guard.as_mut() {
            let _ = rec.write_samples(samples);
        }
}

/// Finalize the recording (flush + patch header). Returns bytes written.
pub fn finish_shared(shared: &SharedRecorder) -> Option<u32> {
    let mut guard = shared.lock().ok()?;
    let rec = guard.take()?;
    let bytes = rec.bytes_written();
    match rec.finish() {
        Ok(_) => Some(bytes),
        Err(e) => {
            tracing::error!("recorder: finish failed: {}", e);
            Some(bytes)
        }
    }
}

pub struct WavRecorder {
    w: BufWriter<File>,
    data_bytes: u32,
    sample_rate: u32,
    channels: u16,
    scratch: Vec<u8>,
    error_reported: bool,
}

impl WavRecorder {
    /// Create a new mono/stereo 16-bit WAV recorder.
    pub fn create(path: &Path, sample_rate: u32, channels: u16) -> std::io::Result<Self> {
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::OpenOptionsExt;
            // Call recordings are sensitive; do not inherit the umask.
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)?
        };
        #[cfg(not(unix))]
        let file = File::create(path)?;
        let mut w = BufWriter::new(file);
        write_header(&mut w, 0, sample_rate, channels, WAV_BITS_PER_SAMPLE)?;
        Ok(Self {
            w,
            data_bytes: 0,
            sample_rate,
            channels,
            scratch: Vec::with_capacity(SCRATCH_SAMPLES * 2),
            error_reported: false,
        })
    }

    /// Append interleaved i16 samples.
    pub fn write_samples(&mut self, samples: &[i16]) -> std::io::Result<()> {
        // Reuse the scratch buffer: the recorder thread calls this for every
        // 20 ms block, so a fresh Vec per block would be steady-state churn.
        self.scratch.clear();
        self.scratch.reserve(samples.len() * 2);
        for s in samples {
            self.scratch.extend_from_slice(&s.to_le_bytes());
        }
        if let Err(e) = self.w.write_all(&self.scratch) {
            if !self.error_reported {
                tracing::error!("recorder: write failed: {}", e);
                self.error_reported = true;
            }
            return Err(e);
        }
        let written = u32::try_from(self.scratch.len()).unwrap_or(u32::MAX);
        self.data_bytes = self.data_bytes.saturating_add(written);
        Ok(())
    }

    pub fn bytes_written(&self) -> u32 {
        self.data_bytes
    }

    /// Flush data and patch the header with the final sizes.
    pub fn finish(mut self) -> std::io::Result<()> {
        self.w.flush()?;
        let mut f = self.w.into_inner().map_err(|e| e.into_error())?;
        f.seek(SeekFrom::Start(0))?;
        let mut w = BufWriter::new(f);
        write_header(
            &mut w,
            self.data_bytes,
            self.sample_rate,
            self.channels,
            WAV_BITS_PER_SAMPLE,
        )?;
        w.flush()?;
        Ok(())
    }
}

fn write_header<W: Write>(
    w: &mut W,
    data_bytes: u32,
    sample_rate: u32,
    channels: u16,
    bits: u16,
) -> std::io::Result<()> {
    let block_align = channels * bits / 8;
    let byte_rate = sample_rate * block_align as u32;
    let riff_size = WAV_RIFF_OVERHEAD.saturating_add(data_bytes);

    w.write_all(b"RIFF")?;
    w.write_all(&riff_size.to_le_bytes())?;
    w.write_all(b"WAVE")?;

    w.write_all(b"fmt ")?;
    w.write_all(&WAV_FMT_CHUNK_SIZE.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?; // PCM
    w.write_all(&channels.to_le_bytes())?;
    w.write_all(&sample_rate.to_le_bytes())?;
    w.write_all(&byte_rate.to_le_bytes())?;
    w.write_all(&block_align.to_le_bytes())?;
    w.write_all(&bits.to_le_bytes())?;

    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_wav() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("wavtest-{}.wav", std::process::id()));
        {
            let mut r = WavRecorder::create(&path, crate::audio::AUDIO_RATE, 1).unwrap();
            r.write_samples(&[0i16, 100, -100, 32767, -32768]).unwrap();
            r.finish().unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        // 44 byte header + 5 samples * 2 bytes
        assert_eq!(bytes.len() as u32, WAV_HEADER_BYTES + 10);
        let data_len = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
        assert_eq!(data_len, 10);
        let _ = std::fs::remove_file(&path);
    }

    /// Recordings are always 8 kHz / mono / 16-bit PCM. Assert every header
    /// field so a future change cannot silently emit a mislabelled WAV (which
    /// makes some players render the audio at the wrong speed).
    #[test]
    fn header_is_8k_mono_16bit() {
        let path = std::env::temp_dir().join(format!("wavhdr-{}.wav", std::process::id()));
        {
            let mut r = WavRecorder::create(&path, crate::audio::AUDIO_RATE, 1).unwrap();
            r.write_samples(&[1i16, 2, 3]).unwrap();
            r.finish().unwrap();
        }
        let b = std::fs::read(&path).unwrap();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(&b[8..12], b"WAVE");
        assert_eq!(&b[12..16], b"fmt ");
        assert_eq!(
            u32::from_le_bytes(b[16..20].try_into().unwrap()),
            WAV_FMT_CHUNK_SIZE
        );
        assert_eq!(u16::from_le_bytes(b[20..22].try_into().unwrap()), 1); // PCM
        assert_eq!(u16::from_le_bytes(b[22..24].try_into().unwrap()), 1); // mono
        assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), 8000);
        assert_eq!(u32::from_le_bytes(b[28..32].try_into().unwrap()), 16000);
        assert_eq!(u16::from_le_bytes(b[32..34].try_into().unwrap()), 2);
        assert_eq!(
            u16::from_le_bytes(b[34..36].try_into().unwrap()),
            WAV_BITS_PER_SAMPLE
        );
        assert_eq!(&b[36..40], b"data");
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 6);
        assert_eq!(
            u32::from_le_bytes(b[4..8].try_into().unwrap()),
            WAV_RIFF_OVERHEAD + 6
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Finalizing a recorder that never received samples must still produce a
    /// structurally valid (empty) WAV, not a truncated header.
    #[test]
    fn zero_samples_finish_is_valid_wav() {
        let path = std::env::temp_dir().join(format!("wavempty-{}.wav", std::process::id()));
        {
            let r = WavRecorder::create(&path, crate::audio::AUDIO_RATE, 1).unwrap();
            r.finish().unwrap();
        }
        let b = std::fs::read(&path).unwrap();
        assert_eq!(b.len() as u32, WAV_HEADER_BYTES);
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(&b[36..40], b"data");
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(b[4..8].try_into().unwrap()),
            WAV_RIFF_OVERHEAD
        );
        let _ = std::fs::remove_file(&path);
    }
}
