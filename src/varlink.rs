//! Minimal, bounded NUL-framed Varlink JSON client over Unix domain sockets (`CORE-012` S3/N4).
//!
//! Used by `CORE-012f` (sessions/users) and `CORE-009` (`ouro-privileged`) to query
//! `systemd-userdbd`. Enforces an overall per-call deadline (so a slow-drip server cannot
//! extend the timeout), bounds every reply to `system.varlink.max_reply_bytes`, wipes the
//! reply buffer with [`zeroize::Zeroize`] on every exit path (root callers receive password
//! hashes), and never logs raw reply contents.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ouro_runtime::error::Trace;
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with, sockopt,
};
use serde_json::Value;
use zeroize::Zeroize;

use crate::config::VarlinkConfig;
use crate::error::{AbsentReason, DeniedReason, InternalKind, SystemError};

/// Default `systemd-userdbd` multiplexer socket path.
pub const USERDB_SOCKET_PATH: &str = "/run/systemd/userdb/io.systemd.Multiplexer";

/// Guard that unconditionally wipes its byte buffer on drop (including early error returns).
struct ZeroizeBuf(Vec<u8>);

impl ZeroizeBuf {
    fn with_capacity(cap: usize) -> Self {
        Self(Vec::with_capacity(cap))
    }
}

impl Drop for ZeroizeBuf {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Parse one NUL-terminated Varlink JSON reply frame into its `parameters` [`Value`].
///
/// Exposed for unit tests and the `sys_varlink_reply` fuzz target.
///
/// ```
/// use ouro_system::varlink::parse_varlink_reply;
///
/// let val = parse_varlink_reply(b"{\"parameters\":{\"ok\":true}}\0", 1024).unwrap();
/// assert_eq!(val["ok"], true);
/// ```
pub fn parse_varlink_reply(frame: &[u8], max_reply_bytes: usize) -> Result<Value, SystemError> {
    if frame.len() > max_reply_bytes.saturating_add(1) {
        return Err(SystemError::Malformed {
            op: "userdb",
            trace: Trace::capture(),
        });
    }
    let Some(nul_pos) = frame.iter().position(|&b| b == 0) else {
        return Err(SystemError::Malformed {
            op: "userdb",
            trace: Trace::capture(),
        });
    };
    if nul_pos == 0 || nul_pos > max_reply_bytes {
        return Err(SystemError::Malformed {
            op: "userdb",
            trace: Trace::capture(),
        });
    }
    let Some(json_bytes) = frame.get(..nul_pos) else {
        return Err(SystemError::Malformed {
            op: "userdb",
            trace: Trace::capture(),
        });
    };

    let mut parsed: Value = serde_json::from_slice(json_bytes).map_err(|err| {
        tracing::debug!(
            target: "ouro_system",
            category = ?err.classify(),
            "varlink reply JSON parse error"
        );
        SystemError::Malformed {
            op: "userdb",
            trace: Trace::capture(),
        }
    })?;
    let Some(obj) = parsed.as_object_mut() else {
        return Err(SystemError::Malformed {
            op: "userdb",
            trace: Trace::capture(),
        });
    };

    if let Some(err_name) = obj.get("error").and_then(Value::as_str) {
        return Err(map_varlink_error_name(err_name));
    }

    Ok(obj.remove("parameters").unwrap_or(Value::Null))
}

fn map_varlink_error_name(name: &str) -> SystemError {
    match name {
        "io.systemd.UserDatabase.NoRecordFound" => SystemError::Gone { what: "userdb" },
        "org.varlink.service.PermissionDenied" => SystemError::Denied {
            what: "userdb",
            reason: DeniedReason::Permission,
        },
        "org.varlink.service.InvalidParameter" => SystemError::Invalid {
            what: "userdb",
            field: "parameters",
        },
        "org.varlink.service.InterfaceNotFound" | "org.varlink.service.MethodNotFound" => {
            SystemError::Unsupported { what: "userdb" }
        }
        _ => SystemError::Malformed {
            op: "userdb",
            trace: Trace::capture(),
        },
    }
}

/// Synchronous, bounded Varlink Unix-socket client (`CORE-012` S3/N4).
///
/// Must run on the caller's thread (or `Exec::blocking`), never on an async worker thread (R21).
///
/// ```
/// use std::path::PathBuf;
/// use ouro_system::VarlinkConfig;
/// use ouro_system::varlink::VarlinkClient;
///
/// let client = VarlinkClient::new(PathBuf::from("/nonexistent/userdb.sock"), VarlinkConfig::default());
/// assert!(client.call("io.systemd.UserDatabase.GetUserRecord", &serde_json::json!({})).is_err());
/// ```
#[derive(Debug, Clone)]
pub struct VarlinkClient {
    socket_path: PathBuf,
    config: VarlinkConfig,
}

impl VarlinkClient {
    /// Create a Varlink client targeting `socket_path` with `config` bounds.
    #[must_use]
    pub fn new(socket_path: PathBuf, config: VarlinkConfig) -> Self {
        Self {
            socket_path,
            config,
        }
    }

