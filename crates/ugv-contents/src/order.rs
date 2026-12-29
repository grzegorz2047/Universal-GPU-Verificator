//! Which work on the GPU ran before which other work.

use crate::record::{Kind, Recording};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// What a piece of work, or the program's processor in some line, can have seen. For each queue
/// there are two numbers: runs below the first one were finished before, and runs from the second
/// one on came after. Nobody knows about those in between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct View {
    pub before: Vec<u32>,
    pub until: Vec<u32>,
}

/// The order of all submissions.
pub(crate) struct Order {
    queues: usize,
    /// For each unit and each queue, the end of the runs that were finished before.
    before: Vec<u32>,
    /// For each unit and each queue, the first run that came after.
    until: Vec<u32>,
    /// The units that ran, each one after those that it waited for.
    pub sorted: Vec<u32>,
    /// The line of each fence, and for each queue the end of the runs that are finished then.
    known: Vec<(u32, Vec<u32>)>,
    /// For each queue the line and the end of the runs of each unit.
    submitted: Vec<Vec<(u32, u32)>>,
    /// Units that wait for each other.
    pub stuck: usize,
    /// Waits for a submission that is not in the file.
    pub unknown_waits: usize,
    /// Which units ran after such a submission. Nobody knows what it did.
    pub strange: Vec<bool>,
}

/// Adds to `all` what is in `more`.
fn join(all: &mut [u32], more: &[u32]) {
    for (a, b) in all.iter_mut().zip(more) {
        *a = (*a).max(*b);
    }
}

impl Order {
    pub fn new(recording: &Recording) -> Self {
        let Recording { units, .. } = recording;
        let queues = recording.queues.len();
        let mut on_queue: Vec<Vec<u32>> = vec![Vec::new(); queues];
        let mut place = Vec::with_capacity(units.len());
        // Lists with the same submission come right after each other.
        let mut groups: HashMap<(usize, u64), Vec<u32>> = HashMap::new();
        for (i, unit) in (0..).zip(units) {
            place.push(on_queue[unit.queue].len());
            on_queue[unit.queue].push(i);
            let group = groups.entry((unit.queue, unit.submission)).or_default();
            group.push(i);
        }
        let mut fences_of: HashMap<(usize, u64), usize> = HashMap::new();
        for (_, queue, submission) in &recording.fences {
            *fences_of.entry((*queue, *submission)).or_default() += 1;
        }
        // A fence that is missing would look like one that stands for all lists.
        let whole = recording.has_an_end() && recording.has(Kind::Fences);
        // The last unit on each queue that has a fence.
        let mut newest = vec![0; queues];
        for (_, queue, submission) in &recording.fences {
            let group = &groups[&(*queue, *submission)];
            newest[*queue] = newest[*queue].max(group[group.len() - 1]);
        }
        // What each fence finished.
        let mut seen: HashMap<(usize, u64), usize> = HashMap::new();
        let mut finished = Vec::with_capacity(recording.fences.len());
        for (line, queue, submission) in &recording.fences {
            let group = &groups[&(*queue, *submission)];
            let there = group.partition_point(|unit| units[*unit as usize].line < *line);
            let number = seen.entry((*queue, *submission)).or_default();
            // If nothing later has a fence, the recording can end before the fences of the others.
            let has_a_later_one = group[group.len() - 1] < newest[*queue];
            let is_alone = fences_of[&(*queue, *submission)] == 1;
            let one_for_all = is_alone && whole && has_a_later_one;
            let last = if one_for_all {
                there
            } else {
                (*number + 1).min(there)
            };
            *number += 1;
            finished.push(group[last - 1]);
        }

        // The nodes are all units and then all fences.
        let nodes = units.len() + finished.len();
        let line = |node: usize| match units.get(node) {
            Some(unit) => unit.line,
            None => recording.fences[node - units.len()].0,
        };
        let mut next: Vec<Vec<u32>> = vec![Vec::new(); nodes];
        let mut open = vec![0_u32; nodes];
        let mut edge = |from: usize, to: usize| {
            next[from].push(u32::try_from(to).expect("fewer than 2^32 submissions"));
            open[to] += 1;
        };
        for all in &on_queue {
            for two in all.windows(2) {
                edge(two[0] as usize, two[1] as usize);
            }
        }
        for (i, unit) in finished.iter().enumerate() {
            edge(*unit as usize, units.len() + i);
            if i > 0 {
                edge(units.len() + i - 1, units.len() + i);
            }
        }
        for (i, unit) in units.iter().enumerate() {
            let fences = &recording.fences;
            let earlier = fences.partition_point(|(line, _, _)| *line < unit.line);
            if earlier > 0 {
                edge(units.len() + earlier - 1, i);
            }
        }
        let mut unknown_waits = 0;
        let mut strange = vec![false; nodes];
        for wait in &recording.waits {
            match groups.get(&(wait.awaited, wait.submission)) {
                Some(group) => edge(group[group.len() - 1] as usize, wait.unit as usize),
                None => {
                    unknown_waits += 1;
                    strange[wait.unit as usize] = true;
                }
            }
        }

        // For each node and each queue, how many units were finished before.
        let mut counts = vec![0_u32; nodes * queues];
        let mut ready: BinaryHeap<_> = (0..nodes)
            .filter(|node| open[*node] == 0)
            .map(|node| Reverse((line(node), node)))
            .collect();
        let mut done = vec![false; nodes];
        let mut sorted = Vec::with_capacity(units.len());
        while let Some(Reverse((_, node))) = ready.pop() {
            done[node] = true;
            let mut all = counts[node * queues..(node + 1) * queues].to_vec();
            if let Some(unit) = units.get(node) {
                sorted.push(u32::try_from(node).unwrap_or(0));
                all[unit.queue] = u32::try_from(place[node] + 1).unwrap_or(0);
            }
            for to in &next[node] {
                let to = *to as usize;
                strange[to] |= strange[node];
                join(&mut counts[to * queues..(to + 1) * queues], &all);
                open[to] -= 1;
                if open[to] == 0 {
                    ready.push(Reverse((line(to), to)));
                }
            }
        }
        let end_of = |unit: u32| {
            let next = units.get(unit as usize + 1);
            next.map_or(recording.runs.len(), |next| next.first as usize)
        };
        let end_of = |unit: u32| u32::try_from(end_of(unit)).expect("fewer than 2^32 runs");
        let bound = |queue: usize, count: u32| match count {
            0 => 0,
            _ => end_of(on_queue[queue][count as usize - 1]),
        };
        let mut before = vec![0; units.len() * queues];
        let mut until = vec![0; units.len() * queues];
        for (i, unit) in units.iter().enumerate() {
            for queue in 0..queues {
                before[i * queues + queue] = bound(queue, counts[i * queues + queue]);
                let after = |other: &u32| {
                    let count = counts[*other as usize * queues + unit.queue];
                    done[*other as usize] && count as usize <= place[i]
                };
                let first = on_queue[queue].partition_point(after);
                let first = on_queue[queue].get(first);
                until[i * queues + queue] =
                    first.map_or(u32::MAX, |first| units[*first as usize].first);
            }
        }
        let known = (units.len()..nodes)
            .filter(|node| done[*node])
            .map(|node| {
                let counts = &counts[node * queues..(node + 1) * queues];
                let bounds = counts.iter().enumerate().map(|(q, count)| bound(q, *count));
                (line(node), bounds.collect())
            })
            .collect();
        let submitted = on_queue.iter().map(|all| {
            let all = all.iter();
            all.map(|unit| (units[*unit as usize].line, end_of(*unit)))
                .collect()
        });
        Self {
            queues,
            before,
            until,
            submitted: submitted.collect(),
            known,
            stuck: units.len() - sorted.len(),
            sorted,
            unknown_waits,
            strange,
        }
    }

