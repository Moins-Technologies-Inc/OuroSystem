//! `PlanSysfs` seam and ACPI `platform_profile` `POLLPRI` watcher (`CORE-012e`).
//!
//! Protocol:
//! 1. `open_watch` opens the attribute (`O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK`) and
//!    reads the baseline at offset 0 **before** `Exec::watch_fd` registration.
//! 2. Registers `Interest::PRIORITY` only (`RealPlanSysfs`).
//! 3. On each wake, re-reads at offset 0 (re-arming kernfs) and emits only when the trimmed
//!    value changes.
//! 4. `Absent` (`ENOENT`/`ENODEV`) triggers `on_vanished` to re-detect the plan source.
//! 5. More than `pollpri_spin_per_s` wakes within 1 second without a value change stops the
//!    watcher and triggers `on_spin_degraded`.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ouro_runtime::error::Trace;
use ouro_runtime::{Exec, Interest, Job, RunError};
use tokio::sync::Notify;

use crate::error::{InternalKind, SystemError};
use crate::power::normalise::{MAX_RAW_PLAN_BYTES, parse_platform_profile_bytes};
use crate::sysfs::{open_with_baseline, pread_at_zero, read_bounded};

/// Maximum bytes read from `platform_profile` (32-byte value + newline margin).
const PROFILE_READ_MAX_BYTES: usize = MAX_RAW_PLAN_BYTES + 32;

/// Sliding window for the `POLLPRI` spin detector (`system.power.pollpri_spin_per_s`).
const SPIN_WINDOW: Duration = Duration::from_secs(1);

/// Seam abstracting `/sys/firmware/acpi/platform_profile` open, `pread`, and `POLLPRI` watch
/// so hermetic tests can drive the exact waiter protocol with a pipe or eventfd.
pub trait PlanSysfs: Send + Sync {
    /// Return `true` if the `platform_profile` attribute exists.
    fn exists(&self, path: &Path) -> bool;
    /// Bounded read of the `platform_profile` attribute.
    fn read_profile(&self, path: &Path) -> Result<Vec<u8>, SystemError>;
    /// Open the attribute and perform the mandatory baseline read **before** `Exec::watch_fd`
    /// registration.
    fn open_watch(&self, path: &Path) -> Result<(OwnedFd, Vec<u8>), SystemError>;
    /// Re-read the watched descriptor after a readiness wake (real sysfs uses `pread` at 0).
    fn read_watch(&self, fd: BorrowedFd<'_>) -> Result<Vec<u8>, SystemError>;
    /// Readiness interest passed to `Exec::watch_fd` (`Interest::PRIORITY` on real sysfs).
    fn watch_interest(&self) -> Interest {
        Interest::PRIORITY
    }
}

/// Real Linux sysfs implementation of [`PlanSysfs`] using `O_NOFOLLOW | O_CLOEXEC`,
/// `pread` at offset 0, and `Interest::PRIORITY` (`EPOLLPRI`).
///
/// ```
/// use ouro_runtime::Interest;
/// use ouro_system::power::{PlanSysfs, RealPlanSysfs};
///
/// assert_eq!(RealPlanSysfs.watch_interest(), Interest::PRIORITY);
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct RealPlanSysfs;

impl PlanSysfs for RealPlanSysfs {
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_profile(&self, path: &Path) -> Result<Vec<u8>, SystemError> {
        read_bounded(path, PROFILE_READ_MAX_BYTES)
    }

    fn open_watch(&self, path: &Path) -> Result<(OwnedFd, Vec<u8>), SystemError> {
        open_with_baseline(path, PROFILE_READ_MAX_BYTES)
    }

    fn read_watch(&self, fd: BorrowedFd<'_>) -> Result<Vec<u8>, SystemError> {
        pread_at_zero(fd, PROFILE_READ_MAX_BYTES)
    }

    fn watch_interest(&self) -> Interest {
        Interest::PRIORITY
    }
}

/// Guard owning a running `platform_profile` watcher task; dropping it stops the watcher and
/// closes the watched descriptor.
pub struct PlatformProfileWatchGuard {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
    job: Option<Job<()>>,
}

impl std::fmt::Debug for PlatformProfileWatchGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformProfileWatchGuard")
            .finish_non_exhaustive()
    }
}

impl Drop for PlatformProfileWatchGuard {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
        if let Some(job) = self.job.take() {
            job.abort();
        }
    }
}

fn map_watch_err(err: RunError) -> SystemError {
    match err {
        RunError::Reentrant { trace } => SystemError::Internal {
            kind: InternalKind::Reentrant,
            what: "power",
            trace,
        },
        RunError::Timeout => SystemError::Timeout { op: "power" },
        _ => SystemError::Internal {
            kind: InternalKind::Runtime,
            what: "power",
            trace: Trace::capture(),
        },
    }
}

