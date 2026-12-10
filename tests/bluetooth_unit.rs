//! Unit and property tests for `CORE-012b` Slice 1 (`OuroSystem#14`):
//! `valid_address`, `project`, UUID audio classification, icon mapping, `PowerState` parsing,
//! `Unstable` flap detector property test, allow-listed BlueZ error token mapping, read-only
//! sysfs rfkill hard-block detection, and `system.bluetooth.*` config defaults.

#![cfg(feature = "bluetooth")]

use std::collections::HashMap;
use std::fs;
use std::time::{Duration, Instant};

use ouro_config::Section;
use ouro_ipc::Props;
use ouro_system::bluetooth::{
    BLUEZ_MATCH_RULES, DeviceIcon, DeviceId, FlapDetector, InterfaceMap, ManagedObjects,
    PowerState, ProfileUuid, has_audio_uuid, is_audio_uuid, map_bluez_error_token, map_icon,
    parse_managed_objects_seed, parse_power_state, project, rfkill_hard_blocked, valid_address,
};
use ouro_system::{BluetoothTransportConfig, SystemConfig, SystemError};
use proptest::prelude::*;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

fn owned_str(s: &str) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(s.to_owned())).expect("string variant")
}

fn owned_bool(b: bool) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(b)).expect("bool variant")
}

fn owned_u8(v: u8) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(v)).expect("u8 variant")
}

fn owned_i16(v: i16) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(v)).expect("i16 variant")
}

fn owned_str_vec(items: &[&str]) -> OwnedVariant {
    let vec: Vec<String> = items.iter().map(|&s| s.to_owned()).collect();
    OwnedVariant::try_from(Variant::from(vec)).expect("vec<string> variant")
}

#[test]
fn valid_address_accepts_well_formed_macs_and_rejects_malformed() {
    assert!(valid_address("AA:BB:CC:DD:EE:FF"));
    assert!(valid_address("00:11:22:33:44:55"));
    assert!(valid_address("aa:bb:cc:dd:ee:ff"));
    assert!(valid_address("a1:B2:c3:D4:e5:F6"));

    assert!(!valid_address(""));
    assert!(!valid_address("AA:BB:CC:DD:EE"));
    assert!(!valid_address("AA:BB:CC:DD:EE:FF:00"));
    assert!(!valid_address("AA-BB-CC-DD-EE-FF"));
    assert!(!valid_address("GG:BB:CC:DD:EE:FF"));
    assert!(!valid_address("AA:BB:CC:DD:EE:F "));
    assert!(!valid_address("AA:BB:CC:DD:EE:F\0"));
}

#[test]
fn power_state_parsing_covers_known_and_unknown_values() {
    assert_eq!(
        parse_power_state(Some("on"), false),
        (PowerState::On, false)
    );
    assert_eq!(
        parse_power_state(Some("off"), true),
        (PowerState::Off, false)
    );
    assert_eq!(
        parse_power_state(Some("off-blocked"), false),
        (PowerState::Blocked, false)
    );
    assert_eq!(
        parse_power_state(Some("off-enabling"), false),
        (PowerState::Transitioning, false)
    );
    assert_eq!(
        parse_power_state(Some("on-disabling"), true),
        (PowerState::Transitioning, false)
    );
    assert_eq!(parse_power_state(None, true), (PowerState::On, false));
    assert_eq!(parse_power_state(None, false), (PowerState::Off, false));

    // Matrix row 1 F3: unknown PowerState string falls back to Powered and flags warn-once.
    assert_eq!(
        parse_power_state(Some("future-state"), true),
        (PowerState::On, true)
    );
    assert_eq!(
        parse_power_state(Some("future-state"), false),
        (PowerState::Off, true)
    );
}