    /// What a run can have seen.
    pub fn view(&self, recording: &Recording, run: u32) -> View {
        let unit = recording.runs[run as usize].unit as usize;
        let all = unit * self.queues..(unit + 1) * self.queues;
        let mut view = View {
            before: self.before[all.clone()].to_vec(),
            until: self.until[all].to_vec(),
        };
        let queue = recording.units[unit].queue;
        view.before[queue] = run;
        view.until[queue] = run;
        view
    }

    /// What the processor can have seen in this line.
    pub fn view_of_line(&self, line: u32) -> View {
        let known = self.known.partition_point(|(at, _)| *at < line);
        let none = || vec![0; self.queues];
        let before = self.known[..known].last();
        let until = self.submitted.iter().map(|all| {
            let count = all.partition_point(|(at, _)| *at < line);
            all[..count].last().map_or(0, |(_, end)| *end)
        });
        View {
            before: before.map_or_else(none, |(_, bounds)| bounds.clone()),
            until: until.collect(),
        }
    }

    /// Whether the first run was finished before the second one began.
    pub fn is_before(&self, recording: &Recording, first: u32, second: u32) -> bool {
        let [a, b] = [first, second].map(|run| recording.runs[run as usize].unit as usize);
        let queue = recording.units[a].queue;
        if queue == recording.units[b].queue {
            first < second
        } else {
            first < self.before[b * self.queues + queue]
        }
    }

    /// The line in which the program knew that this run was finished.
    pub fn finished(&self, recording: &Recording, run: u32) -> u32 {
        let unit = recording.runs[run as usize].unit as usize;
        let queue = recording.units[unit].queue;
        let first = self
            .known
            .partition_point(|(_, bounds)| bounds[queue] <= run);
        self.known.get(first).map_or(u32::MAX, |(line, _)| *line)
    }
}
