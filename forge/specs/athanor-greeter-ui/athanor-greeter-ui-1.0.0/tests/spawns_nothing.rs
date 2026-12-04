//! The greeter starts no program (the plan of 2026-11-26, section 4, T11, the second rule
//! proposed with G1): no program it starts, nor one it becomes, may inherit what the greeter
//! holds. The crate's sources hold no call that starts or becomes one; a new one fails here.

/// Calls that start a program or replace the process's image, as the sources would spell them.
const SPAWNS: [&str; 10] = [
    "process::Command",
    "Command::new",
    "fork(",
    "vfork(",
    "posix_spawn",
    "pre_exec",
    "execv",
    "execl",
    "fexecve",
    "exec(",
];

#[test]
fn the_greeter_starts_and_becomes_no_program() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    let mut read = 0;
    for entry in std::fs::read_dir(&src).expect("the sources") {
        let path = entry.expect("an entry").path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("a source");
        read += 1;
        for (number, line) in text.lines().enumerate() {
            for call in SPAWNS.iter().filter(|call| line.contains(**call)) {
                found.push(format!("{}:{}: {call}", path.display(), number + 1));
            }
        }
    }
    assert!(
        read > 5,
        "the sources were not found under {}",
        src.display()
    );
    assert!(
        found.is_empty(),
        "the greeter would start a program: {found:#?}"
    );
}
