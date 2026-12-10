//! Hermetic `PlanSysfs` `POLLPRI` waiter integration tests (`CORE-012e` Slice 1, `OuroSystem#15`).

#![cfg(feature = "power")]

use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_runtime::Interest;
use ouro_system::caps::CapabilityTracker;
use ouro_system::hub::Hub;
use ouro_system::power::{
    PlanReading, PlanSource, PlanSourceKind, PlanSysfs, PowerBackend, PowerEvent, PowerPlan,
    RealPlanSysfs,
};
use ouro_system::{AbsentReason, Backend, CapState, DomainSet, Event, SystemConfig, SystemError};
use ouro_test::dbus::TestBus;
use rustix::pipe::{PipeFlags, pipe_with};

/// Fake `PlanSysfs` driven by a non-blocking Unix pipe so tests deterministically trigger
/// readiness wakes, value changes, identical-value spins, and `ENODEV` vanish events.
struct PipePlanSysfs {
    present: AtomicBool,
    value: Mutex<Vec<u8>>,
    vanish_on_read: AtomicBool,
    baseline_reads: AtomicUsize,
    watch_reads: AtomicUsize,
    tx: Mutex<Option<OwnedFd>>,
}

impl PipePlanSysfs {
    fn new(initial: &str) -> Arc<Self> {
        Arc::new(Self {
            present: AtomicBool::new(true),
            value: Mutex::new(initial.as_bytes().to_vec()),
            vanish_on_read: AtomicBool::new(false),
            baseline_reads: AtomicUsize::new(0),
            watch_reads: AtomicUsize::new(0),
            tx: Mutex::new(None),
        })
    }

    fn set_and_notify(&self, new_val: &str) {
        *self.value.lock().expect("lock") = new_val.as_bytes().to_vec();
        self.poke();
    }

    fn poke(&self) {
        if let Some(tx) = self.tx.lock().expect("lock").as_ref() {
            let _ = rustix::io::write(tx, &[1u8]);
        }
    }

    fn trigger_vanish(&self) {
        self.present.store(false, Ordering::Release);
        self.vanish_on_read.store(true, Ordering::Release);
        self.poke();
    }
}

impl PlanSysfs for PipePlanSysfs {
    fn exists(&self, _path: &Path) -> bool {
        self.present.load(Ordering::Acquire)
    }

    fn read_profile(&self, _path: &Path) -> Result<Vec<u8>, SystemError> {
        if !self.present.load(Ordering::Acquire) {
            return Err(SystemError::Absent {
                what: "sysfs",
                reason: AbsentReason::NoDevice,
            });
        }
        Ok(self.value.lock().expect("lock").clone())
    }

    fn open_watch(&self, path: &Path) -> Result<(OwnedFd, Vec<u8>), SystemError> {
        let baseline = self.read_profile(path)?;
        self.baseline_reads.fetch_add(1, Ordering::AcqRel);
        let (rx, tx) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC).expect("pipe");
        *self.tx.lock().expect("lock") = Some(tx);
        Ok((rx, baseline))
    }

    fn read_watch(&self, fd: BorrowedFd<'_>) -> Result<Vec<u8>, SystemError> {
        let mut scratch = [0u8; 64];
        let _ = rustix::io::read(fd, &mut scratch);
        self.watch_reads.fetch_add(1, Ordering::AcqRel);
        if self.vanish_on_read.load(Ordering::Acquire) {
            return Err(SystemError::Absent {
                what: "sysfs",
                reason: AbsentReason::NoDevice,
            });
        }
        Ok(self.value.lock().expect("lock").clone())
    }

    fn watch_interest(&self) -> Interest {
        // Pipes cannot produce kernel EPOLLPRI; RealPlanSysfs uses Interest::PRIORITY.
        Interest::READABLE
    }
}

#[test]
fn real_plan_sysfs_registers_priority_interest_only() {
    let real = RealPlanSysfs;
    assert_eq!(real.watch_interest(), Interest::PRIORITY);
}

