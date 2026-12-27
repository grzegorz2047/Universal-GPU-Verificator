//! Announcing locks, so that `ugv explore` can stop a thread anywhere.
//!
//! `explore` lets only one thread run at a time. If it stops a thread that holds a lock, it has
//! to know which others cannot go on. Code that announces **all** its locks, also those of
//! libraries that it calls, says so in
//! [`Subject::announces_all_locks`](crate::Subject::announces_all_locks). For a
//! [`std::sync::Mutex`], these are the lines:
//!
//! ```
//! use std::sync::{Mutex, MutexGuard, PoisonError};
//! use ugv_core::locks::{self, Held};
//!
//! struct Cache {
//!     books: Mutex<Vec<u64>>,
//! }
//!
//! impl Cache {
//!     fn books(&self) -> Held<MutexGuard<'_, Vec<u64>>> {
//!         locks::hold("books", &self.books, || {
//!             self.books.lock().unwrap_or_else(PoisonError::into_inner)
//!         })
//!     }
//! }
//! ```
//!
//! [`share`] is for the reading side of an [`RwLock`](std::sync::RwLock), and [`try_hold`] and
//! [`try_share`] for an attempt that does not wait. All of them work with every kind of guard.
//!
//! The run is found by the current thread, so a lock inside a library can be announced without
//! the harness. Outside of `explore`, these functions only take the lock.
//!
//! The address tells two locks apart. Reports show only the name.
//!
//! Not possible: waiting on a condition, and a lock that its owner can take again. Of the
//! latter, announce only the outermost time. That a waiting writer keeps out new readers, as in
//! some systems, is not modelled.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

/// Hears of the locks that one thread of a run takes and gives back.
pub(crate) trait Watch: Send + Sync {
    /// The thread is about to wait for the lock. Returns when it is free.
    fn wanted(&self, lock: usize, name: &str, shared: bool);
    /// The thread is about to try to take the lock.
    fn trying(&self, lock: usize, name: &str, shared: bool);
    /// It has tried.
    fn tried(&self, lock: usize, name: &str, shared: bool, taken: bool);
    /// It has given the lock back.
    fn released(&self, lock: usize);
}

/// Everybody who hears of locks now, each with a number of its own.
static WATCHES: RwLock<BTreeMap<usize, Arc<dyn Watch>>> = RwLock::new(BTreeMap::new());

thread_local! {
    /// Who hears of the locks of this thread. 0 for nobody. Only a number, because this has to work
    /// while the thread ends, too. Then destructors of the code under test can still take locks,
    /// and anything with a destructor of its own might be gone already.
    static WATCH: Cell<usize> = const { Cell::new(0) };
}

/// Until this is dropped, somebody hears of locks.
pub(crate) struct Watching(usize);

impl Watching {
    pub(crate) fn id(&self) -> usize {
        self.0
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let mut all = WATCHES.write().unwrap_or_else(PoisonError::into_inner);
        let watch = all.remove(&self.0);
        drop(all);
        drop(watch);
    }
}

/// Lets `watch` hear of the locks of each thread that says [`watched_by`].
pub(crate) fn watch(watch: Arc<dyn Watch>) -> Watching {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut all = WATCHES.write().unwrap_or_else(PoisonError::into_inner);
    all.insert(id, watch);
    Watching(id)
}

/// From now on, the watch with this number hears of the locks of this thread.
pub(crate) fn watched_by(id: usize) {
    WATCH.set(id);
}

fn tell(what: impl FnOnce(&dyn Watch)) {
    let id = WATCH.get();
    if id == 0 {
        return;
    }
    let all = WATCHES.read().unwrap_or_else(PoisonError::into_inner);
    let watch = all.get(&id).cloned();
    // The call can last.
    drop(all);
    if let Some(watch) = watch {
        what(&*watch);
    }
}

/// Announces that this thread is about to wait for a lock. [`hold`] does it for you. This is for
/// locks that no guard gives back. `lock` is anything that no other lock has at the same time,
/// such as its address.
pub fn wanted(lock: usize, name: &str, shared: bool) {
    tell(|watch| watch.wanted(lock, name, shared));
}

/// Announces that this thread is about to try to take a lock without waiting.
pub fn trying(lock: usize, name: &str, shared: bool) {
    tell(|watch| watch.trying(lock, name, shared));
}

/// Announces how the attempt ended.
pub fn tried(lock: usize, name: &str, shared: bool, taken: bool) {
    tell(|watch| watch.tried(lock, name, shared, taken));
}

/// Announces that this thread has given a lock back.
pub fn released(lock: usize) {
    tell(|watch| watch.released(lock));
}

/// The guard of a lock that was announced. Gives the lock back when it is dropped, and
/// announces that.
#[derive(Debug)]
pub struct Held<G> {
    /// None only while it is dropped.
    guard: Option<G>,
    _announced: Announced,
}

