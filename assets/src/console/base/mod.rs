//! L0 base (ARCHITECTURE.md, Layers): what every layer may use.

pub mod build;
pub mod decode_limit;
pub mod hash;
pub mod libc_rand;
pub mod portable;
pub mod serde_util;
pub mod trace;
pub use kumite_assets::console::base::env;
