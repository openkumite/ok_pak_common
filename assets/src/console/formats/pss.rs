//! PSS movies (engine addition): the PS2 game's `STR\*.PSS` files, an MPEG-2 program stream with the video in stream
//! `E0` (MPEG-2 video, `mpeg2`) and the sound in private stream 1 (`BD`), decoded frame by frame for playback.
//!
//! State: none (a movie player's decoder, rebuilt from the file)
//!
//! The program stream is a run of packets, each one a start code `00 00 01 xx`:
//! - `BA` pack header: MPEG-2 (`01` in the top bits of its fifth byte): 14 bytes, then the stuffing count in the
//!   low 3 bits of byte 13; MPEG-1 (`0010`): 12 bytes.
//! - `B9` program end.
//! - any other id (`BB` system header, `BE` padding, `BD`, `C0`..`EF` the elementary streams, ...): a u16 BE length
//!   of the rest of the packet. The streams' packets (not `BC`, `BE`, `BF`, `F0`..`F2`, `F8`, `FF`) start with a PES
//!   header: MPEG-2 (`10` in the top bits of byte 6): flags, then its length in byte 8 and the payload after it;
//!   MPEG-1: `FF` stuffing, an optional STD buffer field (`01..`, 2 bytes), then a PTS (`0010`, 5 bytes), a PTS and
//!   DTS (`0011`, 10 bytes) or `0F`.
//!
//! The video payloads joined make the elementary stream; it is cut at its start codes into units for the decoder.
//! The sound: each private stream 1 payload starts with a 4-byte sub-header (`FF A0 00 00`); joined, they make an
//! `SShd` header (u32 LE size 0x18, then u32 format (1: PCM16 LE), rate, channels, interleave, 8 bytes `FF`) and an
//! `SSbd` block (u32 LE size, then the data): blocks of `interleave` bytes per channel in turn (on the disc 0x200
//! bytes left, 0x200 right, at 48 kHz).

use super::mpeg2::{Decoder, Frame, Stats};
use std::sync::Arc;

/// One packet of the program stream: its stream id and where its payload is in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub stream: u8,
    pub payload: std::ops::Range<usize>,
}

/// Reads the packets of a program stream in file order.
pub struct Demux {
    data: Arc<[u8]>,
    pos: usize,
}

impl Demux {
    pub fn new(data: Arc<[u8]>) -> Demux {
        Demux { data, pos: 0 }
    }

    /// The next packet with a payload of an elementary stream (`BD`, `C0`..`EF`, ...); None at the end.
    pub fn next_packet(&mut self) -> Result<Option<Packet>, String> {
        let d = &self.data[..];
        loop {
            let i = self.pos;
            if i + 4 > d.len() {
                return Ok(None);
            }
            if d[i..i + 3] != [0, 0, 1] {
                // zero padding after the last pack (or a damaged pack): on to the next pack start code
                match d[i..].windows(4).position(|w| w == [0, 0, 1, 0xba]) {
                    Some(n) => {
                        self.pos = i + n;
                        continue;
                    }
                    None => return Ok(None),
                }
            }
            let id = d[i + 3];
            match id {
                0xb9 => return Ok(None),
                0xba => {
                    let b4 = *d.get(i + 4).ok_or("truncated pack header")?;
                    if b4 >> 6 == 1 {
                        let stuffing = (*d.get(i + 13).ok_or("truncated pack header")? & 7) as usize;
                        self.pos = i + 14 + stuffing;
                    } else if b4 >> 4 == 2 {
                        self.pos = i + 12;
                    } else {
                        return Err(format!("bad pack header at {i:#x}"));
                    }
                    continue;
                }
                0..=0xb8 => return Err(format!("not a program stream packet at {i:#x} (start code {id:#04x})")),
                _ => {}
            }
            if i + 6 > d.len() {
                return Ok(None);
            }
            let len = u16::from_be_bytes([d[i + 4], d[i + 5]]) as usize;
            let end = (i + 6 + len).min(d.len());
            self.pos = i + 6 + len;
            if matches!(id, 0xbb | 0xbc | 0xbe | 0xbf | 0xf0..=0xf2 | 0xf8 | 0xff) {
                if id == 0xbb || id == 0xbe {
                    continue;
                }
                return Ok(Some(Packet { stream: id, payload: i + 6..end }));
            }
            let start = pes_payload(&d[i + 6..end]).ok_or_else(|| format!("bad PES header at {i:#x}"))?;
            return Ok(Some(Packet { stream: id, payload: (i + 6 + start).min(end)..end }));
        }
    }
}

