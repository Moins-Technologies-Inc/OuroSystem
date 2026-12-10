#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let clean = ouro_system::text::sanitize_bytes(data, 256);
    assert!(clean.chars().count() <= 256);
    assert!(clean.chars().all(|c| !c.is_control()));
});
