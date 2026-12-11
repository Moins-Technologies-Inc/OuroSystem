//! systemd state parsing, allow-listed `org.freedesktop.systemd1.Unit` property projection, and
//! single-pass sorted inventory joining (`CORE-012g` Slice 1).

use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use ouro_ipc::Props;

use crate::services::clients::{RawListedUnit, RawUnitFile};
use crate::services::validate::matches_protected_glob;
use crate::services::{
    ActiveState, ActiveStateFilter, Enablement, JobKind, JobResult, LoadState, UnitAction,
    UnitDetail, UnitFilter, UnitSummary, UnitType, UserUnitAction,
};
use crate::text::sanitize_text;

impl UnitType {
    /// Dot-prefixed systemd suffix (for example `".service"`).
    ///
    /// ```
    /// use ouro_system::services::UnitType;
    ///
    /// assert_eq!(UnitType::Service.suffix(), ".service");
    /// assert_eq!(UnitType::Timer.suffix(), ".timer");
    /// ```
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Service => ".service",
            Self::Socket => ".socket",
            Self::Timer => ".timer",
            Self::Target => ".target",
            Self::Path => ".path",
            Self::Mount => ".mount",
            Self::Scope => ".scope",
            Self::Slice => ".slice",
        }
    }

    /// Glob pattern matching all units of this type (for example `"*.service"`).
    #[must_use]
    pub const fn glob_pattern(self) -> &'static str {
        match self {
            Self::Service => "*.service",
            Self::Socket => "*.socket",
            Self::Timer => "*.timer",
            Self::Target => "*.target",
            Self::Path => "*.path",
            Self::Mount => "*.mount",
            Self::Scope => "*.scope",
            Self::Slice => "*.slice",
        }
    }

    /// Parse a lowercase config string (`"service"`, `"timer"`, ...) into a [`UnitType`].
    ///
    /// ```
    /// use ouro_system::services::UnitType;
    ///
    /// assert_eq!(UnitType::from_config_str("service"), Some(UnitType::Service));
    /// assert_eq!(UnitType::from_config_str("unknown"), None);
    /// ```
    #[must_use]
    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "service" => Some(Self::Service),
            "socket" => Some(Self::Socket),
            "timer" => Some(Self::Timer),
            "target" => Some(Self::Target),
            "path" => Some(Self::Path),
            "mount" => Some(Self::Mount),
            "scope" => Some(Self::Scope),
            "slice" => Some(Self::Slice),
            _ => None,
        }
    }
}

impl ActiveStateFilter {
    /// systemd `ListUnitsByPatterns` state string.
    ///
    /// ```
    /// use ouro_system::services::ActiveStateFilter;
    ///
    /// assert_eq!(ActiveStateFilter::Active.as_systemd_str(), "active");
    /// assert_eq!(ActiveStateFilter::Failed.as_systemd_str(), "failed");
    /// ```
    #[must_use]
    pub const fn as_systemd_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Inactive => "inactive",
            Self::Failed => "failed",
            Self::Activating => "activating",
            Self::Deactivating => "deactivating",
        }
    }

    /// Return `true` when `state` matches this filter.
    #[must_use]
    pub fn matches(self, state: &ActiveState) -> bool {
        matches!(
            (self, state),
            (Self::Active, ActiveState::Active)
                | (Self::Inactive, ActiveState::Inactive)
                | (Self::Failed, ActiveState::Failed)
                | (Self::Activating, ActiveState::Activating)
                | (Self::Deactivating, ActiveState::Deactivating)
        )
    }
}

impl From<UserUnitAction> for UnitAction {
    fn from(value: UserUnitAction) -> Self {
        match value {
            UserUnitAction::Start => Self::Start,
            UserUnitAction::Stop => Self::Stop,
            UserUnitAction::Restart => Self::Restart,
            UserUnitAction::TryRestart => Self::TryRestart,
            UserUnitAction::Enable => Self::Enable,
            UserUnitAction::Disable => Self::Disable,
        }
    }
}

impl LoadState {
    /// Parse a systemd `LoadState` string, preserving unknown future values raw.
    ///
    /// ```
    /// use ouro_system::services::LoadState;
    ///
    /// assert_eq!(LoadState::parse("loaded"), LoadState::Loaded);
    /// assert_eq!(LoadState::parse("masked"), LoadState::Masked);
    /// ```
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "loaded" => Self::Loaded,
            "not-found" => Self::NotFound,
            "masked" => Self::Masked,
            "error" => Self::Error,
            "stub" => Self::Stub,
            other => Self::Other(sanitize_text(other, 64).into_boxed_str()),
        }
    }
}

