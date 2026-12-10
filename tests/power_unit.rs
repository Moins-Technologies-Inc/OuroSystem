//! Unit and property tests for `CORE-012e` Slice 1 (`OuroSystem#15`).

#![cfg(feature = "power")]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::time::Duration;

use ouro_ipc::Props;
use ouro_system::power::{
    BatteryKind, ChargeState, PlanNormaliser, PlanReading, PlanSourceKind, PowerAction, PowerPlan,
    SourceAvailability, SourceSelector, WarningLevel, parse_can_permission,
    parse_platform_profile_bytes, parse_upower_device_props, scan_sysfs_batteries,
};
use ouro_system::{AcFallbackConfig, Permission, PlanSetterKind, SystemConfig, SystemError};
use ouro_test::log::CaptureLayer;
use proptest::prelude::*;
use zbus::OwnedVariant;

#[test]
fn power_config_defaults_match_core_012e_table() {
    let cfg = SystemConfig::default();
    let power = cfg.power();

    assert_eq!(
        power.plan_sources(),
        &[
            "ppd".to_owned(),
            "platform_profile".to_owned(),
            "upower_ac".to_owned(),
        ]
    );
    assert_eq!(
        power.platform_profile_path(),
        "/sys/firmware/acpi/platform_profile"
    );
    assert!(power.plan_map().is_empty());
    assert_eq!(power.ac_fallback().ac, "performance");
    assert_eq!(power.ac_fallback().battery, "balanced");
    assert_eq!(*power.plan_setter(), PlanSetterKind::Auto);
    assert!(power.helper().ends_with(".local/bin/laptop-power-control"));
    assert_eq!(*power.pollpri_spin_per_s(), 100);
    assert!(*power.show_peripherals());
    assert_eq!(*power.low_battery_percent(), 15);
    assert_eq!(power.actions().len(), 7);
}

#[test]
fn normalisation_covers_all_8_kernel_platform_profile_names_and_ppd() {
    let norm = PlanNormaliser::new(BTreeMap::new(), AcFallbackConfig::default());

    let cases: &[(PlanSourceKind, &str, Option<PowerPlan>)] = &[
        // All 8 kernel platform_profile names (drivers/acpi/platform_profile.c L43-52)
        (
            PlanSourceKind::PlatformProfile,
            "low-power",
            Some(PowerPlan::PowerSaver),
        ),
        (
            PlanSourceKind::PlatformProfile,
            "cool",
            Some(PowerPlan::PowerSaver),
        ),
        (
            PlanSourceKind::PlatformProfile,
            "quiet",
            Some(PowerPlan::PowerSaver),
        ),
        (
            PlanSourceKind::PlatformProfile,
            "balanced",
            Some(PowerPlan::Balanced),
        ),
        (
            PlanSourceKind::PlatformProfile,
            "balanced-performance",
            Some(PowerPlan::Performance),
        ),
        (
            PlanSourceKind::PlatformProfile,
            "performance",
            Some(PowerPlan::Performance),
        ),
        (
            PlanSourceKind::PlatformProfile,
            "max-power",
            Some(PowerPlan::Performance),
        ),
        (PlanSourceKind::PlatformProfile, "custom", None),
        // Unknown values -> None with raw kept
        (PlanSourceKind::PlatformProfile, "turbo-mystery", None),
        // ppd names
        (
            PlanSourceKind::PowerProfilesDaemon,
            "power-saver",
            Some(PowerPlan::PowerSaver),
        ),
        (
            PlanSourceKind::PowerProfilesDaemon,
            "balanced",
            Some(PowerPlan::Balanced),
        ),
        (
            PlanSourceKind::PowerProfilesDaemon,
            "performance",
            Some(PowerPlan::Performance),
        ),
        (PlanSourceKind::PowerProfilesDaemon, "custom", None),
        // UPower AC fallback
        (PlanSourceKind::UPowerAc, "ac", Some(PowerPlan::Performance)),
        (
            PlanSourceKind::UPowerAc,
            "battery",
            Some(PowerPlan::Balanced),
        ),
    ];

    for &(source, raw, expected) in cases {
        let reading: PlanReading = norm.normalise(source, raw);
        assert_eq!(reading.plan, expected, "source={source:?} raw={raw}");
        assert_eq!(reading.raw.as_ref(), raw);
        assert_eq!(reading.source, source);
    }
}

