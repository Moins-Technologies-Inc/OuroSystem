#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use ouro_system::services::{ActiveState, Enablement, JobKind, JobResult, LoadState};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = LoadState::parse(&text);
    let _ = ActiveState::parse(&text);
    let _ = Enablement::parse(&text);
    let _ = JobKind::parse(&text);
    let _ = JobResult::parse(&text);
});
