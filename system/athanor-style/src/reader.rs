//! Keys read within a deadline, for a program that reads them while a person waits, as the session
//! lock (doc_lock_and_prompts.md, LP14). [`crate::dconf`] reads each file with the
//! same checks and a bounded size, and [`crate::home`] only the home's own disk, which may be
//! slow: a [`Reader`] opens and reads the
//! user's file on one thread of its own, and its caller goes on with what the system alone holds
//! when the answer does not come in time.

use std::cell::{Cell, LazyCell};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use crate::dconf::{Key, Snapshot, Store};
use crate::home::Home;

/// How long a caller waits for a read. A whole lock, its read included, takes about 50 ms
/// (doc_lock_and_prompts.md, LP14), so a read that ends does it well within this, and a person
/// who locks the screen does not see the wait of one that does not.
pub const DEADLINE: Duration = Duration::from_millis(250);

/// Keys to read, each a schema and its key.
pub type Names = &'static [(&'static str, &'static str)];

/// What one read found.
#[derive(Clone, Debug, PartialEq)]
pub struct Keys {
    /// Whether every database that exists was read ([`Snapshot::complete`]): without it, only a
    /// [`Key::locked`] value is sure to be the one the databases hold.
    pub complete: bool,
    /// The keys asked for, in their order; `None` for one the system's schemas lack.
    pub keys: Vec<Option<Key>>,
}

impl Keys {
    /// `names` as `store` holds them now.
    pub fn read(store: &Store, names: Names) -> Keys {
        Keys::of(store, &store.snapshot(), names)
    }

    /// `names` as the system alone holds them now: no file of the user's is opened when `store`
    /// is [`Store::beneath`] a home.
    pub fn of_system(store: &Store, names: Names) -> Keys {
        Keys::of(store, &store.system_snapshot(), names)
    }

    fn of(store: &Store, now: &Snapshot<'_>, names: Names) -> Keys {
        Keys {
            complete: now.complete,
            keys: names
                .iter()
                .map(|(schema, key)| now.key(&store.schema(schema)?, key))
                .collect(),
        }
    }
}

/// A thread that reads the same keys each time it is asked.
///
/// The thread is one however many reads are asked: while a read has not ended, the next ones
/// have what the system holds at once, and start nothing. Nothing joins it, and it ends with the
/// `Reader` once its read has ended.
pub struct Reader {
    asks: Sender<()>,
    answers: Receiver<Keys>,
    /// The last read was not answered in time.
    late: Cell<bool>,
    deadline: Duration,
    /// Reads what the system alone holds, on the caller's thread.
    system: Box<dyn Fn() -> Keys>,
}

impl Reader {
    /// A reader of `names` in the system's schemas and databases and the user's database in `home`
    /// ([`Store::beneath`]). Nothing is opened before the first read.
    pub fn new(home: Arc<Home>, names: Names) -> Reader {
        let of_user = Arc::clone(&home);
        let whole = LazyCell::new(move || Store::beneath(of_user));
        let system = LazyCell::new(move || Store::beneath(home));
        Reader::with(
            move || Keys::read(&whole, names),
            move || Keys::of_system(&system, names),
            DEADLINE,
        )
    }

    /// A reader of `names` in `store`, a test's fixture, waited for `deadline`.
    pub fn over(store: Store, names: Names, deadline: Duration) -> Reader {
        let system = store.clone();
        Reader::with(
            move || Keys::read(&store, names),
            move || Keys::of_system(&system, names),
            deadline,
        )
    }

    /// A reader whose thread answers with what `whole` returns, waited for `deadline`, and which
    /// otherwise has what `system` returns.
    pub fn with(
        mut whole: impl FnMut() -> Keys + Send + 'static,
        system: impl Fn() -> Keys + 'static,
        deadline: Duration,
    ) -> Reader {
        let (asks, asked) = channel();
        let (answer, answers) = channel();
        let thread = std::thread::Builder::new().name("settings".into());
        let started = thread.spawn(
            move || {
                while asked.recv().is_ok() && answer.send(whole()).is_ok() {}
            },
        );
        if let Err(error) = started {
            tracing::warn!(%error, "no thread to read the settings: the system's alone are read");
        }
        Reader {
            asks,
            answers,
            late: Cell::new(false),
            deadline,
            system: Box::new(system),
        }
    }

    /// The keys as they are now; as the system alone holds them, and not [`Keys::complete`], when
    /// the read does not end within the deadline. A read that ends late is dropped, and the next
    /// one reads again: what is written after it is never undone by it.
    pub fn read(&self) -> Keys {
        self.whole().unwrap_or_else(|| Keys {
            complete: false,
            ..(self.system)()
        })
    }

    fn whole(&self) -> Option<Keys> {
        if self.late.get() {
            self.answers.try_recv().ok()?;
            self.late.set(false);
        }
        self.asks.send(()).ok()?;
        match self.answers.recv_timeout(self.deadline) {
            Ok(keys) => Some(keys),
            Err(RecvTimeoutError::Timeout) => {
                tracing::warn!(deadline = ?self.deadline, "the settings are not read in time");
                self.late.set(true);
                None
            }
            // The thread is gone: there is nothing more to ask.
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    use super::*;

    /// A source that does not answer holds a caller back once, for the deadline, and is asked
    /// nothing more until it answers; meanwhile each read has what the system holds then. What
    /// the source answers late is dropped, and it is read again.
    #[test]
    fn a_source_that_does_not_answer_is_asked_once_and_waited_for_once() {
        let deadline = Duration::from_millis(500);
        let asked = Arc::new(AtomicU32::new(0));
        let (release, held) = channel::<()>();
        let count = Arc::clone(&asked);
        // Answers told apart by how many keys they have.
        let answer = |complete, keys| Keys {
            complete,
            keys: vec![None; keys],
        };
        let whole = move || {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                held.recv().expect("released");
                return answer(true, 0);
            }
            answer(true, 1)
        };
        let reads = Cell::new(1);
        let system = move || {
            reads.set(reads.get() + 1);
            answer(true, reads.get())
        };
        let reader = Reader::with(whole, system, deadline);
        let start = Instant::now();
        assert_eq!(reader.read(), answer(false, 2), "the system's");
        let first = start.elapsed();
        assert!(first >= deadline, "{first:?}");
        for read in 0..100 {
            assert_eq!(reader.read(), answer(false, read + 3), "read again");
        }
        let all = start.elapsed();
        assert!(all < deadline * 20, "waited for each: {all:?}");
        assert_eq!(asked.load(Ordering::SeqCst), 1, "one read, on one thread");
        release.send(()).expect("the source waits");
        let limit = Instant::now() + Duration::from_secs(30);
        let read = loop {
            let read = reader.read();
            if read.complete || Instant::now() > limit {
                break read;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(read, answer(true, 1), "the late answer is dropped");
    }
}
