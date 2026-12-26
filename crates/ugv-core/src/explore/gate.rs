//! The scheduler. Real threads, of which only one goes on at a time.

use super::order::{Choice, Chooser, Pick, Place, Spot};
use super::plan::Plan;
use crate::locks::{Watch, Watching};
use crate::replay::panic_message;
use crate::{
    Backend, BackendError, Clock, FakeBackend, Journal, Nanos, Observed, OutcomeSink, Placement,
    PlacementId, Stage, Subject, SyncHook, VirtualClock, Work,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;
use ugv_trace::{HeapId, Input, Outcome, PoolId, QueueId, Snapshot};

/// So many places in one call mean that it goes round in circles.
const ENDLESS: u32 = 100_000;

/// How the threads came to their end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// All calls returned.
    Finished,
    /// Some threads wait for each other.
    Deadlock(Vec<Blocked>),
    /// The code panicked.
    Panicked {
        /// The thread. None if it was while the harness was alone with the code again.
        thread: Option<usize>,
        /// The task.
        task: Option<usize>,
        /// The message.
        message: String,
    },
}

/// A thread that cannot go on any more, or that holds what others need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    /// The thread.
    pub thread: usize,
    /// What it is doing. None if its call is over.
    pub task: Option<usize>,
    /// The locks that it holds.
    pub holds: Vec<Arc<str>>,
    /// The lock that it wants.
    pub wants: Option<Arc<str>>,
}

/// Something that happened, for the report.
#[derive(Clone, Debug)]
pub struct Step {
    /// The thread. None for the harness and the clock.
    pub thread: Option<usize>,
    /// The task that the thread was busy with.
    pub task: Option<usize>,
    /// What.
    pub what: Did,
}

/// See [`Step`].
#[derive(Clone, Debug)]
pub enum Did {
    /// Something that observers see.
    Event(Observed),
    /// Has a lock now.
    Takes(Arc<str>),
    /// Wants a lock that somebody else has.
    Waits(Arc<str>),
    /// Has tried to take a lock.
    Tried(Arc<str>, bool),
    /// Has given a lock back.
    Gives(Arc<str>),
    /// Another thread was chosen, although this one could go on.
    HeldUp(Place),
    /// Goes on after that.
    GoesOn,
    /// The GPU has got so many signals further than recorded.
    Early(QueueId, usize),
    /// The clock shows this now.
    Time(Nanos),
}

/// Where a thread is while it does not run.
#[derive(Clone, Debug, PartialEq, Eq)]
enum At {
    /// Before a task.
    Begins(usize),
    /// Somewhere where it could go on.
    Here,
    Wants(usize, bool),
    /// About to try a lock again after it did not get it.
    Again(usize, bool),
    Waits(QueueId, u64),
    Sleeps(Nanos),
    /// After its last call, while another one is still ending.
    Leaves,
    Done,
}

struct Thread {
    at: At,
    /// The call that it is in.
    task: Option<usize>,
    /// How often it was where during this call.
    visits: BTreeMap<Place, u32>,
    places: u32,
    /// Another one was chosen, although it could go on.
    held_up: bool,
    /// It has come to a place since the call began.
    moved: bool,
    /// Locks that it tried to take in this call and did not get.
    missed: BTreeSet<usize>,
    /// Locks that it gave back so that others can have them, with these other threads. They go first,
    /// until they have got it.
    owes: BTreeMap<usize, BTreeSet<usize>>,
    /// The lock that it is about to take or to try.
    next_lock: Option<usize>,
    /// When it had its last turn.
    went: u64,
    /// All its calls are over, and it runs destructors. Windows holds a lock of its own meanwhile,
    /// which other threads need to begin and to end. So nobody else is chosen, unless it has to
    /// wait.
    ends: bool,
    last: Place,
}

struct Lock {
    address: usize,
    name: Arc<str>,
    thread: usize,
    shared: bool,
    /// The thread has tried to take another one since, and did not get it.
    in_vain: bool,
}

/// Which lock a call wants first, by the name of the lock.
pub(super) type FirstLock = Option<(Arc<str>, bool)>;

pub(super) struct State {
    /// The threads take turns. Otherwise the harness is alone with the code.
    scheduled: bool,
    threads: Vec<Thread>,
    turn: Option<usize>,
    /// Counts what happens, to notice if nothing does.
    pulse: u64,
    locks: Vec<Lock>,
    done: Vec<bool>,
    /// The last work of each submission.
    points: BTreeMap<usize, u64>,
    chooser: Box<dyn Chooser>,
    pub trail: Vec<Choice>,
    /// For each task, which lock it wants before anything else.
    pub first: Vec<FirstLock>,
    /// The locks with each name, by address.
    pub names: BTreeMap<Arc<str>, Vec<usize>>,
    /// Pairs of tasks that were open at the same time. The first one began earlier.
    pub overlaps: Vec<(usize, usize)>,
    /// How many of these did not hold a lock while they reported and another call was open.
    pub unlocked: BTreeMap<&'static str, u64>,
    pub places: u64,
    /// See [`Ran::left_out`](super::Ran::left_out).
    pub left_out: u64,
    streamed: u64,
    frame_seen: usize,
    end: Option<Result<End, String>>,
}

