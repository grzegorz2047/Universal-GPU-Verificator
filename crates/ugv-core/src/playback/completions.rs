//! Works out which submissions a completion finishes, if several have the same number.
//!
//! Lists that are submitted together have the same number, and a recording can have one
//! completion for all of them or one for each. A program can also use a number again for
//! later work, even while the earlier work still runs. What a completion means is told by
//! the time that the work took, or else by the number of completions. If neither tells, the
//! work after the first list is only perhaps finished.
//!
//! The times only count if they make sense as a whole: they have to name the submissions one
//! after the other, without leaving any out, and none more often than it has lists. Without
//! them, there can be one completion for each submission, before the next one.
//!
//! A program can also measure the time from the first of several lists. Then the time points
//! to that one, and nothing ever names the others. So they are perhaps finished, too, and if
//! there is only one completion and none can be missing, it is the end of all. That is only
//! so for lists that follow each other on the queue. If other work lies between them, the
//! number was used again.
//!
//! Everything with a number is looked at together, until the number is used again after its
//! work was over. So it does not matter if a program reads its fences newest first and records
//! the end of later work before the last completion of earlier work.

use crate::Nanos;
use std::collections::BTreeMap;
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
    /// There are as many completions as lists in this submission.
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

/// What has the same number, since that was last used again after all of it was over.
#[derive(Default)]
struct Number {
    submissions: Vec<Submission>,
    completions: Vec<Completion>,
    /// Everything before this one was finished when it was submitted, and no completion came
    /// since.
    again: Option<usize>,
}

impl Number {
    /// The positions of submissions that have the `same` as their neighbours.
    fn groups(&self, same: impl Fn(&Submission, &Submission) -> bool) -> Vec<Range<usize>> {
        let mut end = 0;
        let groups = self.submissions.chunk_by(same).map(|group| {
            let start = end;
            end += group.len();
            start..end
        });
        groups.collect()
    }

    /// Which group a completion is about, if the time tells.
    fn told(&self, completion: &Completion, groups: &[Range<usize>]) -> Option<usize> {
        let since = completion.since;
        let from = |group: &Range<usize>| self.submissions[group.start].at_ns;
        let to = |group: &Range<usize>| self.submissions[group.end - 1].at_ns;
        let next = groups.partition_point(|group| to(group) < since);
        let fits = |i: &usize| {
            let Some(group) = groups.get(*i) else {
                return false;
            };
            let off = from(group).saturating_sub(since);
            let off = off.max(since.saturating_sub(to(group)));
            let last = i.checked_sub(1).and_then(|i| groups.get(i));
            let last = last.map(|last| from(group) - to(last));
            let next = groups.get(i + 1).map(|next| from(next) - to(group));
            let gap = last.into_iter().chain(next).min();
            group.start < completion.before && gap.is_none_or(|gap| off <= gap / 4)
        };
        let around = [next.checked_sub(1), Some(next)];
        around.into_iter().flatten().find(fits)
    }

    /// The groups, if the time tells for each completion which one it is about, and that makes
    /// sense: one comes after the other, with no more completions than lists.
    fn told_groups(&self) -> Option<Vec<(Range<usize>, usize)>> {
        if self.completions.iter().all(|c| c.took < MEASURED) {
            return None;
        }
        let groups = self.groups(|a, b| b.at_ns - a.at_ns < CLOSE);
        let mut found: Vec<(Range<usize>, usize)> = Vec::new();
        for completion in &self.completions {
            let group = self.told(completion, &groups)?;
            if group == found.len() {
                found.push((groups[group].clone(), 0));
            }
            let last = found.len().checked_sub(1).filter(|last| *last == group)?;
            found[last].1 += 1;
            if found[last].1 > found[last].0.len() {
                return None;
            }
        }
        Some(found)
    }

    /// The lists that a completion is about, with the number of completions for them.
    fn finished_groups(&self) -> Vec<(Range<usize>, usize)> {
        if let Some(found) = self.told_groups() {
            return found;
        }
        // Lists that follow each other on the queue.
        let mut runs = self.groups(|a, b| a.point + 1 == b.point);
        // One completion for each run, before the next one begins.
        let mut each = self.completions.iter().zip(&runs);
        if self.completions.len() <= runs.len()
            && each.all(|(completion, run)| {
                run.start < completion.before && completion.before <= run.end
            })
        {
            runs.truncate(self.completions.len());
            return runs.into_iter().map(|run| (run, 1)).collect();
        }
        vec![(0..self.submissions.len(), self.completions.len())]
    }

