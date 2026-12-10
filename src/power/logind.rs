//! `systemd-logind` D-Bus helpers (`Can*`, `perform`, `ListInhibitors`, `Inhibit`, lid state)
//! (`CORE-012e`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ouro_ipc::{Bus, CallOpts, Target};
use ouro_runtime::error::Trace;

use crate::Permission;
use crate::dbus::{call_no_auto_start, get_all_retry};
use crate::error::SystemError;
use crate::power::{Inhibitor, LidInhibitor, LidState, PowerAction};
use crate::text::sanitize_text;

/// `systemd-logind` well-known bus name.
pub const LOGIND_DEST: &str = "org.freedesktop.login1";
/// `systemd-logind` manager object path.
pub const LOGIND_PATH: &str = "/org/freedesktop/login1";
/// `systemd-logind` manager interface.
pub const LOGIND_IFACE: &str = "org.freedesktop.login1.Manager";

const LOGIND_TARGET: Target<'static> = Target {
    dest: LOGIND_DEST,
    path: LOGIND_PATH,
    iface: LOGIND_IFACE,
    what: "power",
};

/// Map a `logind` `Can*` reply string (`"yes"`, `"challenge"`, `"no"`, `"na"`) into
/// [`Permission`].
///
/// ```
/// use ouro_system::Permission;
/// use ouro_system::power::parse_can_permission;
///
/// assert_eq!(parse_can_permission("yes").unwrap(), Permission::Yes);
/// assert_eq!(parse_can_permission("challenge").unwrap(), Permission::Auth);
/// assert_eq!(parse_can_permission("no").unwrap(), Permission::No);
/// assert_eq!(parse_can_permission("na").unwrap(), Permission::No);
/// assert!(parse_can_permission("unexpected").is_err());
/// ```
pub fn parse_can_permission(answer: &str) -> Result<Permission, SystemError> {
    match answer.trim() {
        "yes" => Ok(Permission::Yes),
        "challenge" => Ok(Permission::Auth),
        "no" | "na" => Ok(Permission::No),
        _ => Err(SystemError::Malformed {
            op: "power",
            trace: Trace::capture(),
        }),
    }
}

/// Config key name corresponding to a [`PowerAction`] in `system.power.actions`.
#[must_use]
pub const fn power_action_config_name(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Suspend => "suspend",
        PowerAction::Hibernate => "hibernate",
        PowerAction::HybridSleep => "hybrid_sleep",
        PowerAction::SuspendThenHibernate => "suspend_then_hibernate",
        PowerAction::Sleep => "sleep",
        PowerAction::PowerOff => "power_off",
        PowerAction::Reboot => "reboot",
    }
}

/// `logind` `Can*` method name for `action`.
#[must_use]
const fn can_method_name(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Suspend => "CanSuspend",
        PowerAction::Hibernate => "CanHibernate",
        PowerAction::HybridSleep => "CanHybridSleep",
        PowerAction::SuspendThenHibernate => "CanSuspendThenHibernate",
        PowerAction::Sleep => "CanSleep",
        PowerAction::PowerOff => "CanPowerOff",
        PowerAction::Reboot => "CanReboot",
    }
}

