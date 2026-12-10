//! Domain D-Bus helpers over `ouro-ipc` (`CORE-012` D-Bus usage rules R1, R7).
//!
//! `ouro-system` owns no D-Bus connection, no `block_on`, and no per-bus watcher threads.
//! Every outgoing call carries `NO_AUTO_START` and `CacheProperties::No` via [`ouro_ipc::Bus`];
//! explicit daemon activation goes exclusively through [`ActivationPolicy::activate_service`]
//! (`Bus::start_service`), and `org.freedesktop.portal.*` is refused unconditionally (criterion 13).

use std::collections::HashMap;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ouro_ipc::{
    Activation, Bus, CallOpts, Event as IpcEvent, Match, Props, SubOpts, Subscription as IpcSub,
    Target,
};
use ouro_runtime::{Exec, Job};
use tokio::sync::Notify;
use zbus::OwnedVariant;

use crate::config::ActivationConfig;
use crate::error::{AbsentReason, DeniedReason, SystemError};
use crate::hub::{EventKey, Hub};
use crate::{Backend, DomainSet, Event};

/// Well-known desktop portal bus name prefix that `ouro-system` must never contact (criterion 13).
const PORTAL_PREFIX: &str = "org.freedesktop.portal.";

/// Power-profiles-daemon bus names that must never be activated (CORE-012 §1).
const FORBIDDEN_ACTIVATION_NAMES: &[&str] = &[
    "org.freedesktop.UPower.PowerProfiles",
    "net.hadess.PowerProfiles",
];

/// Refuse any D-Bus destination under `org.freedesktop.portal.*` before sending a message
/// (`CORE-012` criterion 13: desktop appearance/portal lives exclusively in `ouro-ipc::portal`).
///
/// ```
/// use ouro_system::SystemError;
/// use ouro_system::dbus::refuse_portal_dest;
///
/// assert!(matches!(
///     refuse_portal_dest("org.freedesktop.portal.Desktop", "display"),
///     Err(SystemError::Unsupported { what: "display" })
/// ));
/// assert!(refuse_portal_dest("org.freedesktop.NetworkManager", "network").is_ok());
/// ```
pub fn refuse_portal_dest(dest: &str, what: &'static str) -> Result<(), SystemError> {
    if dest.starts_with(PORTAL_PREFIX) {
        return Err(SystemError::Unsupported { what });
    }
    Ok(())
}

/// Call a D-Bus method with `NO_AUTO_START` (enforced by `ouro-ipc`), refusing portal destinations
/// and never auto-retrying (E15).
pub fn call_no_auto_start<B, R>(
    bus: &Bus,
    to: &Target<'_>,
    method: &str,
    body: &B,
    opts: CallOpts,
) -> Result<R, SystemError>
where
    B: serde::Serialize + zbus::Type + Sync,
    R: serde::de::DeserializeOwned + zbus::Type + Send + 'static,
{
    refuse_portal_dest(to.dest, to.what)?;
    bus.call(to, method, body, opts).map_err(SystemError::from)
}

