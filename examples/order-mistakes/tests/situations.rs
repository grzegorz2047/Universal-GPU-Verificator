//! How many of the short workloads contain what each mistake needs. This looks only at the
//! workload and at a plain replay of the correct copy. Nothing is held up.

use order_mistakes::{PLANTED, correct};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use ugv_core::explore::frames;
use ugv_core::{Event, Observed, Observer, ReplayConfig, replay};
use ugv_trace::{Input, InputTrace, ListId, Outcome, QueueId, ResourceId};

#[derive(Default)]
struct Events(Mutex<Vec<Event>>);

impl Observer for Events {
    fn observe(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

/// A list that was submitted, with what it uses and whether it writes that.
#[derive(Clone)]
struct Sent {
    frame: usize,
    queue: QueueId,
    list: Option<ListId>,
    uses: Vec<(ResourceId, bool)>,
    done_at: u64,
}

impl Sent {
    fn has(&self, id: ResourceId) -> bool {
        self.uses.iter().any(|(used, _)| *used == id)
    }

    fn writes(&self, id: ResourceId) -> bool {
        self.uses.contains(&(id, true))
    }

    /// Both use something that one of them writes.
    fn conflicts(&self, other: &Self) -> bool {
        let one = |a: &Self, b: &Self| a.uses.iter().any(|(id, write)| *write && b.has(*id));
        one(self, other) || one(other, self)
    }
}

#[derive(Default)]
struct Run {
    /// The time of each frame.
    at: Vec<u64>,
    sent: Vec<Sent>,
    /// Frame and resource.
    died: Vec<(usize, ResourceId)>,
    /// The same, for those that still had their slot.
    revived: Vec<(usize, ResourceId)>,
    uncovered: Vec<(usize, ResourceId)>,
    views: Vec<(usize, ResourceId, Option<ListId>)>,
    allocated: Vec<(usize, ResourceId, u64)>,
    freed: Vec<(usize, u64)>,
}

impl Run {
    fn new(trace: &InputTrace, config: &str) -> Self {
        let events = Arc::new(Events::default());
        let observers: [Arc<dyn Observer>; 1] = [events.clone()];
        let make = correct(config).unwrap();
        replay(trace, &ReplayConfig::default(), &*make, &observers).unwrap();
        let mut done = BTreeMap::new();
        for r in trace.records() {
            if let Input::FenceCompleted {
                queue, submission, ..
            } = r.what
            {
                done.insert((queue, submission), r.at_ns);
            }
        }
        let steps = trace.records().iter();
        let steps = steps.filter(|r| r.what == Input::Maintenance);
        let mut run = Self {
            at: steps.map(|r| r.at_ns).collect(),
            ..Self::default()
        };
        let mut lists: BTreeMap<Option<ListId>, Vec<(ResourceId, bool)>> = BTreeMap::new();
        for event in events.0.lock().unwrap().iter() {
            let Some(frame) = run.at.iter().position(|at| event.at_ns <= *at) else {
                break;
            };
            match event.what {
                Observed::Input(Input::WholeUpload { id, list, .. }) => {
                    lists.entry(list).or_default().push((id, true));
                }
                Observed::Input(Input::FirstUse { id, list, .. }) => {
                    lists.entry(list).or_default().push((id, false));
                    run.views.push((frame, id, list));
                }
                Observed::Input(Input::Submitted {
                    queue,
                    submission,
                    list,
                }) => run.sent.push(Sent {
                    frame,
                    queue,
                    list,
                    uses: lists.get(&list).cloned().unwrap_or_default(),
                    done_at: done[&(queue, submission)],
                }),
                Observed::Input(Input::Uncovered { id, .. }) => run.uncovered.push((frame, id)),
                Observed::Outcome(Outcome::ResourceEnded { resource }) => {
                    run.died.push((frame, resource));
                }
                Observed::Outcome(Outcome::ResourceRevived { resource }) => {
                    run.revived.push((frame, resource));
                }
                Observed::Outcome(Outcome::SlotAllocated {
                    resource, offset, ..
                }) => run.allocated.push((frame, resource, offset)),
                Observed::Outcome(Outcome::SlotFreed { offset, .. }) => {
                    run.freed.push((frame, offset));
                }
                _ => {}
            }
        }
        run
    }

    fn sent_in(&self, frame: usize) -> impl Iterator<Item = &Sent> {
        self.sent.iter().filter(move |s| s.frame == frame)
    }

    /// The work of earlier frames that uses a resource is over in this frame.
    fn is_ready(&self, frame: usize, id: ResourceId) -> bool {
        let earlier = self.sent.iter().filter(|s| s.frame < frame && s.has(id));
        earlier.into_iter().all(|s| s.done_at <= self.at[frame])
    }

    /// Resources that die in a frame and stay dead.
    fn gone(&self) -> impl Iterator<Item = (usize, ResourceId)> {
        let died = self.died.iter().copied();
        died.filter(|(frame, id)| !self.uncovered.iter().any(|(f, u)| f > frame && u == id))
    }

    /// Resources that die in the frame in which they are used, with their last work. All that
    /// was before is over.
    fn die_in_use(&self) -> impl Iterator<Item = (usize, ResourceId, &Sent)> {
        let died = self.died.iter().copied();
        let ready = died.filter(|(frame, id)| self.is_ready(*frame, *id));
        ready.flat_map(|(frame, id)| {
            let sent = self.sent_in(frame).filter(move |s| s.has(id));
            sent.map(move |s| (frame, id, s))
        })
    }

    fn contains(&self, name: &str) -> bool {
        match name {
            // An upload that another queue reads, on a queue to which the frame before left a
            // signal to do.
            "value-chosen-early" => self.sent.iter().any(|write| {
                let frame = write.frame;
                let reads = |s: &Sent| {
                    let mut ids = write.uses.iter().filter(|(_, write)| *write);
                    s.queue != write.queue && ids.any(|(id, _)| s.has(*id))
                };
                let mut before = self.sent_in(frame.wrapping_sub(1));
                let owed = before.any(|s| {
                    let waited_for = self.sent_in(s.frame).any(|other| {
                        let mut ids = s.uses.iter().filter(|(_, write)| *write);
                        other.queue != s.queue && ids.any(|(id, _)| other.has(*id))
                    });
                    s.queue == write.queue && !waited_for
                });
                owed && self.sent_in(frame).any(reads)
            }),
            "values-not-compared-again" => self.die_in_use().next().is_some(),
            // Two submissions that can overlap.
            "never-below-the-start" => self.sent.iter().any(|a| {
                let mut others = self.sent_in(a.frame);
                others.any(|b| a.queue != b.queue && !a.conflicts(b))
            }),
            // Comes back when its memory is about to be freed.
            "only-uses-looked-at" => self.revived.iter().any(|(frame, id)| {
                let used = self.sent_in(*frame).any(|s| s.has(*id));
                used && self.is_ready(*frame, *id)
            }),
            // Another submission that can overlap, in this frame, or in the next one if nothing
            // in this one waits for the first.
            "flag-instead-of-count" => self.die_in_use().any(|(frame, id, b)| {
                let free = |a: &Sent| a.queue != b.queue && !a.conflicts(b);
                let after = self.sent_in(frame).skip_while(|s| s.list != b.list).skip(1);
                let mut after = after.filter(|s| s.queue == b.queue || s.conflicts(b));
                let back = self.uncovered.contains(&(frame + 1, id));
                let next = !back && after.next().is_none();
                self.sent_in(frame).any(free) || next && self.sent_in(frame + 1).any(free)
            }),
            "too-young-to-be-done" => {
                let gone: Vec<_> = self.gone().collect();
                let mut all = self.die_in_use();
                all.any(|(frame, id, _)| gone.contains(&(frame, id)))
            }
            "locks-crossed" => !self.died.is_empty(),
            "busy-lists-left-alone" | "newcomers-overwritten" => self.gone().next().is_some(),
            // The next one after a slot was freed gets the same place.
            "room-before-unplace" => self.freed.iter().any(|(frame, offset)| {
                let mut next = self.allocated.iter().filter(|(f, ..)| f == &(frame + 1));
                next.next().is_some_and(|(.., start)| start == offset)
            }),
            // Two lists view something that has no memory before.
            "memory-made-twice" => self.allocated.iter().any(|(frame, id, _)| {
                let views = self.views.iter().filter(|(f, v, _)| (f, v) == (frame, id));
                let uploaded = self.sent.iter().any(|s| s.writes(*id) && s.frame == *frame);
                !uploaded && views.count() > 1
            }),
            _ => panic!("nobody knows what {name} needs"),
        }
    }
}

#[test]
fn many_workloads_contain_what_a_mistake_needs() {
    let mut rare = Vec::new();
    for planted in PLANTED {
        let runs = (1..=50).map(|seed| {
            let trace = frames(&planted.workload.short(seed));
            Run::new(&trace, planted.config)
        });
        let found = runs.filter(|run| run.contains(planted.name)).count();
        println!("{}: in {found} of 50", planted.name);
        if found < 10 {
            rare.push(planted.name);
        }
    }
    assert!(rare.is_empty(), "{rare:?}");
}