/// Query `logind` `Can*` for `action` (idempotent read; retried `retries` times on `Timeout`).
pub fn can(bus: &Bus, action: PowerAction, retries: u8) -> Result<Permission, SystemError> {
    let method = can_method_name(action);
    let attempts = usize::from(retries).saturating_add(1);
    let mut last_err = None;
    for attempt in 0..attempts {
        match call_no_auto_start::<(), String>(bus, &LOGIND_TARGET, method, &(), CallOpts::DEFAULT)
        {
            Ok(answer) => {
                tracing::debug!(
                    target: "ouro_system",
                    action = power_action_config_name(action),
                    answer = answer.as_str(),
                    "logind Can* reply"
                );
                return parse_can_permission(&answer);
            }
            Err(err) => {
                if matches!(err, SystemError::Timeout { .. }) && attempt + 1 < attempts {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last_err.unwrap_or(SystemError::Timeout { op: "power" }))
}

/// Invoke a `logind` power action with `CallOpts::interactive()` and zero retries (E15).
///
/// Never passes `SD_LOGIND_SKIP_INHIBITORS` or kexec/soft-restart flags (`CORE-012e` round 7).
pub fn perform(
    bus: &Bus,
    action: PowerAction,
    allowed_actions: &[String],
) -> Result<(), SystemError> {
    let action_name = power_action_config_name(action);
    let _span = ouro_runtime::perf_span!("power.action", action = action_name).entered();

    if !allowed_actions.iter().any(|a| a == action_name) {
        return Err(SystemError::Unsupported { what: "power" });
    }

    tracing::info!(
        target: "ouro_system",
        action = action_name,
        "requesting logind power action"
    );

    let res = match action {
        PowerAction::Suspend => call_no_auto_start::<(bool,), ()>(
            bus,
            &LOGIND_TARGET,
            "Suspend",
            &(true,),
            CallOpts::interactive(),
        ),
        PowerAction::Hibernate => call_no_auto_start::<(bool,), ()>(
            bus,
            &LOGIND_TARGET,
            "Hibernate",
            &(true,),
            CallOpts::interactive(),
        ),
        PowerAction::HybridSleep => call_no_auto_start::<(bool,), ()>(
            bus,
            &LOGIND_TARGET,
            "HybridSleep",
            &(true,),
            CallOpts::interactive(),
        ),
        PowerAction::SuspendThenHibernate => call_no_auto_start::<(bool,), ()>(
            bus,
            &LOGIND_TARGET,
            "SuspendThenHibernate",
            &(true,),
            CallOpts::interactive(),
        ),
        PowerAction::Sleep => {
            // Flags = 0: never SD_LOGIND_SKIP_INHIBITORS or kexec/soft-restart.
            call_no_auto_start::<(u64,), ()>(
                bus,
                &LOGIND_TARGET,
                "Sleep",
                &(0u64,),
                CallOpts::interactive(),
            )
        }
        PowerAction::PowerOff => call_no_auto_start::<(bool,), ()>(
            bus,
            &LOGIND_TARGET,
            "PowerOff",
            &(true,),
            CallOpts::interactive(),
        ),
        PowerAction::Reboot => call_no_auto_start::<(bool,), ()>(
            bus,
            &LOGIND_TARGET,
            "Reboot",
            &(true,),
            CallOpts::interactive(),
        ),
    };

    match &res {
        Ok(()) => {
            tracing::info!(
                target: "ouro_system",
                action = action_name,
                outcome = "ok",
                "logind power action completed"
            );
        }
        Err(err) => {
            tracing::warn!(
                target: "ouro_system",
                action = action_name,
                reason = %err,
                "logind power action failed"
            );
        }
    }

    res
}

type RawInhibitor = (String, String, String, String, u32, u32);

/// List active `logind` sleep/shutdown inhibitors (idempotent read; retried on `Timeout`).
pub fn list_inhibitors(
    bus: &Bus,
    retries: u8,
    max_text_chars: usize,
) -> Result<Vec<Inhibitor>, SystemError> {
    let attempts = usize::from(retries).saturating_add(1);
    let mut last_err = None;
    for attempt in 0..attempts {
        match call_no_auto_start::<(), Vec<RawInhibitor>>(
            bus,
            &LOGIND_TARGET,
            "ListInhibitors",
            &(),
            CallOpts::DEFAULT,
        ) {
            Ok(raw_list) => {
                tracing::debug!(
                    target: "ouro_system",
                    count = raw_list.len(),
                    "logind ListInhibitors"
                );
                let out = raw_list
                    .into_iter()
                    .map(|(what, who, why, mode, uid, pid)| Inhibitor {
                        what: sanitize_text(&what, max_text_chars).into_boxed_str(),
                        who: sanitize_text(&who, max_text_chars),
                        why: sanitize_text(&why, max_text_chars),
                        mode: sanitize_text(&mode, max_text_chars).into_boxed_str(),
                        uid,
                        pid,
                    })
                    .collect();
                return Ok(out);
            }
            Err(err) => {
                if matches!(err, SystemError::Timeout { .. }) && attempt + 1 < attempts {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last_err.unwrap_or(SystemError::Timeout { op: "power" }))
}

/// Acquire an RAII `logind` lid-switch inhibitor (`Inhibit("handle-lid-switch", ..., "block")`).
///
/// Never retried (E15: each call creates a new inhibitor). Dropping the returned
/// [`LidInhibitor`] closes the fd and releases the inhibitor.
pub fn inhibit_lid_switch(
    bus: &Bus,
    why: &str,
    max_text_chars: usize,
    active_count: Arc<AtomicUsize>,
) -> Result<LidInhibitor, SystemError> {
    let clean_why = sanitize_text(why, max_text_chars);
    let reason = if clean_why.is_empty() {
        "Lid switch inhibited".to_owned()
    } else {
        clean_why
    };

    let fd: zbus::OwnedFd = call_no_auto_start(
        bus,
        &LOGIND_TARGET,
        "Inhibit",
        &("handle-lid-switch", "ouro-system", reason.as_str(), "block"),
        CallOpts::DEFAULT,
    )?;

    active_count.fetch_add(1, Ordering::AcqRel);
    tracing::info!(target: "ouro_system", outcome = "acquired", "lid switch inhibitor taken");

    Ok(LidInhibitor::new(move || {
        drop(fd);
        active_count.fetch_sub(1, Ordering::AcqRel);
        tracing::info!(
            target: "ouro_system",
            outcome = "released",
            "lid switch inhibitor released"
        );
    }))
}

/// Read lid state (`LidClosed`, `HandleLidSwitch`) from `logind`.
pub fn read_lid_state(
    bus: &Bus,
    retries: u8,
    lid_present: bool,
    local_inhibited: bool,
    max_text_chars: usize,
) -> Option<LidState> {
    if !lid_present {
        return None;
    }
    let props = get_all_retry(bus, &LOGIND_TARGET, retries).ok()?;
    let closed = props
        .get("LidClosed")
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false);
    let handle = props
        .get("HandleLidSwitch")
        .and_then(|v| <&str>::try_from(v).ok())
        .unwrap_or("ignore");
    Some(LidState {
        closed,
        handle_lid_switch: sanitize_text(handle, max_text_chars).into_boxed_str(),
        inhibited: local_inhibited,
    })
}
