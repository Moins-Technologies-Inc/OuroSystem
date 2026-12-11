//! Snapshots backend base traits and plain data types (`CORE-012j`, Snapper D-Bus).

use std::path::PathBuf;
use std::time::SystemTime;

use crate::{Permission, SystemError};

/// Snapper configuration name (for example `"root"`, `"home"`).
///
/// ```
/// use ouro_system::snapshots::ConfigName;
///
/// let cfg = ConfigName::new("root");
/// assert_eq!(cfg.as_str(), "root");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConfigName(Box<str>);

impl ConfigName {
    /// Construct a Snapper config name wrapper.
    #[must_use]
    pub fn new(name: impl Into<Box<str>>) -> Self {
        Self(name.into())
    }

    /// Borrow the config name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Snapper snapshot number (`0` is the current live subvolume).
///
/// ```
/// use ouro_system::snapshots::SnapshotNo;
///
/// assert_eq!(SnapshotNo(0).0, 0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SnapshotNo(pub u32);

/// Effective access path chosen for a Snapper config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessPath {
    /// Direct calls to `org.opensuse.Snapper` (`ALLOW_USERS`/`ALLOW_GROUPS`).
    Direct,
    /// Privileged calls through `ouro-privileged` recipe `snapshots`.
    Privileged,
    /// No access path available.
    None,
}

/// Summary of one Snapper configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigInfo {
    /// Configuration name.
    pub name: ConfigName,
    /// Target subvolume path.
    pub subvolume: PathBuf,
    /// Effective access permission for this config.
    pub access: Permission,
    /// Chosen access path.
    pub path: AccessPath,
    /// Whether `TIMELINE_CREATE` is enabled.
    pub timeline: bool,
}

/// Snapper snapshot type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotKind {
    /// Standalone snapshot.
    Single,
    /// Pre-operation snapshot.
    Pre,
    /// Post-operation snapshot linked to a `Pre` snapshot.
    Post,
}

/// Snapper cleanup algorithm assigned to a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    /// No automatic cleanup.
    None,
    /// Number-based cleanup (`NUMBER_LIMIT`).
    Number,
    /// Timeline-based cleanup (`TIMELINE_LIMIT_*`).
    Timeline,
    /// Empty pre/post cleanup.
    EmptyPrePost,
}

/// Metadata for one Snapper snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Snapshot number.
    pub number: SnapshotNo,
    /// Snapshot type (`Single`/`Pre`/`Post`).
    pub kind: SnapshotKind,
    /// Linked `Pre` snapshot number when `kind == SnapshotKind::Post`.
    pub pre: Option<SnapshotNo>,
    /// Creation timestamp, if present.
    pub date: Option<SystemTime>,
    /// Owner UID.
    pub uid: u32,
    /// Sanitised description string.
    pub description: String,
    /// Cleanup algorithm.
    pub cleanup: Cleanup,
    /// Key-value userdata pairs.
    pub userdata: Vec<(String, String)>,
    /// Whether this snapshot is the default boot subvolume.
    pub is_default: bool,
    /// Whether this snapshot is currently mounted/active.
    pub is_active: bool,
    /// Whether this snapshot is read-only.
    pub read_only: bool,
}

/// Request payload for creating a new Snapper snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSnapshot {
    /// Description (bounded to 128 chars in privileged mode, control chars stripped).
    pub description: String,
    /// Cleanup algorithm (privileged mode accepts only `Cleanup::Number`).
    pub cleanup: Cleanup,
    /// Optional userdata pairs (ignored in privileged mode).
    pub userdata: Vec<(String, String)>,
    /// Whether to create a read-only snapshot.
    pub read_only: bool,
}

/// Outcome of deleting snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteOutcome {
    /// Snapshot numbers requested for deletion.
    pub requested: Vec<SnapshotNo>,
    /// Protected snapshot numbers (`0`, default, active) refused before calling.
    pub refused_protected: Vec<SnapshotNo>,
}

