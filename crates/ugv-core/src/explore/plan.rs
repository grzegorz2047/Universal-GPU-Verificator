//! Which thread makes which call, and what has to be over before a call begins.
//!
//! The application must not do what it never would, or correct code is blamed. So these keep
//! their recorded order, and the first is over before the second begins:
//!
//! 1. Two inputs that name the same resource, unless both only read it. A `submitted` and a
//!    `discarded` name everything that their list uses, also when it is submitted once more.
//! 2. Everything in the same command list. Inputs without a list belong to the next submission
//!    of their queue.
//! 3. Two `submitted` or `discarded` of the same queue.
//! 4. Two maintenance steps.
//! 5. Everything on the same thread.
//! 6. A submission and all inputs that come after its `fence-completed`: the application may
//!    have acted on it.
//!
//! Everything else that is due at the same time may overlap.
//!
//! If the recording names its threads, those are used. Otherwise there is one for the
//! application, one for maintenance, and three that record command lists. Lists that are open
//! at the same time are on different ones of these, also if they are for the same queue.

use crate::Nanos;
use crate::replay::delays;
use std::collections::{BTreeMap, BTreeSet};
use ugv_trace::{Input, InputTrace, ListId, QueueId, Recorded, ResourceId, SubmissionId, UseKind};

/// So many threads record command lists, if the recording does not name its threads.
const RECORDING: usize = 3;

/// One call into the code under test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// The input. A maintenance step is one, too.
    pub input: Recorded<Input>,
    /// In which frame it is due, from 0. A maintenance step ends a frame.
    pub frame: usize,
    /// The thread that makes the call.
    pub thread: usize,
    /// These have to be over before it begins, without those of the same thread.
    pub after: Vec<usize>,
    /// The fences of these submissions have to have passed before it begins, too.
    pub(crate) fences: Vec<usize>,
    /// When the work of a submission is over at the latest.
    pub(crate) done_by: Option<Nanos>,
}

/// The calls of a workload, given to threads.
#[derive(Clone, Debug)]
pub struct Plan {
    pub(crate) inputs: InputTrace,
    pub(crate) tasks: Vec<Task>,
    /// Their names, each with its tasks in order.
    pub(crate) threads: Vec<(String, Vec<usize>)>,
    /// What the recording calls them, or numbers that are free there.
    numbers: Vec<u16>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Reads,
    Changes,
}

/// What a command list uses until now.
#[derive(Default)]
struct List {
    thread: usize,
    uses: BTreeMap<ResourceId, How>,
    submitted: bool,
    /// The last task that belongs to it.
    last: Option<usize>,
}

/// What happened to a resource.
#[derive(Default)]
struct Named {
    changed: Option<usize>,
    /// Since then.
    read: Vec<usize>,
}

/// Who gets the next command list.
struct Recording {
    /// For each thread that records, how many lists are open there.
    open: Vec<usize>,
}

impl Recording {
    fn thread(&mut self) -> usize {
        let least = (0..self.open.len()).min_by_key(|i| (self.open[*i], *i));
        let thread = least.unwrap_or(0);
        self.open[thread] += 1;
        1 + thread
    }

    fn over(&mut self, thread: usize) {
        if let Some(open) = self.open.get_mut(thread.wrapping_sub(1)) {
            *open = open.saturating_sub(1);
        }
    }
}

/// What a thread does, in a word.
fn role(tasks: &[Task], own: &[usize]) -> &'static str {
    let all = |f: fn(&Input) -> bool| own.iter().all(|t| f(&tasks[*t].input.what));
    let in_list = |input: &Input| {
        matches!(
            input,
            Input::FirstUse { .. }
                | Input::WholeUpload { .. }
                | Input::Submitted { .. }
                | Input::Discarded { .. }
        )
    };
    if all(|input| *input == Input::Maintenance) {
        "maintenance"
    } else if all(in_list) {
        "recording"
    } else if own.iter().all(|t| !in_list(&tasks[*t].input.what)) {
        "application"
    } else {
        "thread"
    }
}

