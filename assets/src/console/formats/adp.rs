//! Music as `ok_br3_converter` exports it (`.adp`, engine addition: the PS2 game's streamed tracks): SPU ADPCM per
//! channel, decoded by the sound banks' decoder (`vab::decode_adpcm`) into `Music`.
//!
//! Version 1: `b"OKBADP\0"`, u8 version 1, u32 LE sample rate, u16 LE channels (1 or 2), u16 0, u32 LE frames N,
//! u32 LE loop start frame (`u32::MAX`: none), 24 bytes; then each channel's `ceil(N / 28)` 16-byte blocks in turn,
//! its last block flagged end.

use super::music::Music;

pub const MAGIC: &[u8; 7] = b"OKBADP\0";
pub const HEADER: usize = 24;

/// A `.adp` file → interleaved stereo (a mono file's samples doubled); Err on a damaged header or a short body.
pub fn decode(bytes: &[u8]) -> Result<Music, String> {
    if bytes.len() < HEADER || !bytes.starts_with(MAGIC) {
        return Err("not a .adp file".into());
    }
    let u16_at = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    let (version, rate, channels, frames) = (bytes[7], u32_at(8), u16_at(12) as usize, u32_at(16) as usize);
    if version != 1 {
        return Err(format!(".adp version {version} (this build reads 1)"));
    }
    if !(1..=2).contains(&channels) || !(8000..=96_000).contains(&rate) {
        return Err(format!(".adp: {channels} channels at {rate} Hz"));
    }
    let per = frames.div_ceil(28) * 16;
    let body = &bytes[HEADER..];
    if body.len() < per * channels {
        return Err(format!(".adp: {} bytes of blocks, the header says {}", body.len(), per * channels));
    }
    let ch: Vec<Vec<i16>> = (0..channels)
        .map(|c| {
            let mut pcm = super::vab::decode_adpcm(&body[c * per..(c + 1) * per]).pcm;
            pcm.resize(frames, 0);
            pcm
        })
        .collect();
    let pcm = match ch.as_slice() {
        [l, r] => l.iter().zip(r).flat_map(|(&a, &b)| [a, b]).collect(),
        [m] => m.iter().flat_map(|&s| [s, s]).collect(),
        _ => unreachable!("1 or 2 channels"),
    };
    Ok(Music { pcm, rate })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(rate: u32, channels: u16, frames: u32) -> Vec<u8> {
        let mut h = MAGIC.to_vec();
        h.push(1);
        h.extend(rate.to_le_bytes());
        h.extend(channels.to_le_bytes());
        h.extend(0u16.to_le_bytes());
        h.extend(frames.to_le_bytes());
        h.extend(u32::MAX.to_le_bytes());
        h
    }

    #[test]
    fn silence_decodes_to_its_frames() {
        // 30 frames: 2 blocks per channel, the last flagged end
        let mut f = header(48_000, 2, 30);
        for _ in 0..2 {
            f.extend([0u8; 16]);
            let mut last = [0u8; 16];
            last[1] = 1;
            f.extend(last);
        }
        let m = decode(&f).unwrap();
        assert_eq!((m.rate, m.pcm.len()), (48_000, 60));
        assert!(m.pcm.iter().all(|&s| s == 0));
    }

    #[test]
    fn damaged_files_are_refused() {
        assert!(decode(b"OKBADP").is_err());
        assert!(decode(&header(48_000, 2, 30)).is_err(), "no blocks");
        assert!(decode(&header(48_000, 3, 0)).is_err());
        let mut v2 = header(48_000, 2, 0);
        v2[7] = 2;
        assert!(decode(&v2).is_err());
    }
}
