//! Bounded one-shot CLI runner and long-lived stream child lifecycle over [`Exec::spawn_process`]
//! (`CORE-012` R12, owner decisions 4 & 7).
//!
//! Every child process is spawned exclusively through [`Exec::spawn_process`] (which strips
//! GPU-selection variables per R12 and uses zero `unsafe`). One-shot commands enforce
//! `LC_ALL=C`, `system.exec.timeout_ms`, and `system.exec.max_output_bytes`. Long-lived stream
//! children (`pw-dump -N -m`, `mullvad status listen`, `sunsetr ... --follow`) keep the `EPIPE`
//! stdout-pipe tie, apply `system.children.*` backoff/restart bounds, and are killed and reaped
//! on guard drop.

use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ouro_runtime::error::Trace;
use ouro_runtime::{Exec, Interest, Job, ProcessSpec};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::Errno;
use tokio::sync::Notify;

use crate::config::{ChildrenConfig, ExecConfig};
use crate::error::{AbsentReason, DeniedReason, InternalKind, SystemError};
use crate::text::sanitize_bytes;

/// Captured output of a bounded one-shot subprocess run by [`run_oneshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    /// Exit status code (`None` if terminated by signal).
    pub status_code: Option<i32>,
    /// Captured stdout bytes (bounded by `max_output_bytes`).
    pub stdout: Vec<u8>,
    /// Captured stderr bytes (bounded by `max_output_bytes`).
    pub stderr: Vec<u8>,
    /// `true` if stdout + stderr exceeded `max_output_bytes` and was truncated.
    pub truncated: bool,
}

/// Pure bounded capture and line-splitting helper for one-shot CLI output (also exercised by
/// the `sys_exec_output` fuzz target).
///
/// ```
/// use ouro_system::exec::bounded_capture_lines;
///
/// let (lines, trunc) = bounded_capture_lines(b"alpha\nbeta\n", 64);
/// assert!(!trunc);
/// assert_eq!(lines, vec!["alpha", "beta"]);
/// ```
#[must_use]
pub fn bounded_capture_lines(raw: &[u8], max_bytes: usize) -> (Vec<String>, bool) {
    let truncated = raw.len() > max_bytes;
    let bounded = raw.get(..max_bytes.min(raw.len())).unwrap_or(&[]);
    let mut lines = Vec::new();
    for line in bounded.split(|&b| b == b'\n') {
        let trimmed = line.strip_suffix(b"\r").unwrap_or(line);
        if !trimmed.is_empty() {
            lines.push(sanitize_bytes(trimmed, 4_096));
        }
    }
    (lines, truncated)
}

fn map_spawn_io_error(err: &io::Error) -> SystemError {
    match err.kind() {
        io::ErrorKind::NotFound => SystemError::Absent {
            what: "exec",
            reason: AbsentReason::NotInstalled,
        },
        io::ErrorKind::PermissionDenied => SystemError::Denied {
            what: "exec",
            reason: DeniedReason::Permission,
        },
        kind => SystemError::Internal {
            kind: InternalKind::Io(kind),
            what: "exec",
            trace: Trace::capture(),
        },
    }
}

fn set_nonblocking(fd: &OwnedFd) -> Result<(), SystemError> {
    let flags = fcntl_getfl(fd).map_err(|errno| SystemError::Internal {
        kind: InternalKind::Io(io::Error::from(errno).kind()),
        what: "exec",
        trace: Trace::capture(),
    })?;
    fcntl_setfl(fd, flags | OFlags::NONBLOCK).map_err(|errno| SystemError::Internal {
        kind: InternalKind::Io(io::Error::from(errno).kind()),
        what: "exec",
        trace: Trace::capture(),
    })
}

