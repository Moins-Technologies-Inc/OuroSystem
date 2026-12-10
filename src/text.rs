//! Untrusted text sanitisation and privacy-preserving salted identifier hashing
//! (`CORE-012` security model & logging rules).
//!
//! All untrusted external strings (SSIDs, Bluetooth aliases, MPRIS titles, printer names,
//! unit descriptions, CLI output) pass through [`sanitize_text`] or [`sanitize_bytes`] at the
//! trust boundary. Personal identifiers are never logged in plain form by default; see
//! [`format_identifier`] and [`hash_identifier`].

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;

use crate::config::IdentifierLogMode;

/// Return `true` if `c` is a Unicode control or bidirectional override/isolate character that
/// must be stripped from untrusted text at the trust boundary.
#[inline]
const fn is_stripped_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// Sanitise an untrusted UTF-8 string by stripping control and bidirectional override
/// characters and truncating to at most `max_chars` Unicode scalar values.
///
/// ```
/// use ouro_system::text::sanitize_text;
///
/// assert_eq!(sanitize_text("Cafe\x00\x1b\nWiFi", 8), "CafeWiFi");
/// assert_eq!(sanitize_text("abcdef", 3), "abc");
/// assert_eq!(sanitize_text("anything", 0), "");
/// ```
#[must_use]
pub fn sanitize_text(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    input
        .chars()
        .filter(|&c| !is_stripped_char(c))
        .take(max_chars)
        .collect()
}

/// Convert raw untrusted bytes (for example a Wi-Fi SSID) via lossy UTF-8 decoding and
/// [`sanitize_text`].
///
/// ```
/// use ouro_system::text::sanitize_bytes;
///
/// let s = sanitize_bytes(b"Home\x00Net\xff", 16);
/// assert!(s.starts_with("HomeNet"));
/// assert!(!s.chars().any(char::is_control));
/// ```
#[must_use]
pub fn sanitize_bytes(input: &[u8], max_chars: usize) -> String {
    let lossy = String::from_utf8_lossy(input);
    sanitize_text(&lossy, max_chars)
}

/// Deterministic 64-bit FNV-1a hash of a string, used for [`crate::hub::EventKey`] coalescing.
///
/// Not cryptographic; intended only for in-memory coalescing keys.
///
/// ```
/// use ouro_system::text::hash_str_u64;
///
/// assert_eq!(hash_str_u64("wlan0"), hash_str_u64("wlan0"));
/// assert_ne!(hash_str_u64("wlan0"), hash_str_u64("wlan1"));
/// ```
#[must_use]
pub fn hash_str_u64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in input.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn process_salt() -> &'static RandomState {
    static SALT: OnceLock<RandomState> = OnceLock::new();
    SALT.get_or_init(RandomState::new)
}

/// Return a per-process salted 64-bit hash of a personal or device identifier (for example
/// [`crate::power::Battery::model_hash`]).
///
/// ```
/// use ouro_system::text::hash_identifier_u64;
///
/// assert_eq!(hash_identifier_u64("MX Master"), hash_identifier_u64("MX Master"));
/// assert_ne!(hash_identifier_u64("MX Master"), hash_identifier_u64("Keychron"));
/// ```
#[must_use]
pub fn hash_identifier_u64(value: &str) -> u64 {
    let mut hasher = process_salt().build_hasher();
    hasher.write(value.as_bytes());
    hasher.finish()
}

/// Hash a personal identifier (SSID, MAC, alias, username, title) with a per-process random
/// salt for safe structured logging.
///
/// Deterministic within a single process lifetime; never contains the plaintext input.
///
/// ```
/// use ouro_system::text::hash_identifier;
///
/// let hashed = hash_identifier("MySecretSSID");
/// assert!(hashed.starts_with("id:"));
/// assert_eq!(hashed.len(), 19);
/// assert!(!hashed.contains("MySecretSSID"));
/// ```
#[must_use]
pub fn hash_identifier(value: &str) -> String {
    let mut hasher = process_salt().build_hasher();
    hasher.write(value.as_bytes());
    let digest = hasher.finish();
    format!("id:{digest:016x}")
}

/// Format a personal identifier for logging according to [`IdentifierLogMode`].
///
/// - [`IdentifierLogMode::Hashed`]: per-process salted hash (`"id:<16-hex>"`).
/// - [`IdentifierLogMode::Redacted`]: static placeholder `"[redacted]"`.
/// - [`IdentifierLogMode::Plain`]: control-stripped, bounded text (caller must already have
///   validated [`crate::validate_identifier_log_mode`]).
///
/// ```
/// use ouro_system::IdentifierLogMode;
/// use ouro_system::text::format_identifier;
///
/// assert_eq!(format_identifier("alice", IdentifierLogMode::Redacted), "[redacted]");
/// assert!(format_identifier("alice", IdentifierLogMode::Hashed).starts_with("id:"));
/// ```
#[must_use]
pub fn format_identifier(value: &str, mode: IdentifierLogMode) -> String {
    match mode {
        IdentifierLogMode::Hashed => hash_identifier(value),
        IdentifierLogMode::Redacted => "[redacted]".to_owned(),
        IdentifierLogMode::Plain => sanitize_text(value, 256),
    }
}
