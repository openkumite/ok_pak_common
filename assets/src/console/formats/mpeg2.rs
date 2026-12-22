//! MPEG-2 video (ISO/IEC 13818-2, engine addition): the video elementary stream of the PS2 game's movies (`STR\*.PSS`,
//! demultiplexed by `pss`), decoded to Y'CbCr 4:2:0 frames in display order.
//!
//! State: none (a movie player's decoder, rebuilt from the file)
//!
//! The stream is a run of units, each one a start code `00 00 01 xx` and the bytes up to the next start code:
//! - `B3` sequence header: 12-bit width and height, aspect, frame rate code (1..8: 24000/1001, 24, 25, 30000/1001, 30,
//!   50, 60000/1001, 60), bit rate, VBV size, then optionally the intra and the non-intra quantiser matrices (64 bytes
//!   each, in zigzag order); a matrix not loaded goes back to its default (the standard intra matrix, all 16).
//! - `B5` extensions, by their first 4 bits: 1 sequence (profile, progressive_sequence, chroma format, size and rate
//!   extensions, low_delay), 3 quantiser matrices, 8 picture coding (f_code[2][2], intra_dc_precision,
//!   picture_structure, frame_pred_frame_dct, concealment_motion_vectors, q_scale_type, intra_vlc_format,
//!   alternate_scan, ...); others (sequence display, ...) are skipped. A stream without a sequence extension is
//!   MPEG-1, which is not supported.
//! - `B8` group of pictures, `B2` user data: skipped. `B7` sequence end.
//! - `00` picture header: temporal reference, coding type (1 I, 2 P, 3 B).
//! - `01`..`AF` slices: the slice's macroblock row, a 5-bit quantiser scale code, then macroblocks. Each one: an
//!   address increment (table B.1; more than 1 skips macroblocks), its type (B.2 / B.3 / B.4: quant, forward,
//!   backward, pattern, intra), in frame pictures without frame_pred_frame_dct the motion type (frame or field
//!   prediction) and the DCT type (frame or field lines), the new quantiser scale, the motion vectors (B.10, with
//!   residuals of f_code - 1 bits, predicted from the last vectors of the slice), the coded block pattern (B.9) and
//!   the blocks: Y0..Y3, Cb, Cr. An intra block's DC is a size (B.12 / B.13) and a difference to the last DC of its
//!   colour; its other coefficients, like all of a non-intra block's, are run / level codes (B.14, or B.15 for intra
//!   blocks when intra_vlc_format is set; escape: 6-bit run, 12-bit signed level) in zigzag or alternate scan order.
//!
//! Inverse quantisation: an intra DC times 8 >> intra_dc_precision; the others (2 level + sign(level) for non-intra)
//! times the matrix entry times the quantiser scale (2 x code, or the non-linear table when q_scale_type is set) / 32,
//! saturated to [-2048, 2047]; when the sum of all coefficients is even, the last one's lowest bit is toggled
//! (mismatch control). The IDCT is the integer one ffmpeg uses by default (`simple_idct`, 14-bit constants), so the
//! frames come out the same as ffmpeg's. Motion compensation reads the references with half-sample bilinear
//! interpolation (rounding up), chroma at half the vector (truncated toward zero); a bidirectional prediction is the
//! rounded-up mean of both. Skipped macroblocks: in P pictures a zero vector forward, in B pictures the previous
//! macroblock's directions and vectors.
//!
//! Supported: 4:2:0 frame pictures (the four movies of the disc use only these) with frame and field prediction,
//! frame and field DCT. Field pictures, dual prime prediction, other chroma formats and scalable streams are
//! reported as errors.

use std::sync::OnceLock;

/// A decoded picture: Y'CbCr 4:2:0, the chroma planes half the size in both directions. The planes cover whole
/// macroblocks (`stride` x `lines` luma samples); the picture is their top left `width` x `height`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub lines: usize,
    pub y: Vec<u8>,
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
}

impl Frame {
    fn new(width: usize, height: usize) -> Frame {
        let (stride, lines) = (width.div_ceil(16) * 16, height.div_ceil(16) * 16);
        let n = stride * lines;
        Frame { width, height, stride, lines, y: vec![16; n], cb: vec![128; n / 4], cr: vec![128; n / 4] }
    }

    /// The picture's planes without the macroblock padding: Y, then Cb, then Cr (as ffmpeg's raw `yuv420p`).
    pub fn yuv420p(&self) -> Vec<u8> {
        let (w, h, s) = (self.width, self.height, self.stride);
        let mut out = Vec::with_capacity(w * h * 3 / 2);
        for r in 0..h {
            out.extend_from_slice(&self.y[r * s..][..w]);
        }
        for p in [&self.cb, &self.cr] {
            for r in 0..h.div_ceil(2) {
                out.extend_from_slice(&p[r * s / 2..][..w.div_ceil(2)]);
            }
        }
        out
    }

    /// RGBA, 8 bits a channel: BT.601 limited range, each chroma sample covering its 2 x 2 pixels.
    pub fn to_rgba(&self) -> Vec<u8> {
        let (w, h, s) = (self.width, self.height, self.stride);
        let mut out = vec![255u8; w * h * 4];
        let clip = |v: i32| (v >> 16).clamp(0, 255) as u8;
        for (row, line) in out.chunks_exact_mut(w * 4).enumerate() {
            let ys = &self.y[row * s..][..w];
            let cbs = &self.cb[(row / 2) * (s / 2)..][..w.div_ceil(2)];
            let crs = &self.cr[(row / 2) * (s / 2)..][..w.div_ceil(2)];
            for (x, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let c = (ys[x] as i32 - 16) * 76309 + (1 << 15);
                let u = cbs[x / 2] as i32 - 128;
                let v = crs[x / 2] as i32 - 128;
                px[0] = clip(c + 104597 * v);
                px[1] = clip(c - 25675 * u - 53279 * v);
                px[2] = clip(c + 132201 * u);
            }
        }
        out
    }
}

/// What the stream's pictures used (for checks and reports).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// I, P, B pictures decoded
    pub pictures: [u64; 3],
    /// macroblocks: intra, frame prediction, field prediction, skipped
    pub intra: u64,
    pub frame_pred: u64,
    pub field_pred: u64,
    pub skipped: u64,
    /// macroblocks with field DCT
    pub field_dct: u64,
    /// slices dropped on a bitstream error
    pub slice_errors: u64,
}

/// The sequence header's (and its extension's) values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sequence {
    pub width: usize,
    pub height: usize,
    /// frames per second as a fraction
    pub rate: (u32, u32),
    pub progressive: bool,
}

#[derive(Clone, Copy, Default)]
struct PictureParams {
    /// 1 I, 2 P, 3 B
    kind: u8,
    f_code: [[u8; 2]; 2],
    dc_precision: u8,
    structure: u8,
    frame_pred_frame_dct: bool,
    concealment: bool,
    q_scale_type: bool,
    intra_vlc: bool,
    alternate_scan: bool,
    has_extension: bool,
}

/// The MPEG-2 video decoder: units in (`unit`), frames out in display order (`take`).
pub struct Decoder {
    seq: Option<Sequence>,
    mpeg2: bool,
    mb_w: usize,
    mb_h: usize,
    intra_q: [u8; 64],
    non_intra_q: [u8; 64],
    pic: PictureParams,
    /// a picture whose slices are being decoded
    active: bool,
    /// the picture is being skipped (no reference for it)
    skip_picture: bool,
    cur: Option<Frame>,
    /// the reference before the newest (a B picture's forward reference)
    older: Option<Frame>,
    /// the newest reference (P: forward, B: backward), shown once the next reference is decoded
    newer: Option<Frame>,
    spare: Option<Frame>,
    ready: std::collections::VecDeque<Frame>,
    buf: Vec<u8>,
    pub stats: Stats,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

const PIC_I: u8 = 1;
const PIC_P: u8 = 2;
const PIC_B: u8 = 3;
const FRAME_PICTURE: u8 = 3;

impl Decoder {
    pub fn new() -> Decoder {
        Decoder {
            seq: None,
            mpeg2: false,
            mb_w: 0,
            mb_h: 0,
            intra_q: DEFAULT_INTRA,
            non_intra_q: [16; 64],
            pic: PictureParams::default(),
            active: false,
            skip_picture: false,
            cur: None,
            older: None,
            newer: None,
            spare: None,
            ready: Default::default(),
            buf: Vec::new(),
            stats: Stats::default(),
        }
    }