#[test]
fn icon_mapping_matches_bluez_icon_names() {
    assert_eq!(map_icon(Some("audio-headset")), DeviceIcon::Headphones);
    assert_eq!(map_icon(Some("audio-headphones")), DeviceIcon::Headphones);
    assert_eq!(map_icon(Some("audio-speakers")), DeviceIcon::Speaker);
    assert_eq!(map_icon(Some("audio-card")), DeviceIcon::Speaker);
    assert_eq!(map_icon(Some("input-keyboard")), DeviceIcon::Keyboard);
    assert_eq!(map_icon(Some("input-mouse")), DeviceIcon::Mouse);
    assert_eq!(map_icon(Some("input-gaming")), DeviceIcon::Gamepad);
    assert_eq!(map_icon(Some("phone")), DeviceIcon::Phone);
    assert_eq!(map_icon(Some("computer")), DeviceIcon::Computer);
    assert_eq!(map_icon(Some("unknown-icon")), DeviceIcon::Other);
    assert_eq!(map_icon(None), DeviceIcon::Other);
}

#[test]
fn audio_uuid_classification_recognises_a2dp_hfp_hsp_and_le_audio() {
    assert!(is_audio_uuid("0000110b-0000-1000-8000-00805f9b34fb")); // A2DP Sink
    assert!(is_audio_uuid("0000110B-0000-1000-8000-00805F9B34FB")); // case-insensitive
    assert!(is_audio_uuid("0000111e-0000-1000-8000-00805f9b34fb")); // HFP
    assert!(is_audio_uuid("00001108-0000-1000-8000-00805f9b34fb")); // HSP
    assert!(is_audio_uuid("0000184e-0000-1000-8000-00805f9b34fb")); // LE Audio ASCS
    assert!(!is_audio_uuid("00001124-0000-1000-8000-00805f9b34fb")); // HID
    assert!(!is_audio_uuid("not-a-uuid"));

    assert!(has_audio_uuid(&[
        "00001124-0000-1000-8000-00805f9b34fb".to_owned(),
        "0000110b-0000-1000-8000-00805f9b34fb".to_owned(),
    ]));
    assert!(!has_audio_uuid(&[
        "00001124-0000-1000-8000-00805f9b34fb".to_owned(),
    ]));

    assert_eq!(
        ProfileUuid::A2dpSink.as_uuid_str(),
        "0000110b-0000-1000-8000-00805f9b34fb"
    );
    assert_eq!(
        ProfileUuid::Hfp.as_uuid_str(),
        "0000111e-0000-1000-8000-00805f9b34fb"
    );
}

