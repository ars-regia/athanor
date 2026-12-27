//! The unit's confinement (doc_overview.md OV16, doc_session.md SN6, TM8) that no check of
//! `verify.py` holds: `services` proves only `NoNewPrivileges=` or a capability allow-list, and
//! `session-units` the session's edges and the surface class.

const UNIT: &str = include_str!("../data/athanor-overview.service");
const ACTIVATION: &str = include_str!("../data/os.athanor.Overview1.service");
const PRESET: &str = include_str!("../data/80-athanor-overview.preset");

/// The values of every `key=` line, in order.
fn values<'a>(text: &'a str, key: &str) -> Vec<&'a str> {
    text.lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .collect()
}

#[test]
fn the_unit_keeps_its_hardening() {
    for (key, value) in [
        ("NoNewPrivileges", "yes"),
        ("ProtectSystem", "strict"),
        ("ProtectHome", "read-only"),
        ("PrivateTmp", "yes"),
        ("RestrictAddressFamilies", "AF_UNIX"),
        ("SystemCallFilter", "@system-service"),
        ("ProtectKernelTunables", "yes"),
        ("ProtectKernelModules", "yes"),
        ("ProtectKernelLogs", "yes"),
        ("ProtectControlGroups", "yes"),
        ("RestrictRealtime", "yes"),
        ("RestrictSUIDSGID", "yes"),
        ("LockPersonality", "yes"),
        ("MemoryHigh", "96M"),
        ("BusName", "os.athanor.Overview1"),
        ("Slice", "session.slice"),
        ("Type", "notify"),
        ("ExecStart", "/usr/bin/athanor-overview"),
        ("ExecStopPost", "/usr/bin/athanor-overview --record-exit"),
        ("Requisite", "athanor-desktop.service"),
        ("PartOf", "graphical-session.target"),
        ("Restart", "on-failure"),
        ("RestartSec", "100ms"),
        ("StartLimitIntervalSec", "600"),
        ("StartLimitBurst", "10"),
    ] {
        assert_eq!(values(UNIT, key), [value], "{key}=");
    }
    for capability in [
        "CAP_SYS_ADMIN",
        "CAP_SYS_MODULE",
        "CAP_DAC_OVERRIDE",
        "CAP_SYS_PTRACE",
    ] {
        assert!(
            values(UNIT, "CapabilityBoundingSet")
                .iter()
                .all(|set| !set.contains(capability)),
            "{capability}"
        );
    }
}

#[test]
fn the_preset_starts_it_with_the_session() {
    assert_eq!(values(UNIT, "WantedBy"), ["athanor-session.target"]);
    let lines: Vec<&str> = PRESET
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    assert_eq!(lines, ["enable athanor-overview.service"]);
}

#[test]
fn the_bus_starts_the_unit_and_never_the_program() {
    assert_eq!(values(ACTIVATION, "Name"), ["os.athanor.Overview1"]);
    assert_eq!(values(ACTIVATION, "Exec"), ["/bin/false"]);
    assert_eq!(
        values(ACTIVATION, "SystemdService"),
        ["athanor-overview.service"]
    );
}