    /// The sequence header seen so far.
    pub fn sequence(&self) -> Option<Sequence> {
        self.seq
    }

    /// The next frame in display order, once decoded.
    pub fn take(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    /// One unit: its start code's last byte and the bytes after the start code up to the next one.
    pub fn unit(&mut self, code: u8, data: &[u8]) -> Result<(), String> {
        match code {
            0x01..=0xaf => self.slice(code, data),
            0x00 => {
                self.finish_picture();
                self.picture_header(data)
            }
            0xb3 => {
                self.finish_picture();
                self.sequence_header(data)
            }
            0xb5 => self.extension(data),
            0xb8 => {
                self.finish_picture();
                Ok(())
            }
            0xb7 => {
                self.flush();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The end of the stream: the last pictures out.
    pub fn flush(&mut self) {
        self.finish_picture();
        if let Some(f) = self.newer.take() {
            self.ready.push_back(f.clone());
            self.spare = self.older.take();
            self.older = Some(f);
        }
    }

    fn sequence_header(&mut self, data: &[u8]) -> Result<(), String> {
        let padded = [data, &[0; 8]].concat();
        let mut b = BitReader { buf: &padded, pos: 0, end: data.len() * 8 };
        let width = b.read(12) as usize;
        let height = b.read(12) as usize;
        b.skip(4);
        let rate_code = b.read(4) as usize;
        b.skip(18 + 1 + 10 + 1);
        let mut intra = DEFAULT_INTRA;
        let mut non_intra = [16; 64];
        if b.read(1) == 1 {
            for &z in &ZIGZAG {
                intra[z as usize] = b.read(8) as u8;
            }
        }
        if b.read(1) == 1 {
            for &z in &ZIGZAG {
                non_intra[z as usize] = b.read(8) as u8;
            }
        }
        if b.overrun() {
            return Err("truncated sequence header".into());
        }
        const RATES: [(u32, u32); 9] = [(0, 1), (24000, 1001), (24, 1), (25, 1), (30000, 1001), (30, 1), (50, 1), (60000, 1001), (60, 1)];
        let rate = *RATES.get(rate_code).filter(|_| rate_code != 0).ok_or_else(|| format!("bad frame rate code {rate_code}"))?;
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(format!("bad picture size {width}x{height}"));
        }
        self.intra_q = intra;
        self.non_intra_q = non_intra;
        self.mpeg2 = false;
        let new = Sequence { width, height, rate, progressive: false };
        if self.seq.map(|s| (s.width, s.height)) != Some((width, height)) {
            self.older = None;
            self.newer = None;
            self.spare = None;
        }
        self.seq = Some(new);
        self.mb_w = width.div_ceil(16);
        self.mb_h = height.div_ceil(16);
        Ok(())
    }

    fn extension(&mut self, data: &[u8]) -> Result<(), String> {
        let padded = [data, &[0; 8]].concat();
        let mut b = BitReader { buf: &padded, pos: 0, end: data.len() * 8 };
        match b.read(4) {
            1 => {
                b.skip(8);
                let progressive = b.read(1) == 1;
                let chroma = b.read(2);
                let (hx, vx) = (b.read(2) as usize, b.read(2) as usize);
                b.skip(12 + 1 + 8 + 1);
                let (n, d) = (b.read(2), b.read(5));
                if chroma != 1 {
                    return Err(format!("chroma format {chroma} not supported (only 4:2:0)"));
                }
                let seq = self.seq.as_mut().ok_or("sequence extension before a sequence header")?;
                seq.width |= hx << 12;
                seq.height |= vx << 12;
                seq.progressive = progressive;
                seq.rate = (seq.rate.0 * (n + 1), seq.rate.1 * (d + 1));
                self.mb_w = seq.width.div_ceil(16);
                self.mb_h = seq.height.div_ceil(16);
                self.mpeg2 = true;
            }
            3 => {
                if b.read(1) == 1 {
                    for &z in &ZIGZAG {
                        self.intra_q[z as usize] = b.read(8) as u8;
                    }
                }
                if b.read(1) == 1 {
                    for &z in &ZIGZAG {
                        self.non_intra_q[z as usize] = b.read(8) as u8;
                    }
                }
            }
            8 => {
                let p = &mut self.pic;
                for s in 0..2 {
                    for t in 0..2 {
                        p.f_code[s][t] = b.read(4) as u8;
                    }
                }
                p.dc_precision = b.read(2) as u8;
                p.structure = b.read(2) as u8;
                b.skip(1);
                p.frame_pred_frame_dct = b.read(1) == 1;
                p.concealment = b.read(1) == 1;
                p.q_scale_type = b.read(1) == 1;
                p.intra_vlc = b.read(1) == 1;
                p.alternate_scan = b.read(1) == 1;
                p.has_extension = true;
                if p.structure != FRAME_PICTURE {
                    return Err(format!("field pictures (picture_structure {}) not supported", p.structure));
                }
            }
            5 | 6 => return Err("scalable MPEG-2 streams not supported".into()),
            _ => {}
        }
        Ok(())
    }

    fn picture_header(&mut self, data: &[u8]) -> Result<(), String> {
        let padded = [data, &[0; 8]].concat();
        let mut b = BitReader { buf: &padded, pos: 0, end: data.len() * 8 };
        b.skip(10);
        let kind = b.read(3) as u8;
        if !(PIC_I..=PIC_B).contains(&kind) {
            return Err(format!("picture coding type {kind} not supported"));
        }
        self.pic = PictureParams { kind, ..Default::default() };
        self.active = true;
        self.skip_picture = false;
        self.cur = None;
        Ok(())
    }

    /// The picture is complete (another unit than a slice came): reorder it for display.
    fn finish_picture(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let Some(cur) = self.cur.take() else { return };
        self.stats.pictures[self.pic.kind as usize - 1] += 1;
        if self.pic.kind == PIC_B {
            self.ready.push_back(cur);
        } else {
            if let Some(n) = self.newer.take() {
                self.ready.push_back(n.clone());
                self.spare = self.older.take();
                self.older = Some(n);
            }
            self.newer = Some(cur);
        }
    }

    /// The first slice of a picture: its buffer, or the picture skipped when its references are missing.
    fn start_picture(&mut self) -> Result<(), String> {
        let seq = self.seq.ok_or("a picture before the sequence header")?;
        if !self.mpeg2 {
            return Err("MPEG-1 video not supported".into());
        }
        if !self.pic.has_extension {
            return Err("a picture without its coding extension".into());
        }
        if self.pic.kind != PIC_I && self.newer.is_none() {
            self.skip_picture = true;
            return Ok(());
        }
        let f = match self.spare.take() {
            Some(f) if f.width == seq.width && f.height == seq.height => f,
            _ => Frame::new(seq.width, seq.height),
        };
        self.cur = Some(f);
        Ok(())
    }

    fn slice(&mut self, code: u8, data: &[u8]) -> Result<(), String> {
        if !self.active || self.skip_picture {
            return Ok(());
        }
        if self.cur.is_none() {
            self.start_picture()?;
            if self.skip_picture {
                return Ok(());
            }
        }
        if self.mb_h > 175 {
            return Err("pictures taller than 2800 lines not supported".into());
        }
        let row = code as usize - 1;
        if row >= self.mb_h {
            self.stats.slice_errors += 1;
            return Ok(());
        }
        self.buf.clear();
        self.buf.extend_from_slice(data);
        self.buf.extend_from_slice(&[0; 8]);
        let mut cur = self.cur.take().expect("the picture's buffer");
        let (fwd, bwd) = match self.pic.kind {
            PIC_P => (self.newer.as_ref(), None),
            PIC_B => (self.older.as_ref().or(self.newer.as_ref()), self.newer.as_ref()),
            _ => (None, None),
        };
        let mut s = SliceDecoder {
            b: BitReader { buf: &self.buf, pos: 0, end: data.len() * 8 },
            pic: &self.pic,
            intra_q: &self.intra_q,
            non_intra_q: &self.non_intra_q,
            mb_w: self.mb_w,
            mb_h: self.mb_h,
            cur: &mut cur,
            fwd,
            bwd,
            stats: &mut self.stats,
            qscale: 0,
            dc_pred: [0; 3],
            pmv: [[[0; 2]; 2]; 2],
            last_dirs: (false, false),
            block: [0; 64],
        };
        let r = s.run(row);
        self.cur = Some(cur);
        match r {
            Ok(()) => Ok(()),
            Err(SliceError::Bitstream) => {
                self.stats.slice_errors += 1;
                Ok(())
            }
            Err(SliceError::Unsupported(e)) => Err(e),
        }
    }
}

enum SliceError {
    Bitstream,
    Unsupported(String),
}

/// Big-endian bit reader over a buffer with at least 8 bytes of padding after `end`.
struct BitReader<'a> {
    buf: &'a [u8],
    pos: usize,
    end: usize,
}

impl BitReader<'_> {
    /// The next `n` (1..=32) bits.
    #[inline(always)]
    fn peek(&self, n: u32) -> u32 {
        let i = self.pos >> 3;
        let w = match self.buf.get(i..i + 8) {
            Some(s) => u64::from_be_bytes(s.try_into().expect("8 bytes")),
            None => 0,
        };
        ((w << (self.pos & 7)) >> (64 - n)) as u32
    }

    #[inline(always)]
    fn skip(&mut self, n: u32) {
        self.pos += n as usize;
    }

    #[inline(always)]
    fn read(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.pos += n as usize;
        v
    }

    fn overrun(&self) -> bool {
        self.pos > self.end
    }
}

/// A VLC table: the next `bits` bits index (value, code length); length 0: no such code.
struct Vlc {
    bits: u32,
    lut: Vec<(i16, u8)>,
}

impl Vlc {
    fn new(codes: &[(&str, i16)]) -> Vlc {
        let bits = codes.iter().map(|c| c.0.len()).max().unwrap_or(1) as u32;
        let mut lut = vec![(0, 0); 1 << bits];
        for &(code, v) in codes {
            let len = code.len() as u32;
            let c = u32::from_str_radix(code, 2).expect("a binary code");
            let first = (c << (bits - len)) as usize;
            for e in &mut lut[first..first + (1 << (bits - len))] {
                *e = (v, len as u8);
            }
        }
        Vlc { bits, lut }
    }

