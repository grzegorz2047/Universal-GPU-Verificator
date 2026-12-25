//! Works out which submissions a completion finishes, if several have the same number.
//!
//! Lists that are submitted together have the same number, and a recording can have one
//! completion for all of them or one for each. A program can also use a number again for
//! later work, even while the earlier work still runs. What a completion means is told by
//! the time that the work took, or else by the number of completions. If neither tells, the
//! work after the first list is only perhaps finished.
//!
//! The times only count if they make sense as a whole: they have to name the submissions one
//! after the other, without leaving any out, and none more often than it has lists.
//!
//! A program can also measure the time from the first of several lists. Then the time points
//! to that one, and nothing ever names the others. So they are perhaps finished, too, and if
//! there is only one completion for lists that follow each other on the queue, and none can
//! be missing, it is the end of all.
//!
//! A program that reads its fences newest first records the end of later work before the last
//! completion of earlier work. So a number stays open while such a completion still follows.

use crate::Nanos;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use ugv_trace::{Input, QueueId, Record, Recorded, SubmissionId};

/// Submissions that are closer than this can not be told apart by the time that their work
/// took.
const CLOSE: Nanos = 1_000_000;

/// If no work took this long, nobody has measured it.
const MEASURED: Nanos = 1_000;

/// How far a queue is after a completion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Reach {
    /// The GPU is that far in any case.
    pub certain: u64,
    /// The code may rely on this: as far as the recording says, nothing else has to end.
    pub known: u64,
    /// This is perhaps finished, too.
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
    /// A completion that is still to come, by its record.
    awaits: usize,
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
        let next = groups.partition_point(|g| g.to < since);
        let fits = |i: &usize| {
            let Some(group) = groups.get(*i) else {
                return false;
            };
            let off = group.from.saturating_sub(since);
            let off = off.max(since.saturating_sub(group.to));
            let last = i.checked_sub(1).and_then(|i| groups.get(i));
            let last = last.map(|last| group.from.saturating_sub(last.to));
            let next = groups.get(i + 1);
            let next = next.map(|next| next.from.saturating_sub(group.to));
            let gap = last.into_iter().chain(next).min();
            group.lists.start < completion.before && gap.is_none_or(|gap| off <= gap / 4)
        };
        let around = [next.checked_sub(1), Some(next)];
        around.into_iter().flatten().find(fits)
    }

    /// The groups, each with the number of its completions, which come one group after the
    /// other. If the times do not tell them apart, everything is one group.
    fn finished_groups(&self) -> Vec<(Range<usize>, usize)> {
        let groups = self.groups();
        let mut found: Vec<(Range<usize>, usize)> = Vec::new();
        let measured = self.completions.iter().any(|c| c.took >= MEASURED);
        let fits = measured
            && self.completions.iter().all(|completion| {
                let group = Self::told(completion, &groups);
                if group == Some(found.len()) {
                    found.push((groups[found.len()].lists.clone(), 0));
                }
                match found.len().checked_sub(1) {
                    Some(last) if group == Some(last) => {
                        found[last].1 += 1;
                        found[last].1 <= found[last].0.len()
                    }
                    _ => false,
                }
            });
        if fits {
            found
        } else {
            vec![(0..self.submissions.len(), self.completions.len())]
        }
    }

    /// Notes how far the completions reach, now that all are known. If later work is
    /// finished, it is `over`: there is no other completion that is still to come.
    fn close(self, over: bool, reaches: &mut BTreeMap<usize, Reach>) {
        let point = |i: usize| self.submissions[i].point;
        // One submission of several lists.
        let together = |lists: Range<usize>| {
            point(lists.end - 1) - point(lists.start) == (lists.len() - 1) as u64
        };
        let mut completions = self.completions.iter();
        let mut groups = self.finished_groups().into_iter().peekable();
        while let Some((lists, count)) = groups.next() {
            let last = groups.peek().is_none();
            let over = over || !last;
            for (n, completion) in completions.by_ref().take(count).enumerate() {
                let all = completion.before;
                let mut end = lists.end.min(all);
                // No time names the lists after that.
                if last && end < all && over && self.completions.len() == 1 && together(0..all) {
                    end = all;
                }
                let first = point(lists.start + n);
                let reach = Reach {
                    // One for all, unless another one is missing.
                    certain: if count == 1 && over {
                        point(end - 1)
                    } else {
                        first
                    },
                    known: if count == 1 { point(end - 1) } else { first },
                    perhaps: point(if last { all } else { end } - 1),
                    one_for_each: count == lists.len() && (!last || end == all),
                };
                reaches.insert(completion.record, reach);
            }
        }
    }

    /// Takes out what is before `point`, if there are completions and all are about that.
    /// `at` is the record that tells that this is over, and `all` is everything that the
    /// recording has with this number.
    fn split(&mut self, at: usize, point: u64, all: Option<&All>) -> Option<Self> {
        let before = self.completions.last()?.before;
        if self.submissions[before - 1].point >= point || at < self.awaits {
            return None;
        }
        if let Some(next) = all.and_then(|all| all.next_about(at, self, before)) {
            self.awaits = next;
            return None;
        }
        let later = self.submissions.split_off(before);
        Some(Self {
            submissions: std::mem::replace(&mut self.submissions, later),
            completions: std::mem::take(&mut self.completions),
            awaits: 0,
        })
    }
}

