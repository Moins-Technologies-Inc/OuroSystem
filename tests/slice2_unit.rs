//! Slice 2 unit, property, and fuzz-seed replay tests (`OuroSystem#13`).

use std::io::{Read, Write};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use ouro_system::caps::parse_systemd_service_from_file;
use ouro_system::dbus::{ActivationPolicy, signal_match};
use ouro_system::exec::{bounded_capture_lines, run_oneshot};
use ouro_system::hub::{EventKey, Hub};
use ouro_system::sysfs::{read_bounded, read_string_bounded, write_bounded};
use ouro_system::text::{format_identifier, hash_identifier, sanitize_bytes, sanitize_text};
use ouro_system::varlink::{VarlinkClient, parse_varlink_reply};
use ouro_system::{
    AbsentReason, ActivationConfig, Backend, CapState, DomainSet, Event, ExecConfig,
    IdentifierLogMode, SystemError, VarlinkConfig,
};
use proptest::prelude::*;

#[test]
fn event_key_construction_and_coalescing_equality() {
    let k1 = EventKey::new(Backend::Network, "/org/freedesktop/NetworkManager", "State");
    let k2 = EventKey::new(Backend::Network, "/org/freedesktop/NetworkManager", "State");
    let k3 = EventKey::new(
        Backend::Network,
        "/org/freedesktop/NetworkManager/1",
        "State",
    );
    let k4 = EventKey::global(Backend::Power, "OnBattery");

    assert_eq!(k1, k2);
    assert_ne!(k1, k3);
    assert_ne!(k1, k4);
    assert_eq!(k4.object_hash, 0);
}

#[test]
fn hub_coalesces_latest_value_and_emits_resync_per_subscribed_backend_on_overflow() {
    let hub = Hub::new(2);
    let sub = hub.subscribe(DomainSet::NETWORK | DomainSet::POWER);

    // Same key coalesces in place without overflowing capacity 2.
    let key = EventKey::global(Backend::Network, "cap");
    hub.publish(
        DomainSet::NETWORK,
        key,
        Event::Capability {
            backend: Backend::Network,
            state: CapState::Unknown,
        },
    );
    hub.publish(
        DomainSet::NETWORK,
        key,
        Event::Capability {
            backend: Backend::Network,
            state: CapState::Available,
        },
    );
    assert_eq!(
        sub.try_recv().expect("try_recv"),
        Some(Event::Capability {
            backend: Backend::Network,
            state: CapState::Available,
        })
    );
    assert_eq!(sub.try_recv().expect("empty"), None);

    // Push 3 distinct keys into capacity 2 -> overflow -> Resync for BOTH subscribed backends.
    for i in 0..3u32 {
        let obj = format!("obj-{i}");
        hub.publish(
            DomainSet::NETWORK,
            EventKey::new(Backend::Network, &obj, "prop"),
            Event::Capability {
                backend: Backend::Network,
                state: CapState::Available,
            },
        );
    }

    let mut resyncs = Vec::new();
    while let Some(ev) = sub.try_recv().expect("drain") {
        if let Event::Resync(backend) = ev {
            resyncs.push(backend);
        }
    }
    assert_eq!(resyncs, vec![Backend::Network, Backend::Power]);
}

#[test]
fn caps_service_file_parser_extracts_systemd_service() {
    let ppd = "\
[D-BUS Service]
Name=org.freedesktop.UPower.PowerProfiles
Exec=/usr/libexec/power-profiles-daemon
SystemdService=power-profiles-daemon.service
";
    assert_eq!(
        parse_systemd_service_from_file(ppd).as_deref(),
        Some("power-profiles-daemon.service")
    );
    assert_eq!(
        parse_systemd_service_from_file("[D-BUS Service]\nName=foo.bar\n"),
        None
    );
}

#[test]
fn activation_policy_refuses_ppd_and_unlisted_names() {
    let policy = ActivationPolicy::new(&ActivationConfig::default());
    assert!(policy.is_allowed("org.opensuse.Snapper"));
    assert!(policy.is_allowed("org.opensuse.CupsPkHelper.Mechanism"));
    assert!(policy.is_allowed("org.freedesktop.hostname1"));
    assert!(!policy.is_allowed("org.freedesktop.UPower.PowerProfiles"));
    assert!(!policy.is_allowed("net.hadess.PowerProfiles"));
    assert!(!policy.is_allowed("org.example.Unlisted"));

    // Defense-in-depth: even if a config includes ppd in `allowed`, ActivationPolicy refuses it.
    let hostile_cfg: ActivationConfig = serde_json::from_value(serde_json::json!({
        "allowed": ["org.freedesktop.UPower.PowerProfiles", "net.hadess.PowerProfiles"]
    }))
    .expect("cfg");
    let hostile_policy = ActivationPolicy::new(&hostile_cfg);
    assert!(!hostile_policy.is_allowed("org.freedesktop.UPower.PowerProfiles"));
    assert!(!hostile_policy.is_allowed("net.hadess.PowerProfiles"));
}