impl ActiveState {
    /// Parse a systemd `ActiveState` string, preserving unknown future values raw.
    ///
    /// ```
    /// use ouro_system::services::ActiveState;
    ///
    /// assert_eq!(ActiveState::parse("active"), ActiveState::Active);
    /// assert_eq!(ActiveState::parse("refreshing"), ActiveState::Refreshing);
    /// ```
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "active" => Self::Active,
            "reloading" => Self::Reloading,
            "inactive" => Self::Inactive,
            "failed" => Self::Failed,
            "activating" => Self::Activating,
            "deactivating" => Self::Deactivating,
            "maintenance" => Self::Maintenance,
            "refreshing" => Self::Refreshing,
            other => Self::Other(sanitize_text(other, 64).into_boxed_str()),
        }
    }
}

impl Enablement {
    /// Parse a systemd `UnitFileState` string, preserving unknown future values raw.
    ///
    /// ```
    /// use ouro_system::services::Enablement;
    ///
    /// assert_eq!(Enablement::parse("enabled"), Enablement::Enabled);
    /// assert_eq!(Enablement::parse("static"), Enablement::Static);
    /// ```
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "enabled" => Self::Enabled,
            "enabled-runtime" => Self::EnabledRuntime,
            "disabled" => Self::Disabled,
            "static" => Self::Static,
            "indirect" => Self::Indirect,
            "masked" => Self::Masked,
            "masked-runtime" => Self::MaskedRuntime,
            "generated" => Self::Generated,
            "transient" => Self::Transient,
            "alias" => Self::Alias,
            other => Self::Other(sanitize_text(other, 64).into_boxed_str()),
        }
    }
}

impl JobKind {
    /// Parse a systemd job type string, preserving unknown future values raw.
    ///
    /// ```
    /// use ouro_system::services::JobKind;
    ///
    /// assert_eq!(JobKind::parse("start"), JobKind::Start);
    /// assert_eq!(JobKind::parse("stop"), JobKind::Stop);
    /// ```
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "start" => Self::Start,
            "stop" => Self::Stop,
            "restart" => Self::Restart,
            "reload" => Self::Reload,
            other => Self::Other(sanitize_text(other, 64).into_boxed_str()),
        }
    }
}

impl JobResult {
    /// Parse a non-`"done"` systemd `JobRemoved` result string, preserving unknown values raw.
    ///
    /// ```
    /// use ouro_system::services::JobResult;
    ///
    /// assert_eq!(JobResult::parse("timeout"), JobResult::Timeout);
    /// assert_eq!(JobResult::parse("start-limit-hit"), JobResult::Other("start-limit-hit".into()));
    /// ```
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "canceled" => Self::Canceled,
            "timeout" => Self::Timeout,
            "failed" => Self::Failed,
            "dependency" => Self::Dependency,
            "skipped" => Self::Skipped,
            other => Self::Other(sanitize_text(other, 64).into_boxed_str()),
        }
    }
}

fn prop_str(props: &Props, key: &str) -> Option<String> {
    let val = props.get(key)?;
    val.downcast_ref::<String>().ok()
}

fn prop_bool(props: &Props, key: &str) -> Option<bool> {
    let val = props.get(key)?;
    val.downcast_ref::<bool>().ok()
}

fn prop_u64(props: &Props, key: &str) -> Option<u64> {
    let val = props.get(key)?;
    val.downcast_ref::<u64>().ok()
}

/// Project an allow-listed `org.freedesktop.systemd1.Unit` `GetAll` property map into [`UnitDetail`].
///
/// Never reads `org.freedesktop.systemd1.Service` properties, `Environment`, or `ExecStart`.
///
/// ```
/// use std::collections::HashMap;
/// use ouro_system::services::{ActiveState, LoadState, parse_unit_detail_props};
/// use zbus::{OwnedVariant, Variant};
///
/// let mut props = HashMap::new();
/// props.insert("Id".into(), OwnedVariant::try_from(Variant::from("a.service")).unwrap());
/// props.insert("LoadState".into(), OwnedVariant::try_from(Variant::from("loaded")).unwrap());
/// props.insert("ActiveState".into(), OwnedVariant::try_from(Variant::from("active")).unwrap());
/// props.insert("SubState".into(), OwnedVariant::try_from(Variant::from("running")).unwrap());
/// let detail = parse_unit_detail_props("a.service", &props, 256);
/// assert_eq!(detail.summary.load, LoadState::Loaded);
/// assert_eq!(detail.summary.active, ActiveState::Active);
/// ```
#[must_use]
pub fn parse_unit_detail_props(
    name_fallback: &str,
    props: &Props,
    max_text_chars: usize,
) -> UnitDetail {
    let name = prop_str(props, "Id").unwrap_or_else(|| name_fallback.to_owned());
    let description = sanitize_text(
        &prop_str(props, "Description").unwrap_or_default(),
        max_text_chars,
    );
    let load = LoadState::parse(&prop_str(props, "LoadState").unwrap_or_default());
    let active = ActiveState::parse(&prop_str(props, "ActiveState").unwrap_or_default());
    let sub = sanitize_text(&prop_str(props, "SubState").unwrap_or_default(), 64).into_boxed_str();
    let enablement = prop_str(props, "UnitFileState")
        .filter(|s| !s.is_empty())
        .map(|s| Enablement::parse(&s));
    let fragment_path = prop_str(props, "FragmentPath")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let active_enter = prop_u64(props, "ActiveEnterTimestamp")
        .filter(|&usec| usec > 0)
        .and_then(|usec| UNIX_EPOCH.checked_add(Duration::from_micros(usec)));
    let can_start = prop_bool(props, "CanStart").unwrap_or(false);
    let can_stop = prop_bool(props, "CanStop").unwrap_or(false);

    UnitDetail {
        summary: UnitSummary {
            name: name.into_boxed_str(),
            description,
            load,
            active,
            sub,
            enablement,
            job: None,
        },
        fragment_path,
        active_enter,
        n_restarts: None,
        can_start,
        can_stop,
    }
}