    #[inline(always)]
    fn decode(&self, b: &mut BitReader) -> Result<i16, SliceError> {
        let (v, len) = self.lut[b.peek(self.bits) as usize];
        if len == 0 {
            return Err(SliceError::Bitstream);
        }
        b.skip(len as u32);
        Ok(v)
    }
}

/// A DCT coefficient table entry: run, level (0: end of block, -1: escape), code length (without the sign bit).
#[derive(Clone, Copy, Default)]
struct Coef {
    run: u8,
    level: i8,
    len: u8,
}

const COEF_EOB: i8 = 0;
const COEF_ESC: i8 = -1;

/// Tables B.14 / B.15 by the next 16 bits: `a` by the first 10 when the first 6 are not all zero, else `b` by the last 10.
struct CoefTable {
    a: [Coef; 1024],
    b: [Coef; 1024],
}

impl CoefTable {
    fn new(codes: &[(&str, u8, i8)]) -> CoefTable {
        let mut t = CoefTable { a: [Coef::default(); 1024], b: [Coef::default(); 1024] };
        for &(code, run, level) in codes {
            let len = code.len();
            let c = (u32::from_str_radix(code, 2).expect("a binary code") << (16 - len)) as usize;
            let e = Coef { run, level, len: len as u8 };
            if c >= 0x400 {
                assert!(len <= 10, "{code}");
                let first = c >> 6;
                t.a[first..first + (1 << (10 - len))].fill(e);
            } else {
                let first = c & 0x3ff;
                t.b[first..first + (1 << (16 - len))].fill(e);
            }
        }
        t
    }

    #[inline(always)]
    fn get(&self, w: u32) -> Coef {
        if w >= 0x400 {
            self.a[(w >> 6) as usize]
        } else {
            self.b[(w & 0x3ff) as usize]
        }
    }
}

struct Tables {
    mba: Vlc,
    mb_i: Vlc,
    mb_p: Vlc,
    mb_b: Vlc,
    cbp: Vlc,
    motion: Vlc,
    dc_luma: Vlc,
    dc_chroma: Vlc,
    b14: CoefTable,
    b15: CoefTable,
}

/// Tables B.14 and B.15 as (code, run, level): B.14 is the MPEG-1 table (`movie::AC`) with its end of block and
/// escape; B.15 shares its codes of 13 bits and more but those of run 0, levels 12..15 (8 bits in B.15).
type CoefCodes = Vec<(&'static str, u8, i8)>;
fn coef_codes() -> (CoefCodes, CoefCodes) {
    let b14: CoefCodes = super::movie::AC.iter().map(|&(c, r, l)| (c, r, l as i8)).chain([("10", 0, COEF_EOB), ("000001", 0, COEF_ESC)]).collect();
    let long = b14.iter().copied().filter(|c| c.0.len() >= 13 && !B15_SHORT.iter().any(|s| (s.1, s.2) == (c.1, c.2)));
    let b15 = B15_SHORT.iter().copied().chain(long).collect();
    (b14, b15)
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let (b14, b15) = coef_codes();
        Tables {
            mba: Vlc::new(MBA),
            mb_i: Vlc::new(MB_I),
            mb_p: Vlc::new(MB_P),
            mb_b: Vlc::new(MB_B),
            cbp: Vlc::new(CBP),
            motion: Vlc::new(MOTION),
            dc_luma: Vlc::new(DC_LUMA),
            dc_chroma: Vlc::new(DC_CHROMA),
            b14: CoefTable::new(&b14),
            b15: CoefTable::new(&b15),
        }
    })
}

const MB_QUANT: i16 = 1;
const MB_FWD: i16 = 2;
const MB_BWD: i16 = 4;
const MB_PATTERN: i16 = 8;
const MB_INTRA: i16 = 16;

/// One slice's decoding state.
struct SliceDecoder<'a> {
    b: BitReader<'a>,
    pic: &'a PictureParams,
    intra_q: &'a [u8; 64],
    non_intra_q: &'a [u8; 64],
    mb_w: usize,
    mb_h: usize,
    cur: &'a mut Frame,
    fwd: Option<&'a Frame>,
    bwd: Option<&'a Frame>,
    stats: &'a mut Stats,
    qscale: i32,
    dc_pred: [i32; 3],
    /// PMV[r][s][t]: r first / second vector, s forward / backward, t horizontal / vertical
    pmv: [[[i32; 2]; 2]; 2],
    /// the previous macroblock's prediction directions (for skipped macroblocks in B pictures)
    last_dirs: (bool, bool),
    block: [i16; 64],
}

/// A macroblock's prediction: per direction, frame (one vector) or field (two vectors with their reference fields).
#[derive(Clone, Copy)]
enum Motion {
    Frame([i32; 2]),
    Field([[i32; 2]; 2], [u8; 2]),
}