    /// Create a Varlink client targeting the standard `systemd-userdbd` multiplexer socket.
    #[must_use]
    pub fn userdb(config: VarlinkConfig) -> Self {
        Self::new(PathBuf::from(USERDB_SOCKET_PATH), config)
    }

    /// Borrow the configured socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Send a single NUL-framed Varlink call and return its `parameters` JSON value.
    ///
    /// Refused on `ouro-runtime` async worker threads with [`InternalKind::Reentrant`].
    pub fn call(&self, method: &str, parameters: &Value) -> Result<Value, SystemError> {
        if ouro_runtime::on_async_worker() {
            return Err(SystemError::Internal {
                kind: InternalKind::Reentrant,
                what: "userdb",
                trace: Trace::capture(),
            });
        }
        if method.is_empty() {
            return Err(SystemError::Invalid {
                what: "userdb",
                field: "method",
            });
        }

        let deadline = Instant::now() + Duration::from_millis(u64::from(*self.config.timeout_ms()));
        let max_reply = usize::try_from(*self.config.max_reply_bytes()).unwrap_or(65_536);

        let mut stream = connect_unix_with_deadline(&self.socket_path, deadline)?;

        let req_obj = serde_json::json!({
            "method": method,
            "parameters": parameters,
        });
        let encoded = serde_json::to_vec(&req_obj).map_err(|err| {
            tracing::debug!(
                target: "ouro_system",
                category = ?err.classify(),
                "varlink request encode error"
            );
            SystemError::Invalid {
                what: "userdb",
                field: "parameters",
            }
        })?;
        let mut req_bytes = ZeroizeBuf(encoded);
        req_bytes.0.push(0);

        write_all_with_deadline(&mut stream, &req_bytes.0, deadline)?;
        drop(req_bytes);

        let mut reply_buf = ZeroizeBuf::with_capacity(max_reply.min(4_096));
        read_nul_frame_with_deadline(&mut stream, &mut reply_buf.0, max_reply, deadline)?;

        parse_varlink_reply(&reply_buf.0, max_reply)
    }
}

fn remaining_or_timeout(deadline: Instant) -> Result<Duration, SystemError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(SystemError::Timeout { op: "userdb" });
    }
    Ok(rem)
}

