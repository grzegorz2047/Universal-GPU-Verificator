use std::sync::atomic::{AtomicU64, Ordering};

/// Nanoseconds since some fixed moment.
pub type Nanos = u64;

/// The time, as the code under test sees it.
pub trait Clock: Send + Sync {
    /// The current time. Never goes back.
    fn now(&self) -> Nanos;

    /// Returns once `now()` is at least `deadline`.
    fn sleep_until(&self, deadline: Nanos);
}

/// A clock that only moves when told to. Sleeping moves it at once.
#[derive(Debug, Default)]
pub struct VirtualClock(AtomicU64);

impl VirtualClock {
    /// A clock that shows 0.
    pub fn new() -> Self {
        Self::default()
    }

    /// Moves the clock forward to `to`. Does nothing if it is already past that.
    pub fn advance_to(&self, to: Nanos) {
        self.0.fetch_max(to, Ordering::SeqCst);
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Nanos {
        self.0.load(Ordering::SeqCst)
    }

    fn sleep_until(&self, deadline: Nanos) {
        self.advance_to(deadline);
    }
}
