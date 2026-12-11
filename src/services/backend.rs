//! Concrete systemd D-Bus [`Services`] backend implementation (`CORE-012g` Slice 1).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ouro_ipc::{Bus, CallOpts, Event as IpcEvent, SubOpts, Subscription as IpcSub};
use ouro_runtime::Exec;
use zbus::OwnedObjectPath;

use crate::caps::CapabilityTracker;
use crate::config::SystemConfig;
use crate::error::{AbsentReason, DeniedReason, SystemError};
use crate::hub::Hub;
use crate::services::clients::{SystemdManagerClient, SystemdUnitClient};
use crate::services::model::{join_units_and_files, parse_unit_detail_props};
use crate::services::validate::{
    ALL_UNIT_TYPES, check_action_refusal, escape_unit_object_path, is_protected_refusal,
    validate_read_unit_name, validate_unit_name,
};
use crate::services::watchers::{ServicesWatchers, job_removed_match};
use crate::services::{
    ActionOutcome, ActionStarted, ActiveState, Enablement, Force, HelperOutcome, JobPath,
    JobResult, JobWatch, LinkChange, Scope, Services, UnitAction, UnitDetail, UnitFilter, UnitName,
    UnitSummary, UnitType, UserUnitAction, WatchGuard,
};
use crate::text::hash_identifier;
use crate::{Backend, CapState, DegradeReason};

/// Internal subscribe-before-act `JobRemoved` buffer held inside [`JobWatch`].
pub(crate) struct JobWatchInner {
    sub: IpcSub,
    buffered: HashMap<String, String>,
}

impl JobWatchInner {
    fn extract_job_removed(ev: IpcEvent) -> Option<(String, String)> {
        let IpcEvent::Signal(msg) = ev else {
            return None;
        };
        if msg.header().member().map(|m| m.as_str()) != Some("JobRemoved") {
            return None;
        }
        let (_id, job_path, _unit, result) = msg
            .body()
            .deserialize::<(u32, OwnedObjectPath, String, String)>()
            .ok()?;
        Some((job_path.as_str().to_owned(), result))
    }

    pub(crate) fn wait_for(
        &mut self,
        expected_job_path: &str,
        timeout: Duration,
    ) -> Result<String, SystemError> {
        if let Some(res) = self.buffered.remove(expected_job_path) {
            return Ok(res);
        }

        for ev in self.sub.try_iter() {
            if matches!(ev, IpcEvent::Reconnected) {
                return Err(SystemError::Interrupted { op: "services" });
            }
            if let Some((path, res)) = Self::extract_job_removed(ev) {
                if path == expected_job_path {
                    return Ok(res);
                }
                self.buffered.insert(path, res);
            }
        }

        let deadline = Instant::now() + timeout;
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(SystemError::Timeout { op: "services" });
            }
            match self.sub.recv_timeout(rem).map_err(SystemError::from)? {
                None => return Err(SystemError::Timeout { op: "services" }),
                Some(IpcEvent::Reconnected) => {
                    return Err(SystemError::Interrupted { op: "services" });
                }
                Some(ev) => {
                    if let Some((path, res)) = Self::extract_job_removed(ev) {
                        if path == expected_job_path {
                            return Ok(res);
                        }
                        self.buffered.insert(path, res);
                    }
                }
            }
        }
    }
}

/// Synchronous, event-driven systemd D-Bus backend implementing [`Services`] (`CORE-012g` Slice 1).
pub struct ServicesBackend {
    pub(crate) exec: Exec,
    pub(crate) system_bus: Bus,
    pub(crate) session_bus: Bus,
    pub(crate) hub: Arc<Hub>,
    pub(crate) caps: Arc<CapabilityTracker>,
    pub(crate) config: SystemConfig,
    pub(crate) watchers: Arc<Mutex<ServicesWatchers>>,
}

impl std::fmt::Debug for ServicesBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServicesBackend").finish_non_exhaustive()
    }
}

impl ServicesBackend {
    /// Construct a lazy [`ServicesBackend`] backed by the shared system and session [`Bus`] handles.
    ///
    /// Performs zero I/O; systemd is contacted lazily on first method call or domain subscription.
    #[must_use]
    pub fn new(
        exec: Exec,
        system_bus: Bus,
        session_bus: Bus,
        hub: Arc<Hub>,
        caps: Arc<CapabilityTracker>,
        config: SystemConfig,
    ) -> Self {
        Self {
            exec,
            system_bus,
            session_bus,
            hub,
            caps,
            config,
            watchers: Arc::new(Mutex::new(ServicesWatchers::default())),
        }
    }

