//! Safe, bounded, no-follow sysfs readers, writers, and `POLLPRI` baseline helper (`CORE-012`).
//!
//! All opens pass `O_NOFOLLOW | O_CLOEXEC` via `rustix` (zero `unsafe`). Missing attributes,
//! vanished devices (`ENODEV`), and permission denials (`EACCES`/`EPERM`) always map to typed
//! [`SystemError`] variants and never panic.

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::Path;

use ouro_runtime::error::Trace;
use rustix::fs::{CWD, Mode, OFlags, openat};
use rustix::io::Errno;

use crate::error::{AbsentReason, DeniedReason, InternalKind, SystemError};

/// Map a `rustix::io::Errno` from a sysfs open/read/write into a typed [`SystemError`].
fn map_sysfs_errno(errno: Errno) -> SystemError {
    match errno {
        Errno::LOOP => SystemError::Invalid {
            what: "sysfs",
            field: "symlink",
        },
        Errno::NOENT | Errno::NODEV | Errno::NOTDIR => SystemError::Absent {
            what: "sysfs",
            reason: AbsentReason::NoDevice,
        },
        Errno::ACCESS | Errno::PERM | Errno::ROFS => SystemError::Denied {
            what: "sysfs",
            reason: DeniedReason::Permission,
        },
        Errno::INVAL => SystemError::Invalid {
            what: "sysfs",
            field: "value",
        },
        Errno::BUSY => SystemError::Busy { what: "sysfs" },
        other => SystemError::Internal {
            kind: InternalKind::Io(io::Error::from(other).kind()),
            what: "sysfs",
            trace: Trace::capture(),
        },
    }
}

/// Open `path` with `O_NOFOLLOW | O_CLOEXEC` (read-only when `write == false`, write-only when
/// `write == true`).
///
/// Refuses symlinks with [`SystemError::Invalid`] (`field: "symlink"`), maps missing/vanished
/// devices to [`SystemError::Absent`], and maps permission errors to [`SystemError::Denied`].
///
/// ```
/// use std::path::Path;
/// use ouro_system::sysfs::open_nofollow;
/// use ouro_system::{AbsentReason, SystemError};
///
/// let err = open_nofollow(Path::new("/nonexistent/ouro-sysfs-doc"), false).unwrap_err();
/// assert!(matches!(err, SystemError::Absent { reason: AbsentReason::NoDevice, .. }));
/// ```
pub fn open_nofollow(path: &Path, write: bool) -> Result<OwnedFd, SystemError> {
    let mut flags = OFlags::NOFOLLOW | OFlags::CLOEXEC;
    if write {
        flags |= OFlags::WRONLY;
    } else {
        flags |= OFlags::RDONLY;
    }
    openat(CWD, path, flags, Mode::empty()).map_err(map_sysfs_errno)
}