impl SliceDecoder<'_> {
    fn set_qscale(&mut self, code: u32) {
        self.qscale = if self.pic.q_scale_type { NON_LINEAR_Q[code as usize] as i32 } else { 2 * code as i32 };
    }

    fn reset_dc(&mut self) {
        self.dc_pred = [1 << (7 + self.pic.dc_precision); 3];
    }

    fn run(&mut self, row: usize) -> Result<(), SliceError> {
        let t = tables();
        let code = self.b.read(5);
        self.set_qscale(code);
        if self.b.read(1) == 1 {
            self.b.skip(8);
            while self.b.read(1) == 1 {
                self.b.skip(8);
            }
        }
        self.reset_dc();
        self.pmv = [[[0; 2]; 2]; 2];
        let total = self.mb_w * self.mb_h;
        let mut addr = row * self.mb_w;
        let mut first = true;
        loop {
            let mut inc = 0usize;
            loop {
                let w = self.b.peek(11);
                if w == 0b000_0000_1000 {
                    inc += 33;
                    self.b.skip(11);
                } else if w == 0b000_0000_1111 {
                    self.b.skip(11);
                } else {
                    break;
                }
            }
            inc += t.mba.decode(&mut self.b)? as usize;
            if first {
                addr += inc - 1;
                first = false;
            } else {
                for _ in 1..inc {
                    addr += 1;
                    if addr >= total {
                        return Err(SliceError::Bitstream);
                    }
                    self.skipped(addr)?;
                }
                addr += 1;
            }
            if addr >= total {
                return Err(SliceError::Bitstream);
            }
            self.macroblock(addr)?;
            if self.b.overrun() {
                return Err(SliceError::Bitstream);
            }
            if self.b.peek(23) == 0 {
                return Ok(());
            }
        }
    }

    fn skipped(&mut self, addr: usize) -> Result<(), SliceError> {
        self.stats.skipped += 1;
        self.reset_dc();
        let (mx, my) = (addr % self.mb_w, addr / self.mb_w);
        match self.pic.kind {
            PIC_P => {
                self.pmv[0][0] = [0; 2];
                self.pmv[1][0] = [0; 2];
                self.predict(mx, my, Some(Motion::Frame([0; 2])), None);
            }
            PIC_B => {
                let (f, b) = self.last_dirs;
                let fm = f.then_some(Motion::Frame(self.pmv[0][0]));
                let bm = b.then_some(Motion::Frame(self.pmv[0][1]));
                self.predict(mx, my, fm, bm);
            }
            _ => return Err(SliceError::Bitstream),
        }
        Ok(())
    }

    /// motion_vector(r, s): both components of one vector, from its prediction; `field`: a field vector in a frame picture.
    fn motion_vector(&mut self, r: usize, s: usize, field: bool) -> Result<[i32; 2], SliceError> {
        let t = tables();
        let mut v = [0; 2];
        for (c, out) in v.iter_mut().enumerate() {
            let code = t.motion.decode(&mut self.b)? as i32;
            let code = if code != 0 && self.b.read(1) == 1 { -code } else { code };
            let f_code = self.pic.f_code[s][c] as u32;
            if !(1..=9).contains(&f_code) {
                return Err(SliceError::Bitstream);
            }
            let r_size = f_code - 1;
            let f = 1 << r_size;
            let delta = if f == 1 || code == 0 {
                code
            } else {
                let residual = self.b.read(r_size) as i32;
                let d = (code.abs() - 1) * f + residual + 1;
                if code < 0 {
                    -d
                } else {
                    d
                }
            };
            let pred = if field && c == 1 { self.pmv[r][s][c] >> 1 } else { self.pmv[r][s][c] };
            let mut vec = pred + delta;
            let (low, high, range) = (-16 * f, 16 * f - 1, 32 * f);
            if vec < low {
                vec += range;
            } else if vec > high {
                vec -= range;
            }
            self.pmv[r][s][c] = if field && c == 1 { vec * 2 } else { vec };
            *out = vec;
        }
        Ok(v)
    }

    /// The vectors of direction `s` for the macroblock's motion type (1 field, 2 frame).
    fn motion_vectors(&mut self, s: usize, motion_type: u32) -> Result<Motion, SliceError> {
        if motion_type == 2 {
            let v = self.motion_vector(0, s, false)?;
            self.pmv[1][s] = self.pmv[0][s];
            Ok(Motion::Frame(v))
        } else {
            let sel0 = self.b.read(1) as u8;
            let v0 = self.motion_vector(0, s, true)?;
            let sel1 = self.b.read(1) as u8;
            let v1 = self.motion_vector(1, s, true)?;
            Ok(Motion::Field([v0, v1], [sel0, sel1]))
        }
    }

    fn macroblock(&mut self, addr: usize) -> Result<(), SliceError> {
        let t = tables();
        let pic = self.pic;
        let mb_type = match pic.kind {
            PIC_I => t.mb_i.decode(&mut self.b)?,
            PIC_P => t.mb_p.decode(&mut self.b)?,
            _ => t.mb_b.decode(&mut self.b)?,
        };
        let intra = mb_type & MB_INTRA != 0;
        let (has_fwd, has_bwd) = (mb_type & MB_FWD != 0, mb_type & MB_BWD != 0);
        let mut motion_type = 2;
        if (has_fwd || has_bwd) && !pic.frame_pred_frame_dct {
            motion_type = self.b.read(2);
            match motion_type {
                1 | 2 => {}
                3 => return Err(SliceError::Unsupported("dual prime motion vectors not supported".into())),
                _ => return Err(SliceError::Bitstream),
            }
        }
        let field_dct = !pic.frame_pred_frame_dct && (intra || mb_type & MB_PATTERN != 0) && self.b.read(1) == 1;
        if mb_type & MB_QUANT != 0 {
            let code = self.b.read(5);
            self.set_qscale(code);
        }
        let (mx, my) = (addr % self.mb_w, addr / self.mb_w);
        if field_dct {
            self.stats.field_dct += 1;
        }
        if intra {
            self.stats.intra += 1;
            if pic.concealment {
                self.motion_vector(0, 0, false)?;
                self.pmv[1][0] = self.pmv[0][0];
                self.b.skip(1);
            } else {
                self.pmv = [[[0; 2]; 2]; 2];
            }
            self.last_dirs = (false, false);
            return self.intra_blocks(mx, my, field_dct);
        }
        self.reset_dc();
        let fm = if has_fwd { Some(self.motion_vectors(0, motion_type)?) } else { None };
        let bm = if has_bwd { Some(self.motion_vectors(1, motion_type)?) } else { None };
        let cbp = if mb_type & MB_PATTERN != 0 { t.cbp.decode(&mut self.b)? as u32 } else { 0 };
        let fm = if pic.kind == PIC_P && !has_fwd {
            self.pmv = [[[0; 2]; 2]; 2];
            Some(Motion::Frame([0; 2]))
        } else {
            fm
        };
        if motion_type == 1 {
            self.stats.field_pred += 1;
        } else {
            self.stats.frame_pred += 1;
        }
        self.last_dirs = (has_fwd, has_bwd);
        self.predict(mx, my, fm, bm);
        for blk in 0..6 {
            if cbp & (32 >> blk) != 0 {
                self.non_intra_block()?;
                let (plane, off, stride) = block_dest(self.cur, mx, my, blk, field_dct);
                idct_add(&mut self.block, plane, off, stride);
            }
        }
        Ok(())
    }

    fn intra_blocks(&mut self, mx: usize, my: usize, field_dct: bool) -> Result<(), SliceError> {
        let t = tables();
        let scan = if self.pic.alternate_scan { &ALTERNATE } else { &ZIGZAG };
        let table = if self.pic.intra_vlc { &t.b15 } else { &t.b14 };
        let dc_mult = 8 >> self.pic.dc_precision;
        for blk in 0..6 {
            let cc = if blk < 4 { 0 } else { blk - 3 };
            let size = if cc == 0 { t.dc_luma.decode(&mut self.b)? } else { t.dc_chroma.decode(&mut self.b)? } as u32;
            let diff = if size == 0 {
                0
            } else {
                let v = self.b.read(size) as i32;
                if v < 1 << (size - 1) {
                    v - (1 << size) + 1
                } else {
                    v
                }
            };
            self.dc_pred[cc] += diff;
            self.block = [0; 64];
            let dc = (self.dc_pred[cc] * dc_mult).clamp(-2048, 2047);
            self.block[0] = dc as i16;
            let mut parity = dc;
            let q = self.intra_q;
            let qs = self.qscale;
            let mut i = 1;
            loop {
                let (run, level) = self.coefficient(table)?;
                if level == 0 {
                    break;
                }
                i += run;
                if i > 63 {
                    return Err(SliceError::Bitstream);
                }
                let j = scan[i] as usize;
                let v = (level * qs * q[j] as i32 / 16).clamp(-2048, 2047);
                self.block[j] = v as i16;
                parity ^= v;
                i += 1;
            }
            if parity & 1 == 0 {
                self.block[63] ^= 1;
            }
            let (plane, off, stride) = block_dest(self.cur, mx, my, blk, field_dct);
            idct_put(&mut self.block, plane, off, stride);
        }
        Ok(())
    }

    /// The next run / level (level 0: end of block); escapes resolved.
    #[inline(always)]
    fn coefficient(&mut self, table: &CoefTable) -> Result<(usize, i32), SliceError> {
        let e = table.get(self.b.peek(16));
        match e.level {
            COEF_EOB => {
                if e.len == 0 {
                    return Err(SliceError::Bitstream);
                }
                self.b.skip(e.len as u32);
                Ok((0, 0))
            }
            COEF_ESC => {
                self.b.skip(6);
                let run = self.b.read(6) as usize;
                let l = self.b.read(12) as i32;
                let level = if l >= 2048 { l - 4096 } else { l };
                if level == 0 {
                    return Err(SliceError::Bitstream);
                }
                Ok((run, level))
            }
            l => {
                self.b.skip(e.len as u32);
                let level = if self.b.read(1) == 1 { -(l as i32) } else { l as i32 };
                Ok((e.run as usize, level))
            }
        }
    }

    fn non_intra_block(&mut self) -> Result<(), SliceError> {
        let t = tables();
        let scan = if self.pic.alternate_scan { &ALTERNATE } else { &ZIGZAG };
        self.block = [0; 64];
        let q = self.non_intra_q;
        let qs = self.qscale;
        let mut parity = 0;
        let mut i = 0;
        loop {
            let (run, level) = if i == 0 && self.b.peek(1) == 1 {
                let s = self.b.read(2);
                (0, if s & 1 == 1 { -1 } else { 1 })
            } else {
                self.coefficient(&t.b14)?
            };
            if level == 0 {
                break;
            }
            i += run;
            if i > 63 {
                return Err(SliceError::Bitstream);
            }
            let j = scan[i] as usize;
            let v = ((2 * level + level.signum()) * qs * q[j] as i32 / 32).clamp(-2048, 2047);
            self.block[j] = v as i16;
            parity ^= v;
            i += 1;
        }
        if parity & 1 == 0 {
            self.block[63] ^= 1;
        }
        Ok(())
    }

    /// The macroblock's prediction written into the picture.
    fn predict(&mut self, mx: usize, my: usize, fwd: Option<Motion>, bwd: Option<Motion>) {
        let mut avg = false;
        for (m, r) in [(fwd, self.fwd), (bwd, self.bwd)] {
            let (Some(m), Some(r)) = (m, r.or(self.fwd).or(self.bwd)) else { continue };
            predict_mb(self.cur, r, mx, my, m, avg);
            avg = true;
        }
    }
}

