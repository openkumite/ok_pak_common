//! The PS2 game's sound commands (engine addition): what its program sends the IOP's sound driver, as the ported
//! program records them (`fight::br3::sound`) for the engine's model of that driver (`audio::br3`).
//!
//! State: none

/// A request's optional parameters as the driver reads them (`sePlayEntry`, SSM 0x9abc): +0 flags (1 volume,
/// 2 pan, 4 pitch, 8 reverb, 0x20 the bank slot), +4 volume, +5 pan, +6 i16 pitch (cents), +8 reverb, +9 bank.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SeParam {
    pub flags: u32,
    pub volume: u8,
    pub pan: u8,
    pub pitch: i16,
    pub reverb: u8,
    pub bank: i8,
}

/// A movie's file as a sound command carries it (shared; shown by its size).
#[derive(Clone, PartialEq)]
pub struct MovieFile(pub std::sync::Arc<[u8]>);

impl std::fmt::Debug for MovieFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

/// A command the IOP's sound driver received (the sound RPC's number in brackets).
#[derive(Clone, Debug, PartialEq)]
pub enum SoundCmd {
    /// (0x100: the driver's start with slot 0's bank; 0x10a slots 1..4) a bank's `.CFG` and `.WFP` as the program
    /// read them for the driver
    LoadBank { slot: u32, cfg: Vec<u8>, wfp: Vec<u8> },
    /// (0x300, `sePlayEntry(number, 0, param)`; 0x310 a list of (slot, number) without parameters)
    Play { number: u32, bank: u32, param: Option<SeParam> },
    /// (0x303 `seGetEntryID(number, bank)`, then 0x301 `sePlayStop` with the voice found: the program's 0x1c8df0)
    StopEntry { number: u32, bank: u32 },
    /// (0x301 with 0) every effect stopped
    StopAll,
    /// (0x30e `seSetMasterVol`) the effects' volume, 0..0x7f
    SeVolume(u32),
    /// (0x105 `sysSetSndMode`) nonzero: mono
    SoundMode(u32),
    /// (0x104 `effSetParam(mask, param)`) the reverb of the SPU2 cores in `mask` (bit 0 core 0, bit 1 core 1) set:
    /// `param` the bytes (depth (signed, EVOL = depth x 0x7fff / 127), mode 0..9, delay, feedback); None (a null
    /// pointer or four zero bytes) only asks the driver's effect state
    Effect { mask: u32, param: Option<[u8; 4]> },
    /// (0x10b: 1 `effOn(mask)`, 2 `effOff(mask)`) the cores' reverb switched on (with their depth) or off
    EffectSwitch { mask: u32, on: bool },
    /// (0x400 `pcmPlayEntry`, the stream from the disc) the file streamed, by the program's name (`STR\M01.PCM`)
    Music { name: String },
    /// (0x401 `pcmPlayStop(stream, fade)`: stream 0 both, else stream - 1) the stream stopped, over `fade` ticks
    /// of the driver (1/60 s) when it is positive
    MusicStop { fade: u32 },
    /// (0x405) the stream's volume, 0..0x7f
    MusicVolume(u32),
    /// (0x406: 1 pause, 2 resume)
    MusicPause(bool),
    /// (engine: the stream library's movie, `fight::br3::movie`) a movie's sound from its `.PSS` file started (the
    /// file's bytes), or stopped (None)
    Movie { name: String, bytes: Option<MovieFile> },
    /// (engine) the movie's sound paused (true) or resumed
    MoviePause(bool),
}
