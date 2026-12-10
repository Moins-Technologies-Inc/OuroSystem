//! Linux file-descriptor readiness watchers built over [`Exec::watch_fd`] (`CORE-012` R13).
//!
//! Covers:
//! - Non-blocking readable descriptors (`Interest::READABLE`: sockets, pipes, eventfd)
//! - Sysfs `POLLPRI` attributes (`Interest::PRIORITY`) with mandatory baseline `pread`
//!   **before** registration and a spin detector
//! - Safe `rustix::fs::inotify` directory/file watcher (zero `unsafe`)

use std::ffi::OsString;
use std::io;
use std::ops::ControlFlow;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ouro_runtime::error::Trace;
use ouro_runtime::{Exec, Interest, Job, RunError};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;
use tokio::sync::Notify;

use crate::error::{AbsentReason, DeniedReason, InternalKind, SystemError};
use crate::sysfs::{open_with_baseline, pread_at_zero};

/// Maximum identical `POLLPRI` wakeups allowed within [`SPIN_WINDOW`] before degrading.
const MAX_SPINS_PER_WINDOW: u32 = 64;
/// Sliding window duration for the `POLLPRI` spin detector.
const SPIN_WINDOW: Duration = Duration::from_millis(100);

/// Guard owning one `Exec::watch_fd` background watcher task.
///
/// Dropping this guard cancels the task, which drops the [`ouro_runtime::FdWatch`] and closes
/// its [`OwnedFd`].
pub struct FdWatcherGuard {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
    job: Option<Job<()>>,
}

impl std::fmt::Debug for FdWatcherGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FdWatcherGuard").finish_non_exhaustive()
    }
}

impl Drop for FdWatcherGuard {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
        if let Some(job) = self.job.take() {
            job.abort();
        }
    }
}

fn map_run_error(err: RunError, what: &'static str) -> SystemError {
    match err {
        RunError::Reentrant { trace } => SystemError::Internal {
            kind: InternalKind::Reentrant,
            what,
            trace,
        },
        RunError::Timeout => SystemError::Timeout { op: what },
        RunError::ShuttingDown => SystemError::Internal {
            kind: InternalKind::Runtime,
            what,
            trace: Trace::capture(),
        },
        other => {
            tracing::debug!(target: "ouro_system", what, error = %other, "watch_fd error");
            SystemError::Internal {
                kind: InternalKind::Runtime,
                what,
                trace: Trace::capture(),
            }
        }
    }
}

/// Register a non-blocking [`OwnedFd`] with `Exec::watch_fd(name, fd, Interest::READABLE)` and
/// spawn one `Exec::async_spawn` task that invokes `on_ready` on every readiness notification.
///
/// `on_ready` must perform only non-blocking work (draining to `EAGAIN`) and return
/// [`ControlFlow::Break`] on EOF or unrecoverable error.
pub fn watch_readable<F>(
    exec: &Exec,
    name: &'static str,
    fd: OwnedFd,
    mut on_ready: F,
) -> Result<FdWatcherGuard, SystemError>
where
    F: FnMut(&OwnedFd) -> ControlFlow<()> + Send + 'static,
{
    let watch = exec
        .watch_fd(name, fd, Interest::READABLE)
        .map_err(|e| map_run_error(e, name))?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let c_flag = Arc::clone(&cancelled);
    let c_notify = Arc::clone(&notify);

    let job = exec.async_spawn(name, async move {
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
            if matches!(on_ready(watch.get_ref()), ControlFlow::Break(())) {
                break;
            }
        }
        drop(watch);
    });

    Ok(FdWatcherGuard {
        cancelled,
        notify,
        job: Some(job),
    })
}

/// Watch a sysfs attribute that supports `sysfs_notify` (`POLLPRI`) via `Interest::PRIORITY`.
///
/// Performs the mandatory baseline `pread` at offset 0 **before** registering with
/// `Exec::watch_fd` so the initial kernel `POLLPRI` state is consumed and does not produce a
/// spurious first wakeup (`CORE-012` change-notification model). Includes a spin detector that
/// stops the watcher if more than 64 identical wakeups occur within 100 ms.
///
/// Returns `(baseline_bytes, FdWatcherGuard)`.
pub fn watch_sysfs_pollpri<F>(
    exec: &Exec,
    name: &'static str,
    path: &Path,
    max_bytes: usize,
    on_change: F,
) -> Result<(Vec<u8>, FdWatcherGuard), SystemError>
where
    F: FnMut(Vec<u8>) + Send + 'static,
{
    // Mandatory baseline read BEFORE Exec::watch_fd registration.
    let (fd, baseline) = open_with_baseline(path, max_bytes)?;
    let guard = watch_fd_pollpri(exec, name, fd, baseline.clone(), max_bytes, on_change)?;
    Ok((baseline, guard))
}

