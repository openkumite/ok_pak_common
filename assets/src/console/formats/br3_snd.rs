//! The PS2 game's sound effect banks (`SE\<dir>\<name>.CFG` + `.WFP`, engine addition): what its IOP sound driver
//! keeps of a bank once it is loaded, for the engine's mixer.
//!
//! State: none
//!
//! `.CFG`: a container of 16-byte-headed chunks (tag stored byte-reversed: `_GFC` "CFG_", `SFFO` "OFFS", `EVAW` "WAVE",
//! `__ES` "SE__", `DHVW` "WVHD", `MMOC` "COMM", `EROC` "CORE"; then u32 version, u32 size, u32 0). The OFFS chunk at
//! 0x10 lists the chunks' file offsets from its +0x10 (0 when absent): [0] CORE, [1] WAVE, [3] SE__, [4] WVHD,
//! [9] COMM. The driver's reader (`cfgReadFile`, IOP module SSM 0x23b0) takes from them:
//! - SE__ (offsets from the chunk): +0x10 u32 the entry table's offset, +0x14 i16 the entry count, +0x20 i8 the
//!   bank's volume. Entry n (offset table[n], negative: none): +0 u32 flags (1 a fixed voice, 2 reverb), +4 i8
//!   priority, +8 / +0xc u32 the voice masks of the two SPU cores, +0x11 i8 wave set (bit 7: the bank's own sets,
//!   from its first), +0x12 program, +0x13 split block, +0x14 i8 volume, +0x15 i8 pan, +0x16 i16 pitch (cents).
//! - WVHD: a Sony "SCEI" HD bank at +0x10 (Vers, Head, Prog, Sset, Smpl, Vagi); the `.WFP` is its BD (SPU ADPCM).
//!   A request's sample, as `seEntryJob` (SSM 0xb6b8) finds it: the program's split block (+0x24 + split x 0x14,
//!   u16 sample set), the set's first sample (+4 u16), the sample (+0 u16 VAG, +0xb centre note, +0xc fine, +0xd
//!   i8 pan, +0x10 i8 volume, +0x12 ADSR1, +0x14 ADSR2), the VAG (+0 u32 BD offset, +4 u16 rate, +6 loop).
//! - COMM (only in the first bank, slot 0): per bank slot i (0..4) at +0x10 + 12 i: u32 SPU size, u32 SPU address,
//!   u8 first wave set, u8 voice shift; +0x58 u8 the effects' volume.

use super::vab::{decode_adpcm, Sample};
use std::collections::BTreeMap;
use std::sync::Arc;

/// A request's sound: the sample and how the driver plays it (`seEntryJob`'s copies into the voice).
#[derive(Clone)]
pub struct SeSound {
    pub sample: Arc<Sample>,
    /// the VAG's rate (Hz)
    pub rate: u16,
    /// the sample's centre note and fine tune (1/128 semitone)
    pub center: u8,
    pub fine: u8,
    /// the sample's pan (signed: negative inverts the right channel) and volume
    pub pan: i8,
    pub volume: i8,
    pub adsr1: u16,
    pub adsr2: u16,
}

/// A sound effect entry of the bank.
#[derive(Clone)]
pub struct SeEntry {
    pub flags: u32,
    pub priority: i8,
    /// the voices it may take: core 0 (voices 0..23), core 1 (24..47), before the bank's shift
    pub masks: [u32; 2],
    /// the fixed voice's number (flags bit 0)
    pub fixed: i8,
    pub volume: i8,
    pub pan: i8,
    pub pitch: i16,
    /// None when its program, sample set or sample is missing from the bank
    pub sound: Option<SeSound>,
}

/// The bank slots' layout (COMM, the first bank's): per slot its first wave set and voice shift.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub wave_base: [u8; 5],
    pub voice_shift: [u8; 5],
    /// the effects' volume (`cfgReadFile` 0x2c10; 0x7f without a COMM chunk)
    pub volume: u8,
}

/// A loaded bank.
pub struct SeBank {
    /// by sound number
    pub entries: Vec<Option<SeEntry>>,
    /// the bank's volume (SE__ +0x20)
    pub volume: i8,
    /// the COMM chunk (the first bank's)
    pub layout: Option<Layout>,
}

fn u8_at(d: &[u8], o: usize) -> Result<u8, String> {
    d.get(o).copied().ok_or_else(|| format!("short bank at {o:#x}"))
}