pub(super) struct Gate {
    pub plan: Arc<Plan>,
    pub clock: Arc<VirtualClock>,
    pub gpu: Arc<FakeBackend>,
    pub journal: Arc<Journal>,
    pub state: Mutex<State>,
    turns: Vec<Condvar>,
    over: Condvar,
    /// The code under test knows the gate, too, so this has to be taken out at the end.
    pub subject: Mutex<Option<Arc<dyn Subject>>>,
    /// All locks are announced.
    pub announces: OnceLock<bool>,
    /// What each task wants first, from an earlier run. Only of locks whose name no other one
    /// has, and only if the code says that it begins with a lock.
    hints: Arc<Vec<FirstLock>>,
    /// Fences can be later than recorded.
    late: bool,
    pub log: Option<Arc<Mutex<Vec<Step>>>>,
    /// See [`RunConfig`](super::RunConfig).
    patience: Duration,
}

thread_local! {
    /// The run and the number of the thread in it.
    static SELF: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    /// The task that this thread is busy with.
    static TASK: Cell<Option<usize>> = const { Cell::new(None) };
}

/// The thread on which this happens and its task, if it belongs to a plan.
pub(super) fn here() -> (Option<usize>, Option<usize>) {
    (SELF.get().map(|(_, me)| me), TASK.get())
}

#[allow(
    clippy::disallowed_methods,
    reason = "nothing waits for this, and `thread::park` panics in destructors that the system \
              calls after those of Rust"
)]
fn park() -> ! {
    // The code under test may be written in another language, so its stack cannot be
    // unwound. It stays as it is until the process ends.
    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}

