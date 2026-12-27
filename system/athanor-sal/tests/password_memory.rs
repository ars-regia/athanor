//! A password field's text leaves no copy in memory Sal frees, nor, once the field is cleared,
//! in memory it still holds (doc_lock_and_prompts.md, LP1). This test binary's allocator hands out
//! zeroed blocks, keeps a table of the blocks it has handed out, and searches every block it
//! takes back, while the search is armed, for the start of the secret: as UTF-8, as code
//! points of four bytes at any stride up to 32 bytes, in order or reversed, as a shaper's
//! records keep the characters they start from and its context keeps those before a run
//! backwards, and, for a secret drawn, as the first glyph ids of each run it is drawn in,
//! which the font's character map turns back into it. The tests run one at a time, so that one disarming does
//! not blind another.

// A test-only allocator is the only way to see that no block holds a copy of the secret; it only
// delegates to the system's allocator and reads the blocks it is handed.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use athanor_sal::{Key, Kind, PointerButton, Theme, Ui};

/// The start of the secrets of the first test: a buffer that grows frees its smaller ones
/// holding a prefix of the text, so the start is what is searched for.
const START: &str = "Qz8%k";

static ARMED: AtomicBool = AtomicBool::new(false);
static FOUND: AtomicUsize = AtomicUsize::new(0);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
/// What is searched for: [`START`], or the start of the secret a test types.
static NEEDLE: Mutex<Needle> = Mutex::new(Needle {
    text: START,
    codes: [0; 5],
    glyphs: [[0; 5]; RUNS],
    runs: 0,
});

/// The most runs of a secret whose glyph ids are searched for.
const RUNS: usize = 4;

/// The start of a secret, five characters long: its text and its code points; and, when the
/// secret is drawn, the first five glyph ids of each of its first [`RUNS`] runs of five glyphs
/// or more, as the field's font shapes it, the first `runs` of `glyphs`.
#[derive(Clone, Copy)]
struct Needle {
    text: &'static str,
    codes: [u32; 5],
    glyphs: [[u32; 5]; RUNS],
    runs: usize,
}

/// The blocks handed out and not yet taken back: an open-addressed table of their addresses,
/// [`GONE`] where one was taken back, and of their sizes.
const SLOTS: usize = 1 << 20;
const GONE: usize = usize::MAX;
static LIVE: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
static SIZES: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
/// Blocks the table had no room for: a live search is only complete while this is zero.
static UNTRACKED: AtomicUsize = AtomicUsize::new(0);

