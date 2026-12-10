//! Media backend base traits and plain data types (`CORE-012d`, MPRIS).

use std::time::{Duration, Instant};

use crate::SystemError;

/// MPRIS player identifier (bus name suffix, for example `spotify_player`).
///
/// ```
/// use ouro_system::media::PlayerId;
///
/// let id = PlayerId::new("spotify_player");
/// assert_eq!(id.as_str(), "spotify_player");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlayerId(Box<str>);

impl PlayerId {
    /// Construct a player identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the player identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// MPRIS track object-path identifier (`mpris:trackid`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackId(Box<str>);

impl TrackId {
    /// Construct a track identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the track identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Syntactically validated `file://` or `https://` artwork URL (never fetched by `ouro-system`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtUrl(Box<str>);

impl ArtUrl {
    /// Construct an artwork URL wrapper (validation is enforced by the media parser).
    #[must_use]
    pub fn new(url: impl Into<Box<str>>) -> Self {
        Self(url.into())
    }

    /// Borrow the URL string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// MPRIS playback status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    /// Currently playing.
    Playing,
    /// Paused.
    Paused,
    /// Stopped.
    Stopped,
}

/// MPRIS loop status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopStatus {
    /// No repeat.
    None,
    /// Repeat current track.
    Track,
    /// Repeat playlist.
    Playlist,
}

/// Sampled playback position for client-side extrapolation without polling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionSample {
    /// Position at `sampled_at`.
    pub position: Duration,
    /// Playback rate (typically `1.0`).
    pub rate: f64,
    /// Monotonic timestamp when `position` was sampled.
    pub sampled_at: Instant,
}

/// Advertised MPRIS player capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerCaps {
    /// `CanPlay`.
    pub can_play: bool,
    /// `CanPause`.
    pub can_pause: bool,
    /// `CanGoNext`.
    pub can_go_next: bool,
    /// `CanGoPrevious`.
    pub can_go_previous: bool,
    /// `CanSeek`.
    pub can_seek: bool,
    /// `CanControl`.
    pub can_control: bool,
}

/// Sanitised metadata for the currently loaded track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// Track identifier.
    pub id: TrackId,
    /// Sanitised track title.
    pub title: String,
    /// Sanitised artist names.
    pub artists: Vec<String>,
    /// Sanitised album name, if present.
    pub album: Option<String>,
    /// Track duration, if reported.
    pub length: Option<Duration>,
    /// Syntactically validated artwork URL, if present.
    pub art_url: Option<ArtUrl>,
}

/// Summary of one MPRIS media player.
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    /// Player identifier.
    pub id: PlayerId,
    /// Display identity (`org.mpris.MediaPlayer2.Identity`).
    pub identity: String,
    /// Desktop entry basename, if reported.
    pub desktop_entry: Option<String>,
    /// Current playback status.
    pub status: Playback,
    /// Current track metadata, if any.
    pub track: Option<Track>,
    /// Sampled playback position, if reported.
    pub position: Option<PositionSample>,
    /// Advertised capabilities.
    pub caps: PlayerCaps,
    /// Player volume (`0.0..=1.0`), if reported.
    pub volume: Option<f64>,
    /// Shuffle toggle, if reported.
    pub shuffle: Option<bool>,
    /// Loop mode, if reported.
    pub loop_status: Option<LoopStatus>,
}

/// Full snapshot of MPRIS media players.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaState {
    /// Known players.
    pub players: Vec<Player>,
    /// Selected active player according to `system.media.selection`.
    pub active: Option<PlayerId>,
}

/// Control command sent to an MPRIS player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    /// Toggle play/pause.
    PlayPause,
    /// Start playback.
    Play,
    /// Pause playback.
    Pause,
    /// Stop playback.
    Stop,
    /// Skip to next track.
    Next,
    /// Skip to previous track.
    Previous,
    /// Relative seek offset in microseconds.
    SeekBy(i64),
}

/// Change events emitted by the media backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaEvent {
    /// Player list changed.
    PlayersChanged,
    /// Active player selection changed.
    ActiveChanged(Option<PlayerId>),
    /// Playback status changed for a player.
    Status {
        /// Target player identifier.
        player: PlayerId,
        /// New playback status.
        status: Playback,
    },
    /// Track metadata changed for a player.
    Track {
        /// Target player identifier.
        player: PlayerId,
    },
    /// Player emitted `Seeked`.
    Seeked {
        /// Target player identifier.
        player: PlayerId,
        /// New playback position.
        position: Duration,
    },
    /// Player capabilities changed.
    Caps {
        /// Target player identifier.
        player: PlayerId,
    },
}

/// Synchronous, event-driven MPRIS media backend trait (`CORE-012d`).
pub trait Media: Send + Sync {
    /// Return a fresh, bounded snapshot of media players.
    fn snapshot(&self) -> Result<MediaState, SystemError>;
    /// Send a playback command to a specific player (or the active player when `None`).
    fn command(&self, player: Option<&PlayerId>, cmd: MediaCommand) -> Result<(), SystemError>;
    /// Seek to an absolute position within a track (`SetPosition`).
    fn seek_to(
        &self,
        player: &PlayerId,
        track: &TrackId,
        position: Duration,
    ) -> Result<(), SystemError>;
    /// Set player volume (`0.0..=1.0`) when `CanControl` is true.
    fn set_volume(&self, player: &PlayerId, volume: f64) -> Result<(), SystemError>;
    /// Raise the player window (`org.mpris.MediaPlayer2.Raise`).
    fn raise(&self, player: &PlayerId) -> Result<(), SystemError>;
}
