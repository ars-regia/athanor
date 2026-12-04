//! A password field's text leaves no copy in memory Sal frees (doc_accessibility.md, AX4).
//! This test binary's allocator hands out zeroed blocks and searches every block it takes back
//! for the start of the secret, while the search is armed: as UTF-8, and as code points of four
//! bytes at any stride up to 32 bytes, as a shaper's records of glyphs keep the characters they
//! start from. The tests run one at a time, so that one disarming does not blind another.

// A test-only allocator is the only way to see that no freed block holds a copy of the secret;
// it only delegates to the system's allocator and reads the blocks it is handed.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use athanor_sal::{Key, Kind, PointerButton, Theme, Ui};

/// The start of every secret below: a buffer that grows frees its smaller ones holding a
/// prefix of the text, so the start is what is searched for.
const START: &[u8] = b"Qz8%k";

static ARMED: AtomicBool = AtomicBool::new(false);
static FOUND: AtomicUsize = AtomicUsize::new(0);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Whether `block` holds [`START`], as UTF-8 or as code points of four bytes, little- or
/// big-endian, `stride` bytes apart for a stride of 4 to 32.
fn holds_start(block: &[u8]) -> bool {
    if block.windows(START.len()).any(|bytes| bytes == START) {
        return true;
    }
    (4..=32).step_by(4).any(|stride| {
        let span = stride * (START.len() - 1) + 4;
        block.len() >= span
            && (0..=block.len() - span).any(|at| {
                let code = |n: usize| {
                    let from = at + n * stride;
                    [block[from], block[from + 1], block[from + 2], block[from + 3]]
                };
                START.iter().enumerate().all(|(n, &c)| {
                    let c = u32::from(c);
                    code(n) == c.to_le_bytes() || code(n) == c.to_be_bytes()
                })
            })
    })
}

/// The system's allocator, with each block zeroed when handed out, so every byte of it is
/// initialised when it is searched, and searched when it is taken back.
struct Searching;

// SAFETY: every block comes from the system allocator and goes back to it with the same layout;
// `dealloc` only reads the block it is given, which is still allocated, `layout.size()` bytes
// long and initialised, since `alloc` zeroed it and the default `realloc` goes through both.
unsafe impl GlobalAlloc for Searching {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is that of `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.load(Ordering::SeqCst) {
            // SAFETY: `ptr` is a live, initialised block of `layout.size()` bytes until it is
            // given back below.
            let block = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
            if holds_start(block) {
                FOUND.fetch_add(1, Ordering::SeqCst);
            }
        }
        // SAFETY: the caller's contract is passed on.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Searching = Searching;

/// Typed, committed by an input method and set by an assistive technology, each longer than
/// the 8 and 16 bytes a growing buffer starts at, then cleared and the field dropped: no block
/// freed meanwhile holds the start of any of them.
#[test]
fn a_password_typed_committed_or_set_leaves_no_copy_in_freed_memory() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    FOUND.store(0, Ordering::SeqCst);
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

/// Typed into a trusted field, shown with its eye, its caret placed by presses among the
/// characters shown and moved, edited while shown, hidden again, cleared and the field dropped:
/// no block freed meanwhile holds the start of the secret. The characters shown are shaped
/// where they are drawn, measured and pressed on alike (`TextField::peek_layout`); what the
/// shaper keeps in its scratch space while it lives is not seen here.
#[test]
fn a_trusted_password_shown_by_its_eye_leaves_no_copy_in_freed_memory() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    FOUND.store(0, Ordering::SeqCst);
    let mut ui = Ui::new("Lock", Theme::default(), false);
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
    ARMED.store(true, Ordering::SeqCst);
    for typed in "Qz8%k shown by the eye of the field".chars() {
        ui.key(Key::Text(typed.to_string()));
    }
    click(&mut ui, eye_x);
    let shown = peeking(&ui);
    click(&mut ui, r.x + r.w / 3.0);
    ui.key(Key::Right);
    ui.key(Key::Text("w".into()));
    ui.key(Key::Backspace);
    click(&mut ui, r.x + 1.0);
    click(&mut ui, eye_x);
    let hidden = !peeking(&ui);
    let kept = ui.password_text(field) == Some("Qz8%k shown by the eye of the field");
    ui.set_field_text(field, "");
    drop(ui);
    ARMED.store(false, Ordering::SeqCst);
    assert!(shown && hidden, "the eye showed the characters and hid them");
    assert!(kept, "the field kept what was typed");
    assert_eq!(
        FOUND.load(Ordering::SeqCst),
        0,
        "freed blocks held the secret"
    );
}
