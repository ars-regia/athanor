//! The order of names as the person's locale has it (`doc_languages.md`): an accented letter
//! sorts beside its plain one, not after Z.

use std::cmp::Ordering;
use std::ffi::CStr;

use gio::glib::CollationKey;

/// Makes the calling thread compare text in the collation locale `name`, `""` for the one the
/// environment names (`LC_ALL`, `LC_COLLATE`, `LANG`). Every other category of the thread's
/// locale goes back to "C", as the process's is. Called once, at start, on the thread that
/// orders the lists; on an error the thread keeps the locale it had.
pub fn use_locale(name: &CStr) -> std::io::Result<()> {
    // SAFETY: `name` is a NUL-terminated string that outlives the call, and a null base asks
    // newlocale for a new object, so no other object is changed. A null result returns before
    // any other call, with errno still newlocale's. uselocale makes the object the calling
    // thread's locale only; it is never freed, as the thread uses it until the thread ends.
    // A failed uselocale leaves the thread's locale as it was, and the new object, used by no
    // thread, is freed.
    #[allow(unsafe_code, clippy::multiple_unsafe_ops_per_block)]
    let used = unsafe {
        let mask = libc::LC_COLLATE_MASK | libc::LC_CTYPE_MASK;
        let locale = libc::newlocale(mask, name.as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let used = !libc::uselocale(locale).is_null();
        if !used {
            libc::freelocale(locale);
        }
        used
    };
    if used {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// `a` before or after `b`, ignoring case, in the thread's collation locale.
pub fn compare(a: &str, b: &str) -> Ordering {
    CollationKey::from(a.to_lowercase()).cmp(&CollationKey::from(b.to_lowercase()))
}
