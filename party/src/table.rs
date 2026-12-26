//! Who sits where with which fighter. The table's host alone changes it.
use crate::NAME;
use kumite_sdk::Key;
use serde::{Deserialize, Serialize};

pub const SEATS: usize = 4;

/// A game's fighters on its select screen.
#[derive(Clone, Copy)]
pub struct Grid {
    pub slots: usize,
    /// From a slot across and down.
    pub step: fn(usize, i32, i32) -> usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Duel,
    Teams,
    Free,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Duel => "1 VS 1",
            Self::Teams => "2 VS 2",
            Self::Free => "FREE FOR ALL",
        }
    }

    fn seats(self) -> usize {
        if self == Self::Duel {
            2
        } else {
            SEATS
        }
    }
}

/// The computer's levels.
pub const LEVELS: [&str; 5] = ["VERY EASY", "EASY", "NORMAL", "HARD", "VERY HARD"];
/// How long the table shows everyone's choice before the match.
pub const DECIDED: u32 = 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    /// Whose: a computer of the room by its token, a pad of this one by its number + 1; else the computer plays it.
    pub owner: Option<u64>,
    pub name: String,
    pub slot: usize,
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    pub mode: Mode,
    pub level: usize,
    pub seats: Vec<Seat>,
    /// The slots the host has not got.
    pub closed: Vec<usize>,
    /// The match's seed, while there is one.
    pub playing: Option<u32>,
}

impl Table {
    /// (at least four slots are open)
    pub fn new(mode: Mode, level: usize, grid: &Grid, closed: Vec<usize>, mut random: impl FnMut() -> u32) -> Self {
        let mut open: Vec<usize> = (0..grid.slots).filter(|s| !closed.contains(s)).collect();
        let seats = (0..mode.seats()).map(|_| Seat { owner: None, name: String::new(), slot: open.swap_remove(random() as usize % open.len()), ready: false }).collect();
        Self { mode, level, seats, closed, playing: None }
    }

    /// The players', in the seats' order.
    pub fn owners(&self) -> Vec<u64> {
        self.seats.iter().filter_map(|s| s.owner).collect()
    }

    pub fn seat_of(&self, owner: u64) -> Option<usize> {
        self.seats.iter().position(|s| s.owner == Some(owner))
    }

    /// A newcomer sits down: of teams the second player opposite the first.
    pub fn sit(&mut self, owner: u64, name: &str) -> bool {
        if self.playing.is_some() || self.seat_of(owner).is_some() {
            return false;
        }
        let order: &[usize] = if self.mode == Mode::Teams { &[0, 2, 1, 3] } else { &[0, 1, 2, 3] };
        let Some(&at) = order.iter().find(|&&i| self.seats.get(i).is_some_and(|s| s.owner.is_none())) else { return false };
        let seat = &mut self.seats[at];
        (seat.owner, seat.name, seat.ready) = (Some(owner), name.to_owned(), false);
        true
    }

    pub fn leave(&mut self, owner: u64) {
        if let Some(i) = self.seat_of(owner) {
            let seat = &mut self.seats[i];
            (seat.owner, seat.name, seat.ready) = (None, String::new(), false);
        }
    }

    /// A player's key. Directions choose the fighter, button 3 the next seat, 1, 2 or Start decides, 0 takes that back.
    pub fn key(&mut self, owner: u64, key: Key, grid: &Grid) -> bool {
        let Some(i) = self.seat_of(owner).filter(|_| self.playing.is_none()) else { return false };
        let before = self.clone();
        let ready = self.seats[i].ready;
        match key {
            Key::Button(0) => self.seats[i].ready = false,
            _ if ready => {}
            Key::Button(3) => {
                // (never a player who has decided)
                let n = self.seats.len();
                if let Some(to) = (1..n).map(|d| (i + d) % n).find(|&j| !self.seats[j].ready) {
                    self.seats.swap(i, to);
                }
            }
            Key::Button(_) | Key::Start => self.seats[i].ready = true,
            Key::Left => self.turn(i, grid, -1, 0),
            Key::Right => self.turn(i, grid, 1, 0),
            Key::Up => self.turn(i, grid, 0, -1),
            Key::Down => self.turn(i, grid, 0, 1),
            Key::Back => {}
        }
        *self != before
    }

    /// The next open slot that way.
    fn turn(&mut self, i: usize, grid: &Grid, x: i32, y: i32) {
        let mut slot = self.seats[i].slot;
        for _ in 0..grid.slots {
            slot = (grid.step)(slot, x, y);
            if !self.closed.contains(&slot) {
                self.seats[i].slot = slot;
                return;
            }
        }
    }

    /// Everyone has decided, and they are enough.
    pub fn decided(&self, least: usize) -> bool {
        let players = self.seats.iter().filter(|s| s.owner.is_some());
        players.clone().count() >= if self.mode == Mode::Duel { 2 } else { least } && players.clone().all(|s| s.ready)
    }