/// Announces the end when it is dropped, also if taking the lock panics.
#[derive(Debug)]
struct Announced(usize);

impl Drop for Announced {
    fn drop(&mut self) {
        released(self.0);
    }
}

impl<G> Drop for Held<G> {
    fn drop(&mut self) {
        // Fields are dropped after this, so the announcement comes after the real thing.
        self.guard = None;
    }
}

impl<G: Deref> Deref for Held<G> {
    type Target = G::Target;

    fn deref(&self) -> &G::Target {
        self.guard.as_ref().expect("only empty while it is dropped")
    }
}

impl<G: DerefMut> DerefMut for Held<G> {
    fn deref_mut(&mut self) -> &mut G::Target {
        self.guard.as_mut().expect("only empty while it is dropped")
    }
}

fn address<L: ?Sized>(lock: &L) -> usize {
    std::ptr::from_ref(lock).cast::<()>() as usize
}

fn take<G>(lock: usize, name: &str, shared: bool, take: impl FnOnce() -> G) -> Held<G> {
    wanted(lock, name, shared);
    let announced = Announced(lock);
    Held {
        guard: Some(take()),
        _announced: announced,
    }
}

fn attempt<G>(
    lock: usize,
    name: &str,
    shared: bool,
    take: impl FnOnce() -> Option<G>,
) -> Option<Held<G>> {
    trying(lock, name, shared);
    let guard = take();
    tried(lock, name, shared, guard.is_some());
    guard.map(|guard| Held {
        guard: Some(guard),
        _announced: Announced(lock),
    })
}

/// Takes `lock` with `take`, and announces it before and, when the guard is dropped, after.
pub fn hold<L: ?Sized, G>(name: &str, lock: &L, take_it: impl FnOnce() -> G) -> Held<G> {
    take(address(lock), name, false, take_it)
}

/// The same for a lock that several threads can have at the same time, if all of them share it.
pub fn share<L: ?Sized, G>(name: &str, lock: &L, take_it: impl FnOnce() -> G) -> Held<G> {
    take(address(lock), name, true, take_it)
}

/// Announces an attempt to take `lock` that does not wait. `take` returns None if somebody
/// else has the lock.
pub fn try_hold<L: ?Sized, G>(
    name: &str,
    lock: &L,
    take_it: impl FnOnce() -> Option<G>,
) -> Option<Held<G>> {
    attempt(address(lock), name, false, take_it)
}

/// The same for a lock that several threads can share.
pub fn try_share<L: ?Sized, G>(
    name: &str,
    lock: &L,
    take_it: impl FnOnce() -> Option<G>,
) -> Option<Held<G>> {
    attempt(address(lock), name, true, take_it)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Mutex, RwLock};

    #[derive(Default)]
    struct Notes(Mutex<Vec<String>>);

    impl Notes {
        fn add(&self, note: String) {
            self.0.lock().unwrap().push(note);
        }
    }

    impl Watch for Notes {
        fn wanted(&self, _: usize, name: &str, shared: bool) {
            self.add(format!("wants {name} {shared}"));
        }
        fn trying(&self, _: usize, name: &str, _: bool) {
            self.add(format!("tries {name}"));
        }
        fn tried(&self, _: usize, name: &str, _: bool, taken: bool) {
            self.add(format!("tried {name} {taken}"));
        }
        fn released(&self, _: usize) {
            self.add("released".to_owned());
        }
    }

    fn heard(run: impl FnOnce()) -> Vec<String> {
        let notes = Arc::new(Notes::default());
        let watching = watch(notes.clone());
        watched_by(watching.id());
        run();
        watched_by(0);
        notes.0.lock().unwrap().clone()
    }

    #[test]
    fn a_lock_is_announced_before_and_after() {
        let lock = Mutex::new(1);
        let shared = RwLock::new(2);
        let run = || {
            let mut one = hold("one", &lock, || lock.lock().unwrap());
            *one += 1;
            let two = share("two", &shared, || shared.read().unwrap());
            assert!(try_hold("one", &lock, || lock.try_lock().ok()).is_none());
            drop(one);
            assert_eq!(*two, 2);
            drop(two);
            let again = try_hold("one", &lock, || lock.try_lock().ok()).unwrap();
            assert_eq!(*again, 2);
        };
        let expected = [
            "wants one false",
            "wants two true",
            "tries one",
            "tried one false",
            "released",
            "released",
            "tries one",
            "tried one true",
            "released",
        ];
        assert_eq!(heard(run), expected);
        *lock.lock().unwrap() = 1;
        // Without a run, it is only a lock.
        run();
    }

    #[test]
    fn a_lock_that_is_not_taken_because_of_a_panic_is_given_back() {
        let lock = Mutex::new(());
        let taking = || hold("one", &lock, || -> u32 { panic!("poisoned") });
        let run = || assert!(catch_unwind(AssertUnwindSafe(taking)).is_err());
        assert_eq!(heard(run), ["wants one false", "released"]);
    }
}