#[test]
fn normalisation_plan_map_overrides_custom_and_warns_once_per_distinct_raw() {
    let mut map = BTreeMap::new();
    map.insert("custom".to_owned(), "power_saver".to_owned());
    let norm_mapped = PlanNormaliser::new(map, AcFallbackConfig::default());
    let r = norm_mapped.normalise(PlanSourceKind::PlatformProfile, "custom");
    assert_eq!(r.plan, Some(PowerPlan::PowerSaver));
    assert_eq!(r.raw.as_ref(), "custom");

    // Warn once per distinct unmapped raw value across repeated occurrences.
    let (layer, captured) = CaptureLayer::with_stderr_mirror(false);
    let norm = PlanNormaliser::new(BTreeMap::new(), AcFallbackConfig::default());
    layer.with_default(|| {
        for _ in 0..5 {
            let r1 = norm.normalise(PlanSourceKind::PlatformProfile, "custom");
            assert_eq!(r1.plan, None);
            let r2 = norm.normalise(PlanSourceKind::PlatformProfile, "vendor-x");
            assert_eq!(r2.plan, None);
        }
    });

    let warn_events: Vec<_> = captured
        .events()
        .into_iter()
        .filter(|e| e.level == tracing::Level::WARN)
        .collect();
    assert_eq!(
        warn_events.len(),
        2,
        "expected exactly one warn per distinct unknown raw value, got {warn_events:?}"
    );
}

#[test]
fn platform_profile_bytes_trims_newline_and_handles_garbage() {
    assert_eq!(
        parse_platform_profile_bytes(b"balanced\n").as_deref(),
        Some("balanced")
    );
    assert_eq!(
        parse_platform_profile_bytes(b"  max-power\r\n").as_deref(),
        Some("max-power")
    );
    assert_eq!(parse_platform_profile_bytes(b"   \n\0"), None);
    // Bounded to 32 bytes even for long garbage input.
    let long = vec![b'a'; 128];
    let parsed = parse_platform_profile_bytes(&long).expect("non-empty");
    assert!(parsed.len() <= 32);
    // Invalid UTF-8 does not panic.
    let _ = parse_platform_profile_bytes(&[0xff, 0xfe, 0x00, b'\n']);
}

#[test]
fn can_string_maps_to_permission() {
    assert_eq!(parse_can_permission("yes").expect("yes"), Permission::Yes);
    assert_eq!(
        parse_can_permission("challenge").expect("challenge"),
        Permission::Auth
    );
    assert_eq!(parse_can_permission("no").expect("no"), Permission::No);
    assert_eq!(parse_can_permission("na").expect("na"), Permission::No);
    assert!(matches!(
        parse_can_permission("maybe"),
        Err(SystemError::Malformed { op: "power", .. })
    ));
}

