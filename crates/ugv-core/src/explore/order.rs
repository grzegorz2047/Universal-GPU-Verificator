//! Names for the places where a decision is made, and for what can be decided.

use crate::Nanos;
use std::fmt;
use std::sync::Arc;
use ugv_trace::QueueId;

/// The names of the calls of [`Backend`](crate::Backend) that are places.
pub const CALLS: [&str; 11] = [
    "create_heap",
    "destroy_heap",
    "place",
    "unplace",
    "submit",
    "signal",
    "wait",
    "queue_wait",
    "completed",
    "copy_zeros",
    "free_memory",
];

/// Where in the code a thread is when somebody has to decide who goes on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    /// Before the call begins.
    Begins,
    /// The call is over, and the thread has nothing to do now.
    Ended,
    /// A named point.
    Point(Arc<str>),
    /// Before a call of the backend.
    Call(&'static str),
    /// Before it takes a lock, or waits for it.
    Lock(Arc<str>),
    /// Before it tries to take a lock.
    TryLock(Arc<str>),
    /// It waits for a fence of this queue.
    Waits(QueueId),
    /// It sleeps.
    Sleeps,
    /// Which fence it finds when it asks this queue.
    Fence(QueueId),
    /// No thread. The clock has moved on to this time.
    Time(Nanos),
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Begins => write!(f, "begins"),
            Self::Ended => write!(f, "ended"),
            Self::Point(name) => write!(f, "point {name}"),
            Self::Call(name) => write!(f, "call {name}"),
            Self::Lock(name) => write!(f, "lock {name}"),
            Self::TryLock(name) => write!(f, "try-lock {name}"),
            Self::Waits(queue) => write!(f, "waits q{}", queue.0),
            Self::Sleeps => write!(f, "sleeps"),
            Self::Fence(queue) => write!(f, "fence q{}", queue.0),
            Self::Time(at) => write!(f, "time {at}"),
        }
    }
}

/// A place that can be found again in another run, also if the code was changed elsewhere.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Spot {
    /// The number of the thread. None if the clock has moved.
    pub thread: Option<usize>,
    /// The sequence number of the input that the thread handles, or a maintenance step.
    pub seq: Option<u64>,
    /// The place.
    pub place: Place,
    /// How often the thread has come to this place during this input, from 1.
    pub nth: u32,
}

/// What can be decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Pick {
    /// This thread goes on.
    Go(usize),
    /// Nobody goes on until the clock has moved, although somebody could. So a call is held up
    /// into the next frame.
    Time,
    /// So many signals have passed earlier than recorded.
    Fences(usize),
}

/// How far an order is from one without any interference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cost {
    /// Places at which a thread could have gone on, and another one was chosen.
    pub switches: u32,
    /// Places at which a fence was found further than recorded.
    pub fences: u32,
    /// Calls that were held up into the next frame. Each needs a switch, too.
    pub held: u32,
}

impl std::ops::Add for Cost {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            switches: self.switches + other.switches,
            fences: self.fences + other.fences,
            held: self.held + other.held,
        }
    }
}

/// A place at which there was more than one possibility.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// Where.
    pub spot: Spot,
    /// What could be decided. The first one is what happens if nothing interferes.
    pub options: Vec<Pick>,
    /// The first option is the thread that has come here. Any other one is a switch.
    pub current: bool,
    /// These threads are about to try a lock again that they did not get before, and that somebody
    /// still has, or to take one again that somebody else tries to get. So others go first, and that
    /// is no switch. But choosing one of these counts as one, or loops would give orders without
    /// end.
    pub again: Vec<usize>,
    /// The frame of the oldest call that is open, or the present one if none is.
    pub window: usize,
    /// Which option was taken.
    pub taken: usize,
}

impl Choice {
    /// What it costs to take an option.
    pub fn cost(&self, option: usize) -> Cost {
        let mut cost = Cost::default();
        if option == 0 {
            return cost;
        }
        match self.options[option] {
            Pick::Fences(_) => cost.fences = 1,
            Pick::Go(thread) => {
                cost.switches = u32::from(self.current || self.again.contains(&thread));
            }
            Pick::Time => {
                cost.switches = u32::from(self.current);
                cost.held = 1;
            }
        }
        cost
    }

    /// What was decided.
    pub fn pick(&self) -> Pick {
        self.options[self.taken]
    }
}

/// What a whole order costs.
pub fn cost(trail: &[Choice]) -> Cost {
    let costs = trail.iter().map(|c| c.cost(c.taken));
    costs.fold(Cost::default(), |a, b| a + b)
}

/// Decides. The answer is the number of an option.
pub trait Chooser: Send {
    /// Decides at one place. The first option is the one without interference.
    fn choose(&mut self, choice: &Choice) -> usize;
}

impl<F: FnMut(&Choice) -> usize + Send> Chooser for F {
    fn choose(&mut self, choice: &Choice) -> usize {
        self(choice)
    }
}