#[test]
fn signal_match_sets_sender_interface_and_member() {
    let rule = signal_match(
        "org.freedesktop.NetworkManager",
        "org.freedesktop.NetworkManager",
        "StateChanged",
    );
    assert_eq!(rule.sender, Some("org.freedesktop.NetworkManager"));
    assert_eq!(rule.interface, Some("org.freedesktop.NetworkManager"));
    assert_eq!(rule.member, Some("StateChanged"));
}

proptest! {
    #[test]
    fn text_sanitize_bounds_length_and_strips_all_control_chars(
        raw in ".*",
        max_chars in 0usize..=512
    ) {
        let clean = sanitize_text(&raw, max_chars);
        prop_assert!(clean.chars().count() <= max_chars);
        prop_assert!(clean.chars().all(|c| !c.is_control()));
    }
}

#[test]
fn text_sanitize_bytes_and_salted_identifier_hashing() {
    let raw = b"Home\x00\x1b[31mWifi\r\n\xff";
    let clean = sanitize_bytes(raw, 32);
    assert!(!clean.chars().any(char::is_control));
    assert!(clean.contains("Home"));

    let canary = "MyPrivateSSID-9981";
    let h1 = hash_identifier(canary);
    let h2 = hash_identifier(canary);
    assert_eq!(h1, h2);
    assert!(h1.starts_with("id:"));
    assert!(!h1.contains(canary));

    assert_eq!(
        format_identifier(canary, IdentifierLogMode::Redacted),
        "[redacted]"
    );
    assert_eq!(format_identifier(canary, IdentifierLogMode::Hashed), h1);
}

#[test]
fn sysfs_nofollow_bounds_and_missing_file_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let real_file = dir.path().join("actual_brightness");
    std::fs::write(&real_file, b"42\n").expect("write");

    assert_eq!(read_string_bounded(&real_file, 16).expect("read"), "42");
    assert!(matches!(
        read_bounded(&real_file, 2),
        Err(SystemError::Malformed { op: "sysfs", .. })
    ));

    let link_path = dir.path().join("link_brightness");
    symlink(&real_file, &link_path).expect("symlink");
    assert!(matches!(
        read_bounded(&link_path, 64),
        Err(SystemError::Invalid {
            what: "sysfs",
            field: "symlink"
        })
    ));

    let missing = dir.path().join("does_not_exist");
    assert!(matches!(
        read_bounded(&missing, 64),
        Err(SystemError::Absent {
            what: "sysfs",
            reason: AbsentReason::NoDevice
        })
    ));

    write_bounded(&real_file, b"84\n", 16).expect("write bounded");
    assert_eq!(read_string_bounded(&real_file, 16).expect("read2"), "84");
    assert!(matches!(
        write_bounded(&real_file, b"too-long-payload", 4),
        Err(SystemError::Invalid { what: "sysfs", .. })
    ));
}

