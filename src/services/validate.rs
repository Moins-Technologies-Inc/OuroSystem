//! Unit-name validation, systemd bus-path escaping (`_xx`), glob matching, and pre-call refusal
//! table (`CORE-012g` Slice 1).

use crate::error::{AbsentReason, DeniedReason, SystemError};
use crate::services::clients::SYSTEMD_UNIT_PATH_PREFIX;
use crate::services::{
    ActiveState, Enablement, Force, LoadState, UnitAction, UnitName, UnitSummary, UnitType,
};

/// Maximum byte length of a systemd unit name (`NAME_MAX` = 255).
pub const MAX_UNIT_NAME_BYTES: usize = 255;

/// All supported unit types for read-only lookups.
pub const ALL_UNIT_TYPES: &[UnitType] = &[
    UnitType::Service,
    UnitType::Socket,
    UnitType::Timer,
    UnitType::Target,
    UnitType::Path,
    UnitType::Mount,
    UnitType::Scope,
    UnitType::Slice,
];

/// Validate a unit name against the conservative mutation subset ported from OuroManagement
/// (`CORE-012g` §1 Security rules):
/// ASCII `[A-Za-z0-9:_.@-]`, length `1..=255`, ending in one of `allowed_types`,
/// no leading `-`/`.`, no `..`, no escapes/whitespace/metacharacters, at most one `@`,
/// and a non-empty base and instance for templates.
///
/// ```
/// use ouro_system::services::{UnitType, validate_unit_name};
///
/// assert!(validate_unit_name("pipewire.service", &[UnitType::Service]).is_ok());
/// assert!(validate_unit_name("../bad.service", &[UnitType::Service]).is_err());
/// ```
pub fn validate_unit_name(name: &str, allowed_types: &[UnitType]) -> Result<(), SystemError> {
    let invalid = || SystemError::Invalid {
        what: "services",
        field: "unit",
    };

    if name.is_empty() || name.len() > MAX_UNIT_NAME_BYTES {
        return Err(invalid());
    }
    if name.starts_with('-') || name.starts_with('.') || name.contains("..") {
        return Err(invalid());
    }

    let suffix = allowed_types
        .iter()
        .map(|t| t.suffix())
        .find(|s| name.ends_with(s))
        .ok_or_else(invalid)?;

    for byte in name.bytes() {
        let allowed =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'@' | b':');
        if !allowed {
            return Err(invalid());
        }
    }

    let without_suffix = name.strip_suffix(suffix).ok_or_else(invalid)?;
    if without_suffix.is_empty() {
        return Err(invalid());
    }

    if let Some((base, instance)) = without_suffix.split_once('@') {
        if instance.contains('@') || base.is_empty() || base.ends_with('.') || instance.is_empty() {
            return Err(invalid());
        }
    } else if without_suffix.ends_with('.') {
        return Err(invalid());
    }

    Ok(())
}

/// Validate a `.service` unit name for mutating actions (exact OuroManagement compatibility gate).
///
/// ```
/// use ouro_system::services::validate_action_unit_name;
///
/// assert!(validate_action_unit_name("getty@tty1.service").is_ok());
/// assert!(validate_action_unit_name("foo@.service").is_err());
/// assert!(validate_action_unit_name("nginx.socket").is_err());
/// ```
pub fn validate_action_unit_name(name: &str) -> Result<UnitName, SystemError> {
    validate_unit_name(name, &[UnitType::Service])?;
    Ok(UnitName::new(name))
}

/// Validate a unit name for read-only lookups (`unit`, `is_active`, `watch`): allows escaped
/// systemd names read-only while rejecting empty, oversized, or control-character strings.
pub(crate) fn validate_read_unit_name(name: &str) -> Result<(), SystemError> {
    if name.is_empty()
        || name.len() > MAX_UNIT_NAME_BYTES
        || name.chars().any(char::is_control)
        || !ALL_UNIT_TYPES.iter().any(|t| name.ends_with(t.suffix()))
    {
        return Err(SystemError::Invalid {
            what: "services",
            field: "unit",
        });
    }
    Ok(())
}

