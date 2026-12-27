use super::gate::{Did, End, FirstLock, Front, Gate, Step, here};
use super::order::{Choice, Chooser};
use super::plan::Plan;
use crate::locks::Watching;
use crate::replay::refusals;
use crate::{
    Event, Factory, FakeBackend, FaultPlan, Harness, InputLog, Journal, Nanos, Observer, Stage,
    SyncPoints, VirtualClock, panic_message,
};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

const MS: Nanos = 1_000_000;

/// How to run a workload with several threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunConfig {
    /// What goes wrong. The forced switches in it are ignored.
    pub faults: FaultPlan,
    /// How long work takes if the recording does not say it.
    pub latency_ns: Nanos,
    /// How long maintenance goes on after the last input, before shutdown.
    pub settle_ns: Nanos,
    /// Time between the maintenance steps after the last input.
    pub step_ns: Nanos,
    /// A thread can also be stopped at named points.
    pub points: bool,
    /// How long a thread may take from one place to the next. This only turns something that is
    /// wrong into a message. It never decides anything.
    pub patience: Duration,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            faults: FaultPlan::default(),
            latency_ns: 4 * MS,
            settle_ns: 3000 * MS,
            step_ns: 10 * MS,
            points: true,
            patience: Duration::from_secs(20),
        }
    }
}

/// What happened in one run.
#[derive(Clone, Debug)]
pub struct Ran {
    /// How it ended.
    pub end: End,
    /// All places at which there was more than one possibility.
    pub trail: Vec<Choice>,
    /// Pairs of tasks that were open at the same time. The first one began earlier.
    pub overlaps: Vec<(usize, usize)>,
    /// Reports, and calls of `unplace`, that were made without a lock while another call was
    /// open, with their number. Only for code that announces all locks. If something is found,
    /// the order of the reports may be wrong and not the code.
    pub unlocked: BTreeMap<&'static str, u64>,
    /// How often a thread came to a place where another one could have been chosen, if it
    /// could have gone on.
    pub places: u64,
    /// At so many places, a call was not allowed to begin, because the code says that it would
    /// only wait for a lock. See
    /// [`Subject::begins_with_a_lock`](crate::Subject::begins_with_a_lock).
    pub left_out: u64,
    /// Everything that happened, if it was asked for.
    pub steps: Vec<Step>,
}

/// Runs one workload again and again, each time in another order.
pub struct Runner<'a> {
    plan: Arc<Plan>,
    config: RunConfig,
    factory: &'a Factory<'a>,
    hints: Arc<Vec<FirstLock>>,
    announces: bool,
}

/// Writes down what happens.
struct Log(Arc<Mutex<Vec<Step>>>);

impl Observer for Log {
    fn observe(&self, event: &Event) {
        let (thread, task) = here();
        let mut steps = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        steps.push(Step {
            thread,
            task,
            what: Did::Event(event.what.clone()),
        });
    }
}

impl<'a> Runner<'a> {
    /// Runs the workload once without interference, to learn which lock each call wants first.
    /// The error says what is wrong with the code or with the workload.
    pub fn new(
        plan: Arc<Plan>,
        config: RunConfig,
        factory: &'a Factory<'a>,
    ) -> Result<Self, String> {
        let mut runner = Self {
            hints: Arc::new(vec![None; plan.tasks.len()]),
            plan,
            config,
            factory,
            announces: false,
        };
        let mut hints = None;
        let ran = runner.go(Box::new(|_: &Choice| 0), Vec::new(), false, |gate| {
            let s = gate.lock();
            let only = |lock: &FirstLock| {
                let (name, _) = lock.as_ref()?;
                let one = s.names.get(name).is_some_and(|all| all.len() == 1);
                one.then(|| lock.clone())?
            };
            let begins = gate.subject().is_some_and(|code| code.begins_with_a_lock());
            hints = begins.then(|| s.first.iter().map(only).collect::<Vec<_>>());
            gate.announces.get().copied().unwrap_or(false)
        })?;
        let (_, announces) = ran;
        runner.announces = announces;
        runner.hints = Arc::new(hints.unwrap_or_default());
        Ok(runner)
    }

    /// The workload and who does what.
    pub fn plan(&self) -> &Arc<Plan> {
        &self.plan
    }

    /// The code says that it announces all its locks.
    pub fn announces(&self) -> bool {
        self.announces
    }

    /// Runs the workload once. `chooser` decides at each place where there is more than one
    /// possibility. The same decisions give the same run.
    ///
    /// If threads wait for each other, they do so until the process ends.
    ///
    /// The error says what is wrong with the code, so that it cannot be tried in this way.
    pub fn run(
        &self,
        chooser: Box<dyn Chooser>,
        observers: Vec<Arc<dyn Observer>>,
        log: bool,
    ) -> Result<Ran, String> {
        self.go(chooser, observers, log, |_| ())
            .map(|(ran, ())| ran)
    }