#[test]
fn plan_sysfs_seam_baseline_before_register_r18_custom_and_spin_detector() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let cfg: SystemConfig = serde_json::from_value(serde_json::json!({
        "power": { "pollpri_spin_per_s": 5 }
    }))
    .expect("power cfg");

    let hub = Arc::new(Hub::new(64));
    let caps = Arc::new(CapabilityTracker::new(Arc::clone(&hub)));
    let fake_sysfs = PipePlanSysfs::new("balanced\n");
    let backend = Arc::new(PowerBackend::new_with_seams(
        exec.clone(),
        bus,
        Arc::clone(&hub),
        Arc::clone(&caps),
        cfg,
        Arc::clone(&fake_sysfs) as Arc<dyn PlanSysfs>,
        PathBuf::from("/nonexistent/power_supply"),
    ));

    let sub = hub.subscribe(DomainSet::POWER_PLAN);
    let _watch = backend.activate_domain(DomainSet::POWER_PLAN);

    assert_eq!(fake_sysfs.baseline_reads.load(Ordering::Acquire), 1);
    assert_eq!(
        backend.active_source(),
        Some(PlanSourceKind::PlatformProfile)
    );
    let cur = backend.current().expect("current");
    assert_eq!(cur.plan, Some(PowerPlan::Balanced));
    assert_eq!(cur.raw.as_ref(), "balanced");

    // R18: balanced -> custom -> balanced emits Plan(None, "custom") then Plan(Some(Balanced)).
    fake_sysfs.set_and_notify("custom\n");
    let ev1 = sub
        .recv_timeout(Duration::from_secs(2))
        .expect("recv1")
        .expect("plan event 1");
    assert_eq!(
        ev1,
        Event::Power(PowerEvent::Plan(PlanReading {
            plan: None,
            raw: "custom".into(),
            source: PlanSourceKind::PlatformProfile,
        }))
    );

    fake_sysfs.set_and_notify("balanced\n");
    let ev2 = sub
        .recv_timeout(Duration::from_secs(2))
        .expect("recv2")
        .expect("plan event 2");
    assert_eq!(
        ev2,
        Event::Power(PowerEvent::Plan(PlanReading {
            plan: Some(PowerPlan::Balanced),
            raw: "balanced".into(),
            source: PlanSourceKind::PlatformProfile,
        }))
    );

    // Spin detector: > 5 identical wakes in 1 second degrades the backend and stops watching.
    for _ in 0..8 {
        fake_sysfs.poke();
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut saw_degraded = false;
    for _ in 0..40 {
        if matches!(caps.snapshot().state(Backend::Power), CapState::Degraded(_)) {
            saw_degraded = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_degraded, "spin detector must mark Power as Degraded");
}

#[test]
fn plan_sysfs_vanish_redetects_source_and_emits_plan_source_none() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let hub = Arc::new(Hub::new(64));
    let caps = Arc::new(CapabilityTracker::new(Arc::clone(&hub)));
    let fake_sysfs = PipePlanSysfs::new("performance\n");
    let backend = Arc::new(PowerBackend::new_with_seams(
        exec.clone(),
        bus,
        Arc::clone(&hub),
        Arc::clone(&caps),
        SystemConfig::default(),
        Arc::clone(&fake_sysfs) as Arc<dyn PlanSysfs>,
        PathBuf::from("/nonexistent/power_supply"),
    ));

    let sub = hub.subscribe(DomainSet::POWER_PLAN);
    let _watch = backend.activate_domain(DomainSet::POWER_PLAN);
    assert_eq!(
        backend.active_source(),
        Some(PlanSourceKind::PlatformProfile)
    );

    fake_sysfs.trigger_vanish();
    let mut saw_none_source = false;
    for _ in 0..10 {
        if let Some(ev) = sub.recv_timeout(Duration::from_millis(300)).expect("recv")
            && ev == Event::Power(PowerEvent::PlanSource(None))
        {
            saw_none_source = true;
            break;
        }
    }
    assert!(
        saw_none_source,
        "vanished platform_profile must re-detect and emit PlanSource(None)"
    );
    assert_eq!(backend.active_source(), None);
}