impl Plan {
    /// Plans a workload that [`frames`](super::frames) has prepared.
    pub fn new(inputs: &InputTrace) -> Self {
        let delays = delays(inputs);
        let maintenance = 1 + RECORDING;
        // After these come the ones that the recording names.
        let own = maintenance + 1;
        let named_threads: BTreeSet<u16> = inputs.threads().values().copied().collect();
        let named_threads: Vec<u16> = named_threads.into_iter().collect();
        let mut threads: Vec<Vec<usize>> = vec![Vec::new(); own + named_threads.len()];

        let mut tasks: Vec<Task> = Vec::new();
        let mut named: BTreeMap<ResourceId, Named> = BTreeMap::new();
        let mut lists: BTreeMap<(QueueId, Option<ListId>), List> = BTreeMap::new();
        let mut recording = Recording {
            open: vec![0; RECORDING],
        };
        let mut queues: BTreeMap<QueueId, usize> = BTreeMap::new();
        let mut last_step = None;
        let mut submissions: BTreeMap<(QueueId, SubmissionId), Vec<usize>> = BTreeMap::new();
        // Submissions whose fences passed, and how many of them each thread knows of.
        let mut passed: Vec<usize> = Vec::new();
        let mut heard = vec![0; threads.len()];
        let mut frame = 0;
        for &input in inputs.records() {
            let i = tasks.len();
            let mut names: Vec<(ResourceId, How)> = Vec::new();
            let mut after: Vec<usize> = Vec::new();
            let thread = match input.what {
                Input::ResourceCreated { id, .. }
                | Input::RangeAssigned { id, .. }
                | Input::Pinned { id }
                | Input::Unpinned { id }
                | Input::Released { id } => {
                    names.push((id, How::Changes));
                    0
                }
                Input::Covered { id, by } | Input::Uncovered { id, by } => {
                    names.extend([(id, How::Changes), (by, How::Changes)]);
                    0
                }
                Input::FirstUse {
                    id, queue, list, ..
                }
                | Input::WholeUpload { id, queue, list } => {
                    let how = match input.what {
                        Input::FirstUse {
                            kind: UseKind::View | UseKind::Copy,
                            ..
                        } => How::Reads,
                        _ => How::Changes,
                    };
                    let list = lists.entry((queue, list)).or_default();
                    if list.last.is_none() || list.submitted {
                        list.thread = recording.thread();
                        list.uses.clear();
                        list.submitted = false;
                    }
                    let known = list.uses.entry(id).or_insert(how);
                    if how == How::Changes {
                        *known = how;
                    }
                    names.push((id, how));
                    after.extend(list.last.replace(i));
                    list.thread
                }
                Input::Submitted { queue, list, .. } | Input::Discarded { queue, list } => {
                    let list = lists.entry((queue, list)).or_default();
                    if list.last.is_none() {
                        // Nothing was recorded, so it is over at once.
                        list.thread = recording.thread();
                    }
                    if !list.submitted {
                        recording.over(list.thread);
                    }
                    list.submitted = true;
                    names.extend(list.uses.iter().map(|(id, how)| (*id, *how)));
                    after.extend(list.last.replace(i));
                    after.extend(queues.insert(queue, i));
                    let thread = list.thread;
                    if let Input::Submitted { submission, .. } = input.what {
                        submissions.entry((queue, submission)).or_default().push(i);
                    } else {
                        // What is recorded with this number from now on comes after it.
                        list.uses.clear();
                    }
                    thread
                }
                Input::Maintenance => {
                    after.extend(last_step.replace(i));
                    maintenance
                }
                Input::FenceCompleted {
                    queue, submission, ..
                } => {
                    let done = submissions.remove(&(queue, submission));
                    passed.extend(done.unwrap_or_default());
                    continue;
                }
                _ => continue,
            };
            let said = inputs.threads().get(&input.seq);
            let said = said.and_then(|number| named_threads.binary_search(number).ok());
            let thread = said.map_or(thread, |i| own + i);
            for (id, how) in names {
                let named = named.entry(id).or_default();
                after.extend(named.changed);
                if how == How::Changes {
                    after.append(&mut named.read);
                    named.changed = Some(i);
                } else {
                    named.read.push(i);
                }
            }
            let mut fences = Vec::new();
            if input.what != Input::Maintenance {
                fences.extend_from_slice(&passed[heard[thread]..]);
                heard[thread] = passed.len();
                after.extend(&fences);
            }
            after.retain(|a| *a != i && tasks[*a].thread != thread);
            after.sort_unstable();
            after.dedup();
            let done_by = match input.what {
                Input::Submitted {
                    queue, submission, ..
                } => delays.get(&(queue, submission, input.at_ns)),
                _ => None,
            };
            threads[thread].push(i);
            tasks.push(Task {
                input,
                frame,
                thread,
                after,
                fences,
                done_by: done_by.map(|delay| input.at_ns + delay),
            });
            frame += usize::from(input.what == Input::Maintenance);
        }
        // Leaves out the threads that have nothing to do.
        let last = named_threads.last().copied().unwrap_or(0);
        // Those without a number in the recording get one that is free, after all others if there
        // is room.
        let after = (last..=u16::MAX).skip(1);
        let free = after.chain(
            (1..=last)
                .rev()
                .filter(|n| named_threads.binary_search(n).is_err()),
        );
        let numbers: Vec<u16> = free
            .take(own)
            .chain(named_threads.iter().copied())
            .collect();
        let mut busy = Vec::new();
        let mut kept = Vec::new();
        for (own, number) in threads.into_iter().zip(numbers) {
            if own.is_empty() {
                continue;
            }
            kept.push(number);
            for task in &own {
                tasks[*task].thread = busy.len();
            }
            busy.push(own);
        }
        let roles: Vec<&str> = busy.iter().map(|own| role(&tasks, own)).collect();
        let name = |i: usize| {
            let same = |other: &&&str| **other == roles[i];
            let nth = roles[..=i].iter().filter(same).count();
            if roles[i] != "recording" && roles.iter().filter(same).count() == 1 {
                return roles[i].to_owned();
            }
            format!("{} {nth}", roles[i])
        };
        let names: Vec<String> = (0..busy.len()).map(name).collect();
        Self {
            inputs: inputs.clone(),
            tasks,
            threads: names.into_iter().zip(busy).collect(),
            numbers: kept,
        }
    }

    /// The workload with the thread of each input, so that a part of it keeps them.
    pub fn with_threads(&self) -> InputTrace {
        let number = |t: &Task| (t.input.seq, self.numbers[t.thread]);
        let threads = self.tasks.iter().map(number).collect();
        self.inputs.clone().with_threads(threads)
    }

    /// The workload.
    pub fn inputs(&self) -> &InputTrace {
        &self.inputs
    }

    /// The calls in the order of the recording.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// What [`with_threads`](Self::with_threads) calls each thread. It stays the same in a part
    /// of the workload.
    pub fn numbers(&self) -> &[u16] {
        &self.numbers
    }

    /// The names of the threads.
    pub fn threads(&self) -> impl Iterator<Item = &str> {
        self.threads.iter().map(|(name, _)| name.as_str())
    }

    /// Number of frames.
    pub fn frames(&self) -> usize {
        self.tasks.last().map_or(0, |t| t.frame + 1)
    }
}