/// Where block `blk` (0..3 luma, 4 Cb, 5 Cr) of macroblock (mx, my) goes: plane, offset, line step.
fn block_dest(cur: &mut Frame, mx: usize, my: usize, blk: usize, field_dct: bool) -> (&mut [u8], usize, usize) {
    let w = cur.stride;
    match blk {
        0..=3 => {
            let base = my * 16 * w + mx * 16 + (blk & 1) * 8;
            if field_dct {
                (&mut cur.y, base + (blk >> 1) * w, 2 * w)
            } else {
                (&mut cur.y, base + (blk >> 1) * 8 * w, w)
            }
        }
        4 => (&mut cur.cb, my * 8 * (w / 2) + mx * 8, w / 2),
        _ => (&mut cur.cr, my * 8 * (w / 2) + mx * 8, w / 2),
    }
}

/// One direction's prediction of macroblock (mx, my) from `r` into `cur` (averaged with what is there when `avg`).
fn predict_mb(cur: &mut Frame, r: &Frame, mx: usize, my: usize, m: Motion, avg: bool) {
    let (w, h) = (cur.stride, cur.lines);
    let (cw, ch) = (w / 2, h / 2);
    let (x, y) = (mx as i32 * 16, my as i32 * 16);
    match m {
        Motion::Frame(v) => {
            let ly = Plane { data: &r.y, off: 0, stride: w, w: w as i32, h: h as i32 };
            mc(&mut cur.y, my * 16 * w + mx * 16, w, &ly, x, y, v, 16, 16, avg);
            let cv = [v[0] / 2, v[1] / 2];
            let cb = Plane { data: &r.cb, off: 0, stride: cw, w: cw as i32, h: ch as i32 };
            let cr = Plane { data: &r.cr, ..cb };
            let co = my * 8 * cw + mx * 8;
            mc(&mut cur.cb, co, cw, &cb, x / 2, y / 2, cv, 8, 8, avg);
            mc(&mut cur.cr, co, cw, &cr, x / 2, y / 2, cv, 8, 8, avg);
        }
        Motion::Field(vs, sel) => {
            for f in 0..2 {
                let (v, s) = (vs[f], sel[f] as usize);
                let ly = Plane { data: &r.y, off: s * w, stride: 2 * w, w: w as i32, h: h as i32 / 2 };
                mc(&mut cur.y, my * 16 * w + mx * 16 + f * w, 2 * w, &ly, x, y / 2, v, 16, 8, avg);
                let cv = [v[0] / 2, v[1] / 2];
                let cb = Plane { data: &r.cb, off: s * cw, stride: 2 * cw, w: cw as i32, h: ch as i32 / 2 };
                let cr = Plane { data: &r.cr, ..cb };
                let co = my * 8 * cw + mx * 8 + f * cw;
                mc(&mut cur.cb, co, 2 * cw, &cb, x / 2, y / 4, cv, 8, 4, avg);
                mc(&mut cur.cr, co, 2 * cw, &cr, x / 2, y / 4, cv, 8, 4, avg);
            }
        }
    }
}

/// A reference plane (or one field of it: `off` the first line, `stride` two lines).
struct Plane<'a> {
    data: &'a [u8],
    off: usize,
    stride: usize,
    w: i32,
    h: i32,
}