fn drain_pipe_bounded(
    fd: &OwnedFd,
    dst: &mut Vec<u8>,
    remaining_budget: &mut usize,
    truncated: &mut bool,
) -> bool {
    let mut scratch = [0u8; 2_048];
    loop {
        match rustix::io::read(fd, &mut scratch) {
            Ok(0) => return true, // EOF
            Ok(n) => {
                if let Some(chunk) = scratch.get(..n) {
                    if *remaining_budget > 0 {
                        let take = n.min(*remaining_budget);
                        if let Some(part) = chunk.get(..take) {
                            dst.extend_from_slice(part);
                        }
                        *remaining_budget = remaining_budget.saturating_sub(take);
                        if take < n {
                            *truncated = true;
                        }
                    } else {
                        *truncated = true;
                    }
                }
            }
            Err(Errno::AGAIN) => return false,
            Err(Errno::INTR) => continue,
            Err(_) => return true,
        }
    }
}

/// Run an absolute-path executable once with `LC_ALL=C`, bounded output (`max_output_bytes`),
/// and an overall deadline (`timeout_ms`).
///
/// Refuses non-absolute paths with [`SystemError::Invalid`] and refuses async worker threads
/// with [`InternalKind::Reentrant`] (R10, R21). Kills and reaps the child on timeout.
pub fn run_oneshot(
    exec: &Exec,
    program: &Path,
    args: &[&str],
    cfg: &ExecConfig,
) -> Result<ExecOutput, SystemError> {
    if !program.is_absolute() {
        return Err(SystemError::Invalid {
            what: "exec",
            field: "program",
        });
    }
    if ouro_runtime::on_async_worker() {
        return Err(SystemError::Internal {
            kind: InternalKind::Reentrant,
            what: "exec",
            trace: Trace::capture(),
        });
    }

    let spec = ProcessSpec::new(program)
        .args(args.iter().copied())
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = exec
        .spawn_process("ouro-exec", spec)
        .wait()
        .map_err(|err| {
            tracing::debug!(target: "ouro_system", error = %err, "exec spawn_process job failed");
            SystemError::Internal {
                kind: InternalKind::Runtime,
                what: "exec",
                trace: Trace::capture(),
            }
        })?
        .map_err(|e| map_spawn_io_error(&e))?;

    let stdout_fd = child.stdout.take().map(OwnedFd::from);
    let stderr_fd = child.stderr.take().map(OwnedFd::from);
    if let Some(ref fd) = stdout_fd {
        set_nonblocking(fd)?;
    }
    if let Some(ref fd) = stderr_fd {
        set_nonblocking(fd)?;
    }

    let deadline = Instant::now() + Duration::from_millis(u64::from(*cfg.timeout_ms()));
    let mut remaining_budget = usize::try_from(*cfg.max_output_bytes()).unwrap_or(65_536);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut truncated = false;
    let mut out_eof = stdout_fd.is_none();
    let mut err_eof = stderr_fd.is_none();

    let status = loop {
        if !out_eof && let Some(ref fd) = stdout_fd {
            out_eof = drain_pipe_bounded(fd, &mut stdout, &mut remaining_budget, &mut truncated);
        }
        if !err_eof && let Some(ref fd) = stderr_fd {
            err_eof = drain_pipe_bounded(fd, &mut stderr, &mut remaining_budget, &mut truncated);
        }

        if let Some(exit) = child.try_wait().map_err(|e| SystemError::Internal {
            kind: InternalKind::Io(e.kind()),
            what: "exec",
            trace: Trace::capture(),
        })? {
            if !out_eof && let Some(ref fd) = stdout_fd {
                out_eof =
                    drain_pipe_bounded(fd, &mut stdout, &mut remaining_budget, &mut truncated);
            }
            if !err_eof && let Some(ref fd) = stderr_fd {
                err_eof =
                    drain_pipe_bounded(fd, &mut stderr, &mut remaining_budget, &mut truncated);
            }
            if out_eof && err_eof {
                tracing::trace!(target: "ouro_system", "exec pipes drained on exit");
            }
            break exit;
        }

        if Instant::now() >= deadline {
            kill_and_reap_child(&mut child);
            return Err(SystemError::Timeout { op: "exec" });
        }
        std::thread::sleep(Duration::from_millis(5));
    };

    Ok(ExecOutput {
        status_code: status.code(),
        stdout,
        stderr,
        truncated,
    })
}

