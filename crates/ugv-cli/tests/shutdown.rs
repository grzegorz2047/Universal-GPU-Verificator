//! Code that shuts down by asking for the fence value again and again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use ugv_cli::{Checker, LiveRun, RuleSettings, Target};
use ugv_core::{
    Factory, Harness, MemoryReport, ReplayConfig, ReplayError, ReplaySummary, Subject, Work, replay,
};
use ugv_trace::{Input, QueueId, Recording};

#[derive(Clone, Copy, PartialEq)]
enum Shutdown {
    Waits,
    /// It waits for one more signal than it has sent.
    Miscounts,
    /// The same, but only for five seconds.
    GivesUp,
}

/// Hands in the work of two queues.
struct Polls {
    harness: Harness,
    signaled: [AtomicU64; 2],
    shutdown: Shutdown,
}

impl Subject for Polls {
    fn input(&self, input: &Input) {
        self.harness.inputs.record(input);
        if let Input::Submitted { queue, .. } = *input {
            let gpu = &self.harness.backend;
            gpu.submit(queue, &Work::default()).unwrap();
            let value = &self.signaled[queue.0 as usize];
            let value = value.fetch_add(1, Ordering::SeqCst) + 1;
            gpu.signal(queue, value).unwrap();
        }
    }

    fn maintain(&self) {
        self.harness.inputs.record(&Input::Maintenance);
    }

    fn records_inputs(&self) -> bool {
        true
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    /// One look at every queue, until all are done.
    fn finish(&self) {
        let more = u64::from(self.shutdown != Shutdown::Waits);
        let began = self.harness.clock.now();
        let done = |(queue, value): (u32, &AtomicU64)| {
            let reached = self.harness.backend.completed(QueueId(queue)).unwrap();
            reached >= value.load(Ordering::SeqCst) + more
        };
        while (0..)
            .zip(&self.signaled)
            .map(done)
            .filter(|done| *done)
            .count()
            < 2
        {
            let waited = self.harness.clock.now() - began;
            if self.shutdown == Shutdown::GivesUp && waited > 5_000_000_000 {
                break;
            }
            thread::yield_now();
        }
    }
}

struct PollsTarget(Shutdown);

impl Target for PollsTarget {
    fn name(&self) -> &str {
        "polls"
    }
    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }
    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let shutdown = self.0;
        Ok(Box::new(move |harness| {
            Box::new(Polls {
                harness,
                signaled: Default::default(),
                shutdown,
            })
        }))
    }
}

/// Work of both queues still runs when the application ends, on the second one for longer.
const SCRIPT: &str = r#"{"ugv":1,"contains":["resources","uses","submissions","fences"]}
{"t":0,"type":"resource-created","id":1,"desc":{"bytes":65536}}
{"t":0,"type":"first-use","id":1,"queue":0,"kind":"view","list":1}
{"t":1000000,"type":"submitted","queue":0,"submission":1,"list":1}
{"t":2000000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":1000000}
{"t":2005000000,"type":"submitted","queue":0,"submission":2,"list":1}
{"t":2006000000,"type":"submitted","queue":1,"submission":1,"list":1}
{"t":2105000000,"type":"fence-completed","queue":0,"submission":2,"delay_ns":100000000}
{"t":2306000000,"type":"fence-completed","queue":1,"submission":1,"delay_ns":300000000}
"#;

/// Fails instead of waiting for ever.
fn within<T: Send + 'static>(seconds: u64, run: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || sender.send(run()));
    let result = receiver.recv_timeout(Duration::from_secs(seconds));
    result.expect("it has to come to an end")
}

#[test]
fn a_shutdown_that_asks_for_the_fences_in_a_loop_comes_to_an_end() {
    let compared = within(60, || {
        let script = Recording::read(SCRIPT.as_bytes()).unwrap().inputs;
        let rules = RuleSettings::default();
        let checker = Checker::new(&PollsTarget(Shutdown::Waits), "only", None, &rules).unwrap();
        let run = LiveRun::of_script(&checker, &script).unwrap();
        let records = run.recording.inputs.records();
        let kinds = records.iter().map(|r| match r.what {
            Input::Submitted { .. } => 's',
            Input::FenceCompleted { .. } => 'f',
            _ => ' ',
        });
        let kinds: String = kinds.filter(|kind| *kind != ' ').collect();
        assert!(kinds.ends_with("sff"), "work was running at the end");
        run.compare(&checker, 0).unwrap()
    });
    assert_eq!((compared.records_inputs, compared.dropped), (true, 0));
}

fn shut_down(shutdown: Shutdown) -> Result<ReplaySummary, ReplayError> {
    within(60, move || {
        let script = Recording::read(SCRIPT.as_bytes()).unwrap().inputs;
        let factory = PollsTarget(shutdown).factory("only", None).unwrap();
        replay(&script, &ReplayConfig::default(), &*factory, &[])
    })
}

#[test]
fn a_shutdown_that_waits_for_a_signal_that_nobody_sent_is_stopped() {
    let error = shut_down(Shutdown::Miscounts).unwrap_err();
    assert!(error.to_string().contains("no signal is left"), "{error}");
}

#[test]
fn a_shutdown_may_give_up_after_some_time() {
    let longer = shut_down(Shutdown::GivesUp).unwrap().duration_ns;
    let usual = shut_down(Shutdown::Waits).unwrap().duration_ns;
    assert!((5_000_000_000..5_100_000_000).contains(&(longer - usual)));
}
