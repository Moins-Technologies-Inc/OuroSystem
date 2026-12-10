#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let state = ouro_system::bluetooth::parse_managed_objects_seed(data);
    for dev in &state.devices {
        if let Some(pct) = dev.battery {
            assert!(pct <= 100);
        }
    }
});