/// Read a single D-Bus property with `NO_AUTO_START` (`CacheProperties::No`), retrying up to
/// `retries` times on `Timeout` or `Absent(NotRunning)` as an idempotent read (Q3, E15).
pub fn get_prop_retry<R>(
    bus: &Bus,
    to: &Target<'_>,
    prop: &str,
    retries: u8,
) -> Result<R, SystemError>
where
    R: TryFrom<OwnedVariant> + Send + 'static,
    <R as TryFrom<OwnedVariant>>::Error: Into<zbus::Error>,
{
    refuse_portal_dest(to.dest, to.what)?;
    let attempts = usize::from(retries).saturating_add(1);
    let mut last_err = None;
    for attempt in 0..attempts {
        match bus.get_prop::<R>(to, prop).map_err(SystemError::from) {
            Ok(val) => return Ok(val),
            Err(err) => {
                let retryable = matches!(
                    err,
                    SystemError::Timeout { .. }
                        | SystemError::Absent {
                            reason: AbsentReason::NotRunning,
                            ..
                        }
                );
                if retryable && attempt + 1 < attempts {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last_err.unwrap_or(SystemError::Timeout { op: to.what }))
}

/// Read all properties of `to.iface` with `NO_AUTO_START` (`CacheProperties::No`), retrying up to
/// `retries` times on `Timeout` as an idempotent read (Q3, E15).
pub fn get_all_retry(bus: &Bus, to: &Target<'_>, retries: u8) -> Result<Props, SystemError> {
    refuse_portal_dest(to.dest, to.what)?;
    let attempts = usize::from(retries).saturating_add(1);
    let mut last_err = None;
    for attempt in 0..attempts {
        match bus.get_all(to).map_err(SystemError::from) {
            Ok(props) => return Ok(props),
            Err(err) => {
                if matches!(err, SystemError::Timeout { .. }) && attempt + 1 < attempts {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last_err.unwrap_or(SystemError::Timeout { op: to.what }))
}

/// Write a single D-Bus property with `NO_AUTO_START` and **zero** automatic retries (E15).
pub fn set_prop_no_retry<V: Into<zbus::Variant<'static>>>(
    bus: &Bus,
    to: &Target<'_>,
    prop: &str,
    value: V,
    opts: CallOpts,
) -> Result<(), SystemError> {
    refuse_portal_dest(to.dest, to.what)?;
    bus.set_prop(to, prop, value, opts)
        .map_err(SystemError::from)
}

/// Explicit D-Bus daemon activation policy backed by `system.activation.allowed` (R7, F1).
///
/// ```
/// use ouro_system::ActivationConfig;
/// use ouro_system::dbus::ActivationPolicy;
///
/// let policy = ActivationPolicy::new(&ActivationConfig::default());
/// assert!(policy.is_allowed("org.opensuse.Snapper"));
/// assert!(!policy.is_allowed("org.freedesktop.UPower.PowerProfiles"));
/// ```
#[derive(Debug, Clone)]
pub struct ActivationPolicy {
    allowed: Vec<String>,
}

impl ActivationPolicy {
    /// Build an activation policy from `[system.activation]`.
    #[must_use]
    pub fn new(cfg: &ActivationConfig) -> Self {
        Self {
            allowed: cfg.allowed().clone(),
        }
    }

    /// Return `true` only if `bus_name` is explicitly listed and not on the forbidden list.
    #[must_use]
    pub fn is_allowed(&self, bus_name: &str) -> bool {
        if FORBIDDEN_ACTIVATION_NAMES.contains(&bus_name) || bus_name.starts_with(PORTAL_PREFIX) {
            return false;
        }
        self.allowed.iter().any(|allowed| allowed == bus_name)
    }

    /// Explicitly activate `bus_name` via [`Bus::start_service`] with [`Activation::UserRequested`].
    ///
    /// Never retried (owner decision 4). Refuses unlisted names with [`SystemError::Denied`].
    pub fn activate_service(
        &self,
        bus: &Bus,
        bus_name: &str,
        what: &'static str,
    ) -> Result<(), SystemError> {
        refuse_portal_dest(bus_name, what)?;
        if !self.is_allowed(bus_name) {
            tracing::warn!(
                target: "ouro_system",
                backend = what,
                bus_name,
                "explicit activation refused by system.activation.allowed"
            );
            return Err(SystemError::Denied {
                what,
                reason: DeniedReason::Permission,
            });
        }
        match bus.start_service(bus_name, Activation::UserRequested, what) {
            Ok(()) => {
                tracing::info!(
                    target: "ouro_system",
                    backend = what,
                    bus_name,
                    "explicitly activated D-Bus service"
                );
                Ok(())
            }
            Err(err) => {
                let mapped = SystemError::from(err);
                tracing::warn!(
                    target: "ouro_system",
                    backend = what,
                    bus_name,
                    "explicit D-Bus service activation failed"
                );
                Err(mapped)
            }
        }
    }
}

/// Build a D-Bus signal [`Match`] rule with an explicit `sender` (D-Bus rule 6).
///
/// ```
/// use ouro_system::dbus::signal_match;
///
/// let m = signal_match("org.bluez", "org.freedesktop.DBus.ObjectManager", "InterfacesAdded");
/// assert_eq!(m.sender, Some("org.bluez"));
/// assert_eq!(m.member, Some("InterfacesAdded"));
/// ```
#[must_use]
pub const fn signal_match<'a>(sender: &'a str, iface: &'a str, member: &'a str) -> Match<'a> {
    Match::signal()
        .sender(sender)
        .interface(iface)
        .member(member)
}

/// Build a `PropertiesChanged` [`Match`] rule scoped to `sender`, optional `path`, and
/// `arg0 = iface_arg0`.
///
/// ```
/// use ouro_system::dbus::props_changed_match;
///
/// let m = props_changed_match("org.freedesktop.UPower", None, "org.freedesktop.UPower");
/// assert_eq!(m.member, Some("PropertiesChanged"));
/// assert_eq!(m.arg0, Some("org.freedesktop.UPower"));
/// ```
#[must_use]
pub const fn props_changed_match<'a>(
    sender: &'a str,
    path: Option<&'a str>,
    iface_arg0: &'a str,
) -> Match<'a> {
    let base = Match::signal()
        .sender(sender)
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .arg0(iface_arg0);
    match path {
        Some(p) => base.path(p),
        None => base,
    }
}

/// Build a `NameOwnerChanged` [`Match`] rule for well-known `name`.
///
/// ```
/// use ouro_system::dbus::name_owner_changed_match;
///
/// let m = name_owner_changed_match("org.bluez");
/// assert_eq!(m.arg0, Some("org.bluez"));
/// ```
#[must_use]
pub const fn name_owner_changed_match<'a>(name: &'a str) -> Match<'a> {
    Match::signal()
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg0(name)
}