impl Gate {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        plan: Arc<Plan>,
        clock: Arc<VirtualClock>,
        gpu: Arc<FakeBackend>,
        journal: Arc<Journal>,
        chooser: Box<dyn Chooser>,
        hints: Arc<Vec<FirstLock>>,
        late: bool,
        log: Option<Arc<Mutex<Vec<Step>>>>,
        patience: Duration,
    ) -> Self {
        let thread = |(_, tasks): &(String, Vec<usize>)| Thread {
            at: tasks.first().map_or(At::Done, |t| At::Begins(*t)),
            task: None,
            visits: BTreeMap::new(),
            places: 0,
            held_up: false,
            moved: false,
            missed: BTreeSet::new(),
            owes: BTreeMap::new(),
            next_lock: None,
            went: 0,
            ends: false,
            last: Place::Begins,
        };
        let state = State {
            scheduled: false,
            threads: plan.threads.iter().map(thread).collect(),
            turn: None,
            pulse: 0,
            locks: Vec::new(),
            done: vec![false; plan.tasks.len()],
            points: BTreeMap::new(),
            chooser,
            trail: Vec::new(),
            first: vec![None; plan.tasks.len()],
            names: BTreeMap::new(),
            overlaps: Vec::new(),
            unlocked: BTreeMap::new(),
            places: 0,
            left_out: 0,
            streamed: 0,
            frame_seen: 0,
            end: None,
        };
        Self {
            turns: plan.threads.iter().map(|_| Condvar::new()).collect(),
            plan,
            clock,
            gpu,
            journal,
            state: Mutex::new(state),
            over: Condvar::new(),
            subject: Mutex::default(),
            announces: OnceLock::new(),
            hints,
            late,
            log,
            patience,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn subject(&self) -> Option<Arc<dyn Subject>> {
        let subject = self.subject.lock();
        subject.unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn announces(&self) -> bool {
        self.announces.get().copied().unwrap_or(false)
    }

    fn address(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

    /// The number of this thread, if the plan has it.
    fn me(&self) -> Option<usize> {
        let (gate, me) = SELF.get()?;
        (gate == self.address()).then_some(me)
    }

    pub fn note(&self, thread: Option<usize>, task: Option<usize>, what: Did) {
        if let Some(log) = &self.log {
            let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
            log.push(Step { thread, task, what });
        }
    }

    /// Ends the run. The threads stay where they are.
    fn stop(&self, s: &mut State, end: Result<End, String>) {
        s.end.get_or_insert(end);
        s.turn = None;
        self.over.notify_all();
    }

    /// The thread of the plan on which this happens. None if the harness is alone with the
    /// code.
    ///
    /// A thread that the scheduler does not know would make the run depend on chance. So the
    /// run ends, and this does not return.
    fn enter(&self, what: &str) -> Option<usize> {
        let me = self.me();
        let mut s = self.lock();
        if !s.scheduled {
            return None;
        }
        if me.is_none() {
            let message = format!(
                "the code under test called {what} on a thread that it has started itself; the \
                 scheduler does not know that thread, so the order cannot be decided"
            );
            self.stop(&mut s, Err(message));
        }
        if s.end.is_some() {
            drop(s);
            park();
        }
        me
    }

    // ---- Who can go on ----

    fn free(s: &State, address: usize, shared: bool) -> bool {
        let mut held = s.locks.iter().filter(|l| l.address == address);
        held.all(|l| shared && l.shared)
    }

    /// The call would only wait for a lock that somebody else has. So its beginning is no
    /// choice.
    fn only_waits(&self, s: &State, thread: usize, task: usize) -> bool {
        let Some(Some((name, shared))) = self.hints.get(task) else {
            return false;
        };
        if s.names.get(name).is_none_or(|all| all.len() != 1) {
            return false;
        }
        let mut held = s.locks.iter().filter(|l| l.name == *name);
        held.any(|l| l.thread != thread && !(l.shared && *shared))
    }

    fn can(&self, s: &State, thread: usize) -> bool {
        match s.threads[thread].at {
            At::Begins(task) => self.is_due(s, task) && !self.only_waits(s, thread, task),
            At::Here | At::Again(..) => true,
            At::Wants(address, shared) => Self::free(s, address, shared),
            At::Waits(queue, value) => self.gpu.wait_ends(queue, value).is_none(),
            At::Sleeps(until) => self.clock.now() >= until,
            At::Leaves => !s.threads.iter().any(|t| t.ends),
            At::Done => false,
        }
    }

    /// It could only fail once more to get a lock.
    fn is_in_vain(s: &State, thread: usize) -> bool {
        match s.threads[thread].at {
            At::Again(address, shared) => !Self::free(s, address, shared),
            _ => false,
        }
    }

    /// It would take a lock that it has just given back, although another one tries to get it or
    /// waits for it. If it did that each time, nobody would ever come further: that is how threads
    /// that take two locks in another order, and let go of the first one if they do not get the
    /// second, stay out of a deadlock.
    fn is_too_soon(s: &State, thread: usize) -> bool {
        let own = &s.threads[thread];
        let Some((lock, others)) = own.next_lock.and_then(|l| own.owes.get_key_value(&l)) else {
            return false;
        };
        let wants = |other: &usize| match &s.threads[*other].at {
            At::Again(address, _) | At::Wants(address, _) => address == lock,
            _ => false,
        };
        others.iter().any(wants)
    }

    /// It should let others go first: it would only fail again, or take back what they wait for.
    fn is_last(s: &State, thread: usize) -> bool {
        Self::is_in_vain(s, thread) || Self::is_too_soon(s, thread)
    }

    /// It is ending and can go on, so there is nothing to choose.
    fn just_ends(&self, s: &State, thread: usize) -> bool {
        s.threads[thread].ends && self.can(s, thread) && !Self::is_last(s, thread)
    }

    fn is_due(&self, s: &State, task: usize) -> bool {
        self.plan.tasks[task].input.at_ns <= self.clock.now() && self.ready(s, task)
    }

    /// Everything that comes before the task is over.
    fn ready(&self, s: &State, task: usize) -> bool {
        self.plan.tasks[task].after.iter().all(|t| s.done[*t])
    }

    /// The next time at which something can happen, and whether another thread than those that
    /// can go on now could do anything then.
    fn next_time(&self, s: &State) -> Option<(Nanos, bool)> {
        let now = self.clock.now();
        let times = s.threads.iter().filter_map(|t| match t.at {
            At::Begins(task) => {
                let at = self.plan.tasks[task].input.at_ns;
                (at > now).then(|| (at, self.ready(s, task)))
            }
            At::Waits(queue, value) => Some((self.gpu.wait_ends(queue, value)?, true)),
            At::Sleeps(until) => (until > now).then_some((until, true)),
            _ => None,
        });
        let times: Vec<_> = times.collect();
        let next = times.iter().map(|(at, _)| *at).min()?;
        Some((next, times.contains(&(next, true))))
    }

    /// The frame that has begun at this time.
    fn frame_at(&self, at: Nanos) -> usize {
        let tasks = &self.plan.tasks;
        let begun = tasks.partition_point(|t| t.input.at_ns <= at);
        begun.checked_sub(1).map_or(0, |last| tasks[last].frame)
    }

    /// The threads that wait for each other, or for one that will never give its lock back.
    fn deadlock(&self, s: &State) -> Option<Vec<Blocked>> {
        let threads = 0..s.threads.len();
        let mut stuck: Vec<bool> = s.threads.iter().map(|t| t.at == At::Done).collect();
        let wants = |t: usize| match s.threads[t].at {
            At::Wants(address, shared) => Some((address, shared)),
            _ => None,
        };
        let mut blocked: Vec<bool> = threads.clone().map(|t| wants(t).is_some()).collect();
        // Whoever waits only for those that go on will go on, too.
        loop {
            let goes_on = threads.clone().find(|&t| {
                let Some((address, shared)) = wants(t).filter(|_| blocked[t]) else {
                    return false;
                };
                let holders = s.locks.iter().filter(|l| l.address == address);
                let mut against = holders.filter(|l| !(shared && l.shared));
                against.all(|l| !blocked[l.thread] && !stuck[l.thread])
            });
            match goes_on {
                Some(t) => blocked[t] = false,
                None => break,
            }
        }
        if !blocked.contains(&true) {
            return None;
        }
        // Of those that are done, only the ones that hold something matter.
        for t in threads.clone() {
            stuck[t] &= s.locks.iter().any(|l| l.thread == t);
        }
        // Whoever only waits behind the others has no part in it.
        let mut involved: BTreeSet<usize> = threads.filter(|t| blocked[*t] || stuck[*t]).collect();
        loop {
            let needed = |t: usize| {
                involved
                    .iter()
                    .filter_map(|other| wants(*other))
                    .any(|(address, shared)| {
                        let mut own = s.locks.iter().filter(|l| l.thread == t);
                        own.any(|l| l.address == address && !(shared && l.shared))
                    })
            };
            // The last one that waits for a lock which nobody will give back stays.
            let waiting = involved.iter().filter(|t| blocked[**t]).count();
            let behind = involved.iter().copied().filter(|t| !needed(*t));
            match behind.filter(|t| waiting > 1 || !blocked[*t]).max() {
                Some(t) => involved.remove(&t),
                None => break,
            };
        }
        Some(involved.iter().map(|t| Self::blocked(s, *t)).collect())
    }

    fn blocked(s: &State, thread: usize) -> Blocked {
        let name = |address| {
            let all = s.names.iter();
            let mut all = all.filter(|(_, a)| a.contains(&address));
            all.next().map(|(name, _)| name.clone())
        };
        let own = s.locks.iter().filter(|l| l.thread == thread);
        Blocked {
            thread,
            task: s.threads[thread].task,
            holds: own.map(|l| l.name.clone()).collect(),
            wants: match s.threads[thread].at {
                At::Wants(address, _) => name(address),
                _ => None,
            },
        }
    }

    // ---- Deciding ----

    fn ask(
        &self,
        s: &mut State,
        spot: Spot,
        options: Vec<Pick>,
        current: bool,
        again: Vec<usize>,
    ) -> Pick {
        let open = s.threads.iter().filter_map(|t| t.task);
        let window = open.map(|t| self.plan.tasks[t].frame).min();
        let mut choice = Choice {
            spot,
            options,
            current,
            again,
            window: window.unwrap_or_else(|| self.frame_at(self.clock.now())),
            taken: 0,
        };
        let taken = s.chooser.choose(&choice);
        choice.taken = taken.min(choice.options.len() - 1);
        let pick = choice.pick();
        s.trail.push(choice);
        pick
    }

    /// Finds out who goes on. `spot` tells where the last thread has come to, and `current` is
    /// its number if it could go on.
    fn decide<'a>(
        &'a self,
        mut s: MutexGuard<'a, State>,
        mut spot: Spot,
        came: Option<usize>,
    ) -> MutexGuard<'a, State> {
        let mut current = came;
        loop {
            if s.end.is_some() {
                return s;
            }
            if let Some(blocked) = self.deadlock(&s) {
                self.stop(&mut s, Ok(End::Deadlock(blocked)));
                return s;
            }
            let all = 0..s.threads.len();
            let mut on: Vec<usize> = all.filter(|t| self.can(&s, *t)).collect();
            let next = self.next_time(&s);
            let in_vain = on.iter().all(|t| Self::is_in_vain(&s, *t));
            if on.is_empty() || (in_vain && next.is_some()) {
                let Some((at, _)) = next else {
                    let end = if s.locks.is_empty() && s.threads.iter().all(|t| t.at == At::Done) {
                        Ok(End::Finished)
                    } else {
                        // Somebody has not given a lock back.
                        let all = (0..s.threads.len()).map(|t| Self::blocked(&s, t));
                        let involved = all.filter(|b| b.wants.is_some() || !b.holds.is_empty());
                        Ok(End::Deadlock(involved.collect()))
                    };
                    self.stop(&mut s, end);
                    return s;
                };
                s = self.look_at_the_books(s);
                self.move_clock(&s, at);
                spot = Spot {
                    thread: None,
                    seq: None,
                    place: Place::Time(at),
                    nth: 1,
                };
                current = None;
                continue;
            }
            if let Some(me) = on.iter().copied().find(|t| self.just_ends(&s, *t)) {
                s.turn = Some(me);
                s.pulse += 1;
                self.turns[me].notify_all();
                return s;
            }
            let position = |t: &usize| match s.threads[*t].at {
                At::Begins(task) => task,
                _ => s.threads[*t].task.unwrap_or(0),
            };
            on.sort_by_key(position);
            let left_out = |(t, thread): (usize, &Thread)| match thread.at {
                At::Begins(task) => self.is_due(&s, task) && self.only_waits(&s, t, task),
                _ => false,
            };
            let left_out = s.threads.iter().enumerate().any(left_out);
            s.left_out += u64::from(left_out);
            // These take turns. One of them can be the only one that gets the others any further, so
            // it must not wait for ever.
            let is_last = |t: &usize| Self::is_last(&s, *t);
            on.sort_by_key(|t| is_last(t).then(|| s.threads[*t].went));
            let last: Vec<usize> = on.iter().copied().filter(is_last).collect();
            let could = current.filter(|t| on.contains(t) && !last.contains(t));
            if let Some(me) = could {
                on.retain(|t| *t != me);
                on.insert(0, me);
            }
            let mut options: Vec<Pick> = on.iter().map(|t| Pick::Go(*t)).collect();
            if let Some((at, true)) = next
                && on.iter().all(|t| s.threads[*t].task.is_some())
            {
                let open = s.threads.iter().filter_map(|t| t.task);
                let oldest = open.map(|t| self.plan.tasks[t].frame).min();
                if oldest.is_some_and(|oldest| self.frame_at(at) <= oldest + 1) {
                    options.push(Pick::Time);
                }
            }
            let pick = if options.len() == 1 {
                options[0]
            } else {
                self.ask(&mut s, spot.clone(), options, could.is_some(), last)
            };
            if let Some(me) = could.filter(|me| pick != Pick::Go(*me))
                && !s.threads[me].held_up
                && let Some(task) = s.threads[me].task
            {
                s.threads[me].held_up = true;
                self.note(Some(me), Some(task), Did::HeldUp(spot.place.clone()));
            }
            match pick {
                Pick::Go(thread) => {
                    s.turn = Some(thread);
                    s.pulse += 1;
                    s.threads[thread].went = s.pulse;
                    self.turns[thread].notify_all();
                    return s;
                }
                _ => {
                    if let Some((at, _)) = next {
                        self.move_clock(&s, at);
                        spot = Spot {
                            thread: None,
                            seq: None,
                            place: Place::Time(at),
                            nth: 1,
                        };
                    }
                    current = None;
                }
            }
        }
    }

    fn move_clock(&self, _: &State, to: Nanos) {
        // The GPU first, so that its events carry their own times.
        self.gpu.run_until(to);
        self.clock.advance_to(to);
        self.note(None, None, Did::Time(to));
    }

    /// Asks the code for its figures once in each frame, if no call is open.
    fn look_at_the_books<'a>(&'a self, mut s: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        let frame = self.frame_at(self.clock.now()) + 1;
        if s.frame_seen >= frame || s.threads.iter().any(|t| t.task.is_some()) {
            return s;
        }
        s.frame_seen = frame;
        s.scheduled = false;
        let streamed = s.streamed;
        drop(s);
        // This can be on a thread of the harness, where nobody else would notice a panic.
        let look = catch_unwind(AssertUnwindSafe(|| self.snapshot(streamed)));
        if let Err(panic) = look {
            self.panicked(panic_message(&*panic));
        }
        let mut s = self.lock();
        s.scheduled = true;
        s
    }

    pub fn snapshot_again(&self) {
        let streamed = self.lock().streamed;
        self.snapshot(streamed);
    }

    fn snapshot(&self, streamed_bytes: u64) {
        if let Some(subject) = self.subject() {
            let memory = subject.memory();
            self.journal.report(Outcome::Snapshot(Snapshot {
                streamed_bytes,
                heap_bytes: memory.heap_bytes,
                dead_bytes: memory.dead_bytes,
                free_bytes: memory.free_bytes,
            }));
        }
    }

    /// The thread `me` has come to a place. Returns when it is its turn.
    fn come(&self, me: usize, at: At, place: Place) {
        let mut s = self.lock();
        s.pulse += 1;
        s.places += 1;
        let thread = &mut s.threads[me];
        thread.at = at;
        thread.places += 1;
        if thread.places > ENDLESS {
            let message = format!("has come to {ENDLESS} places during one call");
            let message = self.describe(&s, &format!("{} {message}", self.name(me)));
            self.stop(&mut s, Err(message));
        }
        if s.end.is_none() && self.just_ends(&s, me) {
            s.threads[me].next_lock = None;
            return;
        }
        let spot = self.spot(&mut s, me, place);
        s = self.decide(s, spot, Some(me));
        while s.turn != Some(me) {
            if s.end.is_some() {
                drop(s);
                park();
            }
            let wait = self.turns[me].wait(s);
            s = wait.unwrap_or_else(PoisonError::into_inner);
        }
        s.threads[me].next_lock = None;
        if std::mem::take(&mut s.threads[me].held_up) {
            self.note(Some(me), s.threads[me].task, Did::GoesOn);
        }
    }

    fn spot(&self, s: &mut State, me: usize, place: Place) -> Spot {
        let thread = &mut s.threads[me];
        let nth = thread.visits.entry(place.clone()).or_default();
        *nth += 1;
        thread.last = place.clone();
        let nth = *nth;
        let task = match (&thread.at, &place) {
            (At::Begins(next), Place::Begins) => Some(*next),
            _ => thread.task,
        };
        Spot {
            thread: Some(me),
            seq: task.map(|t| self.plan.tasks[t].input.seq),
            place,
            nth,
        }
    }

    fn name(&self, thread: usize) -> &str {
        &self.plan.threads[thread].0
    }

    /// A message about something that is wrong, with where everybody is.
    fn describe(&self, s: &State, what: &str) -> String {
        let mut text = what.to_owned();
        for (i, t) in s.threads.iter().enumerate() {
            if t.task.is_none() && s.locks.iter().all(|l| l.thread != i) {
                continue;
            }
            let task = t.task.map(|t| self.plan.tasks[t].input);
            let task = task.map_or("no call".to_owned(), |r| {
                format!("the call for sequence {}", r.seq)
            });
            let names: Vec<_> = s.locks.iter().filter(|l| l.thread == i).collect();
            let names: Vec<_> = names.iter().map(|l| format!("`{}`", l.name)).collect();
            let names = if names.is_empty() {
                "no lock".to_owned()
            } else {
                names.join(", ")
            };
            text += &format!(
                "\n  {}: in {task}, last seen at `{}`, holds {names}",
                self.name(i),
                t.last
            );
        }
        text
    }

    /// Lets the threads run until all calls are over, or something ends them before.
    pub fn conduct(&self) -> Result<End, String> {
        let mut s = self.lock();
        s.scheduled = true;
        let now = self.clock.now();
        let spot = Spot {
            thread: None,
            seq: None,
            place: Place::Time(now),
            nth: 1,
        };
        s = self.decide(s, spot, None);
        let mut pulse = s.pulse;
        loop {
            if let Some(end) = s.end.clone() {
                if end == Ok(End::Finished) {
                    s.scheduled = false;
                }
                return end;
            }
            let waited = self.over.wait_timeout(s, self.patience);
            let (state, timeout) = waited.unwrap_or_else(PoisonError::into_inner);
            s = state;
            if timeout.timed_out() && s.end.is_none() && s.pulse == pulse {
                let who = s.turn.map_or("nobody", |t| self.name(t)).to_owned();
                let seconds = self.patience.as_secs();
                let why = if self.announces() {
                    "it probably waits for a lock that was not announced"
                } else {
                    "a lock that it needs is probably held at a named point"
                };
                let message = format!(
                    "{who} did not come to another place within {seconds} s; {why}. \
                     The locks that are announced:"
                );
                let message = self.describe(&s, &message);
                self.stop(&mut s, Err(message));
            }
            pulse = s.pulse;
        }
    }

    // ---- The threads ----

    /// Hears of the locks of the thread `me`, if the code announces them.
    pub fn watch(self: &Arc<Self>, me: usize) -> Option<Watching> {
        let gate = self.clone();
        let watch = || crate::locks::watch(Arc::new(Announced { gate, me }));
        self.announces().then(watch)
    }

    /// What the thread `me` does.
    pub fn work(&self, me: usize) {
        SELF.set(Some((self.address(), me)));
        let tasks = &self.plan.threads[me].1;
        for (i, &task) in tasks.iter().enumerate() {
            if i == 0 {
                self.wait_for_the_first_turn(me);
            }
            self.make_the_call(me, task);
            let next = tasks.get(i + 1);
            let at = next.map_or(At::Done, |t| At::Begins(*t));
            if at == At::Done {
                break;
            }
            self.after_a_call(me, at);
        }
        self.leave(me);
    }

    /// The last call of the thread `me` is over, and its destructors come next. Only one thread at a
    /// time does that.
    fn leave(&self, me: usize) {
        let mut s = self.lock();
        s.threads[me].at = At::Leaves;
        if !self.can(&s, me) {
            let spot = self.spot(&mut s, me, Place::Ended);
            s = self.decide(s, spot, None);
            while s.turn != Some(me) {
                if s.end.is_some() {
                    drop(s);
                    park();
                }
                let wait = self.turns[me].wait(s);
                s = wait.unwrap_or_else(PoisonError::into_inner);
            }
        }
        s.threads[me].ends = true;
    }

    /// The thread `me` has ended, so another one goes on.
    ///
    /// It cannot say so itself. The code can have variables that belong to a thread, and their
    /// destructors, which can call the backend, run after everything else on it.
    pub fn ended(&self, me: usize) {
        let mut s = self.lock();
        // The spot still names the last call.
        let spot = self.spot(&mut s, me, Place::Ended);
        s.threads[me].at = At::Done;
        s.threads[me].ends = false;
        s.threads[me].task = None;
        drop(self.decide(s, spot, None));
    }

    fn wait_for_the_first_turn(&self, me: usize) {
        let mut s = self.lock();
        while s.turn != Some(me) {
            if s.end.is_some() {
                drop(s);
                park();
            }
            let wait = self.turns[me].wait(s);
            s = wait.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Between two calls. If the next one cannot begin now, this is the end of the last one.
    fn after_a_call(&self, me: usize, at: At) {
        let place = {
            let mut s = self.lock();
            s.threads[me].at = at.clone();
            if self.can(&s, me) {
                s.threads[me].task = None;
                s.threads[me].visits.clear();
                Place::Begins
            } else {
                Place::Ended
            }
        };
        if place == Place::Begins {
            self.come(me, at, place);
            return;
        }
        // The spot still names the call that is over.
        let mut s = self.lock();
        let spot = self.spot(&mut s, me, place);
        s.threads[me].task = None;
        s.pulse += 1;
        s = self.decide(s, spot, None);
        while s.turn != Some(me) {
            if s.end.is_some() {
                drop(s);
                park();
            }
            let wait = self.turns[me].wait(s);
            s = wait.unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn make_the_call(&self, me: usize, index: usize) {
        let task = &self.plan.tasks[index];
        {
            let mut s = self.lock();
            let others: Vec<usize> = s.threads.iter().filter_map(|t| t.task).collect();
            s.overlaps
                .extend(others.iter().map(|other| (*other, index)));
            let thread = &mut s.threads[me];
            thread.task = Some(index);
            thread.at = At::Here;
            thread.visits.clear();
            thread.places = 0;
            thread.moved = false;
            thread.missed.clear();
            if !self.late {
                for before in &task.fences {
                    if let Some(point) = s.points.get(before)
                        && let Input::Submitted { queue, .. } = self.plan.tasks[*before].input.what
                    {
                        self.gpu.pass_until(queue, *point);
                    }
                }
            }
            if let Input::ResourceCreated { desc, .. } = task.input.what {
                s.streamed = s.streamed.saturating_add(desc.bytes);
            }
        }
        let Some(subject) = self.subject() else {
            return;
        };
        self.journal.set_seq(task.input.seq);
        TASK.set(Some(index));
        let what = task.input.what;
        if what == Input::Maintenance {
            self.staged(Stage::Maintain, || subject.maintain());
        } else {
            // As in a replay: what the code submits itself from now on takes as long.
            if let Input::Submitted { queue, .. } = what
                && let Some(done_by) = task.done_by
            {
                let latency = done_by.saturating_sub(task.input.at_ns);
                self.gpu.set_latency(queue, latency);
            }
            self.staged(Stage::Input, || {
                self.journal.add(Observed::Input(what));
                subject.input(&what);
            });
        }
        TASK.set(None);
        self.moved(me, None);
        let mut s = self.lock();
        if let Input::Submitted { queue, .. } = what {
            s.points.insert(index, self.gpu.last_point(queue));
        }
        s.done[index] = true;
    }

    /// Work of a submission that was recorded is over when the recording says so, however late the
    /// call comes. That is not true of other work, which may be submitted meanwhile.
    fn set_done_by(&self, queue: QueueId) {
        let task = TASK.get().map(|t| &self.plan.tasks[t]);
        let recorded = task
            .filter(|t| matches!(t.input.what, Input::Submitted { queue: q, .. } if q == queue));
        self.gpu
            .set_done_by(queue, recorded.and_then(|t| t.done_by));
    }

    pub fn staged(&self, stage: Stage, run: impl FnOnce()) {
        self.journal.add(Observed::Begin(stage));
        run();
        self.journal.add(Observed::End(stage));
    }

    /// The code panicked in a call of this thread. It stays here, like those that are in the middle of
    /// something. Its destructors could need what one of them has, and on Windows, no other thread
    /// could begin meanwhile, also none of the next run.
    pub fn stay_after(&self, message: String) -> ! {
        self.panicked(message);
        park();
    }

    /// The code panicked on this thread.
    pub fn panicked(&self, message: String) {
        let me = self.me();
        let mut s = self.lock();
        let task = me.and_then(|me| s.threads[me].task);
        let end = End::Panicked {
            thread: me,
            task,
            message,
        };
        self.stop(&mut s, Ok(end));
    }

    // ---- Fences ----

    /// `me` is about to ask how far `queue` is, and if `value` is given, to wait for it.
    fn fences(&self, me: usize, queue: QueueId, value: Option<u64>) {
        let pending = self.gpu.pending(queue);
        // Less than what it waits for would make no difference to it.
        let least = value.map_or(0, |value| {
            let still = self.gpu.wait_ends(queue, value).is_some();
            let less = pending.iter().take_while(|v| **v < value).count();
            if still { less } else { pending.len() }
        });
        if least >= pending.len() {
            return;
        }
        let mut s = self.lock();
        let spot = self.spot(&mut s, me, Place::Fence(queue));
        let counts = std::iter::once(0).chain(least + 1..=pending.len());
        let options = counts.map(Pick::Fences).collect();
        let pick = self.ask(&mut s, spot, options, false, Vec::new());
        drop(s);
        if let Pick::Fences(count) = pick
            && count > 0
        {
            self.note(None, None, Did::Early(queue, count));
            self.gpu.pass(queue, count);
        }
    }

    fn call(&self, name: &'static str) -> Option<usize> {
        let me = self.enter(name)?;
        if self.announces() {
            self.moved(me, None);
            self.come(me, At::Here, Place::Call(name));
        }
        Some(me)
    }

    /// Notes which lock a call wants before anything else. None if it comes to another place
    /// first, or to none at all.
    fn moved(&self, me: usize, lock: FirstLock) {
        let mut s = self.lock();
        let thread = &mut s.threads[me];
        if std::mem::replace(&mut thread.moved, true) {
            return;
        }
        let Some(task) = thread.task else {
            return;
        };
        if let Some(Some((name, _))) = self.hints.get(task)
            && self.hints[task] != lock
        {
            let message = format!(
                "the code says that each call begins with a lock, always the same one for the \
                 same input. The call for sequence {} began with `{name}` in one order, but not in \
                 another one",
                self.plan.tasks[task].input.seq
            );
            self.stop(&mut s, Err(message));
        }
        s.first[task] = lock;
    }

    /// Something was reported that has to be in order, but no lock keeps others from being
    /// first.
    fn check_order(&self, me: Option<usize>, what: &'static str) {
        let Some(me) = me.filter(|_| self.announces()) else {
            return;
        };
        let mut s = self.lock();
        let holds = s.locks.iter().any(|l| l.thread == me);
        let others = s.threads.iter().filter(|t| t.task.is_some()).count();
        if !holds && others > 1 {
            *s.unlocked.entry(what).or_default() += 1;
        }
    }
}

/// Hears of the locks of one thread.
struct Announced {
    gate: Arc<Gate>,
    me: usize,
}

impl Announced {
    fn known(&self, s: &mut State, address: usize, name: &str) -> Arc<str> {
        if let Some((name, all)) = s.names.get_key_value(name) {
            let (name, new) = (name.clone(), !all.contains(&address));
            if new && let Some(all) = s.names.get_mut(&name) {
                all.push(address);
            }
            return name;
        }
        let name: Arc<str> = name.into();
        s.names.insert(name.clone(), vec![address]);
        name
    }

    /// None if the harness is alone with the code.
    fn scheduled(&self) -> Option<MutexGuard<'_, State>> {
        let s = self.gate.lock();
        if s.end.is_some() {
            drop(s);
            park();
        }
        s.scheduled.then_some(s)
    }

    fn take(&self, address: usize, name: Arc<str>, shared: bool) {
        let mut s = self.gate.lock();
        s.locks.push(Lock {
            address,
            name,
            thread: self.me,
            shared,
            in_vain: false,
        });
        for others in s
            .threads
            .iter_mut()
            .filter_map(|t| t.owes.get_mut(&address))
        {
            others.remove(&self.me);
        }
    }

    fn note(&self, what: Did) {
        if self.gate.log.is_some() {
            let task = self.gate.lock().threads[self.me].task;
            self.gate.note(Some(self.me), task, what);
        }
    }
}

impl Watch for Announced {
    fn wanted(&self, lock: usize, name: &str, shared: bool) {
        let Some(mut s) = self.scheduled() else {
            return;
        };
        let name = self.known(&mut s, lock, name);
        let free = Gate::free(&s, lock, shared);
        s.threads[self.me].next_lock = Some(lock);
        drop(s);
        if !free {
            self.note(Did::Waits(name.clone()));
        }
        self.gate.moved(self.me, Some((name.clone(), shared)));
        let at = At::Wants(lock, shared);
        self.gate.come(self.me, at, Place::Lock(name.clone()));
        self.take(lock, name.clone(), shared);
        self.note(Did::Takes(name));
    }

    fn trying(&self, lock: usize, name: &str, shared: bool) {
        let Some(mut s) = self.scheduled() else {
            return;
        };
        let name = self.known(&mut s, lock, name);
        let own = &mut s.threads[self.me];
        own.next_lock = Some(lock);
        let at = if own.missed.contains(&lock) {
            At::Again(lock, shared)
        } else {
            At::Here
        };
        drop(s);
        self.gate.moved(self.me, None);
        self.gate.come(self.me, at, Place::TryLock(name));
    }

    fn tried(&self, lock: usize, name: &str, shared: bool, taken: bool) {
        let Some(mut s) = self.scheduled() else {
            return;
        };
        let name = self.known(&mut s, lock, name);
        if taken && !Gate::free(&s, lock, shared) {
            let message = format!("the lock `{name}` was taken, although another thread has it");
            let message = self.gate.describe(&s, &message);
            self.gate.stop(&mut s, Err(message));
        }
        let own = &mut s.threads[self.me];
        if taken {
            own.missed.remove(&lock);
        } else {
            own.missed.insert(lock);
            for held in s.locks.iter_mut().filter(|l| l.thread == self.me) {
                held.in_vain = true;
            }
        }
        drop(s);
        if taken {
            self.take(lock, name.clone(), shared);
        }
        self.note(Did::Tried(name, taken));
    }

    fn released(&self, lock: usize) {
        let Some(mut s) = self.scheduled() else {
            return;
        };
        let own = |l: &Lock| l.address == lock && l.thread == self.me;
        if let Some(i) = s.locks.iter().rposition(own) {
            let Lock { name, in_vain, .. } = s.locks.remove(i);
            let waits = |t: &Thread| match t.at {
                At::Again(address, _) => address == lock,
                // Then this one gives way. Otherwise it is an ordinary lock that both want.
                At::Wants(address, _) => address == lock && in_vain,
                _ => false,
            };
            let others = s.threads.iter().enumerate();
            let others: Vec<usize> = others.filter(|(_, t)| waits(t)).map(|(i, _)| i).collect();
            if !others.is_empty() {
                let owes = &mut s.threads[self.me].owes;
                owes.entry(lock).or_default().extend(others);
            }
            drop(s);
            self.note(Did::Gives(name));
        } else {
            let who = self.gate.name(self.me);
            let message = format!("{who} gave a lock back that it had not announced");
            let message = self.gate.describe(&s, &message);
            self.gate.stop(&mut s, Err(message));
        }
    }
}

/// The interfaces that the code under test gets. Each of them can be a place for a switch.
pub(super) struct Front(pub Arc<Gate>);

impl SyncHook for Front {
    fn reached(&self, name: &'static str) {
        if let Some(me) = self.0.enter("a named point") {
            self.0.moved(me, None);
            self.0.come(me, At::Here, Place::Point(name.into()));
        }
    }
}

impl Clock for Front {
    fn now(&self) -> Nanos {
        self.0.enter("the clock");
        self.0.clock.now()
    }

    fn sleep_until(&self, deadline: Nanos) {
        let me = self.0.enter("the clock");
        match me.filter(|_| self.0.announces()) {
            Some(me) => {
                self.0.moved(me, None);
                self.0.come(me, At::Sleeps(deadline), Place::Sleeps);
            }
            // Others may need what it holds, so nobody else can go on.
            None => self.0.clock.sleep_until(deadline),
        }
    }
}

impl OutcomeSink for Front {
    fn report(&self, outcome: Outcome) {
        let me = self.0.enter("the sink for reports");
        let name = match outcome {
            Outcome::SlotAllocated { .. } => "slot-allocated",
            Outcome::SlotFreed { .. } => "slot-freed",
            Outcome::HeapCreated { .. } => "heap-created",
            Outcome::HeapDestroyed { .. } => "heap-destroyed",
            Outcome::ResourceEnded { .. } => "resource-ended",
            Outcome::ResourceRevived { .. } => "resource-revived",
            Outcome::SlotUsed { .. } => "slot-used",
            // The place of these makes no difference.
            _ => "",
        };
        if !name.is_empty() {
            self.0.check_order(me, name);
        }
        self.0.journal.report(outcome);
    }
}

impl Backend for Front {
    fn create_heap(&self, pool: PoolId, bytes: u64) -> Result<HeapId, BackendError> {
        self.0.call("create_heap");
        self.0.gpu.create_heap(pool, bytes)
    }

    fn destroy_heap(&self, heap: HeapId) -> Result<(), BackendError> {
        self.0.call("destroy_heap");
        self.0.gpu.destroy_heap(heap)
    }

    fn place(&self, placement: &Placement) -> Result<PlacementId, BackendError> {
        self.0.call("place");
        self.0.gpu.place(placement)
    }

    fn unplace(&self, placement: PlacementId) -> Result<(), BackendError> {
        let me = self.0.call("unplace");
        self.0.check_order(me, "unplace");
        self.0.gpu.unplace(placement)
    }

    fn submit(&self, queue: QueueId, work: &Work<'_>) -> Result<(), BackendError> {
        self.0.call("submit");
        self.0.set_done_by(queue);
        self.0.gpu.submit(queue, work)
    }

    fn signal(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        self.0.call("signal");
        self.0.gpu.signal(queue, value)
    }

    fn wait(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        let gate = &self.0;
        if let Some(me) = gate.call("wait") {
            gate.fences(me, queue, Some(value));
            // Without the locks, others may need what it holds, so nobody else can go on.
            // Then the clock moves in the call below.
            if gate.announces() && gate.gpu.wait_ends(queue, value).is_some() {
                gate.come(me, At::Waits(queue, value), Place::Waits(queue));
            }
        }
        gate.gpu.wait(queue, value)
    }

    fn queue_wait(&self, queue: QueueId, on: QueueId, value: u64) -> Result<(), BackendError> {
        self.0.call("queue_wait");
        self.0.gpu.queue_wait(queue, on, value)
    }

    fn completed(&self, queue: QueueId) -> Result<u64, BackendError> {
        if let Some(me) = self.0.call("completed") {
            self.0.fences(me, queue, None);
        }
        self.0.gpu.completed(queue)
    }

    fn copy_zeros(
        &self,
        queue: QueueId,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), BackendError> {
        self.0.call("copy_zeros");
        self.0.gpu.copy_zeros(queue, heap, offset, bytes)
    }

    fn free_memory(&self, pool: PoolId) -> Result<u64, BackendError> {
        self.0.call("free_memory");
        self.0.gpu.free_memory(pool)
    }
}
