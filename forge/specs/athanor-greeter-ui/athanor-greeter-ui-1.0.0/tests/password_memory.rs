//! The password's path in the greeter leaves no copy in memory it frees (the plan of
//! 2026-11-26, section 4, T1): typed into Sal's trusted field, lent once by `take_password`,
//! moved over the oneshot the bridge answers PAM's questions with, and dropped. This test
//! binary's allocator hands out zeroed blocks and searches every block it takes back for the
//! start of the password while the search is armed, as Sal's own `password_memory` test does.
//! What `auth.rs` does with the answer next is its own tests' (`post_answer`, `send_request`).

// A test-only allocator is the only way to see that no freed block holds a copy of the secret;
// it only delegates to the system's allocator and reads the blocks it is handed.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use athanor_greeter_ui::ui::take_password;
use athanor_sal::{Key, Theme, Ui};
use zeroize::Zeroizing;

/// The start of the password: a buffer that grows frees its smaller ones holding a prefix of
/// the text, so the start is what is searched for.
const START: &[u8] = b"Qz8%k";

static ARMED: AtomicBool = AtomicBool::new(false);
static FOUND: AtomicUsize = AtomicUsize::new(0);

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
            if block.windows(START.len()).any(|bytes| bytes == START) {
                FOUND.fetch_add(1, Ordering::SeqCst);
            }
        }
        // SAFETY: the caller's contract is passed on.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Searching = Searching;

/// Typed one key at a time into the card's field, longer than the 8 and 16 bytes a growing
/// buffer starts at, taken as the screen takes it on Enter, moved to the worker's side of the
/// bridge and dropped there: no block freed meanwhile holds the start of it.
#[test]
fn the_password_typed_on_the_card_leaves_no_copy_in_freed_memory() {
    let mut ui = Ui::new("Athanor", Theme::default(), false);
    let field = ui.trusted_password(Ui::ROOT, "Password for Rig");
    ui.layout();
    ui.set_focus(Some(field));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    ARMED.store(true, Ordering::SeqCst);
    for typed in "Qz8%k typed on the greeter's card".chars() {
        ui.key(Key::Text(typed.to_string()));
    }
    let secret = take_password(&mut ui, field);
    let cleared = ui.password_text(field) == Some("");
    let (reply, answer) = tokio::sync::oneshot::channel::<Zeroizing<String>>();
    let sent = reply.send(secret).is_ok();
    let received = runtime.block_on(answer).ok();
    let whole = received.as_ref().map(|answer| answer.as_str())
        == Some("Qz8%k typed on the greeter's card");
    drop(received);
    drop(ui);
    ARMED.store(false, Ordering::SeqCst);
    assert!(cleared, "the field is cleared once the password is taken");
    assert!(sent && whole, "the password crossed whole");
    assert_eq!(
        FOUND.load(Ordering::SeqCst),
        0,
        "freed blocks held the password"
    );
}
