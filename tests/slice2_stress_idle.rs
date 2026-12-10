//! Slice 2 stress (10k storm, 64 concurrent subscriptions, 100x flapping) and CORE-010
//! `idle_probe` tests (`OuroSystem#13`).

use ouro_system::hub::{EventKey, Hub};
use ouro_system::{Backend, CapState, DomainSet, Event};
use std::fs;
use std::sync::Arc;

fn open_fd_count() -> usize {
    fs::read_dir("/proc/self/fd")
        .expect("read /proc/self/fd")
        .count()
}

#[test]
fn signal_storm_10000_updates_coalesces_bounded_and_overflow_emits_resync() {
    // 1. 10 000 updates across 64 distinct keys in capacity 256 -> zero Resync, final values exact.
    let hub = Hub::new(256);
    let sub = hub.subscribe(DomainSet::NETWORK);
    for seq in 0..10_000u32 {
        let key = EventKey::new(Backend::Network, &format!("dev-{}", seq % 64), "state");
        hub.publish(
            DomainSet::NETWORK,
            key,
            Event::Capability {
                backend: Backend::Network,
                state: if seq >= 9_936 {
                    CapState::Available
                } else {
                    CapState::Unknown
                },
            },
        );
    }
    let mut count = 0usize;
    while let Some(ev) = sub.try_recv().expect("try_recv") {
        assert_eq!(
            ev,
            Event::Capability {
                backend: Backend::Network,
                state: CapState::Available,
            }
        );
        count += 1;
    }
    assert_eq!(count, 64);

    // 2. Capacity forced to 16 with 100 distinct keys -> Resync per subscribed backend.
    let small_hub = Hub::new(16);
    let sub2 = small_hub.subscribe(DomainSet::NETWORK | DomainSet::BLUETOOTH);
    for i in 0..100u32 {
        let key = EventKey::new(Backend::Network, &format!("k-{i}"), "p");
        small_hub.publish(
            DomainSet::NETWORK,
            key,
            Event::Capability {
                backend: Backend::Network,
                state: CapState::Available,
            },
        );
    }
    let mut resyncs = Vec::new();
    while let Some(ev) = sub2.try_recv().expect("drain") {
        if let Event::Resync(b) = ev {
            resyncs.push(b);
        }
    }
    assert_eq!(resyncs, vec![Backend::Network, Backend::Bluetooth]);
}

#[test]
fn sixty_four_concurrent_subscriptions_receive_and_teardown_cleanly() {
    let hub = Arc::new(Hub::new(64));
    let subs: Vec<_> = (0..64).map(|_| hub.subscribe(DomainSet::POWER)).collect();
    assert_eq!(hub.subscriber_count(), 64);

    hub.publish_capability(Backend::Power, CapState::Available);
    for sub in &subs {
        assert_eq!(
            sub.try_recv().expect("recv"),
            Some(Event::Capability {
                backend: Backend::Power,
                state: CapState::Available,
            })
        );
    }
    drop(subs);
    assert_eq!(hub.subscriber_count(), 0);
    assert!(hub.active_domains().is_empty());
}

#[test]
fn hundred_x_flapping_keeps_fd_count_stable() {
    let _exec = ouro_test::exec();
    let hub = Hub::new(32);
    let fd_before = open_fd_count();
    for i in 0..100u32 {
        let sub = hub.subscribe(DomainSet::SERVICES);
        hub.publish_capability(
            Backend::Services,
            if i % 2 == 0 {
                CapState::Available
            } else {
                CapState::Absent(ouro_system::AbsentReason::NotRunning)
            },
        );
        let _ = sub.try_recv().expect("recv");
        drop(sub);
    }
    assert_eq!(hub.subscriber_count(), 0);
    let fd_after = open_fd_count();
    assert!(
        fd_after <= fd_before + 2,
        "fd leak detected: before={fd_before}, after={fd_after}"
    );
}
