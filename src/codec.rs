//! G.711 A-law (PCMA) codec.

const SEG_END: [i32; 8] = [0x1F, 0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF];

fn search(val: i32, table: &[i32], size: usize) -> usize {
    for i in 0..size {
        if val <= table[i] {
            return i;
        }
    }
    size - 1
}

pub fn pcm_to_alaw(sample: i16) -> u8 {
    let mut s = sample as i32;
    s >>= 3; // 13-bit
    let sign = if s >= 0 { 0x80 } else { 0x00 };
    if s < 0 {
        s = -s;
    }
    if s > 0xFFF {
        s = 0xFFF;
    }
    let seg = search(s, &SEG_END, 8);
    let sample_abs = if sample < 0 { -(sample as i32) } else { sample as i32 };
    let mantissa = if seg == 0 {
        (sample_abs >> 4) & 0x0F
    } else {
        (sample_abs >> (seg + 3)) & 0x0F
    };
    let compressed = ((seg as i32) << 4) | mantissa;
    (compressed as u8) ^ (if sign == 0x80 { 0xD5 } else { 0x55 } as u8)
    // sign bit handling: standard XOR mask depends on sign. If positive mask 0xD5, negative 0x55.
}

pub fn alaw_to_pcm(alaw: u8) -> i16 {
    // determine sign via mask? We'll infer: standard decode uses (a & 0x80). But our encode XORs with mask that includes sign bit 0x80? 
    // In standard, compressed byte has sign bit (bit7) = 1 for positive. Our XOR with 0xD5 (11010101) flips bit7? 0xD5 has bit7=1, so positive sample becomes compressed^0xD5, which has bit7 = 1^1=0? That's wrong. 
    // Let's instead not XOR sign into mask; use standard: sign bit in compressed = 1 for positive, XOR whole byte with 0x55 (for positive?) Hmm.
    // Standard encode: aval = (seg<<4)|mantissa; return aval ^ mask, where mask = 0xD5 if positive else 0x55. mask has bit7=1 for pos, 0 for neg. So positive: bit7 of result = 1^1=0? Wait aval bit7 = seg's bit3. For seg<8, seg<<4 has bit7 = seg's bit3 (seg 8? no seg max7 => bit7=0). So aval bit7=0 always! Then XOR mask bit7: positive mask 0xD5 bit7=1 => result bit7=1. Negative mask 0x55 bit7=0 => result bit7=0. Good. So sign bit in final byte = 1 for positive. Great.
    let a = alaw;
    // reverse sign mask: we don't know sign yet, but mask's lower bits also XOR. Standard decode XORs with 0x55 first then checks bit7? Actually common decode: a_val ^= 0x55; then sign = a_val & 0x80. But that works because for positive original, final = aval ^ 0xD5; XOR 0x55 => aval ^ 0x80; bit7 = 0^1=1 (since aval bit7=0) for positive? Wait aval bit7=0, so aval^0x80 bit7=1. Good. For negative, final=aval^0x55; XOR0x55 => aval; bit7=0. Good. So decode XOR with 0x55 works.
    let a = alaw ^ 0x55;
    let seg = ((a & 0x70) >> 4) as usize;
    let t = (a & 0x0F) as i32;
    let base = if seg == 0 { 0 } else { 1 << (seg + 4) };
    let interval = if seg == 0 { 2 } else { 1 << seg };
    let val = base + (t * interval) + (interval / 2); // midpoint
    // Actually quantization midpoint: t*interval + interval/2. Standard decode uses (t+0x10)<<... which implies base handling. Let's use standard decode formula instead to be consistent with common.
    let val = if seg > 0 {
        (t + 0x10) << (seg + 3)
    } else {
        (t << 4) + 8
    };
    let val = if (alaw & 0x80) != 0 { val } else { -val };
    // scale back from 13-bit to 16-bit: standard decode returns 13-bit<<3? The formula (t+0x10)<<(seg+3) already yields up to ~32760 for seg7, which is 16-bit. Good. No extra shift.
    val as i16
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
        let mut pcm = [0i16; 160];
        for i in 0..160 {
            pcm[i] = (i as i16) * 200 - 16000;
        }
        let mut alaw = [0u8; 160];
        encode_pcm_to_alaw(&pcm, &mut alaw);
        let mut out = [0i16; 160];
        decode_alaw_to_pcm(&alaw, &mut out);
        for i in 0..160 {
            assert!((out[i] - pcm[i]).abs() < 1024);
        }
    }

    #[test]
    fn all_bytes_decode() {
        for b in 0u8..=255 {
            let _ = alaw_to_pcm(b);
        }
    }
}