/// The offset of a PES packet's payload after its header (`h`: the bytes after the length).
fn pes_payload(h: &[u8]) -> Option<usize> {
    if h.first()? >> 6 == 2 {
        return Some(3 + *h.get(2)? as usize);
    }
    let mut i = 0;
    while *h.get(i)? == 0xff {
        i += 1;
    }
    if h[i] >> 6 == 1 {
        i += 2;
    }
    match *h.get(i)? >> 4 {
        2 => Some(i + 5),
        3 => Some(i + 10),
        _ if h[i] == 0x0f => Some(i + 1),
        _ => None,
    }
}

/// The sound track: PCM16, its channels interleaved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Audio {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

/// The sound of private stream 1 (None: no sound, or not PCM16).
pub fn read_audio(data: Arc<[u8]>) -> Result<Option<Audio>, String> {
    let mut demux = Demux::new(data.clone());
    let mut payload = Vec::new();
    while let Some(p) = demux.next_packet()? {
        if p.stream == 0xbd && p.payload.len() > 4 {
            payload.extend_from_slice(&data[p.payload.start + 4..p.payload.end]);
        }
    }
    if payload.len() < 8 || &payload[0..4] != b"SShd" {
        return Ok(None);
    }
    let rd = |o: usize| payload.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes"))).ok_or("truncated SShd header");
    let header = rd(4)? as usize;
    let (format, rate, channels, interleave) = (rd(8)?, rd(12)?, rd(16)? as usize, rd(20)? as usize);
    let b = 8 + header;
    if payload.get(b..b + 4) != Some(b"SSbd") {
        return Err("no SSbd block after the SShd header".into());
    }
    if format != 1 {
        return Ok(None);
    }
    if channels == 0 || channels > 8 || interleave < 2 || interleave % 2 != 0 {
        return Err(format!("bad PSS sound layout: {channels} channels, interleave {interleave:#x}"));
    }
    let size = rd(b + 4)? as usize;
    let data = &payload[b + 8..(b + 8 + size).min(payload.len())];
    let group = interleave * channels;
    let per = interleave / 2;
    let mut samples = vec![0i16; data.len() / group * per * channels];
    for (g, block) in data.chunks_exact(group).enumerate() {
        for (c, ch) in block.chunks_exact(interleave).enumerate() {
            for (s, v) in ch.as_chunks::<2>().0.iter().enumerate() {
                samples[(g * per + s) * channels + c] = i16::from_le_bytes([v[0], v[1]]);
            }
        }
    }
    Ok(Some(Audio { rate, channels: channels as u16, samples }))
}