fn connect_unix_with_deadline(path: &Path, deadline: Instant) -> Result<UnixStream, SystemError> {
    let addr = SocketAddrUnix::new(path).map_err(|errno| {
        tracing::debug!(target: "ouro_system", errno = errno.raw_os_error(), "invalid varlink socket path");
        SystemError::Invalid {
            what: "userdb",
            field: "socket_path",
        }
    })?;

    loop {
        let rem = remaining_or_timeout(deadline)?;
        let fd = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .map_err(|errno| SystemError::Internal {
            kind: InternalKind::Io(io::Error::from(errno).kind()),
            what: "userdb",
            trace: Trace::capture(),
        })?;

        sockopt::set_socket_timeout(&fd, sockopt::Timeout::Send, Some(rem)).map_err(|errno| {
            SystemError::Internal {
                kind: InternalKind::Io(io::Error::from(errno).kind()),
                what: "userdb",
                trace: Trace::capture(),
            }
        })?;

        match connect(&fd, &addr) {
            Ok(()) => return Ok(UnixStream::from(fd)),
            Err(Errno::INTR) => continue,
            Err(Errno::NOENT | Errno::CONNREFUSED) => {
                return Err(SystemError::Absent {
                    what: "userdb",
                    reason: AbsentReason::NotRunning,
                });
            }
            Err(Errno::ACCESS | Errno::PERM) => {
                return Err(SystemError::Denied {
                    what: "userdb",
                    reason: DeniedReason::Permission,
                });
            }
            Err(Errno::AGAIN | Errno::TIMEDOUT) => {
                return Err(SystemError::Timeout { op: "userdb" });
            }
            Err(errno) => {
                return Err(SystemError::Internal {
                    kind: InternalKind::Io(io::Error::from(errno).kind()),
                    what: "userdb",
                    trace: Trace::capture(),
                });
            }
        }
    }
}

fn write_all_with_deadline(
    stream: &mut UnixStream,
    data: &[u8],
    deadline: Instant,
) -> Result<(), SystemError> {
    let mut offset = 0usize;
    while offset < data.len() {
        let rem = remaining_or_timeout(deadline)?;
        stream
            .set_write_timeout(Some(rem))
            .map_err(|e| map_io_err(e, false))?;
        let Some(rest) = data.get(offset..) else {
            break;
        };
        match stream.write(rest) {
            Ok(0) => return Err(SystemError::Interrupted { op: "userdb" }),
            Ok(n) => offset = offset.saturating_add(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(map_io_err(e, false)),
        }
    }
    Ok(())
}

fn read_nul_frame_with_deadline(
    stream: &mut UnixStream,
    buf: &mut Vec<u8>,
    max_reply_bytes: usize,
    deadline: Instant,
) -> Result<(), SystemError> {
    let mut chunk = ZeroizeBuf(vec![0u8; 1_024]);
    let max_with_nul = max_reply_bytes.saturating_add(1);

    loop {
        let rem = remaining_or_timeout(deadline)?;
        stream
            .set_read_timeout(Some(rem))
            .map_err(|e| map_io_err(e, true))?;

        match stream.read(&mut chunk.0) {
            Ok(0) => return Err(SystemError::Interrupted { op: "userdb" }),
            Ok(n) => {
                let Some(slice) = chunk.0.get(..n) else {
                    break;
                };
                if let Some(rel_nul) = slice.iter().position(|&b| b == 0) {
                    let take = rel_nul.saturating_add(1);
                    if buf.len().saturating_add(take) > max_with_nul {
                        return Err(SystemError::Malformed {
                            op: "userdb",
                            trace: Trace::capture(),
                        });
                    }
                    if let Some(part) = slice.get(..take) {
                        buf.extend_from_slice(part);
                    }
                    return Ok(());
                }
                if buf.len().saturating_add(n) > max_reply_bytes {
                    return Err(SystemError::Malformed {
                        op: "userdb",
                        trace: Trace::capture(),
                    });
                }
                buf.extend_from_slice(slice);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(map_io_err(e, true)),
        }
    }
    Ok(())
}

fn map_io_err(err: io::Error, is_read: bool) -> SystemError {
    match err.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            SystemError::Timeout { op: "userdb" }
        }
        io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::UnexpectedEof => SystemError::Interrupted { op: "userdb" },
        io::ErrorKind::PermissionDenied => SystemError::Denied {
            what: "userdb",
            reason: DeniedReason::Permission,
        },
        kind => {
            tracing::debug!(
                target: "ouro_system",
                is_read,
                io_kind = ?kind,
                "varlink I/O error"
            );
            SystemError::Internal {
                kind: InternalKind::Io(kind),
                what: "userdb",
                trace: Trace::capture(),
            }
        }
    }
}
