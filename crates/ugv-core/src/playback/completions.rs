//! Works out which submissions a completion finishes, if several have the same number.
//!
//! A recording can have one completion for all of them or one for each. With the first of
//! several completions, nobody knows which of the two it is until the last one.

use std::collections::BTreeMap;
use ugv_trace::{Input, QueueId, Record, Recorded, SubmissionId};

/// How far a queue is after a completion: for certain, and perhaps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Reach {
    pub certain: u64,
    pub perhaps: u64,
}

/// The submissions of one number, by their positions on the queue, and the completions with
/// it that have come since they were last known to be over.
#[derive(Default)]
struct Number {
    points: Vec<u64>,
    /// Each with its record and the number of submissions before it.
    completions: Vec<(usize, usize)>,
}

impl Number {
    /// Notes how far the completions reach, now that all are known.
    fn close(&mut self, reaches: &mut BTreeMap<usize, Reach>) {
        let known = &self.completions;
        let one_for_each =
            known.len() == self.points.len() || known.windows(2).any(|pair| pair[0].1 == pair[1].1);
        for (i, &(at, before)) in known.iter().enumerate() {
            let all = self.points[before - 1];
            let certain = if one_for_each { self.points[i] } else { all };
            let perhaps = all;
            reaches.insert(at, Reach { certain, perhaps });
        }
        self.points.clear();
        self.completions.clear();
    }
}

/// For every completion that finishes something, by its record.
pub(super) fn reaches(records: &[Recorded<Record>]) -> BTreeMap<usize, Reach> {
    let mut reaches = BTreeMap::new();
    let mut points: BTreeMap<QueueId, u64> = BTreeMap::new();
    let mut numbers: BTreeMap<(QueueId, SubmissionId), Number> = BTreeMap::new();
    for (at, record) in records.iter().enumerate() {
        match record.what {
            Record::Input(Input::Submitted {
                queue, submission, ..
            }) => {
                let point = points.entry(queue).or_default();
                *point += 1;
                let number = numbers.entry((queue, submission)).or_default();
                number.points.push(*point);
            }
            Record::Input(Input::FenceCompleted {
                queue, submission, ..
            }) => {
                let Some(number) = numbers.get_mut(&(queue, submission)) else {
                    continue;
                };
                if number.points.is_empty() {
                    // It does no harm.
                    continue;
                }
                number.completions.push((at, number.points.len()));
                if number.completions.len() == number.points.len() {
                    number.close(&mut reaches);
                }
            }
            _ => {}
        }
    }
    for number in numbers.values_mut() {
        number.close(&mut reaches);
    }
    reaches
}
