//! A controller, as the games read it.
use anyhow::{Context, Result};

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

/// The longest pad script: ten hours of frames (a bigger count is a typo, not memory to ask for).
pub const MAX_SCRIPT_FRAMES: usize = 10 * 60 * 60 * 60;

/// Parse an input script like "f*30,n*5,1,d/f+1,n*40" into one pad per frame (the player on the left; buttons 1-4, 5
/// tag, 6 target; "s" START).
pub fn parse_script(s: &str) -> Result<Vec<Pad>> {
    let mut out = Vec::new();
    for tok in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let (body, n) = tok.split_once('*').map_or((tok, 1), |(b, n)| (b, n.parse().unwrap_or(1)));
        let starts_with_button = body.chars().next().is_some_and(|c| c.is_ascii_digit());
        let (dir, buttons) = if starts_with_button { ("n", body) } else { body.split_once('+').unwrap_or((body, "")) };
        let mut p = Pad::default();
        for part in dir.split('/') {
            match part {
                "f" => p.right = true,
                "b" => p.left = true,
                "u" => p.up = true,
                "d" => p.down = true,
                // (START, for the menus a script walks through)
                "s" => p.start = true,
                "n" | "" => {}
                other => anyhow::bail!("unknown direction {other:?} in {tok:?}"),
            }
        }
        for b in buttons.split('+').filter(|b| !b.is_empty()) {
            let k: u8 = b.parse().with_context(|| format!("bad button in {tok:?}"))?;
            anyhow::ensure!((1..=6).contains(&k), "button {k} out of range in {tok:?}");
            p.buttons |= 1 << (k - 1);
        }
        anyhow::ensure!(n <= MAX_SCRIPT_FRAMES - out.len(), "the script is longer than {MAX_SCRIPT_FRAMES} frames");
        out.extend(std::iter::repeat_n(p, n));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_is_one_pad_a_frame() {
        let pads = parse_script("d/f+1*2, s").unwrap();
        assert_eq!(pads, [Pad { down: true, right: true, buttons: 1, ..Pad::default() }, Pad { down: true, right: true, buttons: 1, ..Pad::default() }, Pad { start: true, ..Pad::default() }]);
        assert!(parse_script("7").is_err() && parse_script("x").is_err());
        assert!(parse_script(&format!("n*{},f", MAX_SCRIPT_FRAMES)).is_err());
    }
}
