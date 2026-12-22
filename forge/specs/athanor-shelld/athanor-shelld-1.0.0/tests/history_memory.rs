//! The memory a hostile history file costs at start (doc_notification_center.md NC3): a crafted file
//! must not take the daemon past its unit's `MemoryMax=`, for it would be read again at each
//! start. Alone in its process, whose peak is what it measures.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use athanor_shelld::history::{History, CORRUPT, FILE, MAX_BYTES};
use athanor_shelld::rules::Retention;
use jiff::Timestamp;

/// What reading a file may add to the peak, in KiB, well below `MemoryHigh=48M` and
/// `MemoryMax=192M` of `athanor-shelld.service`.
const BUDGET_KIB: u64 = 40 * 1024;

/// The process's peak resident memory so far, in KiB.
fn peak_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").expect("status");
    let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let peak = peak.and_then(|peak| peak.trim().strip_suffix(" kB"));
    peak.expect("VmHWM").parse().expect("a number")
}

/// Writes `start`, then `unit` again and again, then `end`: [`MAX_BYTES`] at most, never whole in
/// memory.
fn fill(path: &Path, start: &str, unit: &str, end: &str) {
    let mut file = BufWriter::new(File::create(path).expect("create"));
    let room = usize::try_from(MAX_BYTES).expect("bound") - start.len() - end.len();
    file.write_all(start.as_bytes()).expect("write");
    for _ in 0..room / unit.len() {
        file.write_all(unit.as_bytes()).expect("write");
    }
    file.write_all(end.as_bytes()).expect("write");
    file.flush().expect("write");
}

#[test]
fn no_file_below_the_bound_costs_more_than_its_budget() {
    let dir = std::env::temp_dir().join(format!("athanor-shelld-memory-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let head = r#"{"version":1,"entries":[{"id":1,"app":":other","summary":""#;
    let tail = r#"","body":"","actions":[],"urgency":1,"time":0,"read":false,"sender":""}]}"#;
    let actions = format!(
        r#"{head}","body":"","urgency":1,"time":0,"read":false,"sender":"","actions":[["",""]"#
    );
    let entry = r#",{"id":2,"app":"","summary":"","body":"","actions":[],"urgency":1,"time":0,"read":false,"sender":""}"#;
    let mut costs = Vec::new();
    for (name, start, unit, end, accepted) in [
        // The escape has the parser copy the text once more.
        ("one text", format!("{head}\\n"), "y", tail, true),
        ("actions", actions, r#",["",""]"#, "]}]}", false),
        (
            "entries",
            format!("{head}{}", tail.trim_end_matches("]}")),
            entry,
            "]}",
            false,
        ),
    ] {
        fill(&dir.join(FILE), &start, unit, end);
        let before = peak_kib();
        let history = History::load(dir.clone(), Timestamp::UNIX_EPOCH, Retention::default());
        assert_eq!(history.iter().count(), usize::from(accepted), "{name}");
        assert_eq!(dir.join(CORRUPT).exists(), !accepted, "{name}");
        let after = peak_kib();
        println!("{name}: the peak went from {before} to {after} KiB");
        costs.push((name, before, after));
    }
    // Teardown: a directory already gone is fine.
    fs::remove_dir_all(&dir).ok();
    let first = costs[0].1;
    for (name, _, after) in costs {
        assert!(after - first < BUDGET_KIB, "{name}: {first} to {after} KiB");
    }
}