#[test]
fn project_maps_adapters_devices_battery_unnamed_filter_and_sanitises_alias() {
    let mut objects: ManagedObjects = HashMap::new();

    // Adapter hci0
    let mut adapter_props: Props = HashMap::new();
    adapter_props.insert("Powered".to_owned(), owned_bool(true));
    adapter_props.insert("PowerState".to_owned(), owned_str("on"));
    adapter_props.insert("Discovering".to_owned(), owned_bool(false));
    let mut adapter_ifaces: InterfaceMap = HashMap::new();
    adapter_ifaces.insert("org.bluez.Adapter1".to_owned(), adapter_props);
    objects.insert(
        OwnedObjectPath::try_from("/org/bluez/hci0").expect("hci0 path"),
        adapter_ifaces,
    );

    // Named audio device with battery and control chars in alias
    let mut dev1_props: Props = HashMap::new();
    dev1_props.insert("Address".to_owned(), owned_str("aa:bb:cc:dd:ee:01"));
    dev1_props.insert("Name".to_owned(), owned_str("WH-1000XM5"));
    dev1_props.insert("Alias".to_owned(), owned_str("WH-1000XM5\x00\x1b\u{202E}"));
    dev1_props.insert("Icon".to_owned(), owned_str("audio-headphones"));
    dev1_props.insert("Paired".to_owned(), owned_bool(true));
    dev1_props.insert("Trusted".to_owned(), owned_bool(true));
    dev1_props.insert("Connected".to_owned(), owned_bool(true));
    dev1_props.insert("ServicesResolved".to_owned(), owned_bool(true));
    dev1_props.insert("RSSI".to_owned(), owned_i16(-52));
    dev1_props.insert(
        "UUIDs".to_owned(),
        owned_str_vec(&["0000110b-0000-1000-8000-00805f9b34fb"]),
    );
    let mut bat1_props: Props = HashMap::new();
    bat1_props.insert("Percentage".to_owned(), owned_u8(85));
    let mut dev1_ifaces: InterfaceMap = HashMap::new();
    dev1_ifaces.insert("org.bluez.Device1".to_owned(), dev1_props);
    dev1_ifaces.insert("org.bluez.Battery1".to_owned(), bat1_props);
    objects.insert(
        OwnedObjectPath::try_from("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01").expect("dev1 path"),
        dev1_ifaces,
    );

    // Unnamed (address-only) device
    let mut dev2_props: Props = HashMap::new();
    dev2_props.insert("Address".to_owned(), owned_str("11:22:33:44:55:66"));
    dev2_props.insert("Alias".to_owned(), owned_str("11-22-33-44-55-66"));
    let mut dev2_ifaces: InterfaceMap = HashMap::new();
    dev2_ifaces.insert("org.bluez.Device1".to_owned(), dev2_props);
    objects.insert(
        OwnedObjectPath::try_from("/org/bluez/hci0/dev_11_22_33_44_55_66").expect("dev2 path"),
        dev2_ifaces,
    );

    // Invalid MAC device must be skipped
    let mut dev3_props: Props = HashMap::new();
    dev3_props.insert("Address".to_owned(), owned_str("not-a-mac"));
    dev3_props.insert("Alias".to_owned(), owned_str("Bad Device"));
    let mut dev3_ifaces: InterfaceMap = HashMap::new();
    dev3_ifaces.insert("org.bluez.Device1".to_owned(), dev3_props);
    objects.insert(
        OwnedObjectPath::try_from("/org/bluez/hci0/dev_BAD").expect("dev3 path"),
        dev3_ifaces,
    );

    let hidden = project(&objects, false, 64);
    assert_eq!(hidden.adapters.len(), 1);
    assert_eq!(hidden.adapters[0].id.as_str(), "hci0");
    assert_eq!(hidden.adapters[0].power_state, PowerState::On);
    assert_eq!(hidden.devices.len(), 1);
    let d = &hidden.devices[0];
    assert_eq!(d.id.as_str(), "hci0/AA:BB:CC:DD:EE:01");
    assert_eq!(d.alias, "WH-1000XM5");
    assert_eq!(d.icon, DeviceIcon::Headphones);
    assert!(d.audio);
    assert_eq!(d.battery, Some(85));
    assert_eq!(d.rssi, Some(-52));

    let shown = project(&objects, true, 64);
    assert_eq!(shown.devices.len(), 2);
}

#[test]
fn allowlisted_bluez_error_tokens_map_cleanly_and_unknown_returns_none() {
    assert!(matches!(
        map_bluez_error_token("bluetooth.connect", "br-connection-page-timeout"),
        Some(SystemError::Timeout {
            op: "bluetooth.connect"
        })
    ));
    assert!(matches!(
        map_bluez_error_token("bluetooth.connect", "br-connection-profile-unavailable"),
        Some(SystemError::Unsupported { what: "bluetooth" })
    ));
    assert!(map_bluez_error_token("bluetooth.connect", "arbitrary-raw-error-message").is_none());
}

#[test]
fn read_only_sysfs_rfkill_hard_block_check() {
    let dir = tempfile::tempdir().expect("tempdir");
    let rf0 = dir.path().join("rfkill0");
    fs::create_dir(&rf0).expect("mkdir rfkill0");
    fs::write(rf0.join("type"), "wlan\n").expect("write type");
    fs::write(rf0.join("name"), "phy0\n").expect("write name");
    fs::write(rf0.join("hard"), "1\n").expect("write hard");

    let rf1 = dir.path().join("rfkill1");
    fs::create_dir(&rf1).expect("mkdir rfkill1");
    fs::write(rf1.join("type"), "bluetooth\n").expect("write type");
    fs::write(rf1.join("name"), "hci0\n").expect("write name");
    fs::write(rf1.join("hard"), "1\n").expect("write hard");

    assert!(rfkill_hard_blocked(dir.path(), "hci0"));
    assert!(!rfkill_hard_blocked(dir.path(), "hci1"));

    fs::write(rf1.join("hard"), "0\n").expect("write hard 0");
    assert!(!rfkill_hard_blocked(dir.path(), "hci0"));
}