/// Read an attribute from offset 0 via `pread` up to `max_bytes`.
///
/// Returns [`SystemError::Malformed`] if the attribute exceeds `max_bytes`.
///
/// ```no_run
/// use std::os::fd::AsFd;
/// use std::path::Path;
/// use ouro_system::sysfs::{open_nofollow, pread_at_zero};
///
/// let fd = open_nofollow(Path::new("/sys/firmware/acpi/platform_profile"), false)?;
/// let _bytes = pread_at_zero(fd.as_fd(), 64)?;
/// # Ok::<(), ouro_system::SystemError>(())
/// ```
pub fn pread_at_zero(fd: BorrowedFd<'_>, max_bytes: usize) -> Result<Vec<u8>, SystemError> {
    let limit = max_bytes.saturating_add(1);
    let mut buf = vec![0u8; limit];
    let mut offset: u64 = 0;
    let mut filled: usize = 0;

    while filled < limit {
        let Some(slice) = buf.get_mut(filled..) else {
            break;
        };
        match rustix::io::pread(fd, slice, offset) {
            Ok(0) => break,
            Ok(n) => {
                filled = filled.saturating_add(n);
                offset = offset.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
            }
            Err(Errno::INTR) => continue,
            Err(errno) => return Err(map_sysfs_errno(errno)),
        }
    }

    if filled > max_bytes {
        return Err(SystemError::Malformed {
            op: "sysfs",
            trace: Trace::capture(),
        });
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Read a sysfs attribute (no-follow) bounded to `max_bytes`.
///
/// ```
/// use std::path::Path;
/// use ouro_system::sysfs::read_bounded;
///
/// assert!(read_bounded(Path::new("/nonexistent/ouro-sysfs-attr"), 64).is_err());
/// ```
pub fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, SystemError> {
    let fd = open_nofollow(path, false)?;
    pread_at_zero(std::os::fd::AsFd::as_fd(&fd), max_bytes)
}

/// Read a UTF-8 sysfs attribute (no-follow), bounded to `max_bytes`, with trailing `\r`/`\n`
/// trimmed.
///
/// ```
/// use std::path::Path;
/// use ouro_system::sysfs::read_string_bounded;
///
/// assert!(read_string_bounded(Path::new("/nonexistent/ouro-sysfs-str"), 64).is_err());
/// ```
pub fn read_string_bounded(path: &Path, max_bytes: usize) -> Result<String, SystemError> {
    let bytes = read_bounded(path, max_bytes)?;
    let text = String::from_utf8(bytes).map_err(|err| {
        tracing::debug!(
            target: "ouro_system",
            valid_up_to = err.utf8_error().valid_up_to(),
            "sysfs attribute is not valid UTF-8"
        );
        SystemError::Malformed {
            op: "sysfs",
            trace: Trace::capture(),
        }
    })?;
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
}

/// Write `data` (bounded to `max_bytes`) to a sysfs attribute without following symlinks.
///
/// ```
/// use std::path::Path;
/// use ouro_system::SystemError;
/// use ouro_system::sysfs::write_bounded;
///
/// let err = write_bounded(Path::new("/nonexistent/ouro-sysfs-w"), b"12345", 4).unwrap_err();
/// assert!(matches!(err, SystemError::Invalid { what: "sysfs", .. }));
/// ```
pub fn write_bounded(path: &Path, data: &[u8], max_bytes: usize) -> Result<(), SystemError> {
    if data.len() > max_bytes {
        return Err(SystemError::Invalid {
            what: "sysfs",
            field: "length",
        });
    }
    let fd = open_nofollow(path, true)?;
    let mut written = 0usize;
    while written < data.len() {
        let Some(rest) = data.get(written..) else {
            break;
        };
        match rustix::io::write(&fd, rest) {
            Ok(0) => {
                return Err(SystemError::Internal {
                    kind: InternalKind::Io(io::ErrorKind::WriteZero),
                    what: "sysfs",
                    trace: Trace::capture(),
                });
            }
            Ok(n) => written = written.saturating_add(n),
            Err(Errno::INTR) => continue,
            Err(errno) => return Err(map_sysfs_errno(errno)),
        }
    }
    Ok(())
}

/// Open a sysfs attribute non-blocking with `O_NOFOLLOW | O_CLOEXEC` and perform the mandatory
/// baseline `pread` at offset 0 **before** registering `Interest::PRIORITY` with `Exec::watch_fd`
/// (`CORE-012` change-notification model).
///
/// ```
/// use std::path::Path;
/// use ouro_system::sysfs::open_with_baseline;
///
/// assert!(open_with_baseline(Path::new("/nonexistent/ouro-pollpri"), 64).is_err());
/// ```
pub fn open_with_baseline(
    path: &Path,
    max_bytes: usize,
) -> Result<(OwnedFd, Vec<u8>), SystemError> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = openat(CWD, path, flags, Mode::empty()).map_err(map_sysfs_errno)?;
    let baseline = pread_at_zero(std::os::fd::AsFd::as_fd(&fd), max_bytes)?;
    Ok((fd, baseline))
}