    fn go<T>(
        &self,
        chooser: Box<dyn Chooser>,
        mut observers: Vec<Arc<dyn Observer>>,
        log: bool,
        ended: impl FnOnce(&Gate) -> T,
    ) -> Result<(Ran, T), String> {
        let steps = log.then(|| Arc::new(Mutex::new(Vec::new())));
        observers.extend(steps.clone().map(|s| Arc::new(Log(s)) as Arc<dyn Observer>));
        let inputs = &self.plan.inputs;
        let queues = inputs.queues();
        let clock = Arc::new(VirtualClock::new());
        let journal = Arc::new(Journal::new(clock.clone(), observers));
        let mut faults = self.config.faults.clone();
        faults.switches.clear();
        let late = !faults.late_fences.is_empty();
        let gpu = Arc::new(FakeBackend::new(
            clock.clone(),
            journal.clone(),
            inputs.settings().clone(),
            queues,
            self.config.latency_ns,
            faults,
        ));
        gpu.refuse_memory(refusals(inputs));
        let gate = Arc::new(Gate::new(
            self.plan.clone(),
            clock.clone(),
            gpu.clone(),
            journal.clone(),
            chooser,
            self.hints.clone(),
            late,
            steps.clone(),
            self.config.patience,
        ));
        let front = Arc::new(Front(gate.clone()));
        let built = catch_unwind(AssertUnwindSafe(|| {
            (self.factory)(Harness {
                settings: inputs.settings().clone(),
                queues,
                clock: front.clone(),
                backend: front.clone(),
                outcomes: front.clone(),
                points: if self.config.points {
                    SyncPoints::new(front.clone())
                } else {
                    SyncPoints::none()
                },
                inputs: InputLog::none(),
            })
        }));
        let subject: Arc<dyn crate::Subject> = match built {
            Ok(subject) => Arc::from(subject),
            Err(panic) => {
                let message = panic_message(&*panic);
                return Err(format!("the code under test panicked at once: {message}"));
            }
        };
        let _ = gate.announces.set(subject.announces_all_locks());
        let keep = |subject| {
            let place = gate.subject.lock();
            *place.unwrap_or_else(PoisonError::into_inner) = subject;
        };
        keep(Some(subject));

        let mut threads = Vec::new();
        let mut watching = Vec::new();
        for (me, (name, tasks)) in self.plan.threads.iter().enumerate() {
            if tasks.is_empty() {
                continue;
            }
            let watch = gate.watch(me);
            let id = watch.as_ref().map(Watching::id);
            watching.push(watch);
            let calls = gate.clone();
            let work = move || {
                if let Some(id) = id {
                    crate::locks::watched_by(id);
                }
                if let Err(panic) = catch_unwind(AssertUnwindSafe(|| calls.work(me))) {
                    calls.stay_after(panic_message(&*panic));
                }
            };
            let start = |name: String, what: Box<dyn FnOnce() + Send>| {
                let thread = thread::Builder::new().name(name).spawn(what);
                thread.map_err(|e| format!("cannot start a thread: {e}"))
            };
            let thread = start(format!("ugv explore: {name}"), Box::new(work))?;
            // Its turn lasts until it has really ended, and only another thread can tell.
            let gate = gate.clone();
            let ended = move || {
                // A panic was caught there.
                let _ = thread.join();
                gate.ended(me);
            };
            threads.push(start(
                format!("ugv explore: end of {name}"),
                Box::new(ended),
            )?);
        }
        let end = gate.conduct();
        if end != Ok(End::Finished) {
            // Some threads stay where they are until the process ends, and could still use this.
            std::mem::forget(watching);
        }
        let mut end = end?;
        if end == End::Finished {
            for thread in threads {
                let _ = thread.join();
            }
            let rest = catch_unwind(AssertUnwindSafe(|| self.settle(&gate, &gpu, &clock)));
            if let Err(panic) = rest {
                end = End::Panicked {
                    thread: None,
                    task: None,
                    message: panic_message(&*panic),
                };
            }
        }
        let more = ended(&gate);
        if end == End::Finished {
            keep(None);
        } else {
            // It stays as it is until the process ends, like the threads that are in the middle of
            // it. Its destructor could wait for them, or call the backend.
            std::mem::forget(gate.subject());
        }
        let mut s = gate.lock();
        let ran = Ran {
            end,
            trail: std::mem::take(&mut s.trail),
            overlaps: std::mem::take(&mut s.overlaps),
            unlocked: std::mem::take(&mut s.unlocked),
            places: s.places,
            left_out: s.left_out,
            steps: steps.map_or(Vec::new(), |steps| {
                std::mem::take(&mut *steps.lock().unwrap_or_else(PoisonError::into_inner))
            }),
        };
        drop(s);
        Ok((ran, more))
    }

    /// Maintenance goes on for a while after the last input. Then the code shuts down. Nobody
    /// else runs any more.
    fn settle(&self, gate: &Gate, gpu: &FakeBackend, clock: &VirtualClock) {
        let Some(subject) = gate.subject() else {
            return;
        };
        let start = crate::Clock::now(clock);
        let step = self.config.step_ns.max(1);
        let mut now = start + step;
        while now <= start + self.config.settle_ns {
            gpu.run_until(now);
            clock.advance_to(now);
            gate.staged(Stage::Maintain, || subject.maintain());
            now += step;
        }
        gate.snapshot_again();
        gpu.shut_down();
        gate.staged(Stage::Finish, || subject.finish());
    }
}