    /// Notes how far the completions reach, now that all are known. The queue is `finished` up
    /// to a point, and then there is no other completion for the work before that.
    fn close(&self, finished: u64, reaches: &mut BTreeMap<usize, Reach>) {
        let point = |i: usize| self.submissions[i].point;
        // One submission of several lists.
        let together = |lists: Range<usize>| {
            point(lists.end - 1) - point(lists.start) == (lists.len() - 1) as u64
        };
        let last = self.completions.last();
        let over = last.is_some_and(|last| point(last.before - 1) <= finished);
        let mut completions = self.completions.iter();
        let mut groups = self.finished_groups().into_iter().peekable();
        while let Some((lists, count)) = groups.next() {
            let last = groups.peek().is_none();
            let over = over || !last;
            // No time names the lists of the same submission that come after these.
            let run =
                (lists.start..self.submissions.len()).take_while(|i| together(lists.start..i + 1));
            let run = if last {
                lists.start + run.count()
            } else {
                lists.end
            };
            for (n, completion) in completions.by_ref().take(count).enumerate() {
                let all = completion.before;
                let named = lists.end.min(all);
                let perhaps = lists.end.max(run).min(all);
                let end = if over && self.completions.len() == 1 {
                    perhaps
                } else {
                    named
                };
                // One for all, unless another one is missing.
                let single = count == 1 && together(lists.start..end);
                let first = point(lists.start + n);
                let known = if single { point(end - 1) } else { first };
                let reach = Reach {
                    certain: if over { known } else { first },
                    known,
                    perhaps: point(perhaps - 1),
                    one_for_each: count == lists.len() && end == perhaps && together(lists.clone()),
                };
                reaches.insert(completion.record, reach);
            }
        }
    }

    /// Whether a completion is about the use of the number that began last.
    fn is_about_new(&self, again: usize, completion: &Completion) -> bool {
        let at_ns = |i: usize| self.submissions[i].at_ns;
        let (old, new, since) = (at_ns(again - 1), at_ns(again), completion.since);
        let told = completion.took >= MEASURED && new - old >= CLOSE;
        let nearer = since.saturating_sub(old) > new.saturating_sub(since);
        // If the time does not tell, it can only be late if it is the first one.
        let new = if told {
            nearer
        } else {
            !self.completions.is_empty()
        };
        new || self.completions.len() == again
    }
}

#[derive(Default)]
struct Queue {
    submissions: u64,
    /// At least this much is finished, in the order of the queue.
    finished: u64,
}

/// For every completion that finishes something, by its record. If the recording `lost`
/// records, any completion can be missing.
pub(super) fn reaches(records: &[Recorded<Record>], lost: bool) -> BTreeMap<usize, Reach> {
    let mut reaches = BTreeMap::new();
    let mut queues: BTreeMap<QueueId, Queue> = BTreeMap::new();
    let mut numbers: BTreeMap<(QueueId, SubmissionId), Number> = BTreeMap::new();
    let over = |queue: &Queue| if lost { 0 } else { queue.finished };
    for (at, record) in records.iter().enumerate() {
        match record.what {
            Record::Input(Input::Submitted {
                queue, submission, ..
            }) => {
                let number = numbers.entry((queue, submission)).or_default();
                let queue = queues.entry(queue).or_default();
                queue.submissions += 1;
                let last = number.submissions.last();
                if last.is_some_and(|last| last.point <= queue.finished) {
                    number.again = Some(number.submissions.len());
                }
                number.submissions.push(Submission {
                    point: queue.submissions,
                    at_ns: last.map_or(0, |last| last.at_ns).max(record.at_ns),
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
                let queue = queues.entry(queue).or_default();
                let mut completion = Completion {
                    record: at,
                    since: record.at_ns.saturating_sub(delay_ns),
                    took: delay_ns,
                    before: number.submissions.len(),
                };
                if let Some(again) = number.again.take()
                    && number.is_about_new(again, &completion)
                {
                    let submissions = number.submissions.split_off(again);
                    completion.before = submissions.len();
                    let new = Number {
                        submissions,
                        ..Number::default()
                    };
                    std::mem::replace(number, new).close(over(queue), &mut reaches);
                }
                // One too many does no harm.
                if let Some(next) = number.submissions.get(number.completions.len()) {
                    queue.finished = queue.finished.max(next.point);
                    number.completions.push(completion);
                }
            }
            _ => {}
        }
    }
    // What one number tells about the end of its work can show that the last work with another
    // one is over.
    for _ in 0..2 {
        for ((queue, _), number) in &numbers {
            let queue = queues.entry(*queue).or_default();
            number.close(over(queue), &mut reaches);
            let last = number.completions.last();
            let last = last.and_then(|last| reaches.get(&last.record));
            queue.finished = last.map_or(0, |last| last.certain).max(queue.finished);
        }
    }
    reaches
}
