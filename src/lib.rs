//! What the pak builders share. No game's rules are here.
#[cfg(feature = "builder")]
pub mod builder;
#[cfg(feature = "builder")]
pub mod cli;
pub mod detmath;
/// Two-bone limbs: a foot or a hand to its place.
pub mod ik;
pub mod input;
#[cfg(feature = "builder")]
pub mod module;
/// How fighters of two games meet in one match.
pub mod rig;
pub mod versus;
