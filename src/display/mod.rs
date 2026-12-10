//! Display backend base traits and plain data types (`CORE-012h`).

use crate::SystemError;

/// Backlight sysfs device identifier (for example `intel_backlight`).
///
/// ```
/// use ouro_system::display::BacklightId;
///
/// let id = BacklightId::new("intel_backlight");
/// assert_eq!(id.as_str(), "intel_backlight");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BacklightId(Box<str>);

impl BacklightId {
    /// Construct a backlight device identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the backlight identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Compositor output connector name (for example `eDP-1`, `DP-2`).
///
/// ```
/// use ouro_system::display::MonitorName;
///
/// let name = MonitorName::new("eDP-1");
/// assert_eq!(name.as_str(), "eDP-1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MonitorName(Box<str>);

impl MonitorName {
    /// Construct a monitor connector name.
    #[must_use]
    pub fn new(name: impl Into<Box<str>>) -> Self {
        Self(name.into())
    }

    /// Borrow the connector name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Kernel backlight device class (`systemd-backlight` priority order: `Firmware > Platform > Raw`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BacklightKind {
    /// ACPI/firmware backlight driver.
    Firmware,
    /// Platform backlight driver.
    Platform,
    /// Raw GPU backlight driver.
    Raw,
}

/// Backlight panel state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backlight {
    /// Backlight device identifier.
    pub id: BacklightId,
    /// Backlight class.
    pub kind: BacklightKind,
    /// Perceptual brightness percentage (0..=100).
    pub percent: u8,
    /// Current raw sysfs brightness value.
    pub raw: u32,
    /// Maximum raw sysfs brightness value.
    pub max: u32,
}

/// Display mode advertised by the compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// Horizontal resolution in pixels.
    pub width: u32,
    /// Vertical resolution in pixels.
    pub height: u32,
    /// Refresh rate in millihertz (for example `60_000` for 60 Hz).
    pub refresh_mhz: u32,
}

/// Summary of one compositor monitor output.
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// Connector name (for example `eDP-1`).
    pub name: MonitorName,
    /// Salted hash of the monitor description (serials are never logged plain).
    pub description_hash: u64,
    /// Active width in pixels.
    pub width: u32,
    /// Active height in pixels.
    pub height: u32,
    /// Active refresh rate in millihertz.
    pub refresh_mhz: u32,
    /// Layout X position.
    pub x: i32,
    /// Layout Y position.
    pub y: i32,
    /// Output scale factor.
    pub scale: f32,
    /// Output transform index (`0..=7`).
    pub transform: u8,
    /// Whether DPMS is currently powered on.
    pub dpms: bool,
    /// Whether variable refresh rate (VRR) is enabled.
    pub vrr: bool,
    /// Whether the monitor is disabled.
    pub disabled: bool,
    /// Whether this monitor currently has focus.
    pub focused: bool,
    /// Available display modes.
    pub modes: Vec<Mode>,
}

/// Runtime-only monitor configuration passed to `Display::apply_monitor` (lost on compositor reload).
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorRuntimeConfig {
    /// Target connector name.
    pub name: MonitorName,
    /// Desired display mode, or `None` for preferred.
    pub mode: Option<Mode>,
    /// Desired layout position `(x, y)`, or `None` for automatic.
    pub position: Option<(i32, i32)>,
    /// Desired scale factor, or `None` for automatic.
    pub scale: Option<f32>,
    /// Desired transform index, if overriding.
    pub transform: Option<u8>,
    /// Whether to disable this output.
    pub disabled: bool,
}

/// Night-light solar/preset period reported by `sunsetr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// Daytime period.
    Day,
    /// Nighttime period.
    Night,
    /// Transitioning into night.
    Sunset,
    /// Transitioning into day.
    Sunrise,
    /// Static manual preset.
    Static,
}

/// Current night-light state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NightLight {
    /// Whether night light is active.
    pub active: bool,
    /// Current period.
    pub period: Period,
    /// Colour temperature in Kelvin.
    pub temperature_k: u16,
    /// Gamma percentage.
    pub gamma_percent: u8,
    /// Active preset name, if any.
    pub preset: Option<String>,
}

/// Night-light adjustment request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NightLightRequest {
    /// Activate a named preset.
    Preset(String),
    /// Cycle to the next configured preset.
    Cycle,
    /// Disable night light.
    Off,
}

/// Full snapshot of display, backlight, and night-light state.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayState {
    /// Detected backlight panels.
    pub backlights: Vec<Backlight>,
    /// Connected monitors reported by the compositor.
    pub monitors: Vec<Monitor>,
    /// Night-light state, if a backend is running.
    pub night_light: Option<NightLight>,
    /// Transitional lid-pause state, if configured.
    pub lid_pause: Option<bool>,
}

/// Change events emitted by the display backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayEvent {
    /// Backlight brightness changed (`POLLPRI` on `actual_brightness` or own write).
    Brightness {
        /// Backlight device identifier.
        id: BacklightId,
        /// Perceptual brightness percentage.
        percent: u8,
    },
    /// Monitor topology or properties changed.
    MonitorsChanged,
    /// Focused monitor changed.
    Focused(MonitorName),
    /// Night-light state changed.
    NightLight(NightLight),
    /// Compositor IPC socket closed.
    CompositorGone,
    /// Compositor reconnected after restart.
    CompositorBack,
}

/// Synchronous, event-driven display backend trait (`CORE-012h`).
pub trait Display: Send + Sync {
    /// Return a fresh, bounded snapshot of display state.
    fn snapshot(&self) -> Result<DisplayState, SystemError>;
    /// Set backlight brightness percentage via `logind::SetBrightness` (returns applied percent).
    fn set_brightness(&self, panel: Option<&BacklightId>, percent: u8) -> Result<u8, SystemError>;
    /// Step backlight brightness by a signed percentage delta (returns applied percent).
    fn step_brightness(
        &self,
        panel: Option<&BacklightId>,
        delta_percent: i8,
    ) -> Result<u8, SystemError>;
    /// Turn DPMS on or off for one monitor (or all monitors when `None`).
    fn set_dpms(&self, monitor: Option<&MonitorName>, on: bool) -> Result<(), SystemError>;
    /// Apply runtime-only monitor settings via compositor IPC.
    fn apply_monitor(&self, cfg: &MonitorRuntimeConfig) -> Result<(), SystemError>;
    /// Adjust night-light preset or state.
    fn set_night_light(&self, req: NightLightRequest) -> Result<(), SystemError>;
    /// Toggle transitional lid-pause helper.
    fn set_lid_pause(&self, on: bool) -> Result<(), SystemError>;
}
