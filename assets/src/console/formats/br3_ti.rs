//! The PS2 game's texture files (`.ti`, engine addition): one image decoded to RGBA for the engine.
//!
//! State: none
//!
//! [u32 0x10, u16 cluts, u16 images, u32 data start, 0], cluts × 16 bytes [.., u16 kind, u32 data offset, ..], images ×
//! 16 bytes [u16 place, u16 w, u16 h, u16 format, u32 data offset, u16 CLUT, u16 buffer width]; offsets from the data
//! start. Formats (low nibble): 0 4-bit indexed (16 colours), 1 8-bit indexed (256 colours, the GS's CSM1 order: in
//! each 32 entries, 8..15 and 16..23 swapped), 3 24-bit, 4 32-bit. Alpha is the GS's 0..0x80 (1.0 at 0x80), scaled
//! to 0..255; a 32-bit image with any alpha above 0x80 keeps its 8-bit alpha.

/// An image's size and RGBA8 pixels.
pub struct TiImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn u16_at(d: &[u8], o: usize) -> Option<usize> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
}

fn u32_at(d: &[u8], o: usize) -> Option<usize> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn alpha(a: u8) -> u8 {
    (a as u32 * 255 / 128).min(255) as u8
}

/// Image `i` of the `.ti` file `d`; None when the file is damaged or the format unknown.
pub fn decode(d: &[u8], i: usize) -> Option<TiImage> {
    if u32_at(d, 0)? != 0x10 {
        return None;
    }
    let (cluts, images, start) = (u16_at(d, 4)?, u16_at(d, 6)?, u32_at(d, 8)?);
    if i >= images {
        return None;
    }
    let e = 0x10 + 16 * cluts + 16 * i;
    let (w, h, fmt) = (u16_at(d, e + 2)?, u16_at(d, e + 4)?, u16_at(d, e + 6)? & 0xf);
    let off = start + u32_at(d, e + 8)?;
    let n = w.checked_mul(h)?;
    let mut rgba = vec![0u8; n * 4];
    match fmt {
        0 | 1 => {
            let ci = u16_at(d, e + 12)?;
            if ci >= cluts {
                return None;
            }
            let co = start + u32_at(d, 0x10 + 16 * ci + 8)?;
            let colours = if fmt == 1 { 256 } else { 16 };
            let raw = d.get(co..co + colours * 4)?;
            let pal: Vec<[u8; 4]> = (0..colours)
                .map(|k| {
                    let s = if colours == 256 { (k & !0x18) | ((k & 8) << 1) | ((k & 0x10) >> 1) } else { k };
                    let c = &raw[s * 4..s * 4 + 4];
                    [c[0], c[1], c[2], alpha(c[3])]
                })
                .collect();
            if fmt == 1 {
                let px = d.get(off..off + n)?;
                for (j, &k) in px.iter().enumerate() {
                    rgba[j * 4..j * 4 + 4].copy_from_slice(&pal[k as usize]);
                }
            } else {
                let px = d.get(off..off + n.div_ceil(2))?;
                for j in 0..n {
                    let k = (px[j / 2] >> ((j & 1) * 4)) & 0xf;
                    rgba[j * 4..j * 4 + 4].copy_from_slice(&pal[k as usize]);
                }
            }
        }
        3 => {
            let px = d.get(off..off + n * 3)?;
            for j in 0..n {
                rgba[j * 4..j * 4 + 3].copy_from_slice(&px[j * 3..j * 3 + 3]);
                rgba[j * 4 + 3] = 255;
            }
        }
        4 => {
            let px = d.get(off..off + n * 4)?;
            let full = px.as_chunks::<4>().0.iter().any(|c| c[3] > 0x80);
            for (j, c) in px.as_chunks::<4>().0.iter().enumerate() {
                rgba[j * 4..j * 4 + 4].copy_from_slice(&[c[0], c[1], c[2], if full { c[3] } else { alpha(c[3]) }]);
            }
        }
        _ => return None,
    }
    Some(TiImage { width: w as u32, height: h as u32, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_4bit_image() {
        // one CLUT (16 colours), one 2 × 1 image: indices 1, 2
        let mut d = vec![0u8; 0x30];
        d[0] = 0x10;
        d[4] = 1;
        d[6] = 1;
        d[8] = 0x30;
        // CLUT entry: offset 0
        // image entry at 0x20: w 2, h 1, format 0, offset 0x40, CLUT 0
        d[0x22] = 2;
        d[0x24] = 1;
        d[0x28] = 0x40;
        let mut data = vec![0u8; 0x48];
        data[4..8].copy_from_slice(&[10, 20, 30, 0x80]);
        data[8..12].copy_from_slice(&[40, 50, 60, 0x40]);
        data[0x40] = 0x21;
        d.extend(data);
        let im = decode(&d, 0).unwrap();
        assert_eq!((im.width, im.height), (2, 1));
        assert_eq!(&im.rgba[..8], &[10, 20, 30, 255, 40, 50, 60, 127]);
        assert!(decode(&d, 1).is_none());
    }
}
