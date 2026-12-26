//! The screen before the table: how and where to play.
use crate::table::{Mode, LEVELS};
use kumite_sdk::Key;

/// A nickname's and a room code's longest, a server's address's.
pub const NAME: usize = 10;
const CODE: usize = 5;
const SERVER: usize = 128;
/// (no 0 / O, 1 / I: read aloud without mistakes)
const CODE_CHARS: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const NAME_CHARS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    Here,
    Host,
    Join,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Play,
    Mode,
    Level,
    Room,
    Name,
    Server,
    Start,
}

/// The screen before the table: how and where to play.
#[derive(Clone, Debug)]
pub struct Setup {
    pub play: Play,
    pub mode: Mode,
    pub level: usize,
    pub room: String,
    pub name: String,
    pub server: String,
    pub row: usize,
    /// The place in the row's text, while it is edited.
    pub edit: Option<usize>,
    /// Why the last try ended.
    pub note: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    Nothing,
    Leave,
    Start,
}

/// `s` in the letters of `set`, at most `n`.
fn only(s: &str, set: &str, n: usize) -> String {
    s.to_uppercase().chars().filter(|&c| set.contains(c)).take(n).collect()
}

pub fn name_of(s: &str) -> String {
    Some(only(s, NAME_CHARS, NAME)).filter(|n| !n.is_empty()).unwrap_or_else(|| "PLAYER".into())
}

impl Setup {
    pub fn new(name: &str, server: &str, mut random: impl FnMut() -> u32) -> Self {
        let room = (0..CODE).map(|_| CODE_CHARS.as_bytes()[random() as usize % CODE_CHARS.len()] as char).collect();
        Self { play: Play::Here, mode: Mode::Teams, level: 2, room, name: name_of(name), server: server.into(), row: 0, edit: None, note: String::new() }
    }

    /// (a guest's mode and level are the host's)
    pub fn rows(&self) -> &'static [Row] {
        match self.play {
            Play::Here => &[Row::Play, Row::Mode, Row::Level, Row::Start],
            Play::Host => &[Row::Play, Row::Mode, Row::Level, Row::Room, Row::Name, Row::Server, Row::Start],
            Play::Join => &[Row::Play, Row::Room, Row::Name, Row::Server, Row::Start],
        }
    }

    pub fn now(&self) -> Row {
        self.rows()[self.row]
    }

    fn text(&mut self) -> Option<(&mut String, Option<&'static str>, usize)> {
        match self.now() {
            Row::Room if self.play == Play::Join => Some((&mut self.room, Some(CODE_CHARS), CODE)),
            Row::Name => Some((&mut self.name, Some(NAME_CHARS), NAME)),
            Row::Server => Some((&mut self.server, None, SERVER)),
            _ => None,
        }
    }

    pub fn typed(&mut self, c: char) {
        let Some(edit) = self.edit else { return };
        let Some((text, set, most)) = self.text() else { return };
        if c == '\u{8}' {
            if edit > 0 {
                text.remove(edit - 1);
                self.edit = Some(edit - 1);
            }
            return;
        }
        let c = if set.is_some() { c.to_ascii_uppercase() } else { c };
        if set.map_or(c.is_ascii_graphic(), |set| set.contains(c)) && text.len() < most {
            text.insert(edit, c);
            self.edit = Some(edit + 1);
        }
    }

    pub fn key(&mut self, key: Key) -> Asked {
        self.note.clear();
        let step = match key {
            Key::Left => -1,
            Key::Right => 1,
            _ => 0,
        };
        let turn = |i: usize, n: usize| (i as i32 + if step == 0 { 1 } else { step }).rem_euclid(n as i32) as usize;
        if let Some(edit) = self.edit {
            let Some((text, set, most)) = self.text() else { return Asked::Nothing };
            match key {
                Key::Start | Key::Back => self.edit = None,
                // (a pad turns the letter at the place, or adds one at the end; G deletes it)
                Key::Button(0) if edit < text.len() => {
                    text.remove(edit);
                }
                Key::Button(0) => {}
                Key::Up | Key::Down | Key::Button(_) => {
                    let set = set.unwrap_or("abcdefghijklmnopqrstuvwxyz0123456789.:/-").as_bytes();
                    if edit < text.len() {
                        let at = set.iter().position(|&c| c == text.as_bytes()[edit]).unwrap_or(0);
                        let to = (at + if matches!(key, Key::Down | Key::Button(3)) { set.len() - 1 } else { 1 }) % set.len();
                        text.replace_range(edit..=edit, &char::from(set[to]).to_string());
                    } else if text.len() < most {
                        text.push(char::from(set[0]));
                    }
                }
                Key::Left | Key::Right => self.edit = Some((edit as i32 + step).clamp(0, text.len() as i32) as usize),
            }
            return Asked::Nothing;
        }
        match key {
            Key::Back => return Asked::Leave,
            Key::Up | Key::Down => {
                let n = self.rows().len();
                self.row = (self.row + if key == Key::Up { n - 1 } else { 1 }) % n;
            }
            Key::Button(0) => return Asked::Leave,
            _ => match self.now() {
                Row::Play => {
                    let all = [Play::Here, Play::Host, Play::Join];
                    self.play = all[turn(all.iter().position(|&p| p == self.play).unwrap_or(0), 3)];
                    if self.play == Play::Here && self.mode == Mode::Duel {
                        self.mode = Mode::Teams;
                    }
                }
                Row::Mode => {
                    // (one against one at this computer is VS)
                    let all: &[Mode] = if self.play == Play::Here { &[Mode::Teams, Mode::Free] } else { &[Mode::Duel, Mode::Teams, Mode::Free] };
                    self.mode = all[turn(all.iter().position(|&m| m == self.mode).unwrap_or(0), all.len())];
                }
                Row::Level => self.level = turn(self.level, LEVELS.len()),
                Row::Start if step == 0 => {
                    if self.play != Play::Here && (self.room.len() != CODE || self.name.is_empty() || self.server.is_empty()) {
                        self.note = "Fill in the room code, your name and the server.".into();
                        return Asked::Nothing;
                    }
                    return Asked::Start;
                }
                Row::Room | Row::Name | Row::Server if step == 0 => self.edit = self.text().map(|t| t.0.len()),
                _ => {}
            },
        }
        Asked::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::tests::dice;

    #[test]
    fn the_setup_edits_its_rows() {
        let mut s = Setup::new("José", "ws://a", dice());
        assert_eq!((s.name.as_str(), s.room.len()), ("JOS", 5));
        s.key(Key::Left);
        assert_eq!((s.play, s.now()), (Play::Join, Row::Play));
        s.key(Key::Down);
        s.typed('X');
        assert_eq!((s.edit, s.room.len()), (None, 5), "not opened");
        s.key(Key::Button(2));
        (0..5).for_each(|_| s.typed('\u{8}'));
        assert_eq!((s.room.as_str(), s.edit), ("", Some(0)));
        s.typed('\u{8}');
        "ab0c2345".chars().for_each(|c| s.typed(c));
        assert_eq!(s.room, "ABC23");
        s.key(Key::Left);
        s.key(Key::Button(2));
        assert_eq!(s.room, "ABC24");
        s.key(Key::Button(0));
        assert_eq!(s.room, "ABC2");
        s.key(Key::Start);
        s.key(Key::Up);
        s.key(Key::Up);
        assert_eq!(s.key(Key::Start), Asked::Nothing, "the code is short");
        assert!(!s.note.is_empty());
        s.room = "ABCDE".into();
        assert_eq!(s.key(Key::Start), Asked::Start);
        assert_eq!(s.key(Key::Back), Asked::Leave);
    }
}
