//! L1 output vocabulary (ARCHITECTURE.md, Layers).
//!
//! L1 output vocabulary (ARCHITECTURE.md, Layers): what the logic and the presentation hand the renderer, with the
//! shared 2D drawing: the HUD-space primitive, the fonts (and the engine's bitmap font of the setup screen) and the
//! window layout.

pub mod br3_sound;
pub mod font;
pub mod gte;
pub mod sound;
pub mod tiny_font;
pub use kumite_assets::console::output::{backdrop, gpu, layout, prim, psx_quad, sprite};