fn u16_at(d: &[u8], o: usize) -> Result<u16, String> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(|| format!("short bank at {o:#x}"))
}

fn u32_at(d: &[u8], o: usize) -> Result<u32, String> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| format!("short bank at {o:#x}"))
}

/// The HD bank's chunk `tag` (its Head's offset at `head_field`), checked: its start.
fn hd_chunk(hd: &[u8], head_field: usize, tag: &[u8; 8]) -> Result<usize, String> {
    let at = u32_at(hd, 0x10 + head_field)? as usize;
    if hd.get(at..at + 8) != Some(tag) {
        return Err(format!("HD chunk {} not at {at:#x}", String::from_utf8_lossy(tag)));
    }
    Ok(at)
}

/// Record `i` of an HD chunk at `c` (+0xc its last index, +0x10 the records' offsets from it): its offset, None when
/// out of range or absent.
fn hd_record(hd: &[u8], c: usize, i: usize) -> Result<Option<usize>, String> {
    if i > u32_at(hd, c + 0xc)? as usize {
        return Ok(None);
    }
    let o = u32_at(hd, c + 0x10 + 4 * i)?;
    Ok((o != u32::MAX).then_some(c + o as usize))
}

impl SeBank {
    /// The bank from its `.CFG` and `.WFP` bytes.
    pub fn parse(cfg: &[u8], wfp: &[u8]) -> Result<SeBank, String> {
        if cfg.get(0..4) != Some(b"_GFC") || cfg.get(0x10..0x14) != Some(b"SFFO") {
            return Err("not a sound bank (.CFG)".into());
        }
        let chunk = |k: usize| -> Result<Option<usize>, String> {
            let o = u32_at(cfg, 0x20 + 4 * k)? as usize;
            Ok((o != 0).then_some(o))
        };
        let se = chunk(3)?.ok_or("the bank has no SE__ chunk")?;
        if cfg.get(se..se + 4) != Some(b"__ES") {
            return Err(format!("SE__ chunk not at {se:#x}"));
        }
        let table = se + u32_at(cfg, se + 0x10)? as usize;
        let count = (u16_at(cfg, se + 0x14)? as i16).max(0) as usize;
        let volume = u8_at(cfg, se + 0x20)? as i8;
        let hd = match chunk(4)? {
            Some(w) if cfg.get(w + 0x10..w + 0x18) == Some(b"IECSsreV") => Some(&cfg[w + 0x10..]),
            _ => None,
        };
        let mut samples: BTreeMap<usize, Arc<Sample>> = BTreeMap::new();
        let mut entries = Vec::with_capacity(count);
        for n in 0..count {
            let off = u32_at(cfg, table + 4 * n)? as i32;
            if off < 0 {
                entries.push(None);
                continue;
            }
            let e = se + off as usize;
            let wave = u8_at(cfg, e + 0x11)? as i8;
            let sound = match hd {
                // the bank's own (first) wave set: the only kind the game's banks use
                Some(hd) if wave as u8 == 0x80 => Self::sound(hd, wfp, u8_at(cfg, e + 0x12)?, u8_at(cfg, e + 0x13)?, &mut samples)?,
                _ => None,
            };
            entries.push(Some(SeEntry {
                flags: u32_at(cfg, e)?,
                priority: u8_at(cfg, e + 4)? as i8,
                masks: [u32_at(cfg, e + 8)?, u32_at(cfg, e + 0xc)?],
                fixed: u8_at(cfg, e + 0xc)? as i8,
                volume: u8_at(cfg, e + 0x14)? as i8,
                pan: u8_at(cfg, e + 0x15)? as i8,
                pitch: u16_at(cfg, e + 0x16)? as i16,
                sound,
            }));
        }
        let layout = match chunk(9)? {
            Some(c) if cfg.get(c..c + 4) == Some(b"MMOC") => {
                let mut l = Layout { wave_base: [0; 5], voice_shift: [0; 5], volume: u8_at(cfg, c + 0x58)? };
                for i in 0..5 {
                    l.wave_base[i] = u8_at(cfg, c + 0x18 + 12 * i)?;
                    l.voice_shift[i] = u8_at(cfg, c + 0x19 + 12 * i)?;
                }
                Some(l)
            }
            _ => None,
        };
        Ok(SeBank { entries, volume, layout })
    }

