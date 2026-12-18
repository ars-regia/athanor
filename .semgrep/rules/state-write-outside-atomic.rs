use std::fs;
use std::io;
use std::path::Path;

fn writes_by_hand(path: &Path, text: &str) -> io::Result<()> {
    // ruleid: state-write-outside-atomic
    fs::write(path, text)
}

fn creates_by_hand(path: &Path) -> io::Result<()> {
    // ruleid: state-write-outside-atomic
    let _file = fs::File::create(path)?;
    Ok(())
}

fn renames_a_temporary_by_hand(temporary: &Path, path: &Path) -> io::Result<()> {
    // ruleid: state-write-outside-atomic
    std::fs::rename(temporary, path)
}

fn writes_through_the_helper(path: &Path, text: &str) -> io::Result<()> {
    // ok: state-write-outside-atomic
    athanor_unit::atomic::write_atomically(path, text)
}

fn reads(path: &Path) -> io::Result<String> {
    // ok: state-write-outside-atomic
    fs::read_to_string(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_sets_a_case_up() {
        // ok: state-write-outside-atomic
        fs::write("x", "y").expect("write");
    }
}
