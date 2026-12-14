//! The appearance store's reader of dconf databases and compiled schemas (athanor-style,
//! #1877): files of the user's home, which any of the user's programs can write.

use crate::Setup;

/// `athanor_style::dconf::fuzz_read`: `data` as a database and as a compiled schema file.
pub fn dconf(data: &[u8]) -> Setup {
    let _ = athanor_style::dconf::fuzz_read(data);
    Ok(())
}
