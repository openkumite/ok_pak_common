//! A controller, as the games read it.

/// Digital controller word, in console byte order.
pub mod console {
    pub const UP: u16 = 0x1000;
    pub const RIGHT: u16 = 0x2000;
    pub const DOWN: u16 = 0x4000;
    pub const LEFT: u16 = 0x8000;
    pub const START: u16 = 0x0800;
    pub const SELECT: u16 = 0x0100;
    pub const SQUARE: u16 = 0x0080;
    pub const CROSS: u16 = 0x0040;
    pub const CIRCLE: u16 = 0x0020;
    pub const TRIANGLE: u16 = 0x0010;
    pub const R1: u16 = 0x0008;
    pub const L1: u16 = 0x0004;
    pub const R2: u16 = 0x0002;
    pub const L2: u16 = 0x0001;
}

/// Raw controller state for one frame (screen-relative directions).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    /// Buttons 1..4 as bits 0..3; Tekken Tag's tag button as bit 4 ([`TAG`]); the target button as bit 5 ([`TARGET`]).
    pub buttons: u8,
    /// START, pressed this frame (online only, where it goes through the rollback's pads: it skips a replay or a
    /// win pose on every computer at once; the fight itself never reads it).
    pub start: bool,
}

/// The tag button's bit in [`Pad::buttons`]; read only in a tag battle (Tekken Tag), where its commands carry
/// [`TAG_COMMAND`].
pub const TAG: u8 = 0x10;
/// A plain command's tag-button bit (Tekken Tag's command bit 14; Tekken 3's commands never have it).
pub const TAG_COMMAND: u32 = 0x4000;
/// The target button's bit in [`Pad::buttons`] (OpenKumite's own): with more than two on the stage, a press locks on
/// to the next foe (a melee); no move reads it.
pub const TARGET: u8 = 0x20;
/// Tekken Tag: a CPU Unknown's 0x8003 entry picked (the AI's 0x381278 sets player +0x12B instead of a pad).
pub const MORPH: u8 = 0x40;