/// The video elementary stream cut into units (start code's last byte, the bytes up to the next start code).
struct Units {
    demux: Demux,
    video: Option<u8>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl Units {
    /// More of the elementary stream; false at its end.
    fn fill(&mut self) -> Result<bool, String> {
        while let Some(p) = self.demux.next_packet()? {
            if !(0xe0..=0xef).contains(&p.stream) || *self.video.get_or_insert(p.stream) != p.stream {
                continue;
            }
            self.buf.extend_from_slice(&self.demux.data[p.payload]);
            return Ok(true);
        }
        self.eof = true;
        Ok(false)
    }

    /// The next unit: its start code's last byte and the range of its bytes in `buf`.
    fn next(&mut self) -> Result<Option<(u8, std::ops::Range<usize>)>, String> {
        if self.pos > 1 << 20 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let start = loop {
            if let Some(s) = find_start_code(&self.buf, self.pos)
                && s + 3 < self.buf.len()
            {
                break s;
            }
            if self.eof || !self.fill()? {
                return Ok(None);
            }
        };
        let mut from = start + 4;
        let end = loop {
            if let Some(e) = find_start_code(&self.buf, from) {
                break e;
            }
            from = self.buf.len().saturating_sub(2).max(start + 4);
            if self.eof || !self.fill()? {
                break self.buf.len();
            }
        };
        self.pos = end;
        Ok(Some((self.buf[start + 3], start + 4..end)))
    }
}

/// The first `00 00 01` at or after `from`.
fn find_start_code(b: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 2 < b.len() {
        match b[i + 2] {
            1 if b[i] == 0 && b[i + 1] == 0 => return Some(i),
            0 => i += 1,
            _ => i += 3,
        }
    }
    None
}

/// A movie being played: its frames decoded one by one.
pub struct Movie {
    data: Arc<[u8]>,
    units: Units,
    decoder: Decoder,
    width: u32,
    height: u32,
    rate: (u32, u32),
    ended: bool,
    error: Option<String>,
}

impl Movie {
    /// The movie of a PSS file (or any MPEG-2 program stream of 4:2:0 frame pictures); reads up to its sequence header.
    pub fn open(bytes: Arc<[u8]>) -> Result<Movie, String> {
        let mut units = Units { demux: Demux::new(bytes.clone()), video: None, buf: Vec::new(), pos: 0, eof: false };
        let mut decoder = Decoder::new();
        while decoder.sequence().is_none() {
            let (code, range) = units.next()?.ok_or("no MPEG video sequence header in the stream")?;
            decoder.unit(code, &units.buf[range])?;
        }
        let seq = decoder.sequence().expect("the sequence header");
        Ok(Movie { data: bytes, units, decoder, width: seq.width as u32, height: seq.height as u32, rate: seq.rate, ended: false, error: None })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Frames per second (the sequence header's, e.g. 30000 / 1001).
    pub fn fps(&self) -> f64 {
        self.rate.0 as f64 / self.rate.1 as f64
    }

    /// The next frame in display order as Y'CbCr; None at the end (or on an error: `error`).
    pub fn next_picture(&mut self) -> Option<Frame> {
        loop {
            if let Some(f) = self.decoder.take() {
                return Some(f);
            }
            if self.ended {
                return None;
            }
            let r = match self.units.next() {
                Ok(Some((code, range))) => self.decoder.unit(code, &self.units.buf[range]),
                Ok(None) => {
                    self.decoder.flush();
                    self.ended = true;
                    Ok(())
                }
                Err(e) => Err(e),
            };
            if let Err(e) = r {
                log::warn!("PSS movie: {e}");
                self.error = Some(e);
                self.ended = true;
                self.decoder.flush();
            }
        }
    }

    /// The next frame in display order as RGBA (8 bits a channel, `size()`); None at the end.
    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        self.next_picture().map(|f| f.to_rgba())
    }

    /// The error that ended the movie early, if any.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// What the decoded pictures used so far.
    pub fn stats(&self) -> Stats {
        self.decoder.stats
    }

    /// The whole sound track: rate, channels, interleaved samples (None: none, or not PCM16).
    pub fn audio(&self) -> Option<(u32, u16, Vec<i16>)> {
        match read_audio(self.data.clone()) {
            Ok(a) => a.map(|a| (a.rate, a.channels, a.samples)),
            Err(e) => {
                log::warn!("PSS sound: {e}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PES packet: MPEG-2 header with a PTS, then `payload`.
    fn pes(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0, 0, 1, id];
        p.extend_from_slice(&((payload.len() + 8) as u16).to_be_bytes());
        p.extend_from_slice(&[0x81, 0x80, 5, 0x21, 0, 1, 0, 1]);
        p.extend_from_slice(payload);
        p
    }

    /// An MPEG-2 pack header with 2 stuffing bytes, then a system header.
    fn pack() -> Vec<u8> {
        let mut p = vec![0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0xbe, 0x33, 0xfa, 0xff, 0xff];
        p.extend_from_slice(&[0, 0, 1, 0xbb, 0, 3, 1, 2, 3]);
        p
    }

    #[test]
    fn demux_tiny_stream() {
        let mut sound = b"SShd".to_vec();
        for v in [0x18u32, 1, 48000, 2, 4] {
            sound.extend_from_slice(&v.to_le_bytes());
        }
        sound.extend_from_slice(&[0xff; 8]);
        sound.extend_from_slice(b"SSbd");
        sound.extend_from_slice(&16u32.to_le_bytes());
        // 4-byte blocks: left 1, 2; right -1, -2; left 3, 4; right -3, -4
        for v in [1i16, 2, -1, -2, 3, 4, -3, -4] {
            sound.extend_from_slice(&v.to_le_bytes());
        }
        let sub = [0xff, 0xa0, 0, 0];
        let video = [0, 0, 1, 0xb3, 9, 9, 0, 0, 1, 0x00, 7, 0, 0, 1, 0x01, 5, 5];
        let mut s = pack();
        s.extend(pes(0xe0, &video[..12]));
        s.extend(pes(0xbd, &[&sub[..], &sound[..20]].concat()));
        s.extend(pack());
        s.extend([0, 0, 1, 0xbe, 0, 4, 0xff, 0xff, 0xff, 0xff]);
        s.extend(pes(0xe0, &video[12..]));
        s.extend(pes(0xbd, &[&sub[..], &sound[20..]].concat()));
        s.extend([0, 0, 1, 0xb9, 0, 0, 0, 0]);
        let data: Arc<[u8]> = s.into();

        let mut d = Demux::new(data.clone());
        let mut got = Vec::new();
        while let Some(p) = d.next_packet().unwrap() {
            got.push((p.stream, data[p.payload].to_vec()));
        }
        assert_eq!(got.len(), 4);
        assert_eq!(got[0], (0xe0, video[..12].to_vec()));
        assert_eq!(got[2], (0xe0, video[12..].to_vec()));
        assert_eq!(got[1].0, 0xbd);

        let a = read_audio(data.clone()).unwrap().unwrap();
        assert_eq!((a.rate, a.channels), (48000, 2));
        assert_eq!(a.samples, [1, -1, 2, -2, 3, -3, 4, -4]);

        // the video units, the third start code split across the two packets
        let mut u = Units { demux: Demux::new(data), video: None, buf: Vec::new(), pos: 0, eof: false };
        let mut units = Vec::new();
        while let Some((code, r)) = u.next().unwrap() {
            units.push((code, u.buf[r].to_vec()));
        }
        assert_eq!(units, [(0xb3, vec![9, 9]), (0x00, vec![7]), (0x01, vec![5, 5])]);
    }

    #[test]
    fn pes_headers() {
        // MPEG-1: stuffing, STD buffer, PTS
        assert_eq!(pes_payload(&[0xff, 0xff, 0x40, 0x10, 0x21, 0, 1, 0, 1, 0xaa]), Some(9));
        assert_eq!(pes_payload(&[0x0f, 0xaa]), Some(1));
        // MPEG-2
        assert_eq!(pes_payload(&[0x81, 0x80, 5, 0x21, 0, 1, 0, 1, 0xaa]), Some(8));
        assert_eq!(find_start_code(&[1, 0, 0, 0, 1, 0xb3], 0), Some(2));
        assert_eq!(find_start_code(&[0, 0, 1, 0, 0, 1], 1), Some(3));
        assert_eq!(find_start_code(&[0, 0, 2, 0, 0], 0), None);
    }

    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| (h ^ x as u64).wrapping_mul(0x100_0000_01b3))
    }

    /// A movie of the BR3 disc (`~/Downloads/br3-converter/output/raw/disc/STR`), None when it is not there.
    fn movie_file(name: &str) -> Option<Arc<[u8]>> {
        let dir = std::path::Path::new(&std::env::var("HOME").ok()?).join("Downloads/br3-converter/output/raw/disc/STR");
        if !dir.join("HUDSONCI.PSS").exists() {
            return None;
        }
        Some(std::fs::read(dir.join(name)).expect("the movie").into())
    }

    /// Decodes a whole movie (RGBA included): its frame count, the FNV-1a hashes of the chosen frames' `yuv420p`
    /// planes, the decoder's statistics and the frames per second it ran at.
    fn decode(data: Arc<[u8]>, picks: &[usize]) -> (usize, Vec<u64>, Stats, f64) {
        let t = std::time::Instant::now();
        let mut m = Movie::open(data).unwrap();
        let mut hashes = Vec::new();
        let mut n = 0;
        while let Some(f) = m.next_picture() {
            if picks.contains(&n) {
                hashes.push(fnv(&f.yuv420p()));
            }
            assert_eq!(f.to_rgba().len(), f.width * f.height * 4);
            n += 1;
        }
        assert_eq!(m.error(), None);
        assert_eq!(m.stats().slice_errors, 0);
        (n, hashes, m.stats(), n as f64 / t.elapsed().as_secs_f64())
    }

    // The hashes are those of ffmpeg's frames (`ffmpeg -idct simple -i X.PSS -fps_mode passthrough -pix_fmt yuv420p
    // -f rawvideo`): the decoder gives the same bytes. Frame counts as `ffprobe -count_frames`, the sound as an
    // independent reading of the format.

    #[test]
    fn hudsonci_and_act() {
        let Some(hudson) = movie_file("HUDSONCI.PSS") else { return };
        let m = Movie::open(hudson.clone()).unwrap();
        assert_eq!(m.size(), (640, 448));
        assert!((m.fps() - 30000.0 / 1001.0).abs() < 1e-9);
        let (rate, channels, samples) = m.audio().unwrap();
        assert_eq!((rate, channels, samples.len()), (48000, 2, 527872));
        assert_eq!(samples[1000..1008], [6, 24, 0, 17, -1, 15, 2, 15]);
        assert_eq!(fnv(&samples.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>()), 0xa31986eb589b520d);
        // I, P, B, B, P (the last)
        let (n, hashes, stats, _) = decode(hudson, &[0, 1, 5, 100, 174]);
        assert_eq!(n, 175);
        assert_eq!(hashes, [0x480ca53f6e9d6325, 0x2f2fad0c20e9f612, 0x8cea9ba039d24d0a, 0x359b922f0958b522, 0x2f21c6b7cdd7326a]);
        assert_eq!(stats.pictures, [18, 15, 142]);

        let act = movie_file("ACT.PSS").expect("ACT.PSS");
        let m = Movie::open(act.clone()).unwrap();
        assert_eq!(m.size(), (640, 480));
        let (_, _, samples) = m.audio().unwrap();
        assert_eq!(samples.len(), 1355264);
        assert_eq!(samples[..8], [0, 0, 0, 0, 7, 7, 11, 11]);
        assert_eq!(fnv(&samples.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>()), 0x4e73d08b309c2ac1);
        // I (black), B, P, B, P (the last, black)
        let (n, hashes, stats, _) = decode(act, &[0, 100, 200, 300, 422]);
        assert_eq!(n, 423);
        assert_eq!(hashes, [0x19e7bcc9f0cac325, 0x4741fbd8ed27970d, 0xf5a367d88ec8364c, 0xfac598d49d058c05, 0x19e7bcc9f0cac325]);
        assert_eq!(stats.pictures, [29, 113, 281]);
        assert!(stats.field_pred > 0 && stats.field_dct > 0, "{stats:?}");
    }

    #[test]
    #[ignore = "decodes the two long movies (6401 frames)"]
    fn br_and_end() {
        let Some(br) = movie_file("BR.PSS") else { return };
        let (n, hashes, _, fps) = decode(br, &[0, 1000, 2847]);
        eprintln!("BR.PSS: {n} frames at {fps:.0} frames/s");
        assert_eq!(n, 2848);
        assert_eq!(hashes, [0x8d8538d0ffacc978, 0x15541add9caaf350, 0x480ca53f6e9d6325]);
        let end = movie_file("END.PSS").expect("END.PSS");
        let (n, hashes, _, fps) = decode(end, &[0, 1000, 3552]);
        eprintln!("END.PSS: {n} frames at {fps:.0} frames/s");
        assert_eq!(n, 3553);
        assert_eq!(hashes, [0x19e7bcc9f0cac325, 0xf7cff13dafd1929e, 0x19e7bcc9f0cac325]);
    }
}
