//! Shared `system.*` configuration defaults, validation, and schema tests (CORE-012).

use ouro_config::Section;
use ouro_runtime::AppKind;
use ouro_system::{IdentifierLogMode, SystemConfig, SystemError, validate_identifier_log_mode};

#[test]
fn system_config_defaults_match_core_012_table() {
    let cfg = SystemConfig::default();
    assert_eq!(SystemConfig::NAMESPACE, "system");

    assert_eq!(
        cfg.activation().allowed(),
        &[
            "org.opensuse.Snapper".to_owned(),
            "org.opensuse.CupsPkHelper.Mechanism".to_owned(),
            "org.freedesktop.hostname1".to_owned(),
        ]
    );
    assert!(
        !cfg.activation()
            .allowed()
            .iter()
            .any(|n| n.contains("PowerProfiles")),
        "power-profiles-daemon must never be in system.activation.allowed"
    );

    assert_eq!(*cfg.events().queue_capacity(), 256);
    assert_eq!(*cfg.exec().timeout_ms(), 3_000);
    assert_eq!(*cfg.exec().max_output_bytes(), 65_536);
    assert_eq!(*cfg.varlink().timeout_ms(), 3_000);
    assert_eq!(*cfg.varlink().max_reply_bytes(), 65_536);
    assert_eq!(*cfg.limits().max_text_chars(), 256);
    assert_eq!(*cfg.log().identifiers(), IdentifierLogMode::Hashed);
    assert_eq!(*cfg.retry().reads(), 1);
    assert_eq!(*cfg.children().max_restarts_per_min(), 5);
    assert_eq!(cfg.children().backoff_ms().min_ms, 1_000);
    assert_eq!(cfg.children().backoff_ms().max_ms, 60_000);

    let mut errs = Vec::new();
    cfg.validate(&mut errs);
    assert!(
        errs.is_empty(),
        "default SystemConfig must validate: {errs:?}"
    );
}

#[test]
fn plain_identifiers_refused_in_release_and_system_daemon() {
    // Plain is refused in release builds for every app kind.
    assert!(matches!(
        validate_identifier_log_mode(IdentifierLogMode::Plain, true, AppKind::Cli),
        Err(SystemError::Invalid { .. })
    ));
    assert!(matches!(
        validate_identifier_log_mode(IdentifierLogMode::Plain, true, AppKind::Gui),
        Err(SystemError::Invalid { .. })
    ));
    assert!(matches!(
        validate_identifier_log_mode(IdentifierLogMode::Plain, true, AppKind::SystemDaemon),
        Err(SystemError::Invalid { .. })
    ));

    // Plain is refused for AppKind::SystemDaemon even in debug builds.
    assert!(matches!(
        validate_identifier_log_mode(IdentifierLogMode::Plain, false, AppKind::SystemDaemon),
        Err(SystemError::Invalid { .. })
    ));

    // Plain is allowed in debug builds for non-daemon app kinds.
    assert!(validate_identifier_log_mode(IdentifierLogMode::Plain, false, AppKind::Cli).is_ok());
    assert!(validate_identifier_log_mode(IdentifierLogMode::Plain, false, AppKind::Gui).is_ok());

    // Hashed and Redacted are always allowed.
    for mode in [IdentifierLogMode::Hashed, IdentifierLogMode::Redacted] {
        for is_release in [false, true] {
            for kind in [AppKind::Cli, AppKind::Gui, AppKind::SystemDaemon] {
                assert!(validate_identifier_log_mode(mode, is_release, kind).is_ok());
            }
        }
    }
}

#[cfg(feature = "schema")]
#[test]
fn schema_json_includes_system_section() {
    let registry = ouro_config::Registry::builder()
        .with::<SystemConfig>()
        .build()
        .expect("registry build");
    let schema = ouro_config::schema_json(&registry, None);
    let text = schema.to_string();
    assert!(text.contains("\"system\""), "schema missing system: {text}");
    assert!(
        text.contains("queue_capacity"),
        "schema missing queue_capacity: {text}"
    );
    assert!(
        text.contains("identifiers"),
        "schema missing identifiers: {text}"
    );
}
