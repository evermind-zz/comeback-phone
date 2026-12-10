//! G.711 A-law (PCMA) codec.
//!
//! Implements the standard Sun/ITU-T conversion. This is bit-identical to
//! libre's table-based `g711_pcm2alaw`/`g711_alaw2pcm`, which Baresip uses in
//! its `g711` module (verified over all 65536 encode inputs and all 256 decode
//! bytes). The server side calls those libre routines directly; the dialer
//! keeps this Rust version so it stays a self-contained crate.

const SEG_END: [i32; 8] = [0x1F, 0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF];
const QUANT_MASK: i32 = 0x0F;
const SIGN_BIT: u8 = 0x80;
const ALAW_XOR: u8 = 0x55;
const POS_SIGN_MASK: u8 = 0xD5;
const NEG_SIGN_MASK: u8 = 0x55;

fn search(val: i32, table: &[i32], size: usize) -> usize {
    for (i, &end) in table.iter().take(size).enumerate() {
        if val <= end {
            return i;
        }
    }
    size - 1
}

pub fn pcm_to_alaw(sample: i16) -> u8 {
    let mut pcm = (sample as i32) >> 3;
    let mask = if pcm >= 0 {
        POS_SIGN_MASK
    } else {
        pcm = -pcm - 1;
        NEG_SIGN_MASK
    };
    let seg = search(pcm, &SEG_END, SEG_END.len());
    if seg >= SEG_END.len() {
        return 0x7F ^ mask;
    }
    let mut aval = ((seg as i32) << 4) as u8;
    let mantissa = if seg < 2 {
        (pcm >> 1) & QUANT_MASK
    } else {
        (pcm >> seg) & QUANT_MASK
    };
    aval |= mantissa as u8;
    aval ^ mask
}

pub fn alaw_to_pcm(alaw: u8) -> i16 {
    let a = alaw ^ ALAW_XOR;
    let t = (a & QUANT_MASK as u8) as i32;
    let seg = ((a & 0x70) >> 4) as i32;
    let mut val = (t << 4) + 0x108;
    if seg > 0 {
        val <<= seg - 1;
    } else {
        val = (t << 4) + 8;
    }
    if (alaw & SIGN_BIT) != 0 {
        val as i16
    } else {
        (-val) as i16
    }
}

pub fn encode_pcm_to_alaw(pcm: &[i16], out: &mut [u8]) {
    let n = pcm.len().min(out.len());
    for i in 0..n {
        out[i] = pcm_to_alaw(pcm[i]);
    }
}

pub fn decode_alaw_to_pcm(alaw: &[u8], out: &mut [i16]) {
    let n = alaw.len().min(out.len());
    for i in 0..n {
        out[i] = alaw_to_pcm(alaw[i]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_zero() {
        let b = pcm_to_alaw(0);
        let s = alaw_to_pcm(b);
        assert!(s.abs() < 64, "got {}", s);
    }

    #[test]
    fn roundtrip_symmetry() {
        for v in [-1000i16, -100, 0, 100, 1000, 30000, -30000] {
            let b = pcm_to_alaw(v);
            let s = alaw_to_pcm(b);
            assert!((s - v).abs() < 1024, "v={} got={}", v, s);
        }
    }

    #[test]
    fn encode_decode_consistency() {
        let mut pcm = [0i16; crate::crypto::AUDIO_PAYLOAD];
        for (i, sample) in pcm.iter_mut().enumerate() {
            *sample = (i as i16) * 200 - 16000;
        }
        let mut alaw = [0u8; crate::crypto::AUDIO_PAYLOAD];
        encode_pcm_to_alaw(&pcm, &mut alaw);
        let mut out = [0i16; crate::crypto::AUDIO_PAYLOAD];
        decode_alaw_to_pcm(&alaw, &mut out);
        for (decoded, original) in out.iter().zip(pcm.iter()) {
            assert!((decoded - original).abs() < 1024);
        }
    }

    #[test]
    fn all_bytes_decode() {
        for b in 0u8..=255 {
            let _ = alaw_to_pcm(b);
        }
    }

    #[test]
    fn standard_reference_vectors() {
        // Sun/ITU-T reference points.
        assert_eq!(pcm_to_alaw(0), 0xD5);
        assert_eq!(alaw_to_pcm(0xD5), 8);
        assert_eq!(alaw_to_pcm(0x55), -8);
        assert_eq!(alaw_to_pcm(0x00), -5504);
        assert_eq!(alaw_to_pcm(0x80), 5504);
        for v in [264i16, -264] {
            assert_eq!(alaw_to_pcm(pcm_to_alaw(v)), v, "v={v}");
        }
        for v in [2640i16, 10000, -2640, -10000] {
            let back = alaw_to_pcm(pcm_to_alaw(v));
            assert!((back - v).abs() <= 64, "v={v} back={back}");
        }
    }
}