/// Change status of a file in a snapshot comparison (`GetFilesByPipe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStatus {
    /// File created.
    pub created: bool,
    /// File deleted.
    pub deleted: bool,
    /// File type changed.
    pub type_changed: bool,
    /// File contents modified.
    pub modified: bool,
    /// Permissions/mode changed.
    pub permissions_changed: bool,
    /// Owner UID changed.
    pub owner_changed: bool,
    /// Group GID changed.
    pub group_changed: bool,
    /// Extended attributes changed.
    pub xattrs_changed: bool,
    /// ACLs changed.
    pub acl_changed: bool,
}

/// Bounded list of changed files between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFiles {
    /// `(path, status)` entries unescaped from Snapper's `\x??` pipe format.
    pub entries: Vec<(PathBuf, FileStatus)>,
    /// True if the list hit `limit` or the pipe ended early.
    pub truncated: bool,
}

/// Change events emitted by the snapshots backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotsEvent {
    /// Snapper configs list changed.
    ConfigsChanged,
    /// A snapshot was created.
    Created {
        /// Config name.
        config: ConfigName,
        /// Created snapshot number.
        number: SnapshotNo,
    },
    /// A snapshot's metadata was modified.
    Modified {
        /// Config name.
        config: ConfigName,
        /// Modified snapshot number.
        number: SnapshotNo,
    },
    /// One or more snapshots were deleted.
    Deleted {
        /// Config name.
        config: ConfigName,
        /// Deleted snapshot numbers.
        numbers: Vec<SnapshotNo>,
    },
}

/// Synchronous, event-driven Snapper snapshots backend trait (`CORE-012j`).
pub trait Snapshots: Send + Sync {
    /// List Snapper configs and probe per-config access.
    fn configs(&self) -> Result<Vec<ConfigInfo>, SystemError>;
    /// List snapshots in `config`.
    fn list(&self, config: &ConfigName) -> Result<Vec<Snapshot>, SystemError>;
    /// Update a snapshot's description only (re-sends cleanup and userdata unchanged; direct mode only).
    fn set_description(
        &self,
        config: &ConfigName,
        n: SnapshotNo,
        desc: &str,
    ) -> Result<(), SystemError>;
    /// List changed files between two snapshots up to `limit` entries.
    fn changed_files(
        &self,
        config: &ConfigName,
        from: SnapshotNo,
        to: SnapshotNo,
        limit: u32,
    ) -> Result<ChangedFiles, SystemError>;
    /// Query experimental per-snapshot used space (requires Btrfs quotas).
    fn used_space(&self, config: &ConfigName) -> Result<Vec<(SnapshotNo, u64)>, SystemError>;
}

/// Two-step snapshot deletion plan returned by [`SnapshotsConfirm::plan_delete`] (`CORE-012j`,
/// feature `confirm`).
#[cfg(feature = "confirm")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePlan {
    config: ConfigName,
    numbers: Vec<SnapshotNo>,
    refused_protected: Vec<SnapshotNo>,
    phrase: String,
    plan: Option<ouro_privileged_client::PlanReply>,
}

#[cfg(feature = "confirm")]
impl DeletePlan {
    /// Construct a direct-mode deletion plan for Snapper `ALLOW_USERS` configs.
    ///
    /// ```
    /// use ouro_system::snapshots::{ConfigName, DeletePlan, SnapshotNo};
    ///
    /// let plan = DeletePlan::for_direct(
    ///     ConfigName::new("root"),
    ///     vec![SnapshotNo(5)],
    ///     vec![SnapshotNo(0)],
    /// );
    /// assert_eq!(plan.phrase(), "DELETE SNAPSHOTS root 5");
    /// ```
    #[must_use]
    pub fn for_direct(
        config: ConfigName,
        numbers: Vec<SnapshotNo>,
        refused_protected: Vec<SnapshotNo>,
    ) -> Self {
        let phrase = crate::confirm::format_snapshot_delete_phrase(&config, &numbers);
        Self {
            config,
            numbers,
            refused_protected,
            phrase,
            plan: None,
        }
    }