    /// Program `prog`'s split block `split`: its sound (`seEntryJob` 0xb938..0xbc0c); None when the bank lacks it.
    fn sound(hd: &[u8], wfp: &[u8], prog: u8, split: u8, samples: &mut BTreeMap<usize, Arc<Sample>>) -> Result<Option<SeSound>, String> {
        let p = hd_chunk(hd, 0x14, b"IECSgorP")?;
        let s = hd_chunk(hd, 0x18, b"IECStesS")?;
        let m = hd_chunk(hd, 0x1c, b"IECSlpmS")?;
        let v = hd_chunk(hd, 0x20, b"IECSigaV")?;
        let Some(pr) = hd_record(hd, p, prog as usize)? else { return Ok(None) };
        let set = u16_at(hd, pr + 0x24 + 0x14 * split as usize)? as usize;
        let Some(sr) = hd_record(hd, s, set)? else { return Ok(None) };
        let Some(mr) = hd_record(hd, m, u16_at(hd, sr + 4)? as usize)? else { return Ok(None) };
        let Some(vr) = hd_record(hd, v, u16_at(hd, mr)? as usize)? else { return Ok(None) };
        let at = u32_at(hd, vr)? as usize;
        if at >= wfp.len() {
            return Ok(None);
        }
        let sample = samples.entry(at).or_insert_with(|| Arc::new(decode_adpcm(&wfp[at..]))).clone();
        Ok(Some(SeSound {
            sample,
            rate: u16_at(hd, vr + 4)?,
            center: u8_at(hd, mr + 0xb)?,
            fine: u8_at(hd, mr + 0xc)?,
            pan: u8_at(hd, mr + 0xd)? as i8,
            volume: u8_at(hd, mr + 0x10)? as i8,
            adsr1: u16_at(hd, mr + 0x12)?,
            adsr2: u16_at(hd, mr + 0x14)?,
        }))
    }
}

#[cfg(any(test, feature = "test-data"))]
pub mod tests {
    #[cfg(test)]
    use super::*;