/// Join `ListUnitsByPatterns` and `ListUnitFilesByPatterns` in one sorted pass (zero `HashMap`
/// churn, `CORE-012g` §4), applying `filter` and the `max_units` bound.
///
/// Returns `(summaries, truncated)`.
pub(crate) fn join_units_and_files(
    mut raw_units: Vec<RawListedUnit>,
    raw_files: Vec<RawUnitFile>,
    filter: &UnitFilter,
    max_text_chars: usize,
    max_units: usize,
) -> (Vec<UnitSummary>, bool) {
    raw_units.sort_by(|a, b| a.0.cmp(&b.0));

    let mut files: Vec<(String, String)> = raw_files
        .into_iter()
        .filter_map(|(path, state)| {
            let base = path.rsplit('/').next().unwrap_or(&path);
            if base.is_empty() {
                None
            } else {
                Some((base.to_owned(), state))
            }
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut merged = Vec::with_capacity(raw_units.len() + files.len() / 2);
    let (mut ui, mut fi) = (0usize, 0usize);

    while ui < raw_units.len() || fi < files.len() {
        let take_unit = match (raw_units.get(ui), files.get(fi)) {
            (Some(u), Some(f)) => match u.0.cmp(&f.0) {
                std::cmp::Ordering::Less => 1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 2,
            },
            (Some(_), None) => 1,
            (None, Some(_)) => 2,
            (None, None) => break,
        };

        let summary = match take_unit {
            0 => {
                let (Some(u), Some(f)) = (raw_units.get(ui), files.get(fi)) else {
                    break;
                };
                ui += 1;
                fi += 1;
                let job = if u.7 != 0 && !u.8.is_empty() {
                    Some(JobKind::parse(&u.8))
                } else {
                    None
                };
                UnitSummary {
                    name: u.0.clone().into_boxed_str(),
                    description: sanitize_text(&u.1, max_text_chars),
                    load: LoadState::parse(&u.2),
                    active: ActiveState::parse(&u.3),
                    sub: sanitize_text(&u.4, 64).into_boxed_str(),
                    enablement: if f.1.is_empty() {
                        None
                    } else {
                        Some(Enablement::parse(&f.1))
                    },
                    job,
                }
            }
            1 => {
                let Some(u) = raw_units.get(ui) else {
                    break;
                };
                ui += 1;
                let job = if u.7 != 0 && !u.8.is_empty() {
                    Some(JobKind::parse(&u.8))
                } else {
                    None
                };
                UnitSummary {
                    name: u.0.clone().into_boxed_str(),
                    description: sanitize_text(&u.1, max_text_chars),
                    load: LoadState::parse(&u.2),
                    active: ActiveState::parse(&u.3),
                    sub: sanitize_text(&u.4, 64).into_boxed_str(),
                    enablement: None,
                    job,
                }
            }
            _ => {
                let Some(f) = files.get(fi) else {
                    break;
                };
                fi += 1;
                let enablement = Enablement::parse(&f.1);
                let load = if matches!(enablement, Enablement::Masked | Enablement::MaskedRuntime) {
                    LoadState::Masked
                } else {
                    LoadState::Loaded
                };
                UnitSummary {
                    name: f.0.clone().into_boxed_str(),
                    description: String::new(),
                    load,
                    active: ActiveState::Inactive,
                    sub: "dead".into(),
                    enablement: Some(enablement),
                    job: None,
                }
            }
        };

        if !filter.states.is_empty() && !filter.states.iter().any(|s| s.matches(&summary.active)) {
            continue;
        }
        if let Some(pat) = filter.pattern.as_deref()
            && !matches_protected_glob(&summary.name, pat)
        {
            continue;
        }
        merged.push(summary);
    }

    let truncated = merged.len() > max_units;
    if truncated {
        merged.truncate(max_units);
    }
    (merged, truncated)
}
