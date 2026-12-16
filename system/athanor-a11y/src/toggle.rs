//! `athanor-a11y toggle screen-reader`: flips the key and exits (doc_accessibility.md, AX3),
//! except while Orca's start job is still pending, when it leaves the key on (#1944). It
//! writes nothing on `org.a11y.Status`, which has no screen-reader property from at-spi2-core
//! 2.61.

use std::future::Future;
use std::time::Duration;

use gio::prelude::*;

use crate::watch::{Job, ORCA};
use crate::KEY;

/// Flips the key on `settings`, waits until the backend has written it, and returns its new
/// value; returns `None` and writes nothing when the flip would turn the key off while
/// `starting` says that Orca's start job is pending. `starting` is asked only then, so turning
/// the reader on never waits for it.
pub fn flip(
    settings: &gio::Settings,
    starting: impl FnOnce() -> bool,
) -> Result<Option<bool>, glib::BoolError> {
    let on = !settings.boolean(KEY);
    // Orca speaks before its start job completes: a stop now would silence a reader the user
    // already hears (#1944).
    if !on && starting() {
        return Ok(None);
    }
    settings.set_boolean(KEY, on)?;
    // dconf writes asynchronously: a process that exits first can lose the write.
    gio::Settings::sync();
    Ok(Some(on))
}

/// Whether `jobs` hold a start job of Orca's unit.
pub fn starting(jobs: &[Job]) -> bool {
    jobs.iter()
        .any(|(_, unit, kind, ..)| unit == ORCA && kind == "start")
}

/// Whether the user manager's jobs, as `jobs` reads them, hold a start job of Orca. A query
/// that fails or does not answer within `limit` is logged and counts as none, so the key still
/// turns the reader off.
pub async fn starting_within(
    jobs: impl Future<Output = zbus::Result<Vec<Job>>>,
    limit: Duration,
) -> bool {
    let listed = match tokio::time::timeout(limit, jobs).await {
        Ok(listed) => listed.map_err(|error| error.to_string()),
        Err(_) => Err(format!("no answer within {limit:?}")),
    };
    match listed {
        Ok(jobs) => starting(&jobs),
        Err(error) => {
            tracing::warn!(%error, "the user manager's jobs cannot be read; the key flips");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use zbus::OwnedObjectPath;

    fn job(unit: &str, kind: &str) -> Job {
        let path = OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/7").expect("a path");
        (
            7,
            unit.into(),
            kind.into(),
            "running".into(),
            path.clone(),
            path,
        )
    }

    fn on_context(test: impl FnOnce()) {
        glib::MainContext::new()
            .with_thread_default(test)
            .expect("the context");
    }

    #[test]
    fn flips_false_to_true_and_true_to_false() {
        on_context(|| {
            let key = testing::key(false);
            assert_eq!(flip(&key, || false).expect("written"), Some(true));
            assert!(key.boolean(KEY));
            assert_eq!(flip(&key, || false).expect("written"), Some(false));
            assert!(!key.boolean(KEY));
        });
    }

    #[test]
    fn a_toggle_while_orca_starts_leaves_the_key_on() {
        on_context(|| {
            let key = testing::key(true);
            assert_eq!(flip(&key, || true).expect("no write"), None);
            assert!(key.boolean(KEY), "a stop was asked for while Orca started");
        });
    }

    #[test]
    fn turning_the_reader_on_never_asks_for_the_jobs() {
        on_context(|| {
            let key = testing::key(false);
            let flipped = flip(&key, || panic!("the jobs were asked for"));
            assert_eq!(flipped.expect("written"), Some(true));
        });
    }

    #[test]
    fn only_a_start_job_of_orca_counts_as_starting() {
        assert!(starting(&[job(ORCA, "start")]));
        assert!(starting(&[
            job("pipewire.service", "start"),
            job(ORCA, "start")
        ]));
        assert!(!starting(&[]));
        assert!(!starting(&[job("pipewire.service", "start")]));
        assert!(!starting(&[job(ORCA, "stop")]));
        assert!(!starting(&[job(ORCA, "restart")]));
    }
}