/// Specification for a long-lived line-oriented stream child (`pw-dump -N -m`,
/// `mullvad status listen`, `sunsetr status --json --follow`).
#[derive(Debug, Clone)]
pub struct StreamChildSpec {
    /// Static diagnostic name for `Exec::spawn_process` and `Exec::watch_fd`.
    pub name: &'static str,
    /// Absolute path to the executable.
    pub program: PathBuf,
    /// Command-line arguments.
    pub args: Vec<String>,
    /// Additional child-only environment variables (`LC_ALL=C` is always set).
    pub extra_env: Vec<(String, String)>,
}

/// Guard owning a long-lived stream child process and its restart-backoff supervision task.
///
/// Dropping this guard cancels the task, kills the active child, and reaps it synchronously so
/// no zombie or orphan remains.
pub struct StreamChildGuard {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
    active_child: Arc<Mutex<Option<Child>>>,
    job: Option<Job<()>>,
}

impl std::fmt::Debug for StreamChildGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamChildGuard").finish_non_exhaustive()
    }
}

impl Drop for StreamChildGuard {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
        if let Some(job) = self.job.take() {
            job.abort();
        }
        let child = self
            .active_child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut c) = child {
            kill_and_reap_child(&mut c);
        }
    }
}

fn kill_and_reap_child(child: &mut Child) {
    if let Err(err) = child.kill() {
        tracing::debug!(target: "ouro_system", io_kind = ?err.kind(), "child kill returned error");
    }
    if let Err(err) = child.wait() {
        tracing::debug!(target: "ouro_system", io_kind = ?err.kind(), "child wait returned error");
    }
}

fn kill_and_reap_shared(slot: &Arc<Mutex<Option<Child>>>) {
    let child = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(mut c) = child {
        kill_and_reap_child(&mut c);
    }
}

