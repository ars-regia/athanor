//! The applications row the bar (in `bar`) and the dock share (doc_bar.md, BR3, BR7): the
//! favourites and the running windows grouped by application, minimised windows included,
//! pinning and unpinning, and launching behind a security context (BR2).
//!
//! The model, the entries and their acts (`entries`), the favourites and the translations
//! build alone; the `sal` feature draws the row with Athanor's own toolkit.

pub mod entries;
pub mod favorites;
pub mod i18n;
pub mod model;
#[cfg(feature = "sal")]
pub mod sal;
