#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(parsed) = ouro_system::power::parse_platform_profile_bytes(data) {
        assert!(parsed.len() <= ouro_system::power::MAX_RAW_PLAN_BYTES);
        assert!(!parsed.is_empty());
        assert!(parsed.chars().all(|c| !c.is_control()));
    }
});
