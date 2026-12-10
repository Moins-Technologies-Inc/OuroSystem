#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(classified) = ouro_system::power::parse_upower_props_seed(data) {
        assert!(classified.battery.percent <= 100);
    }
});