#[test]
fn varlink_local_socket_framing_timeout_slow_drip_oversize_and_no_record() {
    let dir = tempfile::tempdir().expect("tempdir");

    // 1. Missing socket -> Absent(NotRunning).
    let missing_client =
        VarlinkClient::new(dir.path().join("missing.sock"), VarlinkConfig::default());
    assert!(matches!(
        missing_client.call(
            "io.systemd.UserDatabase.GetUserRecord",
            &serde_json::json!({})
        ),
        Err(SystemError::Absent {
            what: "userdb",
            reason: AbsentReason::NotRunning
        })
    ));

    // 2. Valid NUL-framed reply.
    let ok_sock = dir.path().join("ok.sock");
    let listener = UnixListener::bind(&ok_sock).expect("bind");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 256];
        let _ = stream.read(&mut buf);
        stream
            .write_all(b"{\"parameters\":{\"record\":{\"userName\":\"alice\",\"uid\":1000}}}\0")
            .expect("write");
    });
    let client = VarlinkClient::new(ok_sock, VarlinkConfig::default());
    let reply = client
        .call(
            "io.systemd.UserDatabase.GetUserRecord",
            &serde_json::json!({"userName": "alice"}),
        )
        .expect("ok reply");
    assert_eq!(reply["record"]["uid"], 1000);
    server.join().expect("server");

    // 3. NoRecordFound -> Gone.
    let gone_sock = dir.path().join("gone.sock");
    let listener = UnixListener::bind(&gone_sock).expect("bind");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 256];
        let _ = stream.read(&mut buf);
        stream
            .write_all(b"{\"error\":\"io.systemd.UserDatabase.NoRecordFound\",\"parameters\":{}}\0")
            .expect("write");
    });
    let client = VarlinkClient::new(gone_sock, VarlinkConfig::default());
    assert!(matches!(
        client.call(
            "io.systemd.UserDatabase.GetUserRecord",
            &serde_json::json!({})
        ),
        Err(SystemError::Gone { what: "userdb" })
    ));
    server.join().expect("server");

    // 4. Slow-drip server cannot extend overall per-call deadline.
    let drip_sock = dir.path().join("drip.sock");
    let listener = UnixListener::bind(&drip_sock).expect("bind");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 256];
        let _ = stream.read(&mut buf);
        for _ in 0..20 {
            if stream.write_all(b" ").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
    });
    let cfg: VarlinkConfig =
        serde_json::from_value(serde_json::json!({"timeout_ms": 150})).expect("cfg");
    let client = VarlinkClient::new(drip_sock, cfg);
    let started = Instant::now();
    let err = client
        .call(
            "io.systemd.UserDatabase.GetUserRecord",
            &serde_json::json!({}),
        )
        .expect_err("must time out");
    assert!(matches!(err, SystemError::Timeout { op: "userdb" }));
    assert!(started.elapsed() < Duration::from_millis(600));
    server.join().expect("server");

    // 5. Oversize reply -> Malformed.
    let big_sock = dir.path().join("big.sock");
    let listener = UnixListener::bind(&big_sock).expect("bind");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 256];
        let _ = stream.read(&mut buf);
        let payload = vec![b'a'; 2048];
        let _ = stream.write_all(&payload);
        thread::sleep(Duration::from_millis(200));
    });
    let cfg: VarlinkConfig =
        serde_json::from_value(serde_json::json!({"max_reply_bytes": 1024})).expect("cfg");
    let client = VarlinkClient::new(big_sock, cfg);
    assert!(matches!(
        client.call(
            "io.systemd.UserDatabase.GetUserRecord",
            &serde_json::json!({})
        ),
        Err(SystemError::Malformed { op: "userdb", .. })
    ));
    server.join().expect("server");
}

#[test]
fn exec_oneshot_timeout_output_bound_missing_binary_and_locale() {
    let exec = ouro_test::exec();
    let cfg = ExecConfig::default();

    // Non-absolute path refused.
    assert!(matches!(
        run_oneshot(exec, Path::new("echo"), &["hi"], &cfg),
        Err(SystemError::Invalid {
            what: "exec",
            field: "program"
        })
    ));

    // Missing binary -> Absent(NotInstalled).
    assert!(matches!(
        run_oneshot(exec, Path::new("/nonexistent/ouro-missing-bin"), &[], &cfg),
        Err(SystemError::Absent {
            what: "exec",
            reason: AbsentReason::NotInstalled
        })
    ));

    // LC_ALL=C enforced on child.
    let out = run_oneshot(exec, Path::new("/usr/bin/env"), &[], &cfg).expect("env");
    assert_eq!(out.status_code, Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.lines().any(|l| l == "LC_ALL=C"));

    // Output bound truncates cleanly without deadlock.
    let small_cfg: ExecConfig =
        serde_json::from_value(serde_json::json!({"max_output_bytes": 1024})).expect("cfg");
    let out = run_oneshot(
        exec,
        Path::new("/usr/bin/sh"),
        &["-c", "printf %8192s A"],
        &small_cfg,
    )
    .expect("bounded output");
    assert!(out.stdout.len() + out.stderr.len() <= 1_024);
    assert!(out.truncated);

    // Timeout kills and reaps child.
    let fast_cfg: ExecConfig =
        serde_json::from_value(serde_json::json!({"timeout_ms": 150})).expect("cfg");
    let started = Instant::now();
    let err = run_oneshot(exec, Path::new("/usr/bin/sleep"), &["10"], &fast_cfg)
        .expect_err("must time out");
    assert!(matches!(err, SystemError::Timeout { op: "exec" }));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn fuzz_seed_replay_for_shared_parsers() {
    // sys_varlink_reply seeds
    assert!(parse_varlink_reply(b"{\"parameters\":{}}\0", 1024).is_ok());
    assert!(parse_varlink_reply(b"{\"parameters\":{}}", 1024).is_err());
    assert!(parse_varlink_reply(b"not-json\0", 1024).is_err());
    assert!(parse_varlink_reply(b"\0", 1024).is_err());

    // sys_text_sanitize seeds
    for seed in ["", "\x00\x07\x1b[31mhello\n", "a".repeat(1000).as_str()] {
        let s = sanitize_text(seed, 64);
        assert!(s.chars().count() <= 64);
        assert!(s.chars().all(|c| !c.is_control()));
    }

    // sys_exec_output seeds
    let (lines, truncated) = bounded_capture_lines(b"one\ntwo\nthree\n", 8);
    assert!(truncated);
    assert!(!lines.is_empty());
    let (lines2, truncated2) = bounded_capture_lines(b"a\nb\n", 64);
    assert!(!truncated2);
    assert_eq!(lines2, vec!["a", "b"]);
}