/// A `bw` x `bh` block at (x, y) moved by the half-sample vector `v`, into `dst` (or averaged with it).
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn mc(dst: &mut [u8], doff: usize, dstride: usize, src: &Plane, x: i32, y: i32, v: [i32; 2], bw: usize, bh: usize, avg: bool) {
    let (sx, sy) = (x + (v[0] >> 1), y + (v[1] >> 1));
    let (hx, hy) = (v[0] & 1 != 0, v[1] & 1 != 0);
    let mut tmp = [0u8; 17 * 17];
    let (s, so, ss): (&[u8], usize, usize) = if sx >= 0 && sy >= 0 && sx + bw as i32 + hx as i32 <= src.w && sy + bh as i32 + hy as i32 <= src.h {
        (src.data, src.off + sy as usize * src.stride + sx as usize, src.stride)
    } else {
        for r in 0..=bh {
            let yy = (sy + r as i32).clamp(0, src.h - 1) as usize;
            for c in 0..=bw {
                let xx = (sx + c as i32).clamp(0, src.w - 1) as usize;
                tmp[r * 17 + c] = src.data[src.off + yy * src.stride + xx];
            }
        }
        (&tmp, 0, 17)
    };
    match (hx, hy, avg) {
        (false, false, false) => mc_rows::<false, false, false>(dst, doff, dstride, s, so, ss, bw, bh),
        (true, false, false) => mc_rows::<true, false, false>(dst, doff, dstride, s, so, ss, bw, bh),
        (false, true, false) => mc_rows::<false, true, false>(dst, doff, dstride, s, so, ss, bw, bh),
        (true, true, false) => mc_rows::<true, true, false>(dst, doff, dstride, s, so, ss, bw, bh),
        (false, false, true) => mc_rows::<false, false, true>(dst, doff, dstride, s, so, ss, bw, bh),
        (true, false, true) => mc_rows::<true, false, true>(dst, doff, dstride, s, so, ss, bw, bh),
        (false, true, true) => mc_rows::<false, true, true>(dst, doff, dstride, s, so, ss, bw, bh),
        (true, true, true) => mc_rows::<true, true, true>(dst, doff, dstride, s, so, ss, bw, bh),
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn mc_rows<const HX: bool, const HY: bool, const AVG: bool>(dst: &mut [u8], doff: usize, dstride: usize, s: &[u8], so: usize, ss: usize, bw: usize, bh: usize) {
    for r in 0..bh {
        let a = &s[so + r * ss..][..bw + HX as usize];
        let b = if HY { &s[so + (r + 1) * ss..][..bw + HX as usize] } else { a };
        let d = &mut dst[doff + r * dstride..][..bw];
        for (c, d) in d.iter_mut().enumerate() {
            let p = match (HX, HY) {
                (false, false) => a[c] as u16,
                (true, false) => (a[c] as u16 + a[c + 1] as u16 + 1) >> 1,
                (false, true) => (a[c] as u16 + b[c] as u16 + 1) >> 1,
                (true, true) => (a[c] as u16 + a[c + 1] as u16 + b[c] as u16 + b[c + 1] as u16 + 2) >> 2,
            };
            *d = if AVG { ((*d as u16 + p + 1) >> 1) as u8 } else { p as u8 };
        }
    }
}

// The IDCT: ffmpeg's `simple_idct` (8-bit), rows then columns, 14-bit constants.
const W1: i32 = 22725;
const W2: i32 = 21407;
const W3: i32 = 19266;
const W4: i32 = 16383;
const W5: i32 = 12873;
const W6: i32 = 8867;
const W7: i32 = 4520;
const ROW_SHIFT: u32 = 11;
const COL_SHIFT: u32 = 20;

fn idct_rows(b: &mut [i16; 64]) {
    for row in b.as_chunks_mut::<8>().0 {
        if row[1..].iter().all(|&c| c == 0) {
            let v = (row[0] as i32 * 8) as i16;
            row.fill(v);
            continue;
        }
        let r: [i32; 8] = std::array::from_fn(|i| row[i] as i32);
        let mut a0 = W4 * r[0] + (1 << (ROW_SHIFT - 1));
        let (mut a1, mut a2, mut a3) = (a0, a0, a0);
        a0 += W2 * r[2];
        a1 += W6 * r[2];
        a2 -= W6 * r[2];
        a3 -= W2 * r[2];
        let mut b0 = W1 * r[1] + W3 * r[3];
        let mut b1 = W3 * r[1] - W7 * r[3];
        let mut b2 = W5 * r[1] - W1 * r[3];
        let mut b3 = W7 * r[1] - W5 * r[3];
        if r[4] | r[5] | r[6] | r[7] != 0 {
            a0 += W4 * r[4] + W6 * r[6];
            a1 += -W4 * r[4] - W2 * r[6];
            a2 += -W4 * r[4] + W2 * r[6];
            a3 += W4 * r[4] - W6 * r[6];
            b0 += W5 * r[5] + W7 * r[7];
            b1 += -W1 * r[5] - W5 * r[7];
            b2 += W7 * r[5] + W3 * r[7];
            b3 += W3 * r[5] - W1 * r[7];
        }
        row[0] = ((a0 + b0) >> ROW_SHIFT) as i16;
        row[7] = ((a0 - b0) >> ROW_SHIFT) as i16;
        row[1] = ((a1 + b1) >> ROW_SHIFT) as i16;
        row[6] = ((a1 - b1) >> ROW_SHIFT) as i16;
        row[2] = ((a2 + b2) >> ROW_SHIFT) as i16;
        row[5] = ((a2 - b2) >> ROW_SHIFT) as i16;
        row[3] = ((a3 + b3) >> ROW_SHIFT) as i16;
        row[4] = ((a3 - b3) >> ROW_SHIFT) as i16;
    }
}

/// Column `i` of the row-transformed block: its 8 output samples (top to bottom).
#[inline(always)]
fn idct_col(b: &[i16; 64], i: usize) -> [i32; 8] {
    let c: [i32; 8] = std::array::from_fn(|k| b[8 * k + i] as i32);
    let m = |w: i32, v: i32| w.wrapping_mul(v);
    let a = m(W4, c[0] + ((1 << (COL_SHIFT - 1)) / W4));
    let mut a0 = a.wrapping_add(m(W2, c[2]));
    let mut a1 = a.wrapping_add(m(W6, c[2]));
    let mut a2 = a.wrapping_sub(m(W6, c[2]));
    let mut a3 = a.wrapping_sub(m(W2, c[2]));
    let mut b0 = m(W1, c[1]).wrapping_add(m(W3, c[3]));
    let mut b1 = m(W3, c[1]).wrapping_sub(m(W7, c[3]));
    let mut b2 = m(W5, c[1]).wrapping_sub(m(W1, c[3]));
    let mut b3 = m(W7, c[1]).wrapping_sub(m(W5, c[3]));
    a0 = a0.wrapping_add(m(W4, c[4]));
    a1 = a1.wrapping_sub(m(W4, c[4]));
    a2 = a2.wrapping_sub(m(W4, c[4]));
    a3 = a3.wrapping_add(m(W4, c[4]));
    b0 = b0.wrapping_add(m(W5, c[5]));
    b1 = b1.wrapping_sub(m(W1, c[5]));
    b2 = b2.wrapping_add(m(W7, c[5]));
    b3 = b3.wrapping_add(m(W3, c[5]));
    a0 = a0.wrapping_add(m(W6, c[6]));
    a1 = a1.wrapping_sub(m(W2, c[6]));
    a2 = a2.wrapping_add(m(W2, c[6]));
    a3 = a3.wrapping_sub(m(W6, c[6]));
    b0 = b0.wrapping_add(m(W7, c[7]));
    b1 = b1.wrapping_sub(m(W5, c[7]));
    b2 = b2.wrapping_add(m(W3, c[7]));
    b3 = b3.wrapping_sub(m(W1, c[7]));
    [
        a0.wrapping_add(b0) >> COL_SHIFT,
        a1.wrapping_add(b1) >> COL_SHIFT,
        a2.wrapping_add(b2) >> COL_SHIFT,
        a3.wrapping_add(b3) >> COL_SHIFT,
        a3.wrapping_sub(b3) >> COL_SHIFT,
        a2.wrapping_sub(b2) >> COL_SHIFT,
        a1.wrapping_sub(b1) >> COL_SHIFT,
        a0.wrapping_sub(b0) >> COL_SHIFT,
    ]
}

/// The inverse DCT of `b` (coefficients in natural order) as samples (not clipped).
pub fn idct(b: &[i16; 64]) -> [i32; 64] {
    let mut t = *b;
    idct_rows(&mut t);
    let mut out = [0; 64];
    for i in 0..8 {
        for (k, v) in idct_col(&t, i).into_iter().enumerate() {
            out[8 * k + i] = v;
        }
    }
    out
}

fn idct_put(b: &mut [i16; 64], dst: &mut [u8], off: usize, stride: usize) {
    idct_rows(b);
    for i in 0..8 {
        for (k, v) in idct_col(b, i).into_iter().enumerate() {
            dst[off + k * stride + i] = v.clamp(0, 255) as u8;
        }
    }
}

fn idct_add(b: &mut [i16; 64], dst: &mut [u8], off: usize, stride: usize) {
    idct_rows(b);
    for i in 0..8 {
        for (k, v) in idct_col(b, i).into_iter().enumerate() {
            let d = &mut dst[off + k * stride + i];
            *d = (*d as i32 + v).clamp(0, 255) as u8;
        }
    }
}

/// The zigzag scan: natural index of each scan position.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52,
    45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// The alternate scan (alternate_scan = 1).
const ALTERNATE: [u8; 64] = [
    0, 8, 16, 24, 1, 9, 2, 10, 17, 25, 32, 40, 48, 56, 57, 49, 41, 33, 26, 18, 3, 11, 4, 12, 19, 27, 34, 42, 50, 58, 35, 43, 51, 59, 20, 28, 5, 13, 6, 14, 21, 29, 36, 44, 52, 60, 37, 45, 53, 61, 22,
    30, 7, 15, 23, 31, 38, 46, 54, 62, 39, 47, 55, 63,
];

/// The default intra quantiser matrix (natural order).
const DEFAULT_INTRA: [u8; 64] = [
    8, 16, 19, 22, 26, 27, 29, 34, 16, 16, 22, 24, 27, 29, 34, 37, 19, 22, 26, 27, 29, 34, 34, 38, 22, 22, 26, 27, 29, 34, 37, 40, 22, 26, 27, 29, 32, 35, 40, 48, 26, 27, 29, 32, 35, 40, 48, 58, 26,
    27, 29, 34, 38, 46, 56, 69, 27, 29, 35, 38, 46, 56, 69, 83,
];

/// quantiser_scale by quantiser_scale_code when q_scale_type is set.
const NON_LINEAR_Q: [u8; 32] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 22, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 96, 104, 112];

/// Table B.1: macroblock_address_increment (the escape and stuffing codes are read apart).
const MBA: &[(&str, i16)] = &[
    ("1", 1),
    ("011", 2),
    ("010", 3),
    ("0011", 4),
    ("0010", 5),
    ("00011", 6),
    ("00010", 7),
    ("0000111", 8),
    ("0000110", 9),
    ("00001011", 10),
    ("00001010", 11),
    ("00001001", 12),
    ("00001000", 13),
    ("00000111", 14),
    ("00000110", 15),
    ("0000010111", 16),
    ("0000010110", 17),
    ("0000010101", 18),
    ("0000010100", 19),
    ("0000010011", 20),
    ("0000010010", 21),
    ("00000100011", 22),
    ("00000100010", 23),
    ("00000100001", 24),
    ("00000100000", 25),
    ("00000011111", 26),
    ("00000011110", 27),
    ("00000011101", 28),
    ("00000011100", 29),
    ("00000011011", 30),
    ("00000011010", 31),
    ("00000011001", 32),
    ("00000011000", 33),
];

/// Table B.2: macroblock_type in I pictures.
const MB_I: &[(&str, i16)] = &[("1", MB_INTRA), ("01", MB_INTRA | MB_QUANT)];

/// Table B.3: macroblock_type in P pictures.
const MB_P: &[(&str, i16)] = &[
    ("1", MB_FWD | MB_PATTERN),
    ("01", MB_PATTERN),
    ("001", MB_FWD),
    ("00011", MB_INTRA),
    ("00010", MB_QUANT | MB_FWD | MB_PATTERN),
    ("00001", MB_QUANT | MB_PATTERN),
    ("000001", MB_QUANT | MB_INTRA),
];

/// Table B.4: macroblock_type in B pictures.
const MB_B: &[(&str, i16)] = &[
    ("10", MB_FWD | MB_BWD),
    ("11", MB_FWD | MB_BWD | MB_PATTERN),
    ("010", MB_BWD),
    ("011", MB_BWD | MB_PATTERN),
    ("0010", MB_FWD),
    ("0011", MB_FWD | MB_PATTERN),
    ("00011", MB_INTRA),
    ("00010", MB_QUANT | MB_FWD | MB_BWD | MB_PATTERN),
    ("000011", MB_QUANT | MB_FWD | MB_PATTERN),
    ("000010", MB_QUANT | MB_BWD | MB_PATTERN),
    ("000001", MB_QUANT | MB_INTRA),
];

/// Table B.9: coded_block_pattern (4:2:0; bit 5 Y0 .. bit 0 Cr).
const CBP: &[(&str, i16)] = &[
    ("111", 60),
    ("1101", 4),
    ("1100", 8),
    ("1011", 16),
    ("1010", 32),
    ("10011", 12),
    ("10010", 48),
    ("10001", 20),
    ("10000", 40),
    ("01111", 28),
    ("01110", 44),
    ("01101", 52),
    ("01100", 56),
    ("01011", 1),
    ("01010", 61),
    ("01001", 2),
    ("01000", 62),
    ("001111", 24),
    ("001110", 36),
    ("001101", 3),
    ("001100", 63),
    ("0010111", 5),
    ("0010110", 9),
    ("0010101", 17),
    ("0010100", 33),
    ("0010011", 6),
    ("0010010", 10),
    ("0010001", 18),
    ("0010000", 34),
    ("00011111", 7),
    ("00011110", 11),
    ("00011101", 19),
    ("00011100", 35),
    ("00011011", 13),
    ("00011010", 49),
    ("00011001", 21),
    ("00011000", 41),
    ("00010111", 14),
    ("00010110", 50),
    ("00010101", 22),
    ("00010100", 42),
    ("00010011", 15),
    ("00010010", 51),
    ("00010001", 23),
    ("00010000", 43),
    ("00001111", 25),
    ("00001110", 37),
    ("00001101", 26),
    ("00001100", 38),
    ("00001011", 29),
    ("00001010", 45),
    ("00001001", 53),
    ("00001000", 57),
    ("00000111", 30),
    ("00000110", 46),
    ("00000101", 54),
    ("00000100", 58),
    ("000000111", 31),
    ("000000110", 47),
    ("000000101", 55),
    ("000000100", 59),
    ("000000011", 27),
    ("000000010", 39),
    ("000000001", 0),
];

/// Table B.10: motion_code magnitudes (a sign bit follows the non-zero ones).
const MOTION: &[(&str, i16)] = &[
    ("1", 0),
    ("01", 1),
    ("001", 2),
    ("0001", 3),
    ("000011", 4),
    ("0000101", 5),
    ("0000100", 6),
    ("0000011", 7),
    ("000001011", 8),
    ("000001010", 9),
    ("000001001", 10),
    ("0000010001", 11),
    ("0000010000", 12),
    ("0000001111", 13),
    ("0000001110", 14),
    ("0000001101", 15),
    ("0000001100", 16),
];

/// Table B.12: dct_dc_size_luminance.
const DC_LUMA: &[(&str, i16)] =
    &[("100", 0), ("00", 1), ("01", 2), ("101", 3), ("110", 4), ("1110", 5), ("11110", 6), ("111110", 7), ("1111110", 8), ("11111110", 9), ("111111110", 10), ("111111111", 11)];

/// Table B.13: dct_dc_size_chrominance.
const DC_CHROMA: &[(&str, i16)] =
    &[("00", 0), ("01", 1), ("10", 2), ("110", 3), ("1110", 4), ("11110", 5), ("111110", 6), ("1111110", 7), ("11111110", 8), ("111111110", 9), ("1111111110", 10), ("1111111111", 11)];

/// Table B.15 (intra_vlc_format = 1): its codes up to 12 bits; the longer ones are those of B.14.
const B15_SHORT: &[(&str, u8, i8)] = &[
    ("0110", 0, COEF_EOB),
    ("000001", 0, COEF_ESC),
    ("10", 0, 1),
    ("010", 1, 1),
    ("110", 0, 2),
    ("00101", 2, 1),
    ("0111", 0, 3),
    ("00111", 3, 1),
    ("000110", 4, 1),
    ("00110", 1, 2),
    ("000111", 5, 1),
    ("0000110", 6, 1),
    ("0000100", 7, 1),
    ("11100", 0, 4),
    ("0000111", 2, 2),
    ("0000101", 8, 1),
    ("1111000", 9, 1),
    ("11101", 0, 5),
    ("000101", 0, 6),
    ("1111001", 1, 3),
    ("00100110", 3, 2),
    ("1111010", 10, 1),
    ("00100001", 11, 1),
    ("00100101", 12, 1),
    ("00100100", 13, 1),
    ("000100", 0, 7),
    ("00100111", 1, 4),
    ("11111100", 2, 3),
    ("11111101", 4, 2),
    ("000000100", 5, 2),
    ("000000101", 14, 1),
    ("000000111", 15, 1),
    ("0000001101", 16, 1),
    ("1111011", 0, 8),
    ("1111100", 0, 9),
    ("00100011", 0, 10),
    ("00100010", 0, 11),
    ("00100000", 1, 5),
    ("0000001100", 2, 4),
    ("000000011100", 3, 3),
    ("000000010010", 4, 3),
    ("000000011110", 6, 2),
    ("000000010101", 7, 2),
    ("000000010001", 8, 2),
    ("000000011111", 17, 1),
    ("000000011010", 18, 1),
    ("000000011001", 19, 1),
    ("000000010111", 20, 1),
    ("000000010110", 21, 1),
    ("11111010", 0, 12),
    ("11111011", 0, 13),
    ("11111110", 0, 14),
    ("11111111", 0, 15),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// No code is a prefix of another, and the code lengths fit (Kraft sum at most 1; `complete`: exactly 1).
    fn check_code<'a>(codes: impl IntoIterator<Item = &'a str>, complete: bool) {
        let codes: Vec<&str> = codes.into_iter().collect();
        for (i, a) in codes.iter().enumerate() {
            assert!(a.bytes().all(|c| c == b'0' || c == b'1'), "{a}");
            for b in &codes[i + 1..] {
                assert!(!a.starts_with(b) && !b.starts_with(a), "{a} / {b}");
            }
        }
        let kraft: f64 = codes.iter().map(|c| 0.5f64.powi(c.len() as i32)).sum();
        assert!(kraft <= 1.0, "{kraft}");
        if complete {
            assert_eq!(kraft, 1.0);
        }
    }

    #[test]
    fn vlc_tables() {
        check_code(MBA.iter().map(|c| c.0).chain(["00000001000", "00000001111"]), false);
        check_code(MB_I.iter().map(|c| c.0), false);
        check_code(MB_P.iter().map(|c| c.0), false);
        check_code(MB_B.iter().map(|c| c.0), false);
        check_code(CBP.iter().map(|c| c.0), false);
        check_code(MOTION.iter().map(|c| c.0), false);
        check_code(DC_LUMA.iter().map(|c| c.0), false);
        check_code(DC_CHROMA.iter().map(|c| c.0), true);
        let (b14, b15) = coef_codes();
        assert_eq!((b14.len(), b15.len()), (113, 113));
        check_code(b14.iter().map(|c| c.0), false);
        check_code(b15.iter().map(|c| c.0), false);
        // every (run, level) of B.14 is in B.15 too, with another code where it is shorter than 13 bits
        for &(_, r, l) in &b14 {
            assert_eq!(b15.iter().filter(|c| (c.1, c.2) == (r, l)).count(), 1, "{r} {l}");
        }
        // the coded block patterns of 4:2:0: each of 0..=63 once
        let mut cbp: Vec<i16> = CBP.iter().map(|c| c.1).collect();
        cbp.sort();
        assert_eq!(cbp, (0..64).collect::<Vec<i16>>());
    }

    /// Bits from a string of '0' / '1' (spaces ignored), padded.
    fn bits(s: &str) -> Vec<u8> {
        let b: Vec<u8> = s.bytes().filter(|&c| c != b' ').map(|c| c - b'0').collect();
        let mut out: Vec<u8> = b.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &v)| a | v << (7 - i))).collect();
        out.extend_from_slice(&[0; 8]);
        out
    }

    #[test]
    fn vlc_decode() {
        let t = tables();
        let data = bits("00000011000 1 0000010111 000000001 111 0000001100 1");
        let mut b = BitReader { buf: &data, pos: 0, end: 36 };
        assert_eq!(t.mba.decode(&mut b).ok(), Some(33));
        assert_eq!(t.mba.decode(&mut b).ok(), Some(1));
        assert_eq!(t.mba.decode(&mut b).ok(), Some(16));
        assert_eq!(t.cbp.decode(&mut b).ok(), Some(0));
        assert_eq!(t.cbp.decode(&mut b).ok(), Some(60));
        assert_eq!(t.motion.decode(&mut b).ok(), Some(16));
        assert_eq!(b.pos, 44);
        // B.14: 0110 = run 1 level 1 (sign 0), 0000 0000 0001 0011 = run 1 level 15 (sign 1), 10 = end
        // B.15: 0110 = end; 1111 1111 = run 0 level 15
        let data = bits("011 0 0000000000010011 1 10 0110 11111111 0");
        let c = |b: &mut BitReader, t: &CoefTable| {
            let e = t.get(b.peek(16));
            b.skip(e.len as u32);
            (e.run, e.level)
        };
        let mut b = BitReader { buf: &data, pos: 0, end: 40 };
        assert_eq!(c(&mut b, &t.b14), (1, 1));
        b.skip(1);
        assert_eq!(c(&mut b, &t.b14), (1, 15));
        b.skip(1);
        assert_eq!(c(&mut b, &t.b14), (0, COEF_EOB));
        assert_eq!(c(&mut b, &t.b15), (0, COEF_EOB));
        assert_eq!(c(&mut b, &t.b15), (0, 15));
    }

    #[test]
    fn scans_are_permutations() {
        for scan in [ZIGZAG, ALTERNATE] {
            let mut s = scan;
            s.sort();
            assert_eq!(s, std::array::from_fn::<u8, 64, _>(|i| i as u8));
        }
    }

    /// The IDCT by its definition, in f64.
    fn reference_idct(b: &[i16; 64]) -> [f64; 64] {
        let c = |u: usize| if u == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
        let cos = |x: usize, u: usize| ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos();
        std::array::from_fn(|i| {
            let (y, x) = (i / 8, i % 8);
            let mut s = 0.0;
            for v in 0..8 {
                for u in 0..8 {
                    s += c(u) * c(v) * b[v * 8 + u] as f64 * cos(x, u) * cos(y, v);
                }
            }
            s / 4.0
        })
    }

    /// The forward DCT by its definition, rounded and saturated (the IEEE 1180 test's coefficients).
    fn reference_dct(p: &[i32; 64]) -> [i16; 64] {
        let c = |u: usize| if u == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
        let cos = |x: usize, u: usize| ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos();
        std::array::from_fn(|i| {
            let (v, u) = (i / 8, i % 8);
            let mut s = 0.0;
            for y in 0..8 {
                for x in 0..8 {
                    s += p[y * 8 + x] as f64 * cos(x, u) * cos(y, v);
                }
            }
            (s * c(u) * c(v) / 4.0).round().clamp(-2048.0, 2047.0) as i16
        })
    }

    /// IEEE 1180 style: random blocks of samples in [-l, h], transformed, then the IDCT against the exact one rounded.
    #[test]
    fn idct_accuracy() {
        let mut seed = 1u64;
        let mut rand = move |l: i32, h: i32| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            l + ((seed >> 33) % (h - l + 1) as u64) as i32
        };
        for (l, h) in [(256, 255), (5, 5), (300, 300)] {
            let (mut peak, mut se, mut sum, mut n) = (0, 0i64, 0i64, 0i64);
            for _ in 0..2000 {
                let p: [i32; 64] = std::array::from_fn(|_| rand(-l, h));
                let f = reference_dct(&p);
                let exact = reference_idct(&f);
                let ours = idct(&f);
                for i in 0..64 {
                    let e = ours[i].clamp(-256, 255) - (exact[i].round() as i32).clamp(-256, 255);
                    peak = peak.max(e.abs());
                    se += (e * e) as i64;
                    sum += e as i64;
                    n += 1;
                }
            }
            assert!(peak <= 1, "peak error {peak} for [-{l}, {h}]");
            assert!((se as f64 / n as f64) <= 0.02, "mean square error {} for [-{l}, {h}]", se as f64 / n as f64);
            assert!((sum as f64 / n as f64).abs() <= 0.0015, "mean error {} for [-{l}, {h}]", sum as f64 / n as f64);
        }
        // a DC-only block: flat
        let mut b = [0i16; 64];
        b[0] = 80;
        assert_eq!(idct(&b), [10; 64]);
    }

    #[test]
    fn rgba() {
        let mut f = Frame::new(16, 16);
        f.y[0] = 16;
        f.y[1] = 235;
        f.y[2] = 81;
        f.cb[1] = 90;
        f.cr[1] = 240;
        let px = f.to_rgba();
        assert_eq!(px[0..8], [0, 0, 0, 255, 255, 255, 255, 255]);
        // BT.601 red: Y 81, Cb 90, Cr 240 (R 254.4)
        assert_eq!(px[8..12], [254, 0, 0, 255]);
        assert_eq!(f.yuv420p().len(), 16 * 16 * 3 / 2);
    }

    #[test]
    fn unsupported_streams_error() {
        // a sequence header (16 x 16, 30000/1001) without an extension (MPEG-1), then a picture and a slice
        let seq = [0x01, 0x00, 0x10, 0x14, 0xff, 0xff, 0xe0, 0x00];
        let mut d = Decoder::new();
        d.unit(0xb3, &seq).unwrap();
        d.unit(0x00, &[0x00, 0x08, 0, 0]).unwrap();
        assert!(d.unit(0x01, &[0x10, 0, 0]).unwrap_err().contains("MPEG-1"));
        // field pictures: picture_structure 1 in the picture coding extension
        let mut d = Decoder::new();
        d.unit(0xb3, &seq).unwrap();
        d.unit(0xb5, &[0x14, 0x8a, 0x00, 0x01, 0x00, 0x00]).unwrap();
        d.unit(0x00, &[0x00, 0x08, 0, 0]).unwrap();
        assert!(d.unit(0xb5, &[0x8f, 0xff, 0xf1, 0x80, 0x00]).unwrap_err().contains("field pictures"));
        // 4:2:2
        let mut d = Decoder::new();
        d.unit(0xb3, &seq).unwrap();
        assert!(d.unit(0xb5, &[0x14, 0x8c, 0x00, 0x01, 0x00, 0x00]).unwrap_err().contains("chroma"));
    }
}