/// Callbacks invoked by the `platform_profile` watcher on change, vanish, or spin degradation.
pub struct PlatformProfileCallbacks<FChange, FVanish, FSpin>
where
    FChange: FnMut(Box<str>) + Send + 'static,
    FVanish: FnOnce() + Send + 'static,
    FSpin: FnOnce() + Send + 'static,
{
    /// Invoked when the trimmed raw value changes.
    pub on_change: FChange,
    /// Invoked when the attribute vanishes (`ENOENT`/`ENODEV`).
    pub on_vanished: FVanish,
    /// Invoked when identical wakes exceed `spin_per_s` in 1 second.
    pub on_spin_degraded: FSpin,
}

/// Start watching `path` via `sysfs` and `Exec::watch_fd`, performing the baseline read
/// **before** descriptor registration.
///
/// Returns `(baseline_raw, guard)`.
pub fn spawn_platform_profile_watch<FChange, FVanish, FSpin>(
    exec: &Exec,
    sysfs: Arc<dyn PlanSysfs>,
    path: &Path,
    spin_per_s: u16,
    mut callbacks: PlatformProfileCallbacks<FChange, FVanish, FSpin>,
) -> Result<(Option<Box<str>>, PlatformProfileWatchGuard), SystemError>
where
    FChange: FnMut(Box<str>) + Send + 'static,
    FVanish: FnOnce() + Send + 'static,
    FSpin: FnOnce() + Send + 'static,
{
    // Step 1: open once and read baseline BEFORE Exec::watch_fd registration.
    let (fd, baseline_bytes) = sysfs.open_watch(path)?;
    let baseline_raw = parse_platform_profile_bytes(&baseline_bytes);

    // Step 2: register watch with Interest::PRIORITY (or fake seam interest).
    let watch = exec
        .watch_fd("power-platform-profile", fd, sysfs.watch_interest())
        .map_err(map_watch_err)?;

    let cancelled = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let c_flag = Arc::clone(&cancelled);
    let c_notify = Arc::clone(&notify);
    let mut last_raw = baseline_raw.clone();
    let max_spins = u32::from(spin_per_s.max(1));

    let job = exec.async_spawn("power-platform-profile", async move {
        let mut window_start = Instant::now();
        let mut identical_wakes: u32 = 0;

        loop {
            if c_flag.load(Ordering::Acquire) {
                break;
            }
            let ready_res = {
                let mut ready_fut = pin!(watch.ready());
                let mut cancel_fut = pin!(c_notify.notified());
                core::future::poll_fn(|cx| {
                    if c_flag.load(Ordering::Acquire)
                        || core::future::Future::poll(cancel_fut.as_mut(), cx).is_ready()
                    {
                        return core::task::Poll::Ready(None);
                    }
                    core::future::Future::poll(ready_fut.as_mut(), cx).map(Some)
                })
                .await
            };

            let Some(Ok(_ready)) = ready_res else {
                break;
            };

            match sysfs.read_watch(watch.get_ref().as_fd()) {
                Ok(bytes) => {
                    tracing::trace!(
                        target: "ouro_system",
                        bytes = bytes.len(),
                        "platform_profile POLLPRI read"
                    );
                    let next_raw = parse_platform_profile_bytes(&bytes);
                    if next_raw == last_raw {
                        if window_start.elapsed() >= SPIN_WINDOW {
                            window_start = Instant::now();
                            identical_wakes = 1;
                        } else {
                            identical_wakes = identical_wakes.saturating_add(1);
                            if identical_wakes > max_spins {
                                tracing::warn!(
                                    target: "ouro_system",
                                    source = "platform_profile",
                                    reason = "pollpri_spin",
                                    "platform_profile POLLPRI spin detector triggered; degrading"
                                );
                                (callbacks.on_spin_degraded)();
                                break;
                            }
                        }
                    } else {
                        last_raw.clone_from(&next_raw);
                        identical_wakes = 0;
                        window_start = Instant::now();
                        if let Some(raw) = next_raw {
                            (callbacks.on_change)(raw);
                        }
                    }
                }
                Err(SystemError::Absent { .. }) => {
                    tracing::warn!(
                        target: "ouro_system",
                        source = "platform_profile",
                        reason = "vanished",
                        "platform_profile attribute vanished; re-detecting plan source"
                    );
                    (callbacks.on_vanished)();
                    break;
                }
                Err(err) => {
                    tracing::warn!(
                        target: "ouro_system",
                        source = "platform_profile",
                        error = %err,
                        "platform_profile POLLPRI read failed; degrading"
                    );
                    (callbacks.on_spin_degraded)();
                    break;
                }
            }
        }
        drop(watch);
    });

    Ok((
        baseline_raw,
        PlatformProfileWatchGuard {
            cancelled,
            notify,
            job: Some(job),
        },
    ))
}
