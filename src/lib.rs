//! What the pak builders share. No game's rules are here.
#[cfg(feature = "builder")]
pub mod builder;
#[cfg(feature = "builder")]
pub mod cli;
pub mod detmath;
pub mod input;
/// How fighters of two games meet in one match.
pub mod versus;
