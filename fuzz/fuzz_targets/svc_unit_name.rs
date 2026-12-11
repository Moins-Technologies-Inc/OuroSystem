#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use ouro_system::services::{MAX_UNIT_NAME_BYTES, validate_action_unit_name};

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data)
        && let Ok(valid) = validate_action_unit_name(text)
    {
        let s = valid.as_str();
        assert!(!s.is_empty());
        assert!(s.len() <= MAX_UNIT_NAME_BYTES);
        assert!(s.ends_with(".service"));
        assert!(!s.starts_with('-'));
        assert!(!s.starts_with('.'));
        assert!(!s.contains(".."));
        assert!(s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@' | b':')
        }));
    }
});
