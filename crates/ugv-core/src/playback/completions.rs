//! Works out which submissions a completion finishes, if several have the same number.
//!
//! Lists that are submitted together have the same number, and a recording can have one
//! completion for all of them or one for each. A program can also use a number again for
//! later work, even while the earlier work still runs. What a completion means is told by
//! the time that the work took, or else by the number of completions. If neither tells, the
//! work after the first list is only perhaps finished.

use crate::Nanos;
use std::collections::BTreeMap;
use std::ops::Range;
use ugv_trace::{Input, QueueId, Record, Recorded, SubmissionId};

/// Submissions that are closer than this can not be told apart by the time that their work
/// took. If no work took longer, nobody has measured it.
const CLOSE: Nanos = 1_000_000;

/// How far a queue is after a completion: for certain, and perhaps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Reach {
    pub certain: u64,
    pub perhaps: u64,
    /// There are as many completions as submissions.
    pub one_for_each: bool,
}

struct Submission {
    point: u64,
    at_ns: Nanos,
}

struct Completion {
    record: usize,
    /// When the work was submitted, if the time that it took is right.
    since: Nanos,
    took: Nanos,
    /// The number of submissions before it.
    before: usize,
}

/// What has the same number, since everything with it was last known to be over.
#[derive(Default)]
struct Number {
    submissions: Vec<Submission>,
    completions: Vec<Completion>,
}

/// Submissions that the time does not tell apart, by their positions.
struct Group {
    lists: Range<usize>,
    from: Nanos,
    to: Nanos,
}

impl Number {
    fn groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        for (i, submission) in self.submissions.iter().enumerate() {
            let at = submission.at_ns;
            match groups.last_mut() {
                Some(last) if at.saturating_sub(last.to) < CLOSE => {
                    last.lists.end = i + 1;
                    last.to = last.to.max(at);
                }
                _ => groups.push(Group {
                    lists: i..i + 1,
                    from: at,
                    to: at,
                }),
            }
        }
        groups
    }

    /// Which group a completion is about, if the time tells.
    fn told(completion: &Completion, groups: &[Group]) -> Option<usize> {
        let since = completion.since;
        let known = groups.partition_point(|g| g.lists.start < completion.before);
        let groups = &groups[..known];
        let next = groups.partition_point(|g| g.to < since);
        let off = |g: &Group| g.from.saturating_sub(since).max(since.saturating_sub(g.to));
        let fits = |i: usize| {
            let Some(group) = groups.get(i) else {
                return false;
            };
            let last = i.checked_sub(1).and_then(|i| groups.get(i));
            let last = last.map(|last| group.from.saturating_sub(last.to));
            let next = groups.get(i + 1);
            let next = next.map(|next| next.from.saturating_sub(group.to));
            let gap = last.into_iter().chain(next).min();
            gap.is_none_or(|gap| off(group) <= gap / 4)
        };
        let around = [next.checked_sub(1), Some(next)];
        around.into_iter().flatten().find(|i| fits(*i))
    }

    /// Notes how far the completions reach, now that all are known.
    fn close(&mut self, reaches: &mut BTreeMap<usize, Reach>) {
        let known = &self.completions;
        let groups = self.groups();
        let measured = groups.len() > 1 && known.iter().any(|c| c.took >= CLOSE);
        let told = |c| Self::told(c, &groups).filter(|_| measured);
        let told: Vec<Option<usize>> = known.iter().map(told).collect();
        let in_order = told.iter().all(Option::is_some) && told.is_sorted();
        // Each group has its completions, so none of them can be about later work.
        let mut meant: Vec<usize> = told.iter().copied().flatten().collect();
        meant.dedup();
        let whole = in_order && meant.len() > 1 && meant.iter().copied().eq(0..meant.len());
        let one_for_each = known.len() == self.submissions.len()
            || known
                .windows(2)
                .any(|pair| pair[0].before == pair[1].before);
        // How many completions there were for the same group, and will be.
        let mut now = 0;
        for (i, completion) in known.iter().enumerate() {
            let last = completion.before - 1;
            now = if i > 0 && told[i] == told[i - 1] {
                now + 1
            } else {
                0
            };
            let group = told[i].map(|group| &groups[group].lists);
            let (certain, end) = match group {
                Some(group) if in_order || !one_for_each => {
                    let end = last.min(group.end - 1);
                    let alone = now == 0 && told.get(i + 1) != Some(&told[i]);
                    let own = end.min(group.start + now);
                    (if alone { end } else { own }, end)
                }
                _ if one_for_each => (i, last),
                _ => (last, last),
            };
            let point = |i: usize| self.submissions[i].point;
            let certain = point(certain);
            let perhaps = point(if whole { end } else { last });
            reaches.insert(
                completion.record,
                Reach {
                    certain,
                    perhaps,
                    one_for_each: known.len() == self.submissions.len(),
                },
            );
        }
        self.submissions.clear();
        self.completions.clear();
    }
}

/// For every completion that finishes something, by its record.
pub(super) fn reaches(records: &[Recorded<Record>]) -> BTreeMap<usize, Reach> {
    let mut reaches = BTreeMap::new();
    // The number of submissions on each queue.
    let mut queues: BTreeMap<QueueId, u64> = BTreeMap::new();
    let mut numbers: BTreeMap<(QueueId, SubmissionId), Number> = BTreeMap::new();
    for (at, record) in records.iter().enumerate() {
        match record.what {
            Record::Input(Input::Submitted {
                queue, submission, ..
            }) => {
                let point = queues.entry(queue).or_default();
                *point += 1;
                let number = numbers.entry((queue, submission)).or_default();
                number.submissions.push(Submission {
                    point: *point,
                    at_ns: record.at_ns,
                });
            }
            Record::Input(Input::FenceCompleted {
                queue,
                submission,
                delay_ns,
            }) => {
                let Some(number) = numbers.get_mut(&(queue, submission)) else {
                    continue;
                };
                let before = number.submissions.len();
                if before == 0 {
                    // It does no harm.
                    continue;
                }
                number.completions.push(Completion {
                    record: at,
                    since: record.at_ns.saturating_sub(delay_ns),
                    took: delay_ns,
                    before,
                });
                if number.completions.len() == before {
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
