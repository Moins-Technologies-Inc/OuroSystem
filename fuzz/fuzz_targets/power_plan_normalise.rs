#![no_main]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use libfuzzer_sys::fuzz_target;
use ouro_system::AcFallbackConfig;
use ouro_system::power::{MAX_RAW_PLAN_BYTES, PlanNormaliser, PlanSourceKind};

fuzz_target!(|data: &[u8]| {
    let source = match data.first().copied().unwrap_or(0) % 3 {
        0 => PlanSourceKind::PowerProfilesDaemon,
        1 => PlanSourceKind::PlatformProfile,
        _ => PlanSourceKind::UPowerAc,
    };
    let raw = String::from_utf8_lossy(data.get(1..).unwrap_or(&[]));
    let norm = PlanNormaliser::new(BTreeMap::new(), AcFallbackConfig::default());
    let reading = norm.normalise(source, &raw);
    assert!(reading.raw.len() <= MAX_RAW_PLAN_BYTES);
    assert_eq!(reading.source, source);
});