    /// Back from a match: everyone decides again.
    pub fn again(&mut self) {
        self.playing = None;
        self.seats.iter_mut().for_each(|s| s.ready = false);
    }

    /// Whether a table from another computer holds only what this one's could.
    pub fn valid(&self, grid: &Grid) -> bool {
        let owners = self.owners();
        self.seats.len() == self.mode.seats()
            && self.level < LEVELS.len()
            && self.seats.iter().all(|s| s.slot < grid.slots && s.name.chars().count() <= NAME)
            && (1..owners.len()).all(|i| !owners[..i].contains(&owners[i]))
            && (self.playing.is_none() || self.decided(1))
    }

    /// What a player is called over their fighter's head.
    pub fn name(&self, i: usize) -> String {
        match &self.seats[i] {
            Seat { owner: None, .. } => "CPU".into(),
            s => s.name.clone(),
        }
    }

    /// Who won: of teams both of them, of a draw nobody. `fighters`: the slots' names.
    pub fn result(&self, winner: Option<usize>, fighters: &[impl AsRef<str>]) -> String {
        // (the computer's fighters by their own names)
        let who = |i: usize| if self.seats[i].owner.is_none() { fighters.get(self.seats[i].slot).map_or("CPU", AsRef::as_ref).to_owned() } else { self.name(i) };
        match (winner, self.mode) {
            (None, _) => "DRAW".into(),
            (Some(w), Mode::Teams) => format!("{} + {} WIN", who(w * 2), who(w * 2 + 1)),
            (Some(w), _) => format!("{} WINS", who(w)),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const GRID: Grid = Grid { slots: 16, step: |s, x, y| (s as i32 + x + 8 * y).rem_euclid(16) as usize };

    pub(crate) fn dice() -> impl FnMut() -> u32 {
        let mut n = 0;
        move || {
            n += 7;
            n
        }
    }

    #[test]
    fn players_sit_choose_and_decide() {
        let mut t = Table::new(Mode::Teams, 2, &GRID, vec![5], dice());
        assert!(t.sit(11, "ANN") && t.sit(22, "BOB") && !t.sit(11, "ANN"));
        assert_eq!((t.seat_of(11), t.seat_of(22)), (Some(0), Some(2)), "opposite each other");
        assert!(!t.decided(1) && t.valid(&GRID));
        // K: to the same side; the computer's fighter there goes to the seat left
        assert!(t.key(22, Key::Button(3), &GRID) && t.key(22, Key::Button(3), &GRID) && t.key(22, Key::Button(3), &GRID));
        assert_eq!((t.seat_of(11), t.seat_of(22)), (Some(3), Some(1)), "past a player who has not decided: they change seats");
        assert!(t.key(11, Key::Button(3), &GRID));
        let slot = t.seats[0].slot;
        assert!(t.key(11, Key::Right, &GRID) && t.seats[0].slot != slot);
        t.seats[0].slot = 4;
        assert!(t.key(11, Key::Right, &GRID) && t.seats[0].slot == 6, "past one that is not there");
        assert!(t.key(11, Key::Start, &GRID) && !t.key(11, Key::Right, &GRID), "decided");
        // (a player who has decided keeps the seat)
        assert!(t.key(22, Key::Button(3), &GRID));
        assert_eq!((t.seat_of(11), t.seat_of(22)), (Some(0), Some(2)));
        assert!(!t.key(33, Key::Start, &GRID) && t.key(22, Key::Button(2), &GRID) && t.decided(2));
        t.playing = Some(5);
        assert!(t.valid(&GRID) && !t.sit(33, "EVE") && !t.key(11, Key::Button(0), &GRID));
        let names: Vec<String> = (0..16).map(|i| format!("F{i}")).collect();
        assert_eq!(t.result(Some(1), &names), format!("BOB + F{} WIN", t.seats[3].slot));
        t.again();
        t.leave(22);
        assert!(!t.decided(1) && t.owners() == [11]);
    }

    #[test]
    fn a_strangers_table_is_checked() {
        let mut t = Table::new(Mode::Duel, 0, &GRID, Vec::new(), dice());
        assert!(t.sit(1, "A") && t.sit(3, "B") && !t.sit(5, "C") && t.valid(&GRID));
        let bad = |f: &dyn Fn(&mut Table)| {
            let mut t = t.clone();
            f(&mut t);
            !t.valid(&GRID)
        };
        assert!(bad(&|t| t.seats[0].slot = 16));
        assert!(bad(&|t| t.level = 5));
        assert!(bad(&|t| t.seats[1].owner = Some(1)));
        assert!(bad(&|t| t.mode = Mode::Free));
        assert!(bad(&|t| t.playing = Some(1)), "nobody has decided");
        assert!(bad(&|t| t.seats[0].name = "X".repeat(99)));
    }
}
