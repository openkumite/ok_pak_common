//! Music: the XA tracks and the movies' audio as the converter exports them, decoded to interleaved stereo: the
//! disc's CD-XA ADPCM (`.xa`, `formats::xa`), the imported game's CD-DA track (`.pcm`, `formats::pcm`) or, from older
//! exports, MP3 (with symphonia).

/// Decoded music (interleaved stereo, 16-bit as the CD-XA streams it replaces: half the memory of f32).
pub struct Music {
    pub pcm: Vec<i16>,
    pub rate: u32,
}

/// XA track `track`'s file in the export (the disc's `BR2_MCnn.XA` channel `track % 8`), by its MP3 name:
/// `Assets::load_music` reads the `.xa` beside it first.
pub fn track_file(track: u8) -> String {
    format!("audio/music/BR2_MC{:02}_ch{}.mp3", track / 8 + 1, track % 8)
}

/// A music file (`Assets::load_music`'s bytes) decoded: a `.xa` file or (the imported game's CD audio) a `.pcm` file by
/// its magic, else MP3.
pub fn decode(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> Option<Music> {
    if bytes.as_ref().starts_with(super::xa::MAGIC) {
        return super::xa::decode(bytes.as_ref()).map_err(|e| log::warn!("{e}")).ok();
    }
    if bytes.as_ref().starts_with(super::pcm::MAGIC) {
        return super::pcm::decode(bytes.as_ref()).map_err(|e| log::warn!("{e}")).ok();
    }
    decode_mp3(bytes)
}

/// MP3 → interleaved stereo (the XA music of older exports).
pub fn decode_mp3(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> Option<Music> {
    use symphonia::core::{
        codecs::audio::AudioDecoderOptions,
        formats::{probe::Hint, FormatOptions, TrackType},
        io::MediaSourceStream,
        meta::MetadataOptions,
    };
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let mut format = symphonia::default::get_probe().probe(&hint, mss, FormatOptions::default(), MetadataOptions::default()).ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let id = track.id;
    let params = track.codec_params.as_ref()?.audio()?;
    // Keep the encoder delay and padding used for movie sync and loop timing in older exports.
    let options = AudioDecoderOptions::default().gapless(false);
    let mut dec = symphonia::default::get_codecs().make_audio_decoder(params, &options).ok()?;
    let mut rate = params.sample_rate.unwrap_or(44100);
    // the whole track at once when the stream says how long it is (no doubling growth: a 3-minute track would sit in
    // a block twice its size); capped so a bad header can't ask for more than 20 minutes
    let padding = u64::from(track.delay.unwrap_or(0)) + u64::from(track.padding.unwrap_or(0));
    let frames = track.num_frames.unwrap_or(0).saturating_add(padding).min(20 * 60 * 48_000) as usize;
    let mut pcm = Vec::with_capacity(frames * 2);
    let mut samples = Vec::<f32>::new();
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id != id {
            continue;
        }
        let Ok(buf) = dec.decode(&packet) else { continue };
        rate = buf.spec().rate();
        let ch = buf.spec().channels().count();
        samples.resize(buf.samples_interleaved(), 0.0);
        buf.copy_to_slice_interleaved(&mut samples);
        for frame in samples.chunks_exact(ch) {
            let l = frame[0];
            let r = if ch > 1 { frame[1] } else { l };
            pcm.push(to_i16(l));
            pcm.push(to_i16(r));
        }
    }
    pcm.shrink_to_fit();
    Some(Music { pcm, rate })
}

/// A decoded sample (nominally -1..1) as 16-bit.
fn to_i16(v: f32) -> i16 {
    (v * 32767.0).round().clamp(-32768.0, 32767.0) as i16
}

#[cfg(test)]
mod tests {
    use super::{decode, to_i16};

    #[test]
    fn samples_to_16_bit() {
        assert_eq!([0.0, 1.0, -1.0, 0.5, 2.0, -2.0, f32::NAN].map(to_i16), [0, 32767, -32767, 16384, 32767, -32768, 0]);
    }

    #[test]
    fn legacy_mp3_decodes_to_stereo() {
        // Silent MPEG-1 Layer III frames at 128 kbps, with zeroed side information and no padding.
        for (header, rate, tag) in [([0xff, 0xfb, 0x90, 0xc0], 44_100, 21), ([0xff, 0xfb, 0x94, 0x00], 48_000, 36)] {
            let mut frame = header.to_vec();
            frame.resize(144 * 128_000 / rate, 0);
            // The first frame carries an Info tag with four audio frames and LAME delay/padding.
            let mut stream = frame.clone();
            stream[tag..tag + 4].copy_from_slice(b"Info");
            stream[tag + 7] = 1; // frame count present
            stream[tag + 11] = 4;
            stream[tag + 12..tag + 16].copy_from_slice(b"LAME");
            stream[tag + 33..tag + 36].copy_from_slice(&[0x24, 0x03, 0x20]); // 576 delay, 800 padding
            stream.extend(frame.repeat(4));
            let music = decode(stream).expect("MP3");
            assert_eq!(music.rate as usize, rate);
            assert_eq!(music.pcm.len(), 4 * 1152 * 2);
            assert!(music.pcm.iter().all(|&s| s == 0));
        }
    }

    #[test]
    fn xa_by_its_magic() {
        let mut xa = crate::console::formats::xa::MAGIC.to_vec();
        xa.extend([1, 0x01, 1, 0, 0, 0, 0, 0, 0, 0]);
        xa.resize(16 + 2304, 0);
        let m = decode(xa.clone()).expect("XA");
        assert_eq!((m.rate, m.pcm.len()), (37_800, 2 * 2016));
        // a damaged XA file is not tried as MP3
        xa.pop();
        assert!(decode(xa).is_none());
        assert!(decode(Vec::new()).is_none());
        // a .pcm file by its magic
        let mut pcm = crate::console::formats::pcm::MAGIC.to_vec();
        pcm.extend([1, 0x44, 0xAC, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 7, 0, 9, 0]);
        let m = decode(pcm).expect("PCM");
        assert_eq!((m.rate, m.pcm), (44_100, vec![7, 9]));
    }
}
