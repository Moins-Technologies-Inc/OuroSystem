#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use ouro_system::services::{escape_unit_object_path, unescape_unit_object_path};

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let escaped = escape_unit_object_path(text);
        if !text.is_empty() {
            assert_eq!(unescape_unit_object_path(&escaped).as_deref(), Some(text));
        }
        let _ = unescape_unit_object_path(text);
    }
});