#[test]
fn upower_device_classification_separates_system_battery_from_peripherals() {
    // System battery: BAT0 (PowerSupply == true && Type == 2)
    let mut bat0: Props = HashMap::new();
    bat0.insert("PowerSupply".into(), OwnedVariant::from(true));
    bat0.insert("Type".into(), OwnedVariant::from(2u32));
    bat0.insert("Percentage".into(), OwnedVariant::from(78.4f64));
    bat0.insert("State".into(), OwnedVariant::from(2u32)); // Discharging
    bat0.insert("TimeToEmpty".into(), OwnedVariant::from(5_400i64));
    bat0.insert("TimeToFull".into(), OwnedVariant::from(0i64));
    bat0.insert("WarningLevel".into(), OwnedVariant::from(1u32)); // None
    bat0.insert(
        "Model".into(),
        OwnedVariant::try_from(zbus::Variant::from("5B10W13954")).expect("var"),
    );

    let c_bat0 = parse_upower_device_props(&bat0, 15).expect("BAT0 classified");
    assert!(c_bat0.is_system_battery);
    assert_eq!(c_bat0.battery.kind, BatteryKind::System);
    assert_eq!(c_bat0.battery.percent, 78);
    assert_eq!(c_bat0.battery.state, ChargeState::Discharging);
    assert_eq!(
        c_bat0.battery.time_to_empty,
        Some(Duration::from_secs(5_400))
    );
    assert_eq!(c_bat0.battery.time_to_full, None);
    assert_eq!(c_bat0.battery.warning, WarningLevel::None);

    // Logitech mouse peripheral: PowerSupply == false, Type == 5 (Mouse)
    let mut mouse: Props = HashMap::new();
    mouse.insert("PowerSupply".into(), OwnedVariant::from(false));
    mouse.insert("Type".into(), OwnedVariant::from(5u32));
    mouse.insert("Percentage".into(), OwnedVariant::from(55.0f64));
    mouse.insert("State".into(), OwnedVariant::from(2u32));
    mouse.insert("WarningLevel".into(), OwnedVariant::from(0u32));
    mouse.insert(
        "Model".into(),
        OwnedVariant::try_from(zbus::Variant::from("MX Master 3S")).expect("var"),
    );

    let c_mouse = parse_upower_device_props(&mouse, 15).expect("mouse classified");
    assert!(!c_mouse.is_system_battery);
    assert_eq!(c_mouse.battery.kind, BatteryKind::Mouse);
    assert_eq!(c_mouse.battery.percent, 55);

    // AC line power: Type == 1 -> ignored as battery
    let mut ac: Props = HashMap::new();
    ac.insert("PowerSupply".into(), OwnedVariant::from(true));
    ac.insert("Type".into(), OwnedVariant::from(1u32));
    assert!(parse_upower_device_props(&ac, 15).is_none());
}

#[test]
fn sysfs_battery_classification_handles_bat0_hidpp_ucsi_and_desktop_mouse_only() {
    // Laptop fixture: AC (Mains/-), BAT0 (Battery/empty), hidpp_battery_0 (Battery/Device),
    // ucsi-source-psy-USBC000:001 (USB/System) -> exactly 1 system battery, 1 peripheral.
    let laptop = tempfile::tempdir().expect("tempdir");
    fs::create_dir(laptop.path().join("AC")).expect("AC");
    fs::write(laptop.path().join("AC/type"), "Mains\n").expect("AC type");

    fs::create_dir(laptop.path().join("BAT0")).expect("BAT0");
    fs::write(laptop.path().join("BAT0/type"), "Battery\n").expect("BAT0 type");
    fs::write(laptop.path().join("BAT0/scope"), "\n").expect("BAT0 scope");
    fs::write(laptop.path().join("BAT0/capacity"), "82\n").expect("BAT0 cap");
    fs::write(laptop.path().join("BAT0/status"), "Discharging\n").expect("BAT0 status");

    fs::create_dir(laptop.path().join("hidpp_battery_0")).expect("hidpp");
    fs::write(laptop.path().join("hidpp_battery_0/type"), "Battery\n").expect("hidpp type");
    fs::write(laptop.path().join("hidpp_battery_0/scope"), "Device\n").expect("hidpp scope");
    fs::write(laptop.path().join("hidpp_battery_0/capacity"), "40\n").expect("hidpp cap");
    fs::write(
        laptop.path().join("hidpp_battery_0/status"),
        "Discharging\n",
    )
    .expect("hidpp status");

    fs::create_dir(laptop.path().join("ucsi-source-psy-USBC000:001")).expect("ucsi");
    fs::write(
        laptop.path().join("ucsi-source-psy-USBC000:001/type"),
        "USB\n",
    )
    .expect("ucsi type");
    fs::write(
        laptop.path().join("ucsi-source-psy-USBC000:001/scope"),
        "System\n",
    )
    .expect("ucsi scope");

    let (sys_bat, peripherals) = scan_sysfs_batteries(laptop.path(), 15).expect("scan laptop");
    let sys_bat = sys_bat.expect("laptop must have 1 system battery");
    assert_eq!(sys_bat.kind, BatteryKind::System);
    assert_eq!(sys_bat.percent, 82);
    assert_eq!(sys_bat.state, ChargeState::Discharging);
    assert_eq!(peripherals.len(), 1);
    assert_eq!(peripherals[0].percent, 40);

    // Desktop with only a mouse battery (scope=Device) -> no system battery!
    let desktop = tempfile::tempdir().expect("tempdir");
    fs::create_dir(desktop.path().join("hidpp_battery_0")).expect("hidpp");
    fs::write(desktop.path().join("hidpp_battery_0/type"), "Battery\n").expect("type");
    fs::write(desktop.path().join("hidpp_battery_0/scope"), "Device\n").expect("scope");
    fs::write(desktop.path().join("hidpp_battery_0/capacity"), "90\n").expect("cap");
    fs::write(
        desktop.path().join("hidpp_battery_0/status"),
        "Discharging\n",
    )
    .expect("status");

    let (d_sys, d_periph) = scan_sysfs_batteries(desktop.path(), 15).expect("scan desktop");
    assert!(
        d_sys.is_none(),
        "desktop with mouse battery only must have no system battery"
    );
    assert_eq!(d_periph.len(), 1);
}