/// The slot the search for block `ptr` starts at.
fn home(ptr: usize) -> usize {
    (ptr >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (usize::BITS - SLOTS.trailing_zeros())
}

fn track(ptr: usize, size: usize) {
    let start = home(ptr);
    for n in 0..SLOTS {
        let slot = (start + n) % SLOTS;
        let free = |was| {
            LIVE[slot]
                .compare_exchange(was, ptr, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        };
        if free(0) || free(GONE) {
            SIZES[slot].store(size, Ordering::SeqCst);
            return;
        }
    }
    UNTRACKED.fetch_add(1, Ordering::SeqCst);
}

fn untrack(ptr: usize) {
    let start = home(ptr);
    for n in 0..SLOTS {
        let slot = (start + n) % SLOTS;
        match LIVE[slot].load(Ordering::SeqCst) {
            0 => return,
            held if held == ptr => {
                SIZES[slot].store(0, Ordering::SeqCst);
                LIVE[slot].store(GONE, Ordering::SeqCst);
                return;
            }
            _ => {}
        }
    }
}

/// Whether `block` holds `needle`: as UTF-8 when `utf8`, and as code points, and glyph ids
/// for one drawn, of four bytes each.
fn holds(block: &[u8], needle: Needle, utf8: bool) -> bool {
    let bytes = needle.text.as_bytes();
    if utf8 && block.windows(bytes.len()).any(|window| window == bytes) {
        return true;
    }
    let glyphs = needle.glyphs.get(..needle.runs).unwrap_or_default();
    holds_values(block, &needle.codes) || glyphs.iter().any(|g| holds_values(block, g))
}

/// Whether `block` holds `values` as numbers of four bytes, little- or big-endian, in order or
/// reversed, `stride` bytes apart for a stride of 4 to 32.
fn holds_values(block: &[u8], values: &[u32]) -> bool {
    let count = values.len();
    (4..=32).step_by(4).any(|stride| {
        let span = stride * (count - 1) + 4;
        block.len() >= span
            && (0..=block.len() - span).any(|at| {
                let code = |n: usize| {
                    let from = at + n * stride;
                    [
                        block[from],
                        block[from + 1],
                        block[from + 2],
                        block[from + 3],
                    ]
                };
                let is =
                    |n: usize, v: u32| code(n) == v.to_le_bytes() || code(n) == v.to_be_bytes();
                values.iter().enumerate().all(|(n, &v)| is(n, v))
                    || values.iter().rev().enumerate().all(|(n, &v)| is(n, v))
            })
    })
}

/// The needle, read without allocating.
fn needle() -> Needle {
    *NEEDLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How many live blocks hold the needle: as code points only when not `utf8`, while the field
/// still keeps the secret's UTF-8 in its own buffer.
fn live_holding(utf8: bool) -> usize {
    let needle = needle();
    (0..SLOTS)
        .filter(|&slot| {
            let ptr = LIVE[slot].load(Ordering::SeqCst);
            let size = SIZES[slot].load(Ordering::SeqCst);
            ptr != 0 && ptr != GONE && size > 0 && {
                // SAFETY: the block at `ptr` is live and `size` bytes long, as it was handed
                // out by `alloc`, which zeroed it, and not yet taken back; this test thread is
                // the only one that allocates or frees while it searches.
                let block = unsafe { std::slice::from_raw_parts(ptr as *const u8, size) };
                holds(block, needle, utf8)
            }
        })
        .count()
}

/// The system's allocator, with each block zeroed when handed out, so every byte of it is
/// initialised when it is searched, recorded while it is live, and searched when it is taken
/// back.
struct Searching;

// SAFETY: every block comes from the system allocator and goes back to it with the same layout;
// `dealloc` only reads the block it is given, which is still allocated, `layout.size()` bytes
// long and initialised, since `alloc` zeroed it and the default `realloc` goes through both.
unsafe impl GlobalAlloc for Searching {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is that of `alloc_zeroed`.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            track(ptr as usize, layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        untrack(ptr as usize);
        if ARMED.load(Ordering::SeqCst) {
            // SAFETY: `ptr` is a live, initialised block of `layout.size()` bytes until it is
            // given back below.
            let block = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
            if holds(block, needle(), true) {
                FOUND.fetch_add(1, Ordering::SeqCst);
            }
        }
        // SAFETY: the caller's contract is passed on.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Searching = Searching;

/// Takes the one-at-a-time lock and searches for `start` from now on, and, when `drawn` is
/// the secret it starts, for the glyph ids of its runs. They are shaped on a thread of their
/// own, so that the test's own residue stays out of what it searches: shaped on this one, they
/// left the secret's shaping context on its stack, which the next `Ui::new` copied into the
/// heap with the uninitialised bytes of the root widget's empty text, and the search found it.
/// Sal's own shaping of a password shown at the person's request can leave the same residue,
/// a risk accepted outside the guarantee (`password.rs`, doc_lock_and_prompts.md LP1).
fn begin(start: &'static str, drawn: Option<&str>) -> std::sync::MutexGuard<'static, ()> {
    let one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut codes = [0; 5];
    for (code, c) in codes.iter_mut().zip(start.chars()) {
        *code = u32::from(c);
    }
    let mut glyphs = [[0; 5]; RUNS];
    let mut runs = 0;
    let drawing = drawn.is_some();
    let drawn = drawn.map(str::to_owned);
    let shaped = std::thread::spawn(move || drawn.map(|text| athanor_sal::glyph_runs(&text)))
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    for run in shaped.unwrap_or_default() {
        if let (Some(slot), Some(first)) = (glyphs.get_mut(runs), run.get(..5)) {
            slot.copy_from_slice(first);
            runs += 1;
        }
    }
    assert!(
        !drawing || runs > 0,
        "the secret is drawn in a run of five glyphs"
    );
    // Letters in alphabetical order have glyph ids one apart in most fonts, as indices are in
    // memory everywhere: such a needle would be found where no copy is.
    for window in glyphs.get(..runs).unwrap_or_default() {
        let step = |n: usize| i64::from(window[n + 1]) - i64::from(window[n]);
        let even = (1..4).all(|n| step(n) == step(0));
        assert!(!even, "the glyph ids {window:?} step evenly");
    }
    *NEEDLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Needle {
        text: start,
        codes,
        glyphs,
        runs,
    };
    FOUND.store(0, Ordering::SeqCst);
    one
}

/// Typed, committed by an input method and set by an assistive technology, each longer than
/// the 8 and 16 bytes a growing buffer starts at, then cleared and the field dropped: no block
/// freed meanwhile holds the start of any of them.
#[test]
fn a_password_typed_committed_or_set_leaves_no_copy_in_freed_memory() {
    let _one = begin(START, None);
    let mut ui = Ui::new("Wi-Fi", Theme::default(), false);
    let field = ui.password(Ui::ROOT, "Password");
    ui.layout();
    ui.set_focus(Some(field));
    ARMED.store(true, Ordering::SeqCst);
    ui.key(Key::Text("Qz8%k typed in one key".into()));
    ui.commit("Qz8%k committed by an input method");
    ui.set_field_text(field, "Qz8%k set by an assistive technology\u{7}");
    let kept = ui.password_text(field) == Some("Qz8%k set by an assistive technology");
    ui.set_field_text(field, "");
    drop(ui);
    ARMED.store(false, Ordering::SeqCst);
    assert!(kept, "the field kept the text set");
    assert_eq!(
        FOUND.load(Ordering::SeqCst),
        0,
        "freed blocks held the secret"
    );
}

/// How the characters a trusted field shows are hidden again before it is cleared.
#[derive(Clone, Copy, Debug)]
enum Hide {
    /// Its eye pressed again.
    Eye,
    /// The focus moved away.
    Focus,
    /// Not before: the field cleared while it shows them.
    Clear,
}

/// Each secret, after the start searched for in it: Latin text in one run; runs split by script
/// and direction, the start alone between them, as the five characters the shaper keeps
/// around each run as its context;
/// paired brackets in right-to-left text, which the bidirectional algorithm records; and a
/// character with four combining marks, a cluster longer than a mask's.
const SECRETS: [(&str, &str); 4] = [
    (START, "Qz8%k shown by the eye of the field"),
    (START, "ωαξημQz8%kשגלאת"),
    ("([{([", "אבג ([{([ ])}]) דהו"),
    (
        "e\u{301}\u{302}\u{303}\u{304}",
        "Qe\u{301}\u{302}\u{303}\u{304} with marks",
    ),
];

/// Types `secret` into a trusted field in a `Ui` on the heap, where the allocator sees all of
/// it, shows it with the eye halfway, typing the rest and drawing after each character, places
/// the caret among the characters shown, hides them as `hide` says, then clears the field and
/// drops the `Ui`. Returns how many live blocks held the start of the secret as code points,
/// or the glyph ids of any of its runs, once hidden, how many held either in any form once
/// cleared, and how many freed blocks held either.
fn show_and_hide(start: &'static str, secret: &str, hide: Hide) -> (usize, usize, usize) {
    let _one = begin(start, Some(secret));
    let mut ui = Box::new(Ui::new("Lock", Theme::default(), false));
    let field = ui.trusted_password(Ui::ROOT, "Password");
    ui.layout();
    ui.set_focus(Some(field));
    let r = ui.widget(field).rect;
    let (eye_x, middle) = (r.x + r.w - r.h / 2.0, r.y + r.h / 2.0);
    let click = |ui: &mut Ui, x: f32| {
        ui.pointer_press(x, middle, PointerButton::Primary);
        ui.pointer_release(x, middle, PointerButton::Primary);
    };
    let peeking = |ui: &Ui| matches!(&ui.widget(field).kind, Kind::Field(f) if f.is_peeking());
    let draw = |ui: &mut Ui| assert!(athanor_sal::render(ui, 1.0).is_ok(), "drawn");
    ARMED.store(true, Ordering::SeqCst);
    let half = secret.chars().count() / 2;
    for (n, typed) in secret.chars().enumerate() {
        if n == half {
            click(&mut ui, eye_x);
            assert!(
                peeking(&ui),
                "{hide:?} {secret:?}: the eye showed the characters"
            );
        }
        ui.key(Key::Text(typed.to_string()));
        draw(&mut ui);
    }
    click(&mut ui, r.x + r.w / 3.0);
    ui.key(Key::Right);
    draw(&mut ui);
    let kept = ui.password_text(field) == Some(secret);
    let hidden_live = match hide {
        Hide::Eye | Hide::Focus => {
            if let Hide::Eye = hide {
                click(&mut ui, eye_x);
            } else {
                ui.set_focus(None);
            }
            assert!(
                !peeking(&ui),
                "{hide:?} {secret:?}: the characters hid again"
            );
            draw(&mut ui);
            live_holding(false)
        }
        Hide::Clear => 0,
    };
    ui.set_field_text(field, "");
    assert!(!peeking(&ui), "{hide:?} {secret:?}: a cleared field hides");
    draw(&mut ui);
    let cleared_live = live_holding(true);
    drop(ui);
    ARMED.store(false, Ordering::SeqCst);
    assert!(kept, "{hide:?} {secret:?}: the field kept what was typed");
    (hidden_live, cleared_live, FOUND.load(Ordering::SeqCst))
}

/// A trusted password shown by its eye, drawn, edited while shown and hidden again by the eye,
/// by the focus leaving or by being cleared leaves no copy of its characters in memory: not in
/// a block freed meanwhile, not in a live one once hidden, nor in any form once cleared, the
/// glyph ids of each of its runs included. The characters are shaped in a context of their own
/// into one layout, both overwritten when they hide. One test for each of [`SECRETS`], so that
/// none runs for long.
fn shown_and_hidden(n: usize) {
    let (start, secret) = SECRETS[n];
    assert_eq!(
        UNTRACKED.load(Ordering::SeqCst),
        0,
        "every block is tracked"
    );
    let mut copies = Vec::new();
    for hide in [Hide::Eye, Hide::Focus, Hide::Clear] {
        let found = show_and_hide(start, secret, hide);
        // The secret is not in the report: a copy of it would be found by the next search.
        if found != (0, 0, 0) {
            copies.push((hide, found));
        }
    }
    assert_eq!(
        UNTRACKED.load(Ordering::SeqCst),
        0,
        "every block is tracked"
    );
    assert!(
        copies.is_empty(),
        "secret {n}: copies (live once hidden, live once cleared, freed): {copies:?}"
    );
}

/// Latin text in one run.
#[test]
fn a_latin_password_shown_by_its_eye_leaves_no_copy_once_hidden() {
    shown_and_hidden(0);
}

/// Greek, Latin and Hebrew runs, the start alone between them as their shaping context.
#[test]
fn a_password_in_three_scripts_shown_by_its_eye_leaves_no_copy_once_hidden() {
    shown_and_hidden(1);
}

/// Paired brackets in right-to-left text, which the bidirectional algorithm records.
#[test]
fn brackets_in_right_to_left_text_shown_by_the_eye_leave_no_copy_once_hidden() {
    shown_and_hidden(2);
}

/// A character with four combining marks, a cluster longer than a mask's.
#[test]
fn combining_marks_shown_by_the_eye_leave_no_copy_once_hidden() {
    shown_and_hidden(3);
}

/// The search finds what it is meant to: a copy of [`START`] left on purpose, as UTF-8, as code
/// points and as the glyph ids it is drawn with, in a live block and once that block is freed.
#[test]
fn the_search_finds_a_copy_left_on_purpose() {
    let _one = begin(START, Some(START));
    let glyphs = needle().glyphs[0];
    let copies: [(&str, Box<[u8]>); 3] = [
        ("UTF-8", START.as_bytes().into()),
        (
            "code points",
            START
                .chars()
                .flat_map(|c| u32::from(c).to_le_bytes())
                .collect(),
        ),
        (
            "glyph ids",
            glyphs.iter().flat_map(|g| g.to_be_bytes()).collect(),
        ),
    ];
    let before = live_holding(true);
    let mut found = Vec::new();
    for (what, copy) in copies {
        let live = live_holding(true);
        ARMED.store(true, Ordering::SeqCst);
        let freed = FOUND.load(Ordering::SeqCst);
        drop(copy);
        ARMED.store(false, Ordering::SeqCst);
        found.push((what, live, FOUND.load(Ordering::SeqCst) - freed));
    }
    let expected = [
        ("UTF-8", before, 1),
        ("code points", before - 1, 1),
        ("glyph ids", before - 2, 1),
    ];
    assert_eq!(
        found, expected,
        "each copy found live, then freed, from {before} live"
    );
    assert_eq!(live_holding(true), before - 3, "none of them left");
}