#[test]
fn bluez_match_rules_are_exact_four_rules() {
    assert_eq!(BLUEZ_MATCH_RULES.len(), 4);
    assert_eq!(BLUEZ_MATCH_RULES[0].sender, Some("org.bluez"));
    assert_eq!(BLUEZ_MATCH_RULES[0].path, Some("/"));
    assert_eq!(
        BLUEZ_MATCH_RULES[0].interface,
        Some("org.freedesktop.DBus.ObjectManager")
    );
    assert_eq!(BLUEZ_MATCH_RULES[1].path_namespace, Some("/org/bluez"));
    assert_eq!(BLUEZ_MATCH_RULES[1].arg0, Some("org.bluez.Adapter1"));
    assert_eq!(BLUEZ_MATCH_RULES[2].path_namespace, Some("/org/bluez"));
    assert_eq!(BLUEZ_MATCH_RULES[2].arg0, Some("org.bluez.Device1"));
    assert_eq!(BLUEZ_MATCH_RULES[3].path_namespace, Some("/org/bluez"));
    assert_eq!(BLUEZ_MATCH_RULES[3].arg0, Some("org.bluez.Battery1"));
}

#[test]
fn bluetooth_config_defaults_match_core_012b_table() {
    let cfg = SystemConfig::default();
    let bt = cfg.bluetooth();
    assert_eq!(*bt.connect_timeout_ms(), 20_000);
    assert_eq!(bt.discovery().transport, BluetoothTransportConfig::Auto);
    assert_eq!(bt.discovery().min_rssi, -90);
    assert!(!*bt.show_unnamed());
    assert!(*bt.trust_after_pair());
    assert_eq!(*bt.unstable_threshold_per_min(), 4);

    let mut errs = Vec::new();
    cfg.validate(&mut errs);
    assert!(
        errs.is_empty(),
        "default SystemConfig must validate: {errs:?}"
    );
}

#[test]
fn fuzz_seed_parser_never_panics_on_edge_inputs() {
    for seed in [
        &b""[..],
        &b"\x00\x00\x00\x00"[..],
        &b"hci0\0AA:BB:CC:DD:EE:FF\0Headset\0future-power\0audio-headphones\0"[..],
        &b"\xff\xfe\xfd\xfc\x01\x02\x03"[..],
    ] {
        let state = parse_managed_objects_seed(seed);
        for dev in &state.devices {
            if let Some(pct) = dev.battery {
                assert!(pct <= 100);
            }
        }
    }
}

proptest! {
    #[test]
    fn proptest_valid_address_length_and_format(s in "\\PC{0,32}") {
        if valid_address(&s) {
            prop_assert_eq!(s.len(), 17);
            let parts: Vec<&str> = s.split(':').collect();
            prop_assert_eq!(parts.len(), 6);
            for part in parts {
                prop_assert_eq!(part.len(), 2);
                prop_assert!(part.bytes().all(|b| b.is_ascii_hexdigit()));
            }
        }
    }

    #[test]
    fn proptest_flap_detector_never_fires_below_threshold(
        threshold in 2u8..=16u8,
        deltas_ms in proptest::collection::vec(0u64..15_000u64, 0..32)
    ) {
        let mut detector = FlapDetector::new();
        let dev = DeviceId::new("hci0/AA:BB:CC:DD:EE:FF");
        let base = Instant::now();
        let mut t = base;
        let mut timestamps = Vec::new();
        let window = Duration::from_secs(60);

        for delta in deltas_ms {
            t += Duration::from_millis(delta);
            timestamps.push(t);
            let in_window = timestamps
                .iter()
                .filter(|&&ts| t.duration_since(ts) <= window)
                .count();
            let fired = detector.record_transition(&dev, t, threshold);
            if in_window < usize::from(threshold) {
                prop_assert!(!fired, "flap detector fired with only {in_window} < {threshold} transitions");
            }
        }
    }
}
