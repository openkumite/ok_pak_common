//! Console data codecs, pack sources and the model, sprite and sound command formats.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments, clippy::type_complexity, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod assets;
pub mod base;
pub mod formats;
pub mod output;
pub use kumite_assets::console::platform;
pub use kumite_assets::console::{clock_seed, now, perf_now};
