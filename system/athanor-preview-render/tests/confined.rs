//! The built program confines itself before it decodes, and ends when it cannot. A process has at
//! most 16 Landlock layers: started with all of them taken it can add none, and how many it needs
//! shows which rules each kind adds, one for the signals and, for a PDF, one for the writes.

use std::fs::File;
use std::process::{Command, Output};

/// `LANDLOCK_MAX_NUM_LAYERS` of the kernel.
const LAYERS: usize = 16;

const PAGE: &[u8] = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
    2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
    3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]>>endobj\n\
    trailer<</Root 1 0 R>>\n%%EOF\n";

/// The program run on a PDF with `args`, by a thread that leaves it `free` layers.
fn run(args: &'static [&'static str], free: usize) -> Output {
    let path = std::env::temp_dir().join(format!(
        "athanor-render-{}-{}-{free}",
        std::process::id(),
        args[0]
    ));
    std::fs::write(&path, PAGE).expect("written");
    let input = File::open(&path).expect("opened");
    std::fs::remove_file(&path).expect("cleanup");
    std::thread::spawn(move || {
        for _ in free..LAYERS {
            athanor_unit::sandbox::deny_signals().expect("a layer is left");
        }
        Command::new(env!("CARGO_BIN_EXE_athanor-preview-render"))
            .args(args)
            .stdin(input)
            .output()
            .expect("the program starts")
    })
    .join()
    .expect("the thread that starts it")
}

fn refused(output: &Output) -> bool {
    let said = String::from_utf8_lossy(&output.stderr);
    !output.status.success() && said.contains("the decoder cannot confine itself")
}

#[test]
fn a_program_that_cannot_confine_itself_decodes_nothing() {
    for args in [&["image", "64"][..], &["pdf", "64"], &["wallpaper"]] {
        let output = run(args, 0);
        assert!(refused(&output), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?} wrote a picture");
    }
}

#[test]
fn a_pdf_takes_one_more_rule_than_the_kinds_that_start_bubblewrap() {
    assert!(refused(&run(&["pdf", "64"], 1)), "a PDF needs two layers");
    for args in [&["image", "64"][..], &["wallpaper"]] {
        let output = run(args, 1);
        assert!(!refused(&output), "{args:?} needs one: {output:?}");
    }
    let output = run(&["pdf", "64"], 2);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.starts_with(b"ATPV1"), "a page is rendered");
}
