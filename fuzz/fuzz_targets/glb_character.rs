//! A character's glb: any bytes.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = ok_pak_assets::Character::from_glb(data);
});
