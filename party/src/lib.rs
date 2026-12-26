//! OpenKumite's own ways to play, for every pak: two against two and free for all, at this computer or online, and one
//! against one online. A game draws them and brings its rules for four.
mod net;
mod setup;
mod table;
#[cfg(feature = "testing")]
pub mod testing;
pub use net::{Net, Room};
pub use setup::{name_of, Asked, Play, Row, Setup, NAME};
pub use table::{Grid, Mode, Seat, Table, DECIDED, LEVELS, SEATS};