/// Spawn a supervised long-lived line-oriented stream child via [`Exec::spawn_process`].
///
/// Delivers each newline-delimited line (bounded to `max_line_bytes`) to `on_line`. On EOF,
/// restarts with exponential backoff (`cfg.backoff_ms()`) up to `cfg.max_restarts_per_min()`
/// restarts per minute, then invokes `on_exhausted` and stops.
pub fn spawn_stream_child<F, E>(
    exec: &Exec,
    spec: StreamChildSpec,
    cfg: ChildrenConfig,
    max_line_bytes: usize,
    mut on_line: F,
    mut on_exhausted: E,
) -> Result<StreamChildGuard, SystemError>
where
    F: FnMut(String) + Send + 'static,
    E: FnMut() + Send + 'static,
{
    if !spec.program.is_absolute() {
        return Err(SystemError::Invalid {
            what: "exec",
            field: "program",
        });
    }

    let cancelled = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let active_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

    let c_flag = Arc::clone(&cancelled);
    let c_notify = Arc::clone(&notify);
    let c_child = Arc::clone(&active_child);
    let exec_c = exec.clone();
    let max_line = max_line_bytes.max(64);

    let job = exec.async_spawn(spec.name, async move {
        let mut restart_times: VecDeque<Instant> = VecDeque::new();
        let mut backoff_ms = u64::from(cfg.backoff_ms().min_ms);
        let max_backoff_ms = u64::from(cfg.backoff_ms().max_ms).max(backoff_ms);
        let max_restarts = usize::from(*cfg.max_restarts_per_min());

        loop {
            if c_flag.load(Ordering::Acquire) {
                break;
            }

            let mut proc_spec = ProcessSpec::new(&spec.program)
                .args(spec.args.iter().cloned())
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            for (k, v) in &spec.extra_env {
                proc_spec = proc_spec.env(k, v);
            }

            let spawned = exec_c.spawn_process(spec.name, proc_spec).await;
            let mut child = match spawned {
                Ok(Ok(c)) => c,
                Ok(Err(_)) | Err(_) => {
                    on_exhausted();
                    break;
                }
            };

            let Some(stdout_pipe) = child.stdout.take() else {
                kill_and_reap_child(&mut child);
                break;
            };
            let stdout_fd = OwnedFd::from(stdout_pipe);
            if set_nonblocking(&stdout_fd).is_err() {
                kill_and_reap_child(&mut child);
                break;
            }

            {
                let mut slot = c_child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *slot = Some(child);
            }

            let Ok(watch) = exec_c.watch_fd(spec.name, stdout_fd, Interest::READABLE) else {
                kill_and_reap_shared(&c_child);
                break;
            };

            let mut line_buf = Vec::new();
            let mut scratch = [0u8; 2_048];
            let mut eof = false;

            while !eof && !c_flag.load(Ordering::Acquire) {
                let ready_res = {
                    let mut ready_fut = std::pin::pin!(watch.ready());
                    let mut cancel_fut = std::pin::pin!(c_notify.notified());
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
                if !matches!(ready_res, Some(Ok(_))) {
                    break;
                }

                loop {
                    match rustix::io::read(watch.get_ref(), &mut scratch) {
                        Ok(0) => {
                            eof = true;
                            break;
                        }
                        Ok(n) => {
                            if let Some(chunk) = scratch.get(..n) {
                                for &b in chunk {
                                    if b == b'\n' {
                                        let line = String::from_utf8_lossy(&line_buf)
                                            .trim_end_matches('\r')
                                            .to_owned();
                                        line_buf.clear();
                                        on_line(line);
                                    } else if line_buf.len() < max_line {
                                        line_buf.push(b);
                                    }
                                }
                            }
                        }
                        Err(Errno::AGAIN) => break,
                        Err(Errno::INTR) => continue,
                        Err(_) => {
                            eof = true;
                            break;
                        }
                    }
                }
            }

            drop(watch);
            kill_and_reap_shared(&c_child);

            if c_flag.load(Ordering::Acquire) {
                break;
            }

            let now = Instant::now();
            while let Some(&front) = restart_times.front() {
                if now.duration_since(front) >= Duration::from_secs(60) {
                    restart_times.pop_front();
                } else {
                    break;
                }
            }
            if restart_times.len() >= max_restarts {
                tracing::warn!(
                    target: "ouro_system",
                    source = spec.name,
                    "stream child exceeded max_restarts_per_min; reporting Absent"
                );
                on_exhausted();
                break;
            }
            restart_times.push_back(now);
            tracing::warn!(
                target: "ouro_system",
                source = spec.name,
                backoff_ms,
                "stream child exited; scheduling restart"
            );

            let sleep_fut = exec_c.sleep(Duration::from_millis(backoff_ms));
            let cancel_fut = c_notify.notified();
            let cancelled_during_sleep = {
                let mut sleep_fut = std::pin::pin!(sleep_fut);
                let mut cancel_fut = std::pin::pin!(cancel_fut);
                core::future::poll_fn(|cx| {
                    if c_flag.load(Ordering::Acquire)
                        || core::future::Future::poll(cancel_fut.as_mut(), cx).is_ready()
                    {
                        return core::task::Poll::Ready(true);
                    }
                    core::future::Future::poll(sleep_fut.as_mut(), cx).map(|()| false)
                })
                .await
            };
            if cancelled_during_sleep {
                break;
            }
            backoff_ms = backoff_ms.saturating_mul(2).min(max_backoff_ms);
        }
    });

    Ok(StreamChildGuard {
        cancelled,
        notify,
        active_child,
        job: Some(job),
    })
}
