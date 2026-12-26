//! Prepares a workload, so that there is something to decide about its order.

use crate::Nanos;
use crate::replay::MAX_LENGTH;
use std::collections::BTreeMap;
use ugv_trace::{Input, InputTrace, QueueId, Recorded, SubmissionId};

/// Time between maintenance steps in a workload that has none.
const STEP: Nanos = 10_000_000;

/// The same workload, but everything in a frame is due at the same time. A frame ends with a
/// maintenance step. If the workload has none, there is one each 10 ms.
///
/// In a recording, almost no two inputs have the same time. When one is due, the one before it
/// is over, and there would be nothing to decide.
///
/// The application may have acted on a fence that it saw. So a fence passes when the next input
/// after it is due. If both belong to one frame, the work before the fence takes no time.
pub fn frames(inputs: &InputTrace) -> InputTrace {
    let records = with_steps(inputs);
    let mut out: Vec<Recorded<Input>> = Vec::with_capacity(records.len());
    let mut threads = BTreeMap::new();
    let mut put = |at_ns, what, thread: Option<u16>| {
        let seq = out.len() as u64;
        threads.extend(thread.map(|thread| (seq, thread)));
        out.push(Recorded { seq, at_ns, what });
    };
    // When the frame began, if anything has happened in it, and when the last one did.
    let mut frame: Option<Nanos> = None;
    let mut last = 0;
    // Fences that passed since the last input.
    let mut passed: Vec<(Nanos, QueueId, SubmissionId, Nanos)> = Vec::new();
    // Each submission with its old and its new time.
    let mut submitted: BTreeMap<(QueueId, SubmissionId), Vec<(Nanos, Nanos)>> = BTreeMap::new();
    let completed =
        |submitted: &BTreeMap<_, Vec<(Nanos, Nanos)>>, now, queue, submission, since| {
            let all = submitted.get(&(queue, submission));
            let own = all.and_then(|all| {
                let exact = all.iter().find(|(old, _)| *old == since);
                exact.or(all.last())
            });
            Input::FenceCompleted {
                queue,
                submission,
                delay_ns: own.map_or(0, |(_, new)| now - new),
            }
        };
    for r in &records {
        if let Input::FenceCompleted {
            queue,
            submission,
            delay_ns,
        } = r.what
        {
            let since = r.at_ns.saturating_sub(delay_ns);
            passed.push((r.at_ns, queue, submission, since));
            continue;
        }
        let now = *frame.get_or_insert(r.at_ns.max(last));
        last = now;
        match r.what {
            Input::Maintenance => frame = None,
            Input::OutOfMemory { .. } => {}
            _ => {
                for (_, queue, submission, since) in passed.drain(..) {
                    let what = completed(&submitted, now, queue, submission, since);
                    put(now, what, None);
                }
            }
        }
        if let Input::Submitted {
            queue, submission, ..
        } = r.what
        {
            let all = submitted.entry((queue, submission)).or_default();
            all.push((r.at_ns, now));
        }
        put(now, r.what, inputs.threads().get(&r.seq).copied());
    }
    // The application does nothing any more, so these keep their time.
    for (at, queue, submission, since) in passed {
        last = last.max(at);
        let what = completed(&submitted, last, queue, submission, since);
        put(last, what, None);
    }
    InputTrace::new(inputs.settings().clone(), out, inputs.dropped()).with_threads(threads)
}

fn with_steps(inputs: &InputTrace) -> Vec<Recorded<Input>> {
    let records = inputs.records();
    // One that is too long would only fill the memory. A replay refuses it.
    let given = |r: &Recorded<Input>| r.what == Input::Maintenance || r.at_ns > MAX_LENGTH;
    if records.iter().any(given) {
        return records.to_vec();
    }
    let mut out = Vec::with_capacity(records.len());
    // Before the first input, there is nothing to do.
    let first = records.first().map_or(0, |r| r.at_ns);
    let mut next = (first / STEP + 1) * STEP;
    for r in records {
        while next <= r.at_ns {
            out.push(Recorded {
                seq: u64::MAX,
                at_ns: next,
                what: Input::Maintenance,
            });
            next += STEP;
        }
        out.push(*r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ugv_trace::{Settings, UseKind};

    const MS: Nanos = 1_000_000;

    fn trace(records: &[(Nanos, Input)]) -> InputTrace {
        let records = (0..).zip(records).map(|(seq, (at, what))| Recorded {
            seq,
            at_ns: at * MS,
            what: *what,
        });
        InputTrace::new(Settings::default(), records.collect(), 0)
    }

    fn times(trace: &InputTrace) -> Vec<(Nanos, Input)> {
        let records = trace.records().iter();
        records.map(|r| (r.at_ns / MS, r.what)).collect()
    }

    fn view(id: u64) -> Input {
        Input::FirstUse {
            id: ugv_trace::ResourceId(id),
            queue: QueueId(0),
            kind: UseKind::View,
            list: None,
        }
    }

    fn submitted(n: u64) -> Input {
        Input::Submitted {
            queue: QueueId(0),
            submission: SubmissionId(n),
            list: None,
        }
    }

    fn done(n: u64, delay_ns: Nanos) -> Input {
        Input::FenceCompleted {
            queue: QueueId(0),
            submission: SubmissionId(n),
            delay_ns: delay_ns * MS,
        }
    }

    #[test]
    fn a_fence_passes_when_the_next_input_is_due() {
        let step = Input::Maintenance;
        let given = trace(&[
            (1, view(1)),
            (2, submitted(1)),
            (3, submitted(2)),
            (4, done(1, 2)),
            // The application goes on after the first fence.
            (5, view(2)),
            (6, done(2, 3)),
            // This is not the application.
            (7, step),
            (11, submitted(3)),
            (12, step),
            (17, step),
            (30, done(3, 19)),
        ]);
        let wanted = [
            (1, view(1)),
            (1, submitted(1)),
            (1, submitted(2)),
            (1, done(1, 0)),
            (1, view(2)),
            (1, step),
            (11, done(2, 10)),
            (11, submitted(3)),
            (11, step),
            (17, step),
            (30, done(3, 19)),
        ];
        let prepared = frames(&given);
        assert_eq!(times(&prepared), wanted);
        // Once more changes nothing.
        assert_eq!(frames(&prepared), prepared);
    }

    #[test]
    fn a_workload_without_steps_gets_some() {
        let given = trace(&[(1, view(1)), (12, view(2)), (13, view(3)), (35, view(4))]);
        let step = Input::Maintenance;
        let wanted = [
            (1, view(1)),
            (1, step),
            (12, view(2)),
            (12, view(3)),
            (12, step),
            (30, step),
            (35, view(4)),
        ];
        assert_eq!(times(&frames(&given)), wanted);
    }

    /// Steps from the very beginning would be millions of records.
    #[test]
    fn a_workload_that_begins_late_gets_no_steps_before_that() {
        const HOUR: Nanos = 60 * 60 * 1000;
        let given = trace(&[(HOUR + 3, view(1)), (HOUR + 25, view(2))]);
        let step = Input::Maintenance;
        let wanted = [view(1), step, step, view(2)];
        let made = frames(&given);
        let made: Vec<Input> = made.records().iter().map(|r| r.what).collect();
        assert_eq!(made, wanted);
        // A replay refuses one that is longer than a day.
        let given = trace(&[(1, view(1)), (1000 * HOUR, view(2))]);
        assert_eq!(frames(&given).records().len(), 2);
    }
}