/// Build an `ObjectManager` (`InterfacesAdded` / `InterfacesRemoved`) [`Match`] rule.
///
/// ```
/// use ouro_system::dbus::object_manager_match;
///
/// let m = object_manager_match("org.bluez", "/", "InterfacesAdded");
/// assert_eq!(m.path, Some("/"));
/// ```
#[must_use]
pub const fn object_manager_match<'a>(
    sender: &'a str,
    path: &'a str,
    member: &'a str,
) -> Match<'a> {
    Match::signal()
        .sender(sender)
        .path(path)
        .interface("org.freedesktop.DBus.ObjectManager")
        .member(member)
}

/// Declarative signal mapping table macro (`CORE-012` `signal_map!`).
///
/// Generates a pure, non-blocking dispatcher function mapping `(interface, member, path, msg)`
/// to `Option<(EventKey, Event)>`.
///
/// ```
/// use ouro_system::signal_map;
/// use ouro_system::hub::EventKey;
/// use ouro_system::{Backend, CapState, Event};
///
/// signal_map! {
///     fn demo_map(path, _msg) {
///         ("org.example.Demo", "Changed") => {
///             Some((
///                 EventKey::new(Backend::Power, path, "Changed"),
///                 Event::Capability { backend: Backend::Power, state: CapState::Available },
///             ))
///         }
///     }
/// }
///
/// let _fn_ref: fn(&str, &str, &str, &zbus::message::Message) -> Option<(EventKey, Event)> = demo_map;
/// ```
#[macro_export]
macro_rules! signal_map {
    (
        $(#[$meta:meta])*
        $vis:vis fn $fn_name:ident ($path:ident, $msg:ident) {
            $(
                ($iface:literal, $member:literal) => $body:expr
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis fn $fn_name(
            iface: &str,
            member: &str,
            $path: &str,
            $msg: &::zbus::message::Message,
        ) -> ::core::option::Option<($crate::hub::EventKey, $crate::Event)> {
            match (iface, member) {
                $(
                    ($iface, $member) => $body,
                )*
                _ => ::core::option::Option::None,
            }
        }
    };
}

/// Pure signal-map parser helper for fuzzing (`sys_signal_map`): validates interface/member
/// dispatch and UTF-8 / NUL hygiene on arbitrary signal metadata bytes without panicking.
///
/// ```
/// use ouro_system::dbus::parse_signal_dispatch_seed;
///
/// assert!(parse_signal_dispatch_seed(b"org.example.Iface\0Member\0/obj").is_some());
/// assert!(parse_signal_dispatch_seed(b"").is_none());
/// ```
#[must_use]
pub fn parse_signal_dispatch_seed(data: &[u8]) -> Option<(&str, &str, &str)> {
    let mut parts = data.split(|&b| b == 0);
    let iface = core::str::from_utf8(parts.next()?).ok()?;
    let member = core::str::from_utf8(parts.next()?).ok()?;
    let path = core::str::from_utf8(parts.next()?).ok()?;
    if iface.is_empty() || member.is_empty() || !path.starts_with('/') {
        return None;
    }
    Some((iface, member, path))
}

/// Subscribe-before-act completion waiter (D-Bus rule 7).
///
/// Installs the D-Bus match rule **before** the caller issues the acting method call, so any
/// completion signal arriving before the method reply is buffered in the `ouro-ipc` subscription
/// queue and resolved immediately by [`Self::wait_for`]. Dropping this guard removes the match
/// rule (`RemoveMatch`).
pub struct SubscribeBeforeAct<T, F>
where
    F: FnMut(IpcEvent) -> Option<(String, T)>,
{
    sub: IpcSub,
    what: &'static str,
    extract: F,
    buffered: HashMap<String, T>,
}

impl<T, F> SubscribeBeforeAct<T, F>
where
    F: FnMut(IpcEvent) -> Option<(String, T)>,
{
    /// Install `rule` on `bus` immediately, before issuing the acting D-Bus call.
    pub fn new(bus: &Bus, rule: Match<'_>, opts: SubOpts, extract: F) -> Result<Self, SystemError> {
        if let Some(sender) = rule.sender {
            refuse_portal_dest(sender, opts.what)?;
        }
        let what = opts.what;
        let sub = bus.subscribe(rule, opts).map_err(SystemError::from)?;
        Ok(Self {
            sub,
            what,
            extract,
            buffered: HashMap::new(),
        })
    }

    /// Wait up to `timeout` for the completion event matching `expected_key` (for example a
    /// systemd job object path or NM active-connection path).
    ///
    /// Checks already-buffered events first so completions that arrived before the method reply
    /// resolve immediately with zero extra wait.
    pub fn wait_for(&mut self, expected_key: &str, timeout: Duration) -> Result<T, SystemError> {
        if let Some(val) = self.buffered.remove(expected_key) {
            return Ok(val);
        }

        // Drain any events already queued while the acting call was in flight.
        for ev in self.sub.try_iter() {
            if matches!(ev, IpcEvent::Reconnected) {
                return Err(SystemError::Interrupted { op: self.what });
            }
            if let Some((key, val)) = (self.extract)(ev) {
                if key == expected_key {
                    return Ok(val);
                }
                self.buffered.insert(key, val);
            }
        }

        let deadline = Instant::now() + timeout;
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(SystemError::Timeout { op: self.what });
            }
            match self.sub.recv_timeout(rem).map_err(SystemError::from)? {
                None => return Err(SystemError::Timeout { op: self.what }),
                Some(IpcEvent::Reconnected) => {
                    return Err(SystemError::Interrupted { op: self.what });
                }
                Some(ev) => {
                    if let Some((key, val)) = (self.extract)(ev) {
                        if key == expected_key {
                            return Ok(val);
                        }
                        self.buffered.insert(key, val);
                    }
                }
            }
        }
    }
}

/// Guard owning one background D-Bus signal-to-[`Hub`] relay task on [`Exec::async_spawn`].
///
/// Dropping this guard cancels the relay task and drops the underlying `ouro-ipc`
/// [`IpcSub`], issuing `RemoveMatch` on the bus.
pub struct DbusRelayGuard {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
    job: Option<Job<()>>,
}

impl std::fmt::Debug for DbusRelayGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbusRelayGuard").finish_non_exhaustive()
    }
}