    /// Construct a privileged-mode deletion plan carrying the helper `PlanReply`.
    #[must_use]
    pub fn for_privileged(
        config: ConfigName,
        numbers: Vec<SnapshotNo>,
        refused_protected: Vec<SnapshotNo>,
        plan: ouro_privileged_client::PlanReply,
    ) -> Self {
        let phrase = crate::confirm::format_snapshot_delete_phrase(&config, &numbers);
        Self {
            config,
            numbers,
            refused_protected,
            phrase,
            plan: Some(plan),
        }
    }

    /// Borrow the target Snapper configuration name.
    #[must_use]
    pub fn config(&self) -> &ConfigName {
        &self.config
    }

    /// Borrow the snapshot numbers scheduled for deletion.
    #[must_use]
    pub fn numbers(&self) -> &[SnapshotNo] {
        &self.numbers
    }

    /// Borrow protected snapshot numbers refused during planning.
    #[must_use]
    pub fn refused_protected(&self) -> &[SnapshotNo] {
        &self.refused_protected
    }

    /// Borrow the exact typed confirmation phrase (`DELETE SNAPSHOTS <config> <numbers>`).
    #[must_use]
    pub fn phrase(&self) -> &str {
        &self.phrase
    }

    /// Borrow the helper `PlanReply` when this plan is in privileged mode.
    #[must_use]
    pub fn plan(&self) -> Option<&ouro_privileged_client::PlanReply> {
        self.plan.as_ref()
    }

    /// Mint the confirmation token required by [`SnapshotsConfirm::delete`] (`CORE-012j`, R19).
    pub fn confirm(
        &self,
        gesture: ouro_privileged_client::confirm::UserGesture,
        limits: &ouro_privileged_client::confirm::ConfirmLimits,
    ) -> Result<ConfirmedDelete, ouro_privileged_client::confirm::MintError> {
        if let Some(plan) = &self.plan {
            ouro_privileged_client::confirm::ConfirmedIntent::for_plan(plan, gesture, limits)
                .map(ConfirmedDelete::Privileged)
        } else {
            let target = crate::ActionTarget::SnapshotDelete {
                config: self.config.clone(),
                numbers: self.numbers.clone(),
            };
            crate::ConfirmedAction::mint(target, gesture, limits).map(ConfirmedDelete::Direct)
        }
    }
}

/// Confirmed deletion token produced by [`DeletePlan::confirm`] (`CORE-012j`, feature `confirm`).
#[cfg(feature = "confirm")]
#[derive(Debug)]
pub enum ConfirmedDelete {
    /// Direct-mode confirmation token bound to `ActionTarget::SnapshotDelete`.
    Direct(crate::ConfirmedAction),
    /// Privileged-mode confirmation intent bound to the helper `PlanReply`.
    Privileged(ouro_privileged_client::confirm::ConfirmedIntent),
}

/// Confirmation-aware Snapper snapshots extension trait (`CORE-012j`, feature `confirm`).
#[cfg(feature = "confirm")]
pub trait SnapshotsConfirm: Snapshots {
    /// Create a new snapshot (`ActionTarget::SnapshotCreate { config }`, R19).
    fn create(
        &self,
        config: &ConfigName,
        req: &CreateSnapshot,
        confirmed: crate::ConfirmedAction,
    ) -> Result<SnapshotNo, SystemError>;
    /// Step 1 of deletion: compute the deletion plan and refuse protected snapshots.
    fn plan_delete(
        &self,
        config: &ConfigName,
        numbers: &[SnapshotNo],
    ) -> Result<DeletePlan, SystemError>;
    /// Step 2 of deletion: execute a planned direct deletion or return `SeparatePathRequired`
    /// in privileged mode.
    fn delete(
        &self,
        plan: DeletePlan,
        confirmed: ConfirmedDelete,
    ) -> Result<DeleteOutcome, SystemError>;
}