/// Register an already-opened, baseline-read descriptor with `Interest::PRIORITY` and a spin
/// detector (`CORE-012` sysfs `POLLPRI` protocol).
pub fn watch_fd_pollpri<F>(
    exec: &Exec,
    name: &'static str,
    fd: OwnedFd,
    baseline: Vec<u8>,
    max_bytes: usize,
    mut on_change: F,
) -> Result<FdWatcherGuard, SystemError>
where
    F: FnMut(Vec<u8>) + Send + 'static,
{
    let watch = exec
        .watch_fd(name, fd, Interest::PRIORITY)
        .map_err(|e| map_run_error(e, name))?;

    let cancelled = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let c_flag = Arc::clone(&cancelled);
    let c_notify = Arc::clone(&notify);
    let mut last_value = baseline.clone();

    let job = exec.async_spawn(name, async move {
        let mut window_start = Instant::now();
        let mut identical_spins: u32 = 0;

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

            match pread_at_zero(watch.get_ref().as_fd(), max_bytes) {
                Ok(current) => {
                    if current == last_value {
                        if window_start.elapsed() > SPIN_WINDOW {
                            window_start = Instant::now();
                            identical_spins = 1;
                        } else {
                            identical_spins = identical_spins.saturating_add(1);
                            if identical_spins > MAX_SPINS_PER_WINDOW {
                                tracing::warn!(
                                    target: "ouro_system",
                                    source = name,
                                    "sysfs POLLPRI spin detector triggered; degrading watcher"
                                );
                                break;
                            }
                        }
                    } else {
                        last_value.clone_from(&current);
                        identical_spins = 0;
                        window_start = Instant::now();
                        on_change(current);
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        target: "ouro_system",
                        source = name,
                        error = %err,
                        "sysfs POLLPRI pread failed; stopping watcher"
                    );
                    break;
                }
            }
        }
        drop(watch);
    });

    Ok(FdWatcherGuard {
        cancelled,
        notify,
        job: Some(job),
    })
}

/// One decoded Linux `inotify` event returned by [`InotifyWatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InotifyEvent {
    /// Watch descriptor returned by [`InotifyWatch::add_watch`].
    pub wd: i32,
    /// Event flags reported by the kernel.
    pub events: ReadFlags,
    /// Optional entry filename relative to the watched directory.
    pub name: Option<OsString>,
}

/// Safe Linux `inotify` watcher built over `rustix::fs::inotify` and [`Exec::watch_fd`]
/// (zero `unsafe`).
///
/// ```
/// use ouro_system::fdwatch::InotifyWatch;
///
/// let watch = InotifyWatch::new().expect("inotify_init1");
/// drop(watch);
/// ```
pub struct InotifyWatch {
    fd: OwnedFd,
}

impl std::fmt::Debug for InotifyWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InotifyWatch").finish_non_exhaustive()
    }
}

impl InotifyWatch {
    /// Create a new non-blocking, close-on-exec `inotify` instance.
    pub fn new() -> Result<Self, SystemError> {
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).map_err(|errno| {
            SystemError::Internal {
                kind: InternalKind::Io(io::Error::from(errno).kind()),
                what: "inotify",
                trace: Trace::capture(),
            }
        })?;
        Ok(Self { fd })
    }

    /// Add a watch for `path` with `flags`, returning its watch descriptor (`wd`).
    pub fn add_watch(&self, path: &Path, flags: WatchFlags) -> Result<i32, SystemError> {
        inotify::add_watch(&self.fd, path, flags).map_err(|errno| match errno {
            Errno::NOENT | Errno::NOTDIR => SystemError::Absent {
                what: "inotify",
                reason: AbsentReason::NoDevice,
            },
            Errno::ACCESS | Errno::PERM => SystemError::Denied {
                what: "inotify",
                reason: DeniedReason::Permission,
            },
            other => SystemError::Internal {
                kind: InternalKind::Io(io::Error::from(other).kind()),
                what: "inotify",
                trace: Trace::capture(),
            },
        })
    }

    /// Remove a previously added watch descriptor.
    pub fn remove_watch(&self, wd: i32) -> Result<(), SystemError> {
        inotify::remove_watch(&self.fd, wd).map_err(|errno| SystemError::Internal {
            kind: InternalKind::Io(io::Error::from(errno).kind()),
            what: "inotify",
            trace: Trace::capture(),
        })
    }

    /// Drain all currently queued `inotify` events from `fd` until `EAGAIN`.
    pub fn drain_events(fd: BorrowedFd<'_>) -> Result<Vec<InotifyEvent>, SystemError> {
        let mut out = Vec::new();
        let mut buf = [core::mem::MaybeUninit::<u8>::uninit(); 4_096];
        let mut reader = inotify::Reader::new(fd, &mut buf);
        loop {
            match reader.next() {
                Ok(ev) => {
                    let name = ev
                        .file_name()
                        .map(|cstr| OsString::from_vec(cstr.to_bytes().to_vec()));
                    out.push(InotifyEvent {
                        wd: ev.wd(),
                        events: ev.events(),
                        name,
                    });
                }
                Err(Errno::AGAIN) => break,
                Err(Errno::INTR) => continue,
                Err(other) => {
                    return Err(SystemError::Internal {
                        kind: InternalKind::Io(io::Error::from(other).kind()),
                        what: "inotify",
                        trace: Trace::capture(),
                    });
                }
            }
        }
        Ok(out)
    }

    /// Register this `inotify` descriptor with `Exec::watch_fd` and deliver drained event batches
    /// to `on_events`.
    pub fn into_watcher<F>(
        self,
        exec: &Exec,
        name: &'static str,
        mut on_events: F,
    ) -> Result<FdWatcherGuard, SystemError>
    where
        F: FnMut(Vec<InotifyEvent>) + Send + 'static,
    {
        watch_readable(exec, name, self.fd, move |fd| {
            match Self::drain_events(fd.as_fd()) {
                Ok(events) => {
                    if !events.is_empty() {
                        on_events(events);
                    }
                    ControlFlow::Continue(())
                }
                Err(err) => {
                    tracing::warn!(
                        target: "ouro_system",
                        source = name,
                        error = %err,
                        "inotify drain failed; stopping watcher"
                    );
                    ControlFlow::Break(())
                }
            }
        })
    }
}