    pub(crate) fn bus_for(&self, scope: Scope) -> &Bus {
        match scope {
            Scope::System => &self.system_bus,
            Scope::User => &self.session_bus,
        }
    }

    fn retries(&self) -> u8 {
        *self.config.retry().reads()
    }

    fn max_text_chars(&self) -> usize {
        usize::from(*self.config.limits().max_text_chars())
    }

    fn allowed_unit_types(&self) -> Vec<UnitType> {
        let configured: Vec<UnitType> = self
            .config
            .services()
            .unit_types()
            .iter()
            .filter_map(|s| UnitType::from_config_str(s))
            .collect();
        if configured.is_empty() {
            vec![UnitType::Service]
        } else {
            configured
        }
    }

    fn retry_read<T, F>(&self, mut op: F) -> Result<T, SystemError>
    where
        F: FnMut() -> Result<T, ouro_ipc::IpcError>,
    {
        let attempts = usize::from(self.retries()).saturating_add(1);
        let mut last_err = None;
        for attempt in 0..attempts {
            match op().map_err(SystemError::from) {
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
        Err(last_err.unwrap_or(SystemError::Timeout { op: "services" }))
    }

    fn resolve_unit_path(
        &self,
        scope: Scope,
        name: &str,
        allow_load: bool,
    ) -> Result<OwnedObjectPath, SystemError> {
        let mgr = SystemdManagerClient::new(self.bus_for(scope).clone());
        match self.retry_read(|| mgr.get_unit(name, CallOpts::DEFAULT)) {
            Ok(path) => Ok(path),
            Err(SystemError::Gone { .. }) if allow_load => {
                self.retry_read(|| mgr.load_unit(name, CallOpts::DEFAULT))
            }
            Err(err) => Err(err),
        }
    }

    fn read_unit_detail(&self, scope: Scope, name: &str) -> Result<UnitDetail, SystemError> {
        let path = self.resolve_unit_path(scope, name, true)?;
        let unit_client = SystemdUnitClient::new(self.bus_for(scope).clone());
        let props = unit_client.get_all_at(path.as_str(), self.retries())?;
        let detail = parse_unit_detail_props(name, &props, self.max_text_chars());
        if detail.summary.load == crate::services::LoadState::NotFound {
            return Err(SystemError::Gone { what: "services" });
        }
        Ok(detail)
    }

    fn read_unit_detail_by_escaped_path(
        &self,
        scope: Scope,
        name: &str,
    ) -> Result<UnitDetail, SystemError> {
        let escaped = escape_unit_object_path(name);
        let unit_client = SystemdUnitClient::new(self.bus_for(scope).clone());
        match unit_client.get_all_at(&escaped, self.retries()) {
            Ok(props) => {
                let detail = parse_unit_detail_props(name, &props, self.max_text_chars());
                if detail.summary.load == crate::services::LoadState::NotFound {
                    return Err(SystemError::Gone { what: "services" });
                }
                Ok(detail)
            }
            Err(_) => self.read_unit_detail(scope, name),
        }
    }

    fn log_unit_label(scope: Scope, unit: &str) -> String {
        match scope {
            Scope::System => unit.to_owned(),
            Scope::User => hash_identifier(unit),
        }
    }
}

impl Services for ServicesBackend {
    fn list(&self, scope: Scope, filter: &UnitFilter) -> Result<Vec<UnitSummary>, SystemError> {
        let _span = ouro_runtime::perf_span!("services.list").entered();
        let types = if filter.types.is_empty() {
            self.allowed_unit_types()
        } else {
            filter.types.clone()
        };
        let patterns: Vec<String> = if let Some(pat) = filter.pattern.as_ref() {
            vec![pat.clone()]
        } else {
            types.iter().map(|t| t.glob_pattern().to_owned()).collect()
        };
        let states: Vec<String> = filter
            .states
            .iter()
            .map(|s| s.as_systemd_str().to_owned())
            .collect();

        let mgr = SystemdManagerClient::new(self.bus_for(scope).clone());
        let raw_units = self.retry_read(|| {
            mgr.list_units_by_patterns(states.clone(), patterns.clone(), CallOpts::DEFAULT)
        })?;
        let raw_files = match self.retry_read(|| {
            mgr.list_unit_files_by_patterns(Vec::new(), patterns.clone(), CallOpts::DEFAULT)
        }) {
            Ok(files) => files,
            Err(SystemError::Unsupported { .. } | SystemError::Gone { .. }) => Vec::new(),
            Err(err) => return Err(err),
        };

        let max_units = usize::from(*self.config.services().max_units());
        let (summaries, truncated) = join_units_and_files(
            raw_units,
            raw_files,
            filter,
            self.max_text_chars(),
            max_units,
        );

        if truncated {
            tracing::warn!(
                target: "ouro_system",
                scope = ?scope,
                max_units,
                reason = "max_units exceeded",
                "systemd unit listing truncated"
            );
            self.caps.set_state(
                Backend::Services,
                CapState::Degraded(DegradeReason::new("list truncated")),
            );
        } else {
            self.caps.set_state(Backend::Services, CapState::Available);
        }

        tracing::debug!(
            target: "ouro_system",
            scope = ?scope,
            count = summaries.len(),
            truncated,
            "listed systemd units"
        );
        Ok(summaries)
    }

    fn unit(&self, scope: Scope, name: &UnitName) -> Result<UnitDetail, SystemError> {
        validate_read_unit_name(name.as_str())?;
        self.read_unit_detail(scope, name.as_str())
    }

    fn is_active(&self, scope: Scope, name: &UnitName) -> Result<bool, SystemError> {
        validate_read_unit_name(name.as_str())?;
        let path = match self.resolve_unit_path(scope, name.as_str(), false) {
            Ok(p) => p,
            Err(SystemError::Gone { .. }) => return Ok(false),
            Err(err) => return Err(err),
        };
        let unit_client = SystemdUnitClient::new(self.bus_for(scope).clone());
        let props = unit_client.get_all_at(path.as_str(), self.retries())?;
        let detail = parse_unit_detail_props(name.as_str(), &props, self.max_text_chars());
        Ok(detail.summary.active == ActiveState::Active)
    }

    fn act_user(
        &self,
        name: &UnitName,
        action: UserUnitAction,
    ) -> Result<ActionStarted, SystemError> {
        let _span = ouro_runtime::perf_span!("services.act").entered();
        let allowed_types = self.allowed_unit_types();
        validate_unit_name(name.as_str(), &allowed_types)?;

        let unit_action = UnitAction::from(action);
        let protected = self.config.services().protected();
        if is_protected_refusal(name.as_str(), unit_action, Force::None, protected) {
            tracing::warn!(
                target: "ouro_system",
                scope = "user",
                unit = Self::log_unit_label(Scope::User, name.as_str()),
                reason = "protected",
                "refused user unit action on protected unit before D-Bus call"
            );
            return Err(SystemError::Denied {
                what: "services",
                reason: DeniedReason::Permission,
            });
        }

        // Pre-call state refusal check (masked, static/generated/transient, transient active state).
        let detail = self.read_unit_detail(Scope::User, name.as_str())?;
        check_action_refusal(&detail.summary, unit_action, Force::None, protected)
            .map_err(SystemError::from)?;

        let bus = self.bus_for(Scope::User).clone();
        let mgr = SystemdManagerClient::new(bus.clone());
        let started = Instant::now();

        match action {
            UserUnitAction::Start
            | UserUnitAction::Stop
            | UserUnitAction::Restart
            | UserUnitAction::TryRestart => {
                // Subscribe to JobRemoved BEFORE issuing the acting D-Bus call (D-Bus rule 7, B18).
                let opts = SubOpts {
                    queue_capacity: None,
                    what: "services",
                };
                let sub = bus
                    .subscribe(job_removed_match(), opts)
                    .map_err(SystemError::from)?;

                let job_path = match action {
                    UserUnitAction::Start => {
                        mgr.start_unit(name.as_str(), "replace", CallOpts::DEFAULT)
                    }
                    UserUnitAction::Stop => {
                        mgr.stop_unit(name.as_str(), "replace", CallOpts::DEFAULT)
                    }
                    UserUnitAction::Restart => {
                        mgr.restart_unit(name.as_str(), "replace", CallOpts::DEFAULT)
                    }
                    UserUnitAction::TryRestart => {
                        mgr.try_restart_unit(name.as_str(), "replace", CallOpts::DEFAULT)
                    }
                    UserUnitAction::Enable | UserUnitAction::Disable => unreachable!(),
                }
                .map_err(SystemError::from)?;

                tracing::info!(
                    target: "ouro_system",
                    scope = "user",
                    unit = Self::log_unit_label(Scope::User, name.as_str()),
                    action = ?action,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "enqueued user systemd job"
                );

                Ok(ActionStarted::Job {
                    job: JobPath::new(job_path.as_str()),
                    unit: name.as_str().into(),
                    watch: JobWatch::from_inner(JobWatchInner {
                        sub,
                        buffered: HashMap::new(),
                    }),
                })
            }
            UserUnitAction::Enable | UserUnitAction::Disable => {
                let raw_changes = match action {
                    UserUnitAction::Enable => {
                        let (carries_install, changes) = mgr
                            .enable_unit_files_with_flags(
                                vec![name.as_str().to_owned()],
                                0,
                                CallOpts::DEFAULT,
                            )
                            .map_err(SystemError::from)?;
                        if !carries_install && changes.is_empty() {
                            tracing::warn!(
                                target: "ouro_system",
                                scope = "user",
                                unit = Self::log_unit_label(Scope::User, name.as_str()),
                                reason = "no install info",
                                "user unit has no [Install] section"
                            );
                        }
                        changes
                    }
                    UserUnitAction::Disable => mgr
                        .disable_unit_files_with_flags(
                            vec![name.as_str().to_owned()],
                            0,
                            CallOpts::DEFAULT,
                        )
                        .map_err(SystemError::from)?,
                    _ => unreachable!(),
                };

                if *self.config.services().reload_after_enablement()
                    && let Err(err) = mgr.reload(CallOpts::DEFAULT).map_err(SystemError::from)
                {
                    tracing::warn!(
                        target: "ouro_system",
                        scope = "user",
                        unit = Self::log_unit_label(Scope::User, name.as_str()),
                        reason = "reload failed",
                        "systemd Reload after enablement change failed"
                    );
                    return Err(err);
                }

                let changes: Vec<LinkChange> = raw_changes
                    .into_iter()
                    .map(|(kind, path, dest)| LinkChange {
                        kind: kind.into_boxed_str(),
                        path: PathBuf::from(path),
                        destination: if dest.is_empty() {
                            None
                        } else {
                            Some(PathBuf::from(dest))
                        },
                    })
                    .collect();

                tracing::info!(
                    target: "ouro_system",
                    scope = "user",
                    unit = Self::log_unit_label(Scope::User, name.as_str()),
                    action = ?action,
                    changes = changes.len(),
                    duration_ms = started.elapsed().as_millis() as u64,
                    "completed user unit enablement change"
                );

                Ok(ActionStarted::Enablement { changes })
            }
        }
    }

    fn wait(
        &self,
        started: &ActionStarted,
        timeout: Duration,
    ) -> Result<ActionOutcome, SystemError> {
        let _span = ouro_runtime::perf_span!("services.wait").entered();
        match started {
            ActionStarted::Job { job, unit, watch } => {
                let result_str = watch.wait_for(job.as_str(), timeout)?;
                if result_str == "done" {
                    let (active, sub) =
                        match self.read_unit_detail_by_escaped_path(Scope::User, unit.as_ref()) {
                            Ok(detail) => (detail.summary.active, detail.summary.sub),
                            Err(_) => (ActiveState::Inactive, "dead".into()),
                        };
                    Ok(ActionOutcome::Done { active, sub })
                } else {
                    Ok(ActionOutcome::Failed(JobResult::parse(&result_str)))
                }
            }
            ActionStarted::Enablement { changes } => {
                let has_symlink = changes.iter().any(|c| c.kind.as_ref() == "symlink");
                let has_unlink = changes.iter().any(|c| c.kind.as_ref() == "unlink");
                let state = if has_symlink {
                    Enablement::Enabled
                } else if has_unlink {
                    Enablement::Disabled
                } else {
                    Enablement::Other("unchanged".into())
                };
                Ok(ActionOutcome::Enablement(state))
            }
            ActionStarted::Helper {
                job_id: _,
                unit,
                finished,
            } => {
                // CORE-012g rev 14/15: no further helper message, ignores timeout.
                match &finished.outcome {
                    HelperOutcome::Applied => {
                        let detail = self.read_unit_detail(Scope::System, unit.as_ref())?;
                        Ok(ActionOutcome::Done {
                            active: detail.summary.active,
                            sub: detail.summary.sub,
                        })
                    }
                    HelperOutcome::PostActionFailed => {
                        let res = finished
                            .job_result
                            .clone()
                            .unwrap_or_else(|| JobResult::Other("PostActionFailed".into()));
                        Ok(ActionOutcome::Failed(res))
                    }
                    HelperOutcome::Other(name) => {
                        Ok(ActionOutcome::Failed(JobResult::Other(name.clone())))
                    }
                }
            }
        }
    }

    fn watch(&self, scope: Scope, names: &[UnitName]) -> Result<WatchGuard, SystemError> {
        self.watch_units(scope, names)
    }
}

/// Ensure `ALL_UNIT_TYPES` stays referenced even if callers only use default types.
#[allow(dead_code)]
pub(crate) const _USED_TYPES: &[UnitType] = ALL_UNIT_TYPES;