impl UnitName {
    /// Parse and validate a unit name against all standard unit types.
    ///
    /// ```
    /// use ouro_system::services::UnitName;
    ///
    /// assert!(UnitName::parse("pipewire.service").is_ok());
    /// assert!(UnitName::parse("bad name.service").is_err());
    /// ```
    pub fn parse(name: &str) -> Result<Self, SystemError> {
        validate_unit_name(name, ALL_UNIT_TYPES)?;
        Ok(Self::new(name))
    }

    /// Parse and validate a unit name against a specific allow-list of [`UnitType`]s.
    ///
    /// ```
    /// use ouro_system::services::{UnitName, UnitType};
    ///
    /// assert!(UnitName::parse_for_types("backup.timer", &[UnitType::Timer]).is_ok());
    /// assert!(UnitName::parse_for_types("backup.timer", &[UnitType::Service]).is_err());
    /// ```
    pub fn parse_for_types(name: &str, allowed: &[UnitType]) -> Result<Self, SystemError> {
        validate_unit_name(name, allowed)?;
        Ok(Self::new(name))
    }
}

/// Encode a systemd unit name into its D-Bus object path under `/org/freedesktop/systemd1/unit/`.
///
/// Every byte outside ASCII `[A-Za-z0-9]` is escaped as `_xx` (lowercase hex), matching
/// `systemd`'s `bus_label_escape`.
///
/// ```
/// use ouro_system::services::escape_unit_object_path;
///
/// assert_eq!(
///     escape_unit_object_path("dbus-broker.service"),
///     "/org/freedesktop/systemd1/unit/dbus_2dbroker_2eservice"
/// );
/// ```
#[must_use]
pub fn escape_unit_object_path(unit_name: &str) -> String {
    let mut out = String::with_capacity(SYSTEMD_UNIT_PATH_PREFIX.len() + unit_name.len() * 3);
    out.push_str(SYSTEMD_UNIT_PATH_PREFIX);
    for &b in unit_name.as_bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(char::from(b));
        } else {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            out.push('_');
            if let Some(&hi) = HEX.get(usize::from(b >> 4)) {
                out.push(char::from(hi));
            }
            if let Some(&lo) = HEX.get(usize::from(b & 0x0f)) {
                out.push(char::from(lo));
            }
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decode a systemd unit D-Bus object path back to its UTF-8 unit name.
///
/// Returns `None` if the prefix does not match, an escape sequence is truncated or invalid hex,
/// the suffix is empty, or the decoded bytes are not valid UTF-8.
///
/// ```
/// use ouro_system::services::{escape_unit_object_path, unescape_unit_object_path};
///
/// let p = escape_unit_object_path("getty@tty1.service");
/// assert_eq!(unescape_unit_object_path(&p).as_deref(), Some("getty@tty1.service"));
/// ```
#[must_use]
pub fn unescape_unit_object_path(path: &str) -> Option<String> {
    let encoded = path.strip_prefix(SYSTEMD_UNIT_PATH_PREFIX)?;
    if encoded.is_empty() {
        return None;
    }
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'_' {
            let hi = hex_val(*bytes.get(i + 1)?)?;
            let lo = hex_val(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else if b.is_ascii_alphanumeric() {
            out.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    String::from_utf8(out).ok()
}

/// Match a unit name against a simple `*`/`?` glob pattern in linear time without backtracking.
///
/// ```
/// use ouro_system::services::matches_protected_glob;
///
/// assert!(matches_protected_glob("dbus-broker.service", "dbus*.service"));
/// assert!(matches_protected_glob("user@1000.service", "user@*.service"));
/// assert!(!matches_protected_glob("nginx.service", "dbus*.service"));
/// ```
#[must_use]
pub fn matches_protected_glob(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if let Some(&pb) = p.get(pi) {
            if pb == b'*' {
                star_pi = Some(pi);
                star_ti = ti;
                pi += 1;
                continue;
            }
            if pb == b'?' || t.get(ti) == Some(&pb) {
                ti += 1;
                pi += 1;
                continue;
            }
        }
        if let Some(sp) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = sp + 1;
        } else {
            return false;
        }
    }

    while p.get(pi) == Some(&b'*') {
        pi += 1;
    }
    pi == p.len()
}

/// Return `true` if `action` on `unit_name` is refused by `protected_globs` when `force == Force::None`.
#[must_use]
pub fn is_protected_refusal(
    unit_name: &str,
    action: UnitAction,
    force: Force,
    protected_globs: &[String],
) -> bool {
    if force == Force::Protected {
        return false;
    }
    let sensitive = matches!(
        action,
        UnitAction::Stop | UnitAction::Restart | UnitAction::TryRestart | UnitAction::Disable
    );
    sensitive
        && protected_globs
            .iter()
            .any(|glob| matches_protected_glob(unit_name, glob))
}

/// Pre-call refusal reason produced by [`check_action_refusal`] before any mutating D-Bus call.
///
/// ```
/// use ouro_system::services::UnitRefusal;
///
/// assert_ne!(UnitRefusal::Protected, UnitRefusal::Masked);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitRefusal {
    /// Unit matched `system.services.protected` without `Force::Protected`.
    Protected,
    /// Unit is masked (`LoadState::Masked`).
    Masked,
    /// Unit was not found (`LoadState::NotFound`).
    NotFound,
    /// Unit is in an unloaded error/stub state.
    Unloaded,
    /// Unit is currently in a transient job state (`activating`, `deactivating`, `reloading`, `maintenance`, `refreshing`).
    TransientState,
    /// Enable/disable is refused for `static`/`generated`/`transient`/`masked`/`alias`/`indirect` or missing enablement.
    UnmodifiableEnablement,
}

impl From<UnitRefusal> for SystemError {
    fn from(value: UnitRefusal) -> Self {
        match value {
            UnitRefusal::Protected => Self::Denied {
                what: "services",
                reason: DeniedReason::Permission,
            },
            UnitRefusal::Masked => Self::Absent {
                what: "services",
                reason: AbsentReason::Masked,
            },
            UnitRefusal::NotFound => Self::Gone { what: "services" },
            UnitRefusal::Unloaded => Self::Invalid {
                what: "services",
                field: "unit",
            },
            UnitRefusal::TransientState => Self::Busy { what: "services" },
            UnitRefusal::UnmodifiableEnablement => Self::Unsupported { what: "services" },
        }
    }
}

/// Evaluate the pre-call refusal table (ported from OuroManagement `ensure_safe_state` +
/// `system.services.protected`, `CORE-012g` §1 Security rules).
///
/// ```
/// use ouro_system::services::{
///     ActiveState, Enablement, Force, LoadState, UnitAction, UnitRefusal, UnitSummary,
///     check_action_refusal,
/// };
///
/// let summary = UnitSummary {
///     name: "demo.service".into(),
///     description: String::new(),
///     load: LoadState::Masked,
///     active: ActiveState::Inactive,
///     sub: "dead".into(),
///     enablement: Some(Enablement::Masked),
///     job: None,
/// };
/// assert_eq!(
///     check_action_refusal(&summary, UnitAction::Start, Force::None, &[]),
///     Err(UnitRefusal::Masked)
/// );
/// ```
pub fn check_action_refusal(
    unit: &UnitSummary,
    action: UnitAction,
    force: Force,
    protected_globs: &[String],
) -> Result<(), UnitRefusal> {
    if is_protected_refusal(&unit.name, action, force, protected_globs) {
        return Err(UnitRefusal::Protected);
    }

    match unit.load {
        LoadState::Loaded => {}
        LoadState::Masked => return Err(UnitRefusal::Masked),
        LoadState::NotFound => return Err(UnitRefusal::NotFound),
        LoadState::Error | LoadState::Stub | LoadState::Other(_) => {
            return Err(UnitRefusal::Unloaded);
        }
    }

    if matches!(
        unit.active,
        ActiveState::Activating
            | ActiveState::Deactivating
            | ActiveState::Reloading
            | ActiveState::Maintenance
            | ActiveState::Refreshing
    ) {
        return Err(UnitRefusal::TransientState);
    }

    if matches!(action, UnitAction::Enable | UnitAction::Disable) {
        match unit.enablement {
            Some(Enablement::Enabled | Enablement::EnabledRuntime | Enablement::Disabled) => {}
            _ => return Err(UnitRefusal::UnmodifiableEnablement),
        }
    }

    Ok(())
}