impl Drop for DbusRelayGuard {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
        if let Some(job) = self.job.take() {
            job.abort();
        }
    }
}

/// Spawn one small `Exec::async_spawn` task that maps events from an `ouro-ipc` subscription
/// into [`Hub`] without blocking (D-Bus change-notification model).
///
/// `ouro_ipc::Event::Resync` and `ouro_ipc::Event::Reconnected` automatically emit
/// [`Event::Resync`] for `backend`.
pub fn spawn_dbus_relay<F>(
    exec: &Exec,
    name: &'static str,
    backend: Backend,
    domain: DomainSet,
    sub: IpcSub,
    hub: Arc<Hub>,
    mut map_fn: F,
) -> DbusRelayGuard
where
    F: FnMut(IpcEvent) -> Option<(EventKey, Event)> + Send + 'static,
{
    let cancelled = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let c_flag = Arc::clone(&cancelled);
    let c_notify = Arc::clone(&notify);

    let job = exec.async_spawn(name, async move {
        let mut stream = pin!(sub.into_stream());
        loop {
            if c_flag.load(Ordering::Acquire) {
                break;
            }
            let next_ev = core::future::poll_fn(|cx| {
                if c_flag.load(Ordering::Acquire) {
                    return core::task::Poll::Ready(None);
                }
                futures_core::Stream::poll_next(stream.as_mut(), cx)
            });
            let cancel_fut = c_notify.notified();
            let ev_opt = {
                let mut next_ev = pin!(next_ev);
                let mut cancel_fut = pin!(cancel_fut);
                core::future::poll_fn(|cx| {
                    if c_flag.load(Ordering::Acquire)
                        || core::future::Future::poll(cancel_fut.as_mut(), cx).is_ready()
                    {
                        return core::task::Poll::Ready(None);
                    }
                    core::future::Future::poll(next_ev.as_mut(), cx)
                })
                .await
            };

            let Some(ev) = ev_opt else {
                break;
            };
            match ev {
                IpcEvent::Resync { .. } | IpcEvent::Reconnected => {
                    hub.publish_resync(backend);
                }
                other => {
                    if let Some((key, mapped)) = map_fn(other) {
                        hub.publish(domain, key, mapped);
                    }
                }
            }
        }
    });

    DbusRelayGuard {
        cancelled,
        notify,
        job: Some(job),
    }
}