/// All submissions and completions with a number, by their records.
#[derive(Default)]
struct All {
    submissions: Vec<(usize, Nanos)>,
    /// Each with the time when its work was submitted, if it was measured.
    completions: Vec<(usize, Option<Nanos>)>,
}

impl All {
    /// The next completion after a record, if it is about one of the first `before` submissions
    /// of the number.
    fn next_about(&self, at: usize, number: &Number, before: usize) -> Option<usize> {
        let from = self
            .completions
            .partition_point(|(record, _)| *record <= at);
        let following = &self.completions[from..];
        let &(next, since) = following.first()?;
        let seen = self.submissions.partition_point(|(record, _)| *record < at);
        let again = self.submissions.get(seen).map(|(record, _)| *record);
        let count = following.partition_point(|(record, _)| again.is_none_or(|end| *record < end));
        if count > number.submissions.len() - before {
            // More than the others have lists.
            return Some(next);
        }
        let end = self
            .submissions
            .partition_point(|(record, _)| *record < next);
        // Only the time tells.
        let known = number.submissions.iter().map(|s| s.at_ns);
        let later = self.submissions[seen..end].iter().map(|(_, at_ns)| *at_ns);
        let submissions = known.chain(later);
        let submissions = submissions.map(|at_ns| Submission { point: 0, at_ns });
        let together = Number {
            submissions: submissions.collect(),
            ..Number::default()
        };
        let completion = Completion {
            record: next,
            since: since?,
            took: 0,
            before: together.submissions.len(),
        };
        let groups = together.groups();
        let told = Number::told(&completion, &groups)?;
        // If they are too close, it does not.
        (groups[told].lists.end <= before).then_some(next)
    }

    fn of(records: &[Recorded<Record>]) -> BTreeMap<(QueueId, SubmissionId), Self> {
        let mut numbers: BTreeMap<_, Self> = BTreeMap::new();
        for (at, record) in records.iter().enumerate() {
            match record.what {
                Record::Input(Input::Submitted {
                    queue, submission, ..
                }) => {
                    let all = numbers.entry((queue, submission)).or_default();
                    all.submissions.push((at, record.at_ns));
                }
                Record::Input(Input::FenceCompleted {
                    queue,
                    submission,
                    delay_ns,
                }) => {
                    let since = record.at_ns.saturating_sub(delay_ns);
                    let since = (delay_ns >= MEASURED).then_some(since);
                    let all = numbers.entry((queue, submission)).or_default();
                    all.completions.push((at, since));
                }
                _ => {}
            }
        }
        numbers
    }
}

/// For every completion that finishes something, by its record. If the recording `lost`
/// records, any completion can be missing.
pub(super) fn reaches(records: &[Recorded<Record>], lost: bool) -> BTreeMap<usize, Reach> {
    let mut reaches = BTreeMap::new();
    let all = All::of(records);
    // The number of submissions on each queue.
    let mut queues: BTreeMap<QueueId, u64> = BTreeMap::new();
    let mut numbers: BTreeMap<(QueueId, SubmissionId), Number> = BTreeMap::new();
    // Those with fewer completions than submissions, but not without any.
    let mut begun: BTreeSet<(QueueId, SubmissionId)> = BTreeSet::new();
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
                let key = (queue, submission);
                let Some(number) = numbers.get_mut(&key) else {
                    // It does no harm.
                    continue;
                };
                // At least this much is finished, in the order of the queue.
                let point = number.submissions[number.completions.len()].point;
                number.completions.push(Completion {
                    record: at,
                    since: record.at_ns.saturating_sub(delay_ns),
                    took: delay_ns,
                    before: number.submissions.len(),
                });
                begun.insert(key);
                if number.completions.len() == number.submissions.len() {
                    begun.remove(&key);
                    if let Some(number) = numbers.remove(&key) {
                        number.close(true, &mut reaches);
                    }
                }
                let of_queue = (queue, SubmissionId(0))..=(queue, SubmissionId(u64::MAX));
                let others: Vec<_> = begun.range(of_queue).copied().collect();
                for other in others.into_iter().filter(|other| *other != key) {
                    let number = numbers.get_mut(&other);
                    let Some(over) =
                        number.and_then(|number| number.split(at, point, all.get(&other)))
                    else {
                        continue;
                    };
                    over.close(!lost, &mut reaches);
                    begun.remove(&other);
                    if numbers
                        .get(&other)
                        .is_some_and(|n| n.submissions.is_empty())
                    {
                        numbers.remove(&other);
                    }
                }
            }
            _ => {}
        }
    }
    for number in numbers.into_values() {
        number.close(false, &mut reaches);
    }
    reaches
}
