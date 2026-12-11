//! Hermetic mock `org.freedesktop.systemd1` D-Bus service for `CORE-012g` Slice 1 tests.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ouro_system::services::escape_unit_object_path;
use zbus::OwnedObjectPath;
use zbus::object_server::SignalEmitter;

pub type RawLinkChange = (String, String, String);

pub type RawListedUnit = (
    String,
    String,
    String,
    String,
    String,
    String,
    OwnedObjectPath,
    u32,
    String,
    OwnedObjectPath,
);

pub fn run_async<F: std::future::Future<Output = ()> + Send + 'static>(
    exec: &ouro_runtime::Exec,
    fut: F,
) {
    exec.async_spawn("svc-test-async", fut)
        .wait()
        .expect("async test step");
}

#[derive(Clone, Debug)]
pub struct MockUnitRecord {
    pub name: String,
    pub description: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub unit_file_state: String,
    pub fragment_path: String,
    pub active_enter_usec: u64,
    pub can_start: bool,
    pub can_stop: bool,
    pub job_id: u32,
    pub job_type: String,
}

impl MockUnitRecord {
    pub fn service(name: &str, active: &str, sub: &str, file_state: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: format!("Mock {name}"),
            load_state: "loaded".to_owned(),
            active_state: active.to_owned(),
            sub_state: sub.to_owned(),
            unit_file_state: file_state.to_owned(),
            fragment_path: format!("/usr/lib/systemd/system/{name}"),
            active_enter_usec: if active == "active" {
                1_700_000_000_000_000
            } else {
                0
            },
            can_start: true,
            can_stop: true,
            job_id: 0,
            job_type: String::new(),
        }
    }

    pub fn object_path(&self) -> String {
        escape_unit_object_path(&self.name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobBehavior {
    /// Emit `JobRemoved` with `res` shortly after returning the job path.
    EmitAfterReply(&'static str),
    /// Emit `JobRemoved` BEFORE returning the method reply (race test).
    EmitBeforeReply(&'static str),
    /// Emit a foreign job first, then our job after reply.
    EmitForeignThenOurs,
    /// Never emit `JobRemoved` (timeout test).
    Hang,
    /// Return a D-Bus error instead of creating a job.
    FailError(&'static str),
}

pub struct MockSystemdState {
    pub units: HashMap<String, MockUnitRecord>,
    pub unit_files: Vec<(String, String)>,
    pub next_job_id: u32,
    pub job_behavior: JobBehavior,
    pub subscribe_calls: usize,
    pub unsubscribe_calls: usize,
    pub reload_calls: usize,
    pub mutating_calls: Vec<(String, String, String)>,
    pub requested_ifaces: Vec<String>,
    pub requested_props: Vec<(String, String)>,
    pub emit_conn: Option<zbus::Connection>,
}

impl Default for MockSystemdState {
    fn default() -> Self {
        Self {
            units: HashMap::new(),
            unit_files: Vec::new(),
            next_job_id: 1,
            job_behavior: JobBehavior::EmitAfterReply("done"),
            subscribe_calls: 0,
            unsubscribe_calls: 0,
            reload_calls: 0,
            mutating_calls: Vec::new(),
            requested_ifaces: Vec::new(),
            requested_props: Vec::new(),
            emit_conn: None,
        }
    }
}

pub struct MockManager {
    pub state: Arc<Mutex<MockSystemdState>>,
}

impl MockManager {
    async fn handle_job(
        &self,
        verb: &str,
        name: String,
        mode: String,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let (behavior, job_id, conn_opt) = {
            let mut st = self.state.lock().expect("state lock");
            st.mutating_calls
                .push((verb.to_owned(), name.clone(), mode.clone()));
            let id = st.next_job_id;
            st.next_job_id += 1;
            (st.job_behavior, id, st.emit_conn.clone())
        };

        if let JobBehavior::FailError(err_name) = behavior {
            return Err(match err_name {
                "AccessDenied" => zbus::fdo::Error::AccessDenied("denied".into()),
                "InteractiveAuthorizationRequired" => {
                    zbus::fdo::Error::InteractiveAuthorizationRequired("auth".into())
                }
                _ => zbus::fdo::Error::Failed(err_name.into()),
            });
        }

        let job_path_str = format!("/org/freedesktop/systemd1/job/{job_id}");
        let job_path = OwnedObjectPath::try_from(job_path_str.as_str()).expect("job path");

        let new_active = match verb {
            "StartUnit" | "RestartUnit" => Some(("active", "running")),
            "StopUnit" => Some(("inactive", "dead")),
            "TryRestartUnit" => None,
            _ => None,
        };

        match behavior {
            JobBehavior::EmitBeforeReply(res) => {
                if res == "done"
                    && let Some((act, sub)) = new_active
                    && let Some(u) = self.state.lock().expect("st").units.get_mut(&name)
                {
                    u.active_state = act.to_owned();
                    u.sub_state = sub.to_owned();
                }
                if let Some(c) = conn_opt {
                    c.emit_signal(
                        Option::<&str>::None,
                        "/org/freedesktop/systemd1",
                        "org.freedesktop.systemd1.Manager",
                        "JobRemoved",
                        &(job_id, job_path.clone(), name.clone(), res.to_owned()),
                    )
                    .await
                    .expect("emit JobRemoved before reply");
                }
            }
            JobBehavior::EmitAfterReply(res) => {
                let st_arc = Arc::clone(&self.state);
                let jp = job_path.clone();
                let unit_name = name.clone();
                if let Some(c) = conn_opt {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        if res == "done"
                            && let Some((act, sub)) = new_active
                            && let Some(u) = st_arc.lock().expect("st").units.get_mut(&unit_name)
                        {
                            u.active_state = act.to_owned();
                            u.sub_state = sub.to_owned();
                        }
                        let _ = c
                            .emit_signal(
                                Option::<&str>::None,
                                "/org/freedesktop/systemd1",
                                "org.freedesktop.systemd1.Manager",
                                "JobRemoved",
                                &(job_id, jp, unit_name, res.to_owned()),
                            )
                            .await;
                    });
                }
            }
            JobBehavior::EmitForeignThenOurs => {
                let st_arc = Arc::clone(&self.state);
                let jp = job_path.clone();
                let unit_name = name.clone();
                if let Some(c) = conn_opt {
                    tokio::spawn(async move {
                        let foreign =
                            OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/999999")
                                .expect("foreign path");
                        let _ = c
                            .emit_signal(
                                Option::<&str>::None,
                                "/org/freedesktop/systemd1",
                                "org.freedesktop.systemd1.Manager",
                                "JobRemoved",
                                &(
                                    999_999u32,
                                    foreign,
                                    "other.service".to_owned(),
                                    "failed".to_owned(),
                                ),
                            )
                            .await;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        if let Some((act, sub)) = new_active
                            && let Some(u) = st_arc.lock().expect("st").units.get_mut(&unit_name)
                        {
                            u.active_state = act.to_owned();
                            u.sub_state = sub.to_owned();
                        }
                        let _ = c
                            .emit_signal(
                                Option::<&str>::None,
                                "/org/freedesktop/systemd1",
                                "org.freedesktop.systemd1.Manager",
                                "JobRemoved",
                                &(job_id, jp, unit_name, "done".to_owned()),
                            )
                            .await;
                    });
                }
            }
            JobBehavior::Hang | JobBehavior::FailError(_) => {}
        }

        Ok(job_path)
    }
}

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl MockManager {
    fn list_units_by_patterns(
        &self,
        states: Vec<String>,
        patterns: Vec<String>,
    ) -> Vec<RawListedUnit> {
        let st = self.state.lock().expect("st");
        let mut out = Vec::new();
        for u in st.units.values() {
            if !states.is_empty() && !states.iter().any(|s| s == &u.active_state) {
                continue;
            }
            if !patterns.is_empty()
                && !patterns
                    .iter()
                    .any(|p| ouro_system::services::matches_protected_glob(&u.name, p))
            {
                continue;
            }
            let upath = OwnedObjectPath::try_from(u.object_path().as_str()).expect("unit path");
            let jpath = OwnedObjectPath::try_from("/").expect("root path");
            out.push((
                u.name.clone(),
                u.description.clone(),
                u.load_state.clone(),
                u.active_state.clone(),
                u.sub_state.clone(),
                String::new(),
                upath,
                u.job_id,
                u.job_type.clone(),
                jpath,
            ));
        }
        out
    }

    fn list_unit_files_by_patterns(
        &self,
        _states: Vec<String>,
        patterns: Vec<String>,
    ) -> Vec<(String, String)> {
        let st = self.state.lock().expect("st");
        st.unit_files
            .iter()
            .filter(|(path, _)| {
                if patterns.is_empty() {
                    return true;
                }
                let base = path.rsplit('/').next().unwrap_or(path);
                patterns
                    .iter()
                    .any(|p| ouro_system::services::matches_protected_glob(base, p))
            })
            .cloned()
            .collect()
    }

    fn get_unit(&self, name: String) -> Result<OwnedObjectPath, MockSystemdError> {
        let st = self.state.lock().expect("st");
        if let Some(u) = st.units.get(&name) {
            return Ok(OwnedObjectPath::try_from(u.object_path().as_str()).expect("path"));
        }
        Err(MockSystemdError::NoSuchUnit(format!(
            "Unit {name} not loaded."
        )))
    }

    fn load_unit(&self, name: String) -> Result<OwnedObjectPath, MockSystemdError> {
        self.get_unit(name)
    }

    fn get_unit_file_state(&self, name: String) -> Result<String, MockSystemdError> {
        let st = self.state.lock().expect("st");
        if let Some(u) = st.units.get(&name) {
            return Ok(u.unit_file_state.clone());
        }
        Err(MockSystemdError::NoSuchUnit(format!(
            "Unit {name} not loaded."
        )))
    }

    async fn start_unit(&self, name: String, mode: String) -> zbus::fdo::Result<OwnedObjectPath> {
        self.handle_job("StartUnit", name, mode).await
    }

    async fn stop_unit(&self, name: String, mode: String) -> zbus::fdo::Result<OwnedObjectPath> {
        self.handle_job("StopUnit", name, mode).await
    }

    async fn restart_unit(&self, name: String, mode: String) -> zbus::fdo::Result<OwnedObjectPath> {
        self.handle_job("RestartUnit", name, mode).await
    }

    async fn try_restart_unit(
        &self,
        name: String,
        mode: String,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        self.handle_job("TryRestartUnit", name, mode).await
    }

    fn enable_unit_files_with_flags(
        &self,
        files: Vec<String>,
        _flags: u64,
    ) -> zbus::fdo::Result<(bool, Vec<RawLinkChange>)> {
        let mut st = self.state.lock().expect("st");
        let name = files.first().cloned().unwrap_or_default();
        st.mutating_calls.push((
            "EnableUnitFilesWithFlags".to_owned(),
            name.clone(),
            String::new(),
        ));
        if let Some(u) = st.units.get_mut(&name) {
            u.unit_file_state = "enabled".to_owned();
        }
        Ok((
            true,
            vec![(
                "symlink".to_owned(),
                format!("/etc/systemd/user/default.target.wants/{name}"),
                format!("/usr/lib/systemd/user/{name}"),
            )],
        ))
    }

    fn disable_unit_files_with_flags(
        &self,
        files: Vec<String>,
        _flags: u64,
    ) -> zbus::fdo::Result<Vec<(String, String, String)>> {
        let mut st = self.state.lock().expect("st");
        let name = files.first().cloned().unwrap_or_default();
        st.mutating_calls.push((
            "DisableUnitFilesWithFlags".to_owned(),
            name.clone(),
            String::new(),
        ));
        if let Some(u) = st.units.get_mut(&name) {
            u.unit_file_state = "disabled".to_owned();
        }
        Ok(vec![(
            "unlink".to_owned(),
            format!("/etc/systemd/user/default.target.wants/{name}"),
            String::new(),
        )])
    }

    fn reload(&self) {
        self.state.lock().expect("st").reload_calls += 1;
    }

    fn subscribe(&self) {
        self.state.lock().expect("st").subscribe_calls += 1;
    }

    fn unsubscribe(&self) {
        self.state.lock().expect("st").unsubscribe_calls += 1;
    }

    #[zbus(signal)]
    pub async fn job_removed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        job: OwnedObjectPath,
        unit: String,
        result: String,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn unit_new(
        emitter: &SignalEmitter<'_>,
        id: String,
        unit: OwnedObjectPath,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn unit_removed(
        emitter: &SignalEmitter<'_>,
        id: String,
        unit: OwnedObjectPath,
    ) -> zbus::Result<()>;
}

/// Recording `org.freedesktop.systemd1.Unit` mock for one systemd unit object path.
pub struct MockUnitProps {
    pub unit_name: String,
    pub state: Arc<Mutex<MockSystemdState>>,
}

impl MockUnitProps {
    fn with_unit<R>(&self, prop: &str, f: impl FnOnce(&MockUnitRecord) -> R, default: R) -> R {
        let mut st = self.state.lock().expect("st");
        if st.requested_ifaces.len() < 1_024 {
            st.requested_ifaces
                .push("org.freedesktop.systemd1.Unit".to_owned());
            st.requested_props
                .push(("org.freedesktop.systemd1.Unit".to_owned(), prop.to_owned()));
        }
        st.units.get(&self.unit_name).map(f).unwrap_or(default)
    }
}

#[zbus::interface(name = "org.freedesktop.systemd1.Unit")]
impl MockUnitProps {
    #[zbus(property)]
    fn id(&self) -> String {
        self.with_unit("Id", |u| u.name.clone(), self.unit_name.clone())
    }

    #[zbus(property)]
    fn description(&self) -> String {
        self.with_unit("Description", |u| u.description.clone(), String::new())
    }

    #[zbus(property)]
    fn load_state(&self) -> String {
        self.with_unit("LoadState", |u| u.load_state.clone(), "loaded".to_owned())
    }

    #[zbus(property)]
    fn active_state(&self) -> String {
        self.with_unit(
            "ActiveState",
            |u| u.active_state.clone(),
            "inactive".to_owned(),
        )
    }

    #[zbus(property)]
    fn sub_state(&self) -> String {
        self.with_unit("SubState", |u| u.sub_state.clone(), "dead".to_owned())
    }

    #[zbus(property)]
    fn unit_file_state(&self) -> String {
        self.with_unit(
            "UnitFileState",
            |u| u.unit_file_state.clone(),
            String::new(),
        )
    }

    #[zbus(property)]
    fn fragment_path(&self) -> String {
        self.with_unit("FragmentPath", |u| u.fragment_path.clone(), String::new())
    }

    #[zbus(property)]
    fn active_enter_timestamp(&self) -> u64 {
        self.with_unit("ActiveEnterTimestamp", |u| u.active_enter_usec, 0)
    }

    #[zbus(property)]
    fn can_start(&self) -> bool {
        self.with_unit("CanStart", |u| u.can_start, true)
    }

    #[zbus(property)]
    fn can_stop(&self) -> bool {
        self.with_unit("CanStop", |u| u.can_stop, true)
    }
}

/// Trap `org.freedesktop.systemd1.Service` mock — records any forbidden query to `.Service` /
/// `Environment` / `ExecStart`.
pub struct MockServiceTrap {
    pub state: Arc<Mutex<MockSystemdState>>,
}

#[zbus::interface(name = "org.freedesktop.systemd1.Service")]
impl MockServiceTrap {
    #[zbus(property)]
    fn environment(&self) -> Vec<String> {
        let mut st = self.state.lock().expect("st");
        st.requested_ifaces
            .push("org.freedesktop.systemd1.Service".to_owned());
        st.requested_props.push((
            "org.freedesktop.systemd1.Service".to_owned(),
            "Environment".to_owned(),
        ));
        vec!["SECRET=must-never-be-read".to_owned()]
    }

    #[zbus(property)]
    fn exec_start(&self) -> Vec<String> {
        let mut st = self.state.lock().expect("st");
        st.requested_ifaces
            .push("org.freedesktop.systemd1.Service".to_owned());
        st.requested_props.push((
            "org.freedesktop.systemd1.Service".to_owned(),
            "ExecStart".to_owned(),
        ));
        vec!["/bin/true".to_owned()]
    }
}

/// Custom error helper interface to emit `org.freedesktop.systemd1.*` errors.
#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.freedesktop.systemd1")]
pub enum MockSystemdError {
    NoSuchUnit(String),
    OnlyByDependency(String),
}

pub struct OnlyByDepManager;

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl OnlyByDepManager {
    fn get_unit(&self, name: String) -> Result<OwnedObjectPath, MockSystemdError> {
        Ok(OwnedObjectPath::try_from(escape_unit_object_path(&name).as_str()).expect("path"))
    }

    fn try_restart_unit(
        &self,
        _name: String,
        _mode: String,
    ) -> Result<OwnedObjectPath, MockSystemdError> {
        Err(MockSystemdError::OnlyByDependency(
            "refuse manual start/stop".to_owned(),
        ))
    }
}