    fn put16(d: &mut [u8], o: usize, v: u16) {
        d[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn put32(d: &mut [u8], o: usize, v: u32) {
        d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// An HD chunk at `at` in `d`: its magic, a last index of 0 and one record at +0x14.
    fn one_record(d: &mut [u8], at: usize, magic: &[u8; 8]) -> usize {
        d[at..at + 8].copy_from_slice(magic);
        put32(d, at + 0xc, 0);
        put32(d, at + 0x10, 0x14);
        at + 0x14
    }

    /// A bank of two entries (number 0 plays the one sample, number 1 is absent) and a COMM chunk, with a WFP of
    /// two ADPCM blocks (the second flagged end): the bytes of both.
    pub fn synthetic() -> (Vec<u8>, Vec<u8>) {
        let mut c = vec![0u8; 0x400];
        c[0..4].copy_from_slice(b"_GFC");
        c[0x10..0x14].copy_from_slice(b"SFFO");
        // SE__ at 0x80, WVHD at 0x100, COMM at 0x300
        put32(&mut c, 0x20 + 12, 0x80);
        put32(&mut c, 0x20 + 16, 0x100);
        put32(&mut c, 0x20 + 36, 0x300);
        c[0x80..0x84].copy_from_slice(b"__ES");
        put32(&mut c, 0x90, 0x60); // table at 0xe0
        put16(&mut c, 0x94, 2);
        c[0xa0] = 0x7f;
        put32(&mut c, 0xe0, 0x30); // entry 0 at 0xb0
        put32(&mut c, 0xe4, u32::MAX);
        put32(&mut c, 0xb0, 2);
        c[0xb4] = 0x32;
        put32(&mut c, 0xb8, 0xff);
        c[0xc1] = 0x80;
        c[0xc2] = 0; // program 0
        c[0xc3] = 0; // split 0
        c[0xc4] = 0x73;
        c[0xc5] = 0x40;
        put16(&mut c, 0xc6, (-600i16) as u16);
        // the HD at 0x110
        let hd = 0x110;
        c[hd..hd + 8].copy_from_slice(b"IECSsreV");
        c[hd + 0x10..hd + 0x18].copy_from_slice(b"IECSdaeH");
        put32(&mut c, hd + 0x24, 0x40);
        put32(&mut c, hd + 0x28, 0x80);
        put32(&mut c, hd + 0x2c, 0xc0);
        put32(&mut c, hd + 0x30, 0x100);
        let pr = one_record(&mut c, hd + 0x40, b"IECSgorP");
        put16(&mut c, pr + 0x24, 0); // split 0: sample set 0
        let sr = one_record(&mut c, hd + 0x80, b"IECStesS");
        put16(&mut c, sr + 4, 0);
        let mr = one_record(&mut c, hd + 0xc0, b"IECSlpmS");
        put16(&mut c, mr, 0);
        c[mr + 0xb] = 60;
        c[mr + 0xd] = 0x40;
        c[mr + 0x10] = 0x6e;
        put16(&mut c, mr + 0x12, 0x96ff);
        put16(&mut c, mr + 0x14, 0x5fce);
        let vr = one_record(&mut c, hd + 0x100, b"IECSigaV");
        put32(&mut c, vr, 0x10);
        put16(&mut c, vr + 4, 16000);
        c[0x300..0x304].copy_from_slice(b"MMOC");
        for i in 0..5 {
            c[0x318 + 12 * i] = i as u8;
            c[0x319 + 12 * i] = [0, 12, 24, 32, 40][i];
        }
        c[0x358] = 0x7f;
        // WFP: an empty first block (as the game's banks start), then the sample: filter 0, shift 0, nibbles 1
        let mut w = vec![0u8; 0x30];
        w[0x10] = 0x0c;
        for b in &mut w[0x12..0x20] {
            *b = 0x11;
        }
        w[0x21] = 1; // end
        (c, w)
    }

    #[test]
    fn synthetic_bank() {
        let (c, w) = synthetic();
        let b = SeBank::parse(&c, &w).unwrap();
        assert_eq!(b.entries.len(), 2);
        assert!(b.entries[1].is_none());
        let e = b.entries[0].as_ref().unwrap();
        assert_eq!((e.flags, e.priority, e.masks, e.volume, e.pan, e.pitch), (2, 0x32, [0xff, 0], 0x73, 0x40, -600));
        let s = e.sound.as_ref().unwrap();
        assert_eq!((s.rate, s.center, s.fine, s.pan, s.volume, s.adsr1, s.adsr2), (16000, 60, 0, 0x40, 0x6e, 0x96ff, 0x5fce));
        // two blocks: 56 samples, the first block's nibble 1 << (12 - 12) = 1, a constant 1 (filter 0)
        assert_eq!(s.sample.pcm.len(), 56);
        assert_eq!(s.sample.pcm[0], 1);
        assert_eq!(s.sample.looped, None);
        assert_eq!(b.volume, 0x7f);
        let l = b.layout.unwrap();
        assert_eq!(l.wave_base, [0, 1, 2, 3, 4]);
        assert_eq!(l.voice_shift, [0, 12, 24, 32, 40]);
        assert_eq!(l.volume, 0x7f);
    }

    /// Every bank of an install (OKB_BR3_DATA=<install>; skipped without it): parsed, every entry with its sound.
    #[test]
    fn install_banks() {
        let Ok(dir) = std::env::var("OKB_BR3_DATA") else { return };
        let mut n = 0;
        for sub in ["CHR", "CMN", "STG"] {
            let d = std::path::Path::new(&dir).join("game/image00/SE").join(sub);
            for f in std::fs::read_dir(&d).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "CFG")) {
                let b = SeBank::parse(&std::fs::read(&f).unwrap(), &std::fs::read(f.with_extension("WFP")).unwrap()).unwrap();
                assert!(b.entries.iter().flatten().all(|e| e.sound.as_ref().is_some_and(|s| !s.sample.pcm.is_empty())), "{}", f.display());
                n += 1;
            }
        }
        assert_eq!(n, 45);
    }

    #[test]
    fn damaged_banks_are_refused() {
        let (c, w) = synthetic();
        assert!(SeBank::parse(&c[..0x40], &w).is_err());
        assert!(SeBank::parse(b"not a bank", &w).is_err());
        // a sample past the WFP's end: the entry stays, without a sound
        let b = SeBank::parse(&c, &w[..8]).unwrap();
        assert!(b.entries[0].as_ref().unwrap().sound.is_none());
    }
}
