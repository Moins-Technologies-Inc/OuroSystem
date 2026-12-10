//! Sessions and users backend base traits and plain data types (`CORE-012f`).

use std::path::PathBuf;

use crate::SystemError;

/// Opaque `logind` session identifier (for example `"3"`).
///
/// ```
/// use ouro_system::session::SessionId;
///
/// let id = SessionId::new("3");
/// assert_eq!(id.as_str(), "3");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionId(Box<str>);

impl SessionId {
    /// Construct a session identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the session identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Local Unix user login name.
///
/// ```
/// use ouro_system::session::UserName;
///
/// let user = UserName::new("alice");
/// assert_eq!(user.as_str(), "alice");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UserName(Box<str>);

impl UserName {
    /// Construct a user name wrapper.
    #[must_use]
    pub fn new(name: impl Into<Box<str>>) -> Self {
        Self(name.into())
    }

    /// Borrow the user name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Target for `Session::switch_to`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchTarget {
    /// Switch to an existing session of `UserName`, or open the greeter for that user.
    User(UserName),
    /// Open the display manager greeter.
    Greeter,
}

/// Result of `Session::switch_to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// Activated an existing graphical session via `logind::ActivateSession`.
    ActivatedExistingSession,
    /// Displayed the display manager greeter.
    GreeterShown,
}

/// Graphical or terminal session type reported by `logind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// Wayland session.
    Wayland,
    /// X11 session.
    X11,
    /// Virtual terminal (TTY) session.
    Tty,
    /// Any other session type.
    Other,
}

/// Session class reported by `logind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionClass {
    /// Regular user session.
    User,
    /// Display manager greeter session.
    Greeter,
    /// Lock screen session.
    LockScreen,
    /// Background service manager (`user@.service`).
    Manager,
    /// Background session.
    Background,
    /// Any other session class.
    Other,
}

/// Summary of a `logind` session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// Session identifier.
    pub id: SessionId,
    /// Session owner's login name.
    pub user: UserName,
    /// Session owner's UID.
    pub uid: u32,
    /// Seat identifier (for example `"seat0"`), if attached to a seat.
    pub seat: Option<String>,
    /// Session display/terminal kind.
    pub kind: SessionKind,
    /// Session class.
    pub class: SessionClass,
    /// Whether this session is active on its seat.
    pub active: bool,
    /// Whether this session is remote (for example SSH).
    pub remote: bool,
}

/// Summary of a regular human user from `systemd-userdbd` or `AccountsService`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInfo {
    /// Login name.
    pub name: UserName,
    /// Numeric UID.
    pub uid: u32,
    /// Optional real / display name.
    pub real_name: Option<String>,
    /// Optional avatar icon file path.
    pub icon: Option<PathBuf>,
    /// Whether this user currently has a session.
    pub has_session: bool,
    /// Whether this entry is the current process's own user.
    pub is_self: bool,
}

/// Full snapshot of local sessions and lock/idle state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    /// Current user's graphical session (`/org/freedesktop/login1/user/self` `Display`).
    pub own: SessionInfo,
    /// Visible sessions on this machine.
    pub sessions: Vec<SessionInfo>,
    /// Whether fast user switching is supported by the display manager and seat.
    pub can_switch: bool,
    /// Whether the current session is locked (`LockedHint`).
    pub locked: bool,
    /// Whether the current session is idle (`IdleHint`).
    pub idle: bool,
}

/// Change events emitted by the session backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Active sessions list changed.
    SessionsChanged,
    /// Human user list changed (`/etc/passwd`/`group` inotify or logind/AccountsService).
    UsersChanged,
    /// Session lock state changed.
    Locked(bool),
    /// Session idle state changed.
    Idle(bool),
    /// Active session on the seat changed.
    ActiveChanged(SessionId),
}

/// Synchronous, event-driven sessions and users backend trait (`CORE-012f`).
pub trait Session: Send + Sync {
    /// Return a fresh, bounded snapshot of session state.
    fn snapshot(&self) -> Result<SessionState, SystemError>;
    /// List human users (via `systemd-userdbd` Varlink or `AccountsService`).
    fn users(&self) -> Result<Vec<UserInfo>, SystemError>;
    /// Lock the current user's graphical session.
    fn lock(&self) -> Result<(), SystemError>;
    /// Switch to another user's session or the display manager greeter.
    fn switch_to(&self, target: SwitchTarget) -> Result<SwitchOutcome, SystemError>;
    /// Log out of the current session according to `system.session.logout_method`.
    fn logout(&self) -> Result<(), SystemError>;
}