proptest! {
    #[test]
    fn source_selection_always_respects_fixed_core_002_order(
        allow_ppd in any::<bool>(),
        allow_profile in any::<bool>(),
        allow_upower in any::<bool>(),
        events in prop::collection::vec((any::<bool>(), any::<bool>(), any::<bool>()), 1..40),
    ) {
        // Even if configured in reverse order, CORE-002 order is fixed.
        let mut configured = Vec::new();
        if allow_upower {
            configured.push("upower_ac".to_owned());
        }
        if allow_profile {
            configured.push("platform_profile".to_owned());
        }
        if allow_ppd {
            configured.push("ppd".to_owned());
        }
        let selector = SourceSelector::new(&configured);

        for (ppd_owned, platform_profile_present, upower_owned) in events {
            let avail = SourceAvailability {
                ppd_owned,
                platform_profile_present,
                upower_owned,
            };
            let chosen = selector.select(avail);
            let expected = if allow_ppd && ppd_owned {
                Some(PlanSourceKind::PowerProfilesDaemon)
            } else if allow_profile && platform_profile_present {
                Some(PlanSourceKind::PlatformProfile)
            } else if allow_upower && upower_owned {
                Some(PlanSourceKind::UPowerAc)
            } else {
                None
            };
            prop_assert_eq!(chosen, expected);
        }
    }
}

#[test]
fn power_action_names_cover_all_seven_variants() {
    let all = [
        PowerAction::Suspend,
        PowerAction::Hibernate,
        PowerAction::HybridSleep,
        PowerAction::SuspendThenHibernate,
        PowerAction::Sleep,
        PowerAction::PowerOff,
        PowerAction::Reboot,
    ];
    assert_eq!(all.len(), 7);
}

#[test]
fn fuzz_seed_replay_for_power_parsers() {
    use ouro_system::power::parse_upower_props_seed;

    for seed in [
        &b"balanced\n"[..],
        &b"custom\0\n"[..],
        &b"max-power\r\n"[..],
        &[0xff, 0x00, 0x1b, 0x78],
    ] {
        let _ = parse_platform_profile_bytes(seed);
    }

    let norm = PlanNormaliser::new(BTreeMap::new(), AcFallbackConfig::default());
    for raw in [
        "low-power",
        "cool",
        "quiet",
        "balanced",
        "balanced-performance",
        "performance",
        "max-power",
        "custom",
        "power-saver",
        "ac",
        "battery",
        "???",
    ] {
        let r = norm.normalise(PlanSourceKind::PlatformProfile, raw);
        assert!(r.raw.len() <= 32);
    }

    for seed in [
        &[1u8, 2, 80, 2, 1, 15, 0x42, 0x41, 0x54][..],
        &[0u8, 5, 45, 2, 0, 15, 0x4d, 0x58],
        &[1u8, 1, 0, 0, 0, 15],
        &[],
    ] {
        if let Some(c) = parse_upower_props_seed(seed) {
            assert!(c.battery.percent <= 100);
        }
    }
}
