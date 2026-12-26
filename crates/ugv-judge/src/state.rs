//! The judge's own books, and rules 1 to 4 on top of them.

use crate::points::{self, Points};
use crate::ranges::{RangeMap, end_of};
use crate::trail::{self, Trail};
use crate::verdict::Findings;
use crate::{IgnoredName, JudgeConfig, Rule, Status, Verdict, Violation};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use ugv_core::{
    Access, AccessKind, BackendError, BackendOp, Call, CallId, Earlier, Event, Misnamed, Nanos,
    Observed, PlacementId, Stage, StaleCause,
};
use ugv_trace::{Content, HeapId, Outcome, QueueId, ResourceId, Snapshot};

mod deaths;
mod doubts;
mod pins;
mod uses;

use deaths::Death;
use doubts::{Doubt, Doubts, Needs, UsedSlot, add_doubt};
use pins::Pins;
use uses::Uses;

/// A position on a queue.
type Work = (QueueId, u64);

/// A resource as the application sees it. An id can be used again for another one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Owner {
    id: ResourceId,
    /// How many others had this id before.
    creation: u64,
}

/// A resource at the backend.
struct Placed {
    heap: HeapId,
    start: u64,
    end: u64,
    /// The last work on every queue that uses it.
    uses: Points,
    /// Work reads or writes it. State changes alone do not count.
    contents: bool,
    /// In a recording: other work that perhaps uses it.
    doubt: Option<Doubt>,
    /// The last event that uses it, by index.
    last_use: u64,
    /// Something else used its memory before.
    reused: bool,
    /// The slot it lies in, by number.
    slot: Option<u64>,
    resource: Option<ResourceId>,
    /// The last wrong read, to report each mistake once.
    stale: Option<StaleCause>,
    /// The resources whose recorded uses refer to it. A buffer can hold several.
    recorded_for: BTreeSet<Owner>,
    /// The last reads on every queue since the last write.
    reads: Points,
    /// The last write.
    written: Option<Work>,
    /// The last zeroing of its memory before one of its writes. Later writes have to wait
    /// for that write.
    zeroed: Points,
    /// The last reads that a write ran into, to report each once.
    overwritten_reads: Points,
    /// The same for writes. Also what was submitted before it was placed and may still
    /// run: that is reported when the memory changes hands, or as zeroing.
    overwritten_writes: Points,
}

/// Memory of a resource, as the code reported it.
struct Slot {
    /// Counts up, so that slots at the same place can be told apart.
    number: u64,
    /// The event that reported it, by index.
    since: u64,
    resource: ResourceId,
    /// Which resource with this id it was given to. See [`Owner`].
    creation: u64,
    bytes: u64,
    dead: Option<Death>,
    /// Work that uses it, other than that of resources still placed in it. Only for
    /// rule 3.
    uses: Points,
    /// In a recording: the same, but not certain.
    doubt: Option<Doubt>,
    /// In a recording: work that is not submitted, first what is certain and then what
    /// is not.
    needed: [Needs; 2],
}

impl Slot {
    fn owner(&self) -> Owner {
        Owner {
            id: self.resource,
            creation: self.creation,
        }
    }
}

/// What happened at one place of a heap.
#[derive(Default)]
struct Region {
    end: u64,
    trail: Trail,
}

/// Work that may still use memory that was freed.
#[derive(Clone)]
struct Flying {
    uses: Points,
    /// The same for each slot or placement that was freed, with its resource.
    freed: Vec<(PlacementId, Option<ResourceId>, Points)>,
}

impl Flying {
    fn new(id: PlacementId, resource: Option<ResourceId>, uses: Points) -> Self {
        Self {
            uses: uses.clone(),
            freed: vec![(id, resource, uses)],
        }
    }

    fn join(&mut self, other: &Self) {
        self.uses.join(&other.uses);
        for freed in &other.freed {
            match self.freed.iter_mut().find(|(id, ..)| *id == freed.0) {
                Some((.., mine)) => mine.join(&freed.2),
                None => self.freed.push(freed.clone()),
            }
        }
    }
}

#[derive(Default)]
struct Heap {
    /// Nobody said that it was created, it was only used.
    implicit: bool,
    /// The size at the backend, if it exists there.
    real: Option<u64>,
    /// The size the code reported, if it exists there.
    reported: Option<u64>,
    placed: RangeMap<PlacementId>,
    slots: RangeMap<Slot>,
    /// Memory that has been used by a resource which is gone.
    used: RangeMap<()>,
    /// Resources that are gone while work still used them, if that is allowed.
    flying: RangeMap<Flying>,
    /// The same if it is not certain that the work used them.
    doubts: RangeMap<Vec<Doubt>>,
    /// The last zeroing copy of each range on every queue, while any may still run. A later
    /// one on another queue does not have to wait for the one before.
    zeros: RangeMap<Points>,
    /// The last zeroing copy on each queue.
    zeroed: Points,
    /// In a recording: for each range, the first submissions that certainly come after
    /// its zeroing copies.
    cleared: RangeMap<Points>,
    regions: BTreeMap<u64, Region>,
    trail: Trail,
}

impl Heap {
    fn implicit() -> Self {
        Self {
            implicit: true,
            ..Self::default()
        }
    }

    fn region(&mut self, start: u64, end: u64) -> &mut Trail {
        let region = self.regions.entry(start).or_default();
        region.end = end;
        &mut region.trail
    }

    /// The resource whose slot shares memory with a range.
    fn resource_at(&self, start: u64, end: u64) -> Option<ResourceId> {
        let mut slots = self.slots.overlapping(start, end);
        slots.next().map(|(_, _, slot)| slot.resource)
    }

    fn trails(&self, start: u64, end: u64) -> impl Iterator<Item = &Trail> {
        let before = self.regions.range(..start).next_back();
        let before = before.filter(|(_, r)| r.end > start);
        let inside = self.regions.range(start..end.max(start)).take(16);
        before.into_iter().chain(inside).map(|(_, r)| &r.trail)
    }
}

#[derive(Default)]
struct Queue {
    trail: Trail,
    /// The last submission.
    submitted: u64,
    /// When fences reached which position.
    reached: Vec<(u64, Nanos)>,
    /// In a recording: when completions reached which position that also have another
    /// meaning, unless there is one for each submission.
    perhaps_reached: Vec<(u64, Nanos)>,
}

impl Queue {
    /// When a fence first told that `point` is finished, for certain or perhaps.
    fn finished_at(&self, point: u64, perhaps: bool) -> Option<Nanos> {
        let first = |reached: &[(u64, Nanos)]| {
            let i = reached.partition_point(|(p, _)| *p < point);
            reached.get(i).map(|(_, at)| *at)
        };
        let certain = first(&self.reached);
        let sooner = first(&self.perhaps_reached).filter(|_| perhaps);
        certain.into_iter().chain(sooner).min()
    }
}

/// What a violation is about. Decides which events are shown with it.
enum About {
    /// The last events, whatever they were.
    Everything,
    Heap(HeapId),
    Range(HeapId, u64, u64),
}

/// What the calls since the last look at the books changed.
#[derive(Default)]
struct Changed {
    heaps: BTreeSet<HeapId>,
    placements: BTreeSet<PlacementId>,
    /// Slots that were freed: heap, range and number.
    freed: Vec<(HeapId, u64, u64, u64)>,
    /// Violations without a known resource: position in the list and memory. The
    /// slot may still be reported in the same call.
    unnamed: Vec<(usize, HeapId, u64, u64)>,
    /// Memory for which an overlap has been reported.
    overlaps: Vec<(HeapId, u64, u64)>,
    /// Slots that were freed although their resource is pinned.
    losses: Vec<pins::Loss>,
}

#[derive(Default)]
pub(crate) struct State {
    config: JudgeConfig,
    findings: Findings,
    /// Time and sequence number of the current event.
    at: Nanos,
    seq: u64,
    index: u64,
    /// Time without that spent inside calls, in which no maintenance can run.
    now: Nanos,
    in_calls: Nanos,
    called_at: Nanos,
    returned_at: Nanos,
    /// The calls that did not return yet, in the order in which they began. They can end in
    /// any order.
    open: Vec<CallId>,
    /// The call that the current event belongs to, if it is known.
    call: Option<CallId>,
    latest: Trail,
    queues: BTreeMap<QueueId, Queue>,
    /// All work that the code can know to be finished.
    known: Points,
    /// In a recording: work that is perhaps finished, too.
    perhaps_known: Points,
    heaps: BTreeMap<HeapId, Heap>,
    placements: BTreeMap<PlacementId, Placed>,
    /// The creations that were seen: how many others had the id before.
    creations: BTreeMap<ResourceId, u64>,
    /// Where the slots of a resource are, in the order of their allocation.
    slots_of: BTreeMap<ResourceId, Vec<(HeapId, u64)>>,
    /// Number for the next slot or death.
    next: u64,
    /// Dead slots by the time and the death at which to look at them.
    deadlines: BTreeMap<(Nanos, u64), (HeapId, u64)>,
    changed: Changed,
    pins: Pins,
    uses: Uses,
    doubts: Doubts,
    /// Reports of a death that can mean one of several resources with the same id.
    unclear_ends: BTreeMap<ResourceId, u64>,
    /// In a recording: names of slots that say nothing, and the first of them.
    ignored_names: u64,
    first_ignored_names: Vec<IgnoredName>,
    /// The same for slots that the resource had before.
    lost_slots_named: u64,
    first_lost_slots_named: Vec<IgnoredName>,
    /// The code is told to give everything back.
    finishing: bool,
    /// Slots and heaps that were part of a mistake. Their end is no further one.
    forgiven_slots: BTreeSet<(HeapId, u64, ResourceId)>,
    forgiven_heaps: BTreeSet<HeapId>,
    /// Which kinds of report the code makes at all.
    reports_heaps: bool,
    reports_slots: bool,
    reports_deaths: bool,
    reports_figures: bool,
    /// The differences found in the last snapshot.
    drift: [i128; 3],
}

/// Part of the message if two things are in one place.
const NO_SHARING: &str = "resources that share memory on purpose are not supported yet";

fn list(work: &[Work]) -> String {
    let work: Vec<String> = work.iter().map(|(q, p)| format!("{q} #{p}")).collect();
    work.join(" and ")
}

pub(crate) fn ms(ns: Nanos) -> String {
    format!("{}.{:03} ms", ns / 1_000_000, ns / 1_000 % 1_000)
}

/// True if work at `point` of `other` is certain to be over before work on
/// `queue` that has `after` before it.
fn ordered(known: &Points, queue: QueueId, after: &[u64], (other, point): Work) -> bool {
    other == queue || points::at(after, other) >= point || known.get(other) >= point
}

/// The rule, and the [`kind`](crate::Violation::kind) of the violation.
type Reason = (Rule, &'static str);

impl State {
    pub fn new(config: JudgeConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    pub fn observe(&mut self, event: &Event) {
        self.at = event.at_ns;
        self.seq = event.seq;
        self.index = event.index;
        self.call = event.call.filter(|call| self.open.contains(call));
        if self.open.is_empty() {
            self.now = self.now.max(self.at.saturating_sub(self.in_calls));
            self.look_at_deadlines();
        }
        match &event.what {
            Observed::Begin(stage) => {
                if *stage == Stage::Finish {
                    self.finishing = true;
                    // Nothing that is recorded will be submitted any more.
                    self.uses = Uses::default();
                }
                if self.open.is_empty() {
                    self.settle();
                    self.called_at = self.at;
                }
                self.open.extend(event.call);
            }
            Observed::End(stage) => {
                let Some(call) = self.call else {
                    return;
                };
                self.pins_heard(call);
                self.uses_heard(call);
                self.finishing &= *stage != Stage::Finish;
                self.open.retain(|open| *open != call);
                if self.open.is_empty() {
                    self.in_calls += self.at.saturating_sub(self.called_at);
                    self.returned_at = self.at;
                    self.settle();
                    if *stage == Stage::Finish && self.has(Content::Shutdown) {
                        self.check_nothing_left();
                    }
                }
            }
            Observed::Input(input) => {
                self.input(input, event);
                self.hear_of_use(input);
            }
            Observed::Outcome(Outcome::StepDone { .. }) => {}
            Observed::Op(op) => {
                let note = trail::shorten(event);
                self.latest.push(&note);
                self.op(op, &note);
            }
            Observed::Outcome(outcome) => {
                let note = trail::shorten(event);
                self.latest.push(&note);
                self.outcome(outcome, &note);
            }
        }
    }

    pub fn verdict(&self) -> Verdict {
        let findings = self.with_open_losses();
        let status = |rule| {
            let missing = self.missing(rule);
            if let Some(why) = missing {
                return (rule, Status::Skipped { why });
            }
            let unchecked = match rule {
                Rule::ReuseAfterFence => "no memory was reused",
                Rule::CleanBeforeRead => "no reused memory was read",
                Rule::ReclaimInTime if self.reports_deaths => "no dead slot was reclaimed or due",
                Rule::ReclaimInTime => "the code does not report dead resources",
                Rule::BooksBalance if self.config.unfinished => {
                    "nothing to compare, and the recording is cut off or lost records, so what is \
                     left at its end says nothing"
                }
                Rule::BooksBalance if !self.open.is_empty() => {
                    "a call was open whenever there was something to compare"
                }
                Rule::BooksBalance => "the code reports neither heaps nor slots nor memory figures",
                Rule::BoundedWork => "needs runs with many waiting resources",
                Rule::Custom(_) => "not a built-in rule",
            };
            (rule, findings.status(rule, unchecked))
        };
        let (open, open_cases) = findings.open();
        Verdict {
            rules: Rule::ALL.into_iter().map(status).collect(),
            violations: findings.listed().to_vec(),
            open,
            open_cases,
            ignored_names: self.ignored_names,
            first_ignored_names: self.first_ignored_names.clone(),
            lost_slots_named: self.lost_slots_named,
            first_lost_slots_named: self.first_lost_slots_named.clone(),
        }
    }

    /// The call in which the code hears of the current input: its own, or else the last one
    /// that began. None if no call is open.
    fn asking(&self) -> Option<CallId> {
        self.call.or(self.open.last().copied())
    }

    fn has(&self, content: Content) -> bool {
        self.config.contents.contains(&content)
    }

    /// Why `rule` cannot be applied to this run, whatever happens in it.
    fn missing(&self, rule: Rule) -> Option<&'static str> {
        if self.config.off.contains(&rule) {
            return Some("switched off");
        }
        let needs = |list: &[Content]| {
            let missing = list.iter().find(|c| !self.has(**c))?;
            Some(match missing {
                Content::Allocations => "the recording contains no `allocations`",
                Content::Submissions => "the recording contains no `submissions`",
                Content::Fences => "the recording contains no `fences`",
                Content::Lifetimes => "the recording contains no `lifetimes`",
                _ => "the recording does not contain what the rule needs",
            })
        };
        use Content::{Allocations, Fences, Lifetimes, Submissions};
        match rule {
            Rule::ReuseAfterFence => needs(&[Allocations, Submissions, Fences]),
            Rule::CleanBeforeRead if !self.config.knows_reads => {
                Some("a recording does not say which queue waits for which; replay it")
            }
            Rule::ReclaimInTime => {
                let missing = needs(&[Allocations, Lifetimes, Submissions, Fences]);
                missing.or((!self.has(Content::Uses)).then_some(
                    "the recording contains no `uses`, so nobody can tell if dead memory is \
                     needed by work that is recorded and not submitted",
                ))
            }
            Rule::BooksBalance if !self.has(Content::Heaps) => needs(&[Allocations]),
            _ => None,
        }
    }

    /// Reports a violation. `queues` are those involved.
    fn broken(
        &mut self,
        (rule, kind): Reason,
        about: About,
        queues: &[Work],
        resource: Option<ResourceId>,
        message: impl FnOnce() -> String,
    ) {
        if self.missing(rule).is_some() || !self.findings.count(rule, self.config.list_at_most) {
            return;
        }
        let violation = self.violation((rule, kind), &about, queues, resource, message());
        let position = self.findings.list(violation);
        if let (None, About::Range(heap, start, end)) = (resource, about) {
            self.changed.unnamed.push((position, heap, start, end));
        }
    }

    /// Describes what is wrong now, with the events that led to it.
    fn violation(
        &self,
        (rule, kind): Reason,
        about: &About,
        queues: &[Work],
        resource: Option<ResourceId>,
        message: String,
    ) -> Violation {
        let side = queues.iter().filter_map(|(q, _)| self.queues.get(q));
        let side = side.map(|q| &q.trail);
        let recent = match about {
            About::Everything => trail::join([&self.latest], side),
            About::Heap(heap) => trail::join(self.heaps.get(heap).map(|h| &h.trail), side),
            About::Range(heap, start, end) => {
                let heap = self.heaps.get(heap).into_iter();
                trail::join(heap.flat_map(|h| h.trails(*start, *end)), side)
            }
        };
        Violation {
            rule,
            kind,
            seq: self.seq,
            at_ns: self.at,
            resource,
            message,
            recent,
        }
    }

    fn check(&mut self, rule: Rule) {
        self.findings.check(rule);
    }

    fn op(&mut self, op: &BackendOp, note: &Arc<Event>) {
        let needs = match op {
            BackendOp::HeapCreated { .. } | BackendOp::HeapDestroyed { .. } => Some(Content::Heaps),
            BackendOp::Placed { .. } | BackendOp::Unplaced { .. } => Some(Content::Allocations),
            _ => None,
        };
        if needs.is_some_and(|content| !self.has(content)) {
            return;
        }
        match *op {
            BackendOp::HeapCreated { heap, bytes, .. } => {
                let h = self.heaps.entry(heap).or_default();
                h.implicit = false;
                h.real = Some(bytes);
                h.trail.push(note);
                self.changed.heaps.insert(heap);
            }
            BackendOp::HeapDestroyed { heap, .. } => self.heap_destroyed(heap, note),
            BackendOp::Placed {
                placement,
                heap,
                offset,
                bytes,
            } => self.placed(placement, heap, offset, end_of(offset, bytes), note),
            BackendOp::Unplaced { placement } => self.unplaced(placement, note),
            BackendOp::Submitted {
                queue,
                point,
                ref accesses,
                ref after,
            } => {
                self.uses.submitted(queue, self.index, self.call);
                self.queues.entry(queue).or_default().submitted = point;
                for access in accesses {
                    self.used(queue, point, *access, after, note);
                }
            }
            BackendOp::ZerosCopied {
                queue,
                point,
                heap,
                offset,
                bytes,
                ref after,
            } => {
                let range = (heap, offset, end_of(offset, bytes));
                self.zeros_copied(queue, point, range, after, note);
            }
            BackendOp::StaleRead {
                queue,
                point,
                placement,
                offset,
                cause,
                ..
            } => self.stale_read((queue, point), placement, offset, cause),
            BackendOp::UnorderedWrite {
                queue,
                point,
                placement,
                other,
                other_at,
                earlier,
            } => self.unordered_write((queue, point), placement, (other, other_at), earlier),
            BackendOp::Recorded { placement, unclear } => {
                self.recorded(placement, unclear, true);
            }
            BackendOp::RecordedOver { placement, unclear } => {
                self.recorded(placement, unclear, false);
            }
            BackendOp::UsesSlot {
                queue,
                point,
                placement,
                resource,
                heap,
                offset,
                bytes,
                taken_by,
                heap_gone,
                unclear,
            } => {
                let used = UsedSlot {
                    work: (queue, point),
                    slot: placement,
                    resource,
                    range: (heap, offset, end_of(offset, bytes)),
                    taken_by,
                    heap_gone,
                    unclear,
                };
                self.uses_slot(used, note);
            }
            BackendOp::NameIgnored {
                resource,
                queue,
                list,
                heap,
                offset,
                why,
            } => {
                let (count, first) = match why {
                    Misnamed::Lost { .. } => {
                        (&mut self.lost_slots_named, &mut self.first_lost_slots_named)
                    }
                    _ => (&mut self.ignored_names, &mut self.first_ignored_names),
                };
                *count += 1;
                if first.len() < self.config.list_at_most {
                    first.push(IgnoredName {
                        seq: self.seq,
                        at_ns: self.at,
                        resource,
                        queue,
                        list,
                        heap,
                        offset,
                        why,
                    });
                }
            }
            BackendOp::PerhapsFinished {
                queue,
                point,
                one_for_each,
            } => {
                let q = self.queues.entry(queue).or_default();
                q.trail.push(note);
                let last = q.perhaps_reached.last().map_or(0, |(last, _)| *last);
                if !one_for_each && last < point {
                    q.perhaps_reached.push((point, self.now));
                }
                self.perhaps_known.raise(queue, point);
            }
            BackendOp::Signaled { queue, .. } | BackendOp::QueueWaited { queue, .. } => {
                self.queues.entry(queue).or_default().trail.push(note);
            }
            BackendOp::FenceReached {
                queue,
                point,
                at_ns,
                ..
            } => {
                // Told late, but still counted from when it happened.
                let since = at_ns.max(self.returned_at).saturating_sub(self.in_calls);
                let since = since.min(self.now);
                let q = self.queues.entry(queue).or_default();
                q.trail.push(note);
                if q.reached.last().is_none_or(|(last, _)| *last < point) {
                    let last = q.reached.last().map_or(0, |(_, at)| *at);
                    q.reached.push((point, since.max(last)));
                }
            }
            BackendOp::FenceObserved {
                queue,
                ref finished,
                ..
            } => {
                self.queues.entry(queue).or_default().trail.push(note);
                self.known.join_all(finished);
            }
            BackendOp::Failed {
                call, error, why, ..
            } => {
                let refused = call == Call::Submit && error == BackendError::Invalid;
                self.uses.call_failed(self.index, refused, self.call);
                if matches!(error, BackendError::Invalid | BackendError::NotSignaled) {
                    self.broken(
                        (Rule::BooksBalance, "call refused"),
                        About::Everything,
                        &[],
                        None,
                        || {
                            let colon = if why.is_empty() { "" } else { ": " };
                            format!("the call {call:?} was refused, {error}{colon}{why}")
                        },
                    );
                }
            }
        }
    }

    fn heap_destroyed(&mut self, heap: HeapId, note: &Arc<Event>) {
        let Some(h) = self.heaps.get_mut(&heap) else {
            return;
        };
        h.real = None;
        h.implicit = false;
        h.trail.push(note);
        let running = h.zeroed.beyond(&self.known);
        self.changed.heaps.insert(heap);
        if !running.is_empty() && !self.config.may_free_in_flight {
            self.broken(
                (Rule::ReuseAfterFence, "heap destroyed during its zeroing"),
                About::Heap(heap),
                &running,
                None,
                || {
                    format!(
                        "{heap} was destroyed although the code cannot know that the zeroing at \
                     {} is finished",
                        list(&running)
                    )
                },
            );
        }
    }

    fn placed(&mut self, id: PlacementId, heap: HeapId, start: u64, end: u64, note: &Arc<Event>) {
        let h = self.heaps.entry(heap).or_insert_with(Heap::implicit);
        h.region(start, end).push(note);
        let mut reused = h.used.overlapping(start, end).next().is_some();
        let mut running = Points::default();
        let mut freed = Vec::new();
        for (_, _, flying) in h.flying.cut(start, end) {
            reused = true;
            running.join(&flying.uses);
            freed.extend(flying.freed);
        }
        let doubts = h.take_doubts(start, end);
        let below = h.placed.evict(start, end);
        for (s, e, old) in &below {
            if let Some(old) = self.placements.get(old)
                && !old.uses.is_empty()
            {
                reused = true;
                running.join(&old.uses);
                h.used.cover(*s, *e);
            }
        }
        h.placed.insert(start, end, id);
        let resource = h.resource_at(start, end);
        let mut earlier = Points::default();
        for (queue, q) in &self.queues {
            earlier.raise(*queue, q.submitted);
        }
        self.placements.insert(
            id,
            Placed {
                heap,
                start,
                end,
                uses: Points::default(),
                contents: false,
                doubt: None,
                last_use: 0,
                reused,
                slot: None,
                resource,
                stale: None,
                recorded_for: BTreeSet::new(),
                reads: Points::default(),
                written: None,
                zeroed: Points::default(),
                overwritten_reads: Points::default(),
                overwritten_writes: earlier,
            },
        );
        self.changed.placements.insert(id);
        if let Some((s, e, old)) = below.first() {
            self.overlap((heap, start, end), resource, || {
                format!("{id} was placed at {start:#x}..{end:#x} of {heap}, where {old} still is ({s:#x}..{e:#x}); {NO_SHARING}")
            });
        }
        let running = running.beyond(&self.known);
        let assumed = if self.has(Content::Uses) {
            ""
        } else {
            " (the recording does not say what work uses, so all memory allocated at that time is \
             assumed)"
        };
        let sure = |running: &[Work]| -> Vec<Work> {
            let perhaps = |(queue, point): &Work| self.perhaps_known.get(*queue) >= *point;
            running.iter().filter(|w| !perhaps(w)).copied().collect()
        };
        let certain = sure(&running);
        if certain.is_empty() {
            self.reused_between_completions(id, (heap, start, end), freed);
        } else {
            let running = certain;
            let (blamed, others): (Vec<_>, Vec<_>) = freed
                .into_iter()
                .partition(|(.., uses)| !sure(&uses.beyond(&self.known)).is_empty());
            self.blame_slots(blamed.into_iter().map(|(id, ..)| id));
            self.broken(
                (Rule::ReuseAfterFence, "placed over used memory"),
                About::Range(heap, start, end),
                &running,
                resource,
                || {
                    format!(
                        "{id} was placed at {start:#x}..{end:#x} of {heap}, but the code cannot know \
                     that the work at {}, which uses this memory, is finished{assumed}",
                        list(&running)
                    )
                },
            );
            // The new one can cover other slots, too.
            self.reused_between_completions(id, (heap, start, end), others);
        }
        if reused && running.is_empty() {
            self.check(Rule::ReuseAfterFence);
        }
        self.reused_in_doubt(id, (heap, start, end), doubts);
    }

    /// Reports two things in one place, unless that was done in the same call.
    fn overlap(
        &mut self,
        (heap, start, end): (HeapId, u64, u64),
        resource: Option<ResourceId>,
        message: impl FnOnce() -> String,
    ) {
        let known = |&(h, s, e): &(HeapId, u64, u64)| h == heap && s < end && start < e;
        if !self.changed.overlaps.iter().any(known) {
            let about = About::Range(heap, start, end);
            self.broken(
                (Rule::BooksBalance, "two things in one place"),
                about,
                &[],
                resource,
                message,
            );
        }
        self.changed.overlaps.push((heap, start, end));
    }

    fn unplaced(&mut self, id: PlacementId, note: &Arc<Event>) {
        let Some(p) = self.placements.remove(&id) else {
            return;
        };
        let (heap, start, end) = (p.heap, p.start, p.end);
        self.unplaced_while_pinned(&p);
        let running = p.uses.beyond(&self.known);
        if running.is_empty() || self.config.may_free_in_flight {
            self.unplaced_while_recorded(id, &p);
        }
        let Some(h) = self.heaps.get_mut(&heap) else {
            return;
        };
        h.region(start, end).push(note);
        if h.placed.get(start).is_some_and(|(_, found)| *found == id) {
            h.placed.remove(start);
        }
        if !p.uses.is_empty() {
            h.used.cover(start, end);
            for slot in h.slots.overlapping_mut(start, end) {
                slot.uses.join(&p.uses);
            }
        }
        if let Some(doubt) = &p.doubt {
            h.add_doubt(start, end, doubt);
            for slot in h.slots.overlapping_mut(start, end) {
                add_doubt(&mut slot.doubt, doubt);
            }
        }
        let resource = h.resource_at(start, end).or(p.resource);
        if running.is_empty() {
            return;
        }
        if self.config.may_free_in_flight {
            let flying = Flying::new(id, p.resource, p.uses);
            h.flying.join(start, end, &flying, Flying::join);
            return;
        }
        self.broken(
            (Rule::ReuseAfterFence, "destroyed while in use"),
            About::Range(heap, start, end),
            &running,
            resource,
            || {
                format!(
                    "{id} at {start:#x}..{end:#x} of {heap} was destroyed although the code cannot know \
                 that the work at {} is finished",
                    list(&running)
                )
            },
        );
    }

    /// A submission uses a resource.
    fn used(
        &mut self,
        queue: QueueId,
        point: u64,
        access: Access,
        after: &[u64],
        note: &Arc<Event>,
    ) {
        let id = access.placement;
        self.use_submitted(queue, id);
        let Some(p) = self.placements.get_mut(&id) else {
            return;
        };
        let Some(h) = self.heaps.get_mut(&p.heap) else {
            return;
        };
        let (heap, start, end) = (p.heap, p.start, p.end);
        h.region(start, end).push_use(note, access);
        p.uses.raise(queue, point);
        p.last_use = self.index;
        p.contents |= access.kind != AccessKind::Touch;
        match access.kind {
            AccessKind::Touch => return,
            AccessKind::Read => {
                p.reads.raise(queue, point);
                if p.reused {
                    self.check(Rule::CleanBeforeRead);
                }
                return;
            }
            AccessKind::WritePart | AccessKind::WriteAll => {
                let reads = std::mem::take(&mut p.reads);
                let mut earlier = reads.iter().chain(p.written.replace((queue, point)));
                if !self.config.recorded && earlier.any(|(other, _)| other != queue) {
                    self.findings.check(Rule::ReuseAfterFence);
                }
            }
        }
        if h.zeros.is_empty() {
            return;
        }
        if h.zeroed.beyond(&self.known).is_empty() {
            h.zeros.clear();
            return;
        }
        let mut running = Points::default();
        let copies = h.zeros.overlapping(start, end);
        for (other, at) in copies.flat_map(|(_, _, copies)| copies.iter()) {
            if at > p.zeroed.get(other) {
                p.zeroed.raise(other, at);
                if !ordered(&self.known, queue, after, (other, at)) {
                    running.raise(other, at);
                }
            }
        }
        if running.is_empty() {
            return;
        }
        // The fake GPU tells it, too.
        p.overwritten_writes.join(&running);
        let resource = h.resource_at(start, end).or(p.resource);
        let about = About::Range(heap, start, end);
        let copies: Vec<Work> = running.iter().collect();
        let mut queues = copies.clone();
        queues.push((queue, point));
        self.broken(
            (Rule::ReuseAfterFence, "written during its zeroing"),
            about,
            &queues,
            resource,
            || {
                format!(
                    "{queue} #{point} writes {id} while the zeroing of its memory at {} may still \
                 run and erase the new contents",
                    list(&copies)
                )
            },
        );
    }

    fn zeros_copied(
        &mut self,
        queue: QueueId,
        point: u64,
        (heap, start, end): (HeapId, u64, u64),
        after: &[u64],
        note: &Arc<Event>,
    ) {
        let h = self.heaps.entry(heap).or_insert_with(Heap::implicit);
        if h.zeroed.beyond(&self.known).is_empty() {
            h.zeros.clear();
        }
        let mut copy = Points::default();
        copy.raise(queue, point);
        h.zeros.join(start, end, &copy, Points::join);
        h.zeroed.raise(queue, point);
        for slot in h.slots.overlapping_mut(start, end) {
            slot.uses.raise(queue, point);
        }
        let mut places: Vec<(u64, u64)> = Vec::new();
        let mut reused = h.used.overlapping(start, end).next().is_some();
        let mut conflict: Option<(Vec<Work>, Option<ResourceId>)> = None;
        let mut judge = |uses: &Points, resource| {
            reused = true;
            let running = uses.iter();
            let running: Vec<_> = running
                .filter(|w| !ordered(&self.known, queue, after, *w))
                .collect();
            if !running.is_empty() && conflict.is_none() {
                conflict = Some((running, resource));
            }
        };
        for (s, e, id) in h.placed.overlapping(start, end) {
            if places.len() < 64 {
                places.push((s, e));
            }
            // State changes before the first real use are part of the setup.
            if let Some(p) = self.placements.get(id)
                && p.contents
            {
                judge(&p.uses, p.resource);
            }
        }
        for (_, _, flying) in h.flying.overlapping(start, end) {
            judge(&flying.uses, None);
        }
        if places.is_empty() {
            places.push((start, end));
        }
        for (s, e) in places {
            h.region(s, e).push(note);
        }
        let Some((running, resource)) = conflict else {
            if reused {
                self.check(Rule::ReuseAfterFence);
            }
            return;
        };
        h.flying.evict(start, end);
        let resource = resource.or_else(|| h.resource_at(start, end));
        let about = About::Range(heap, start, end);
        self.broken(
            (Rule::ReuseAfterFence, "zeroed while in use"),
            about,
            &running,
            resource,
            || {
                format!(
                    "{queue} #{point} zeroes {start:#x}..{end:#x} of {heap}, but does not wait for \
                 the work at {}, which uses this memory",
                    list(&running)
                )
            },
        );
    }

    /// `writer` does not wait for `other`, which reads or writes the same memory.
    fn unordered_write(&mut self, writer: Work, id: PlacementId, other: Work, earlier: Earlier) {
        let (queue, _) = writer;
        if ordered(&self.known, queue, &[], other) {
            return;
        }
        let Some(p) = self.placements.get_mut(&id) else {
            return;
        };
        let known = match earlier {
            Earlier::Reads => &mut p.overwritten_reads,
            Earlier::Writes => &mut p.overwritten_writes,
        };
        if known.get(other.0) >= other.1 {
            return;
        }
        known.raise(other.0, other.1);
        let (heap, start, end) = (p.heap, p.start, p.end);
        let h = self.heaps.get(&heap);
        let resource = h.and_then(|h| h.resource_at(start, end)).or(p.resource);
        let name = resource.map_or_else(|| id.to_string(), |r| format!("{r} ({id})"));
        let about = About::Range(heap, start, end);
        let queues = [writer, other];
        let does = match earlier {
            Earlier::Reads => "read",
            Earlier::Writes => "write",
        };
        self.broken((Rule::ReuseAfterFence, "written while in use"), about, &queues, resource, || {
            format!(
                "{} writes {name} while {} may still {does} it; {queue} has to wait for the fence \
                 of {} first",
                list(&[writer]),
                list(&[other]),
                other.0
            )
        });
    }

    fn stale_read(&mut self, reader: Work, id: PlacementId, offset: u64, cause: StaleCause) {
        let mut resource = None;
        let mut about = About::Everything;
        if let Some(p) = self.placements.get_mut(&id) {
            if p.stale.replace(cause) == Some(cause) {
                return;
            }
            let h = self.heaps.get(&p.heap);
            resource = h.and_then(|h| h.resource_at(p.start, p.end)).or(p.resource);
            about = About::Range(p.heap, p.start, p.end);
        }
        let (queue, point) = reader;
        let mut queues = vec![reader];
        let (kind, why) = match cause {
            StaleCause::OldContents { written_by } => {
                let why = format!("still holds what {written_by} wrote");
                ("old contents read", why)
            }
            StaleCause::NotVisible {
                queue: writer,
                point,
            } => {
                if writer != queue {
                    queues.push((writer, point));
                }
                let why =
                    format!("is written by {writer} #{point}, for which {queue} does not wait");
                ("read without waiting for the write", why)
            }
        };
        self.broken(
            (Rule::CleanBeforeRead, kind),
            about,
            &queues,
            resource,
            || format!("{queue} #{point} reads {id}, but its memory at {offset:#x} {why}"),
        );
    }

    fn outcome(&mut self, outcome: &Outcome, note: &Arc<Event>) {
        let needs = match outcome {
            Outcome::HeapCreated { .. } | Outcome::HeapDestroyed { .. } => Some(Content::Heaps),
            Outcome::SlotAllocated { .. } | Outcome::SlotFreed { .. } => Some(Content::Allocations),
            _ => None,
        };
        if needs.is_some_and(|content| !self.has(content)) {
            return;
        }
        match *outcome {
            Outcome::HeapCreated { heap, bytes, .. } => {
                let h = self.heaps.entry(heap).or_default();
                h.implicit = false;
                h.reported = Some(bytes);
                h.trail.push(note);
                self.heap_reported(heap);
            }
            Outcome::HeapDestroyed { heap, bytes } => {
                let Some(h) = self.heaps.get_mut(&heap) else {
                    if !self.forgiven_heaps.remove(&heap) {
                        let about = About::Everything;
                        self.broken(
                            (Rule::BooksBalance, "unknown heap destroyed"),
                            about,
                            &[],
                            None,
                            || format!("{heap} was reported destroyed, but does not exist"),
                        );
                    }
                    return;
                };
                h.trail.push(note);
                let before = h.reported.take();
                self.heap_reported(heap);
                if let Some(before) = before.filter(|b| *b != bytes) {
                    let about = About::Heap(heap);
                    self.broken((Rule::BooksBalance, "heap size differs"), about, &[], None, || {
                        format!(
                            "{heap} was reported with {before} bytes, but destroyed with {bytes}"
                        )
                    });
                }
            }
            Outcome::SlotAllocated {
                resource,
                heap,
                offset,
                bytes,
            } => self.slot_allocated(resource, heap, offset, bytes, note),
            Outcome::SlotFreed {
                resource,
                heap,
                offset,
                bytes,
            } => self.slot_freed(resource, heap, offset, bytes, note),
            Outcome::ResourceEnded { resource } => self.ended(resource, note),
            Outcome::ResourceRevived { resource } => self.revived(resource, note),
            Outcome::Snapshot(ref figures)
                if self.open.is_empty() && self.has(Content::Snapshots) =>
            {
                self.settle();
                self.compare_figures(figures);
            }
            Outcome::ZeroingIssued {
                queue,
                heap,
                offset,
                bytes,
            } if self.config.recorded => {
                self.zeroing_recorded(queue, (heap, offset, end_of(offset, bytes)), note);
            }
            // Otherwise the backend has seen it. Steps are not judged by their reports.
            _ => {}
        }
    }

    /// The recording does not tell when a zeroing copy ends. It is over for certain when
    /// something is finished that was submitted on the same queue after it. Until then,
    /// it can need the slots in this range.
    fn zeroing_recorded(
        &mut self,
        queue: QueueId,
        (heap, start, end): (HeapId, u64, u64),
        note: &Arc<Event>,
    ) {
        let next = self.queues.entry(queue).or_default().submitted + 1;
        let mut uses = Points::default();
        uses.raise(queue, next);
        let h = self.heaps.entry(heap).or_insert_with(Heap::implicit);
        h.region(start, end).push(note);
        h.cleared.join(start, end, &uses, Points::join);
        for slot in h.slots.overlapping_mut(start, end) {
            slot.uses.join(&uses);
        }
    }

    fn heap_reported(&mut self, heap: HeapId) {
        self.changed.heaps.insert(heap);
        if !self.reports_heaps {
            // Now it is known that the earlier ones should have been reported.
            self.reports_heaps = true;
            self.changed.heaps.extend(self.heaps.keys());
        }
    }

    fn slot_allocated(
        &mut self,
        resource: ResourceId,
        heap: HeapId,
        start: u64,
        bytes: u64,
        note: &Arc<Event>,
    ) {
        let end = end_of(start, bytes);
        let missing = self.has(Content::Heaps)
            && self.heaps.get(&heap).is_none_or(|h| h.implicit)
            && self.forgiven_heaps.insert(heap);
        let h = self.heaps.entry(heap).or_insert_with(Heap::implicit);
        h.region(start, end).push(note);
        let mut uses = Points::default();
        let zeros = h.zeros.overlapping(start, end);
        for (_, _, copies) in zeros.chain(h.cleared.overlapping(start, end)) {
            uses.join(copies);
        }
        let inside = h.placed.overlapping(start, end).map(|(_, _, id)| *id);
        self.changed.placements.extend(inside);
        let below = h.slots.evict(start, end);
        let number = self.next;
        self.next += 1;
        let creation = self.creations.get(&resource).copied().unwrap_or(0);
        let slot = Slot {
            number,
            since: self.index,
            resource,
            creation,
            bytes,
            dead: None,
            uses,
            doubt: None,
            needed: Default::default(),
        };
        h.slots.insert(start, end, slot);
        let heap_bytes = h.real.or(h.reported);
        for (s, _, old) in &below {
            self.forgiven_slots.insert((heap, *s, old.resource));
            self.forget(old, heap, *s);
        }
        self.pins.has_moved(resource);
        if !self.any_slot(resource, |_, _, _| true) {
            self.code_wants(resource);
        }
        let list = self.slots_of.entry(resource).or_default();
        list.push((heap, start));
        if !self.reports_slots {
            self.reports_slots = true;
            self.changed.placements.extend(self.placements.keys());
        }
        if let Some((s, e, old)) = below.first() {
            let old = old.resource;
            self.overlap((heap, start, end), Some(resource), || {
                format!(
                    "{resource} got {start:#x}..{end:#x} of {heap}, which belongs to {old} \
                     ({s:#x}..{e:#x}); {NO_SHARING}"
                )
            });
            return;
        }
        let about = About::Range(heap, start, end);
        if missing {
            self.broken(
                (Rule::BooksBalance, "slot in no heap"),
                about,
                &[],
                Some(resource),
                || format!("{resource} got a slot in {heap}, which does not exist"),
            );
        } else if let Some(size) = heap_bytes.filter(|size| start.saturating_add(bytes) > *size) {
            self.broken((Rule::BooksBalance, "slot outside the heap"), about, &[], Some(resource), || {
                format!(
                    "{resource} got {start:#x}..{end:#x} of {heap}, which has only {size:#x} bytes"
                )
            });
        } else {
            self.check(Rule::BooksBalance);
        }
    }

    fn slot_freed(
        &mut self,
        resource: ResourceId,
        heap: HeapId,
        start: u64,
        bytes: u64,
        note: &Arc<Event>,
    ) {
        let end = end_of(start, bytes);
        self.reports_slots = true;
        let h = self.heaps.entry(heap).or_insert_with(Heap::implicit);
        h.region(start, end).push(note);
        let about = About::Range(heap, start, end);
        let same = h.slots.get(start);
        let same = same.is_some_and(|(_, slot)| slot.resource == resource);
        if !same && self.forgiven_slots.remove(&(heap, start, resource)) {
            return;
        }
        let Some((end, slot)) = h.slots.remove(start) else {
            self.broken(
                (Rule::BooksBalance, "freed twice"),
                about,
                &[],
                Some(resource),
                || {
                    format!(
                        "{resource} freed a slot at {start:#x} of {heap}, where none is allocated \
                     (freed twice?)"
                    )
                },
            );
            return;
        };
        self.forget(&slot, heap, start);
        self.slot_freed_while_pinned((heap, start, end), &slot);
        self.changed.freed.push((heap, start, end, slot.number));
        if slot.dead.is_some_and(|death| death.settled()) {
            self.check(Rule::ReclaimInTime);
        }
        let (owner, reserved) = (slot.resource, slot.bytes);
        if owner == resource && reserved == bytes {
            self.check(Rule::BooksBalance);
        } else {
            self.broken((Rule::BooksBalance, "freed with another size"), about, &[], Some(resource), || {
                format!(
                    "{resource} freed {bytes} bytes at {start:#x} of {heap}, but {reserved} bytes \
                     were allocated there for {owner}"
                )
            });
        }
    }

    /// The resource that has an id now.
    fn owner(&self, id: ResourceId) -> Owner {
        let creation = self.creations.get(&id).copied().unwrap_or(0);
        Owner { id, creation }
    }

    /// False if the resource of a slot is gone and another one got the same id.
    fn is_current(&self, slot: &Slot) -> bool {
        slot.owner() == self.owner(slot.resource)
    }

    /// The slots of a resource with their places, the newest first.
    fn slots(&self, owner: Owner) -> impl Iterator<Item = ((HeapId, u64, u64), &Slot)> {
        let places = self.slots_of.get(&owner.id).into_iter().flatten().rev();
        places.filter_map(move |&(heap, start)| {
            let (end, slot) = self.heaps.get(&heap)?.slots.get(start)?;
            (slot.owner() == owner).then_some(((heap, start, end), slot))
        })
    }

    /// Runs `change` for every slot of a resource.
    fn change_slots(&mut self, owner: Owner, mut change: impl FnMut(&mut Slot)) {
        for (heap, start) in self.slots_of.get(&owner.id).into_iter().flatten() {
            let slots = self.heaps.get_mut(heap).map(|h| &mut h.slots);
            let slot = slots.and_then(|slots| slots.get_mut(*start));
            if let Some(slot) = slot.filter(|slot| slot.owner() == owner) {
                change(slot);
            }
        }
    }

    /// Removes a slot from the index by resource.
    fn forget(&mut self, slot: &Slot, heap: HeapId, start: u64) {
        let resource = slot.resource;
        if let Some(places) = self.slots_of.get_mut(&resource) {
            places.retain(|place| *place != (heap, start));
            if places.is_empty() {
                self.slots_of.remove(&resource);
            }
        }
        self.report_explained(slot);
    }

    /// Notes an event at every slot of an id.
    fn note_at_slots(&mut self, resource: ResourceId, note: &Arc<Event>) {
        for (heap, start) in self.slots_of.get(&resource).cloned().unwrap_or_default() {
            let Some(h) = self.heaps.get_mut(&heap) else {
                continue;
            };
            if let Some((end, _)) = h.slots.get(start) {
                h.region(start, end).push(note);
            }
        }
    }

    /// Compares what the code reported with what happened. Only when no call is
    /// open, because the order of the two within a call is not fixed.
    fn settle(&mut self) {
        let changed = std::mem::take(&mut self.changed);
        for (position, heap, start, end) in changed.unnamed {
            let heap = self.heaps.get(&heap);
            let resource = heap.and_then(|h| h.resource_at(start, end));
            self.findings.name(position, resource);
        }
        for id in &changed.placements {
            self.settle_placement(*id);
        }
        for &(heap, start, end, number) in &changed.freed {
            self.settle_freed(heap, start, end, number);
        }
        self.settle_losses(changed.losses);
        for heap in &changed.heaps {
            self.settle_heap(*heap);
        }
    }

    /// Finds the slot that a resource lies in.
    fn settle_placement(&mut self, id: PlacementId) {
        if !self.reports_slots {
            return;
        }
        let Some(p) = self.placements.get_mut(&id) else {
            return;
        };
        let Some(h) = self.heaps.get(&p.heap) else {
            return;
        };
        if h.placed.get(p.start).is_none_or(|(_, found)| *found != id) {
            return;
        }
        let Some((s, e, slot)) = h.slots.overlapping(p.start, p.end).next() else {
            return;
        };
        // One resource over a whole heap may hold many slots, like a buffer that
        // is handed out in pieces.
        let whole = p.start == 0 && h.real.or(h.reported).is_none_or(|bytes| p.end >= bytes);
        let fits = s <= p.start && p.end <= e;
        if !fits && whole {
            return;
        }
        p.slot = Some(slot.number);
        p.resource = Some(slot.resource);
        let resource = slot.resource;
        let (heap, start, end) = (p.heap, p.start, p.end);
        if !fits {
            let about = About::Range(heap, start, end);
            self.broken((Rule::BooksBalance, "placed outside the slot"), about, &[], Some(resource), || {
                format!(
                    "{id} takes {start:#x}..{end:#x} of {heap}, which is not inside the slot of \
                     {resource} ({s:#x}..{e:#x})"
                )
            });
        }
    }

    /// Checks that nothing is left in a slot that was freed.
    fn settle_freed(&mut self, heap: HeapId, start: u64, end: u64, number: u64) {
        let Some(h) = self.heaps.get(&heap) else {
            return;
        };
        let left = h.placed.overlapping(start, end).find_map(|(s, e, id)| {
            let slot = self.placements.get(id)?.slot;
            let inside = start <= s && e <= end;
            (slot == Some(number) || slot.is_none() && inside).then_some(*id)
        });
        let Some(id) = left else {
            return;
        };
        let mut resource = None;
        if let Some(p) = self.placements.get_mut(&id) {
            p.slot = Some(number);
            resource = p.resource;
        }
        let about = About::Range(heap, start, end);
        self.broken(
            (Rule::BooksBalance, "freed, but still placed"),
            about,
            &[],
            resource,
            || {
                format!(
                    "the slot at {start:#x}..{end:#x} of {heap} was freed, but {id} is still there"
                )
            },
        );
    }

    fn settle_heap(&mut self, heap: HeapId) {
        let compared = self.reports_heaps && self.has(Content::Heaps);
        let Some(h) = self.heaps.get_mut(&heap) else {
            return;
        };
        if h.implicit {
            return;
        }
        let (real, reported) = (h.real, h.reported);
        let gone = real.is_none();
        let slots = h.slots.len();
        let first = h.slots.iter().next().map(|(_, _, slot)| slot.resource);
        if compared {
            h.reported = real;
            if real == reported {
                self.check(Rule::BooksBalance);
            } else {
                self.forgiven_heaps.insert(heap);
                let size = |bytes: Option<u64>| match bytes {
                    Some(bytes) => format!("{bytes} bytes"),
                    None => "no such heap".to_owned(),
                };
                let about = About::Heap(heap);
                self.broken(
                    (Rule::BooksBalance, "heap reports differ"),
                    about,
                    &[],
                    None,
                    || {
                        format!(
                            "{heap}: the code reported {}, the backend has {}",
                            size(reported),
                            size(real)
                        )
                    },
                );
            }
        }
        if !gone {
            return;
        }
        if slots > 0 {
            let about = About::Heap(heap);
            self.broken(
                (Rule::BooksBalance, "heap destroyed with slots"),
                about,
                &[],
                first,
                || format!("{heap} was destroyed while {slots} slots were allocated in it"),
            );
        }
        if let Some(h) = self.heaps.remove(&heap) {
            for (start, _, slot) in h.slots.iter() {
                self.forgiven_slots.insert((heap, start, slot.resource));
                self.forget(slot, heap, start);
            }
            for (_, _, id) in h.placed.iter() {
                self.placements.remove(id);
            }
        }
    }

    fn compare_figures(&mut self, figures: &Snapshot) {
        let said = [figures.heap_bytes, figures.dead_bytes, figures.free_bytes];
        self.reports_figures |= said != [0; 3];
        if !self.reports_figures {
            return;
        }
        let mut heap_bytes = 0;
        let mut slot_bytes = 0;
        let mut dead_bytes = 0;
        let mut deaths = self.reports_slots && self.reports_deaths && self.has(Content::Lifetimes);
        for h in self.heaps.values() {
            heap_bytes += i128::from(h.real.or(h.reported).unwrap_or(0));
            for (_, _, slot) in h.slots.iter() {
                slot_bytes += i128::from(slot.bytes);
                if let Some(death) = &slot.dead {
                    dead_bytes += i128::from(slot.bytes);
                    deaths &= !death.unclear;
                }
            }
        }
        let heaps = self.has(Content::Heaps);
        let books = [
            ("heap", heaps, heap_bytes),
            ("dead", deaths, dead_bytes),
            ("free", heaps && self.reports_slots, heap_bytes - slot_bytes),
        ];
        if !books.iter().any(|(_, possible, _)| *possible) {
            return;
        }
        let mut drift = [0; 3];
        let mut wrong = Vec::new();
        for (i, (name, possible, own)) in books.into_iter().enumerate() {
            if possible && i128::from(said[i]) != own {
                drift[i] = i128::from(said[i]) - own;
                wrong.push(format!("{} bytes {name} instead of {own}", said[i]));
            }
        }
        let news = drift != self.drift;
        self.drift = drift;
        if wrong.is_empty() {
            self.check(Rule::BooksBalance);
        } else if news {
            let about = About::Everything;
            self.broken(
                (Rule::BooksBalance, "memory figures differ"),
                about,
                &[],
                None,
                || format!("the memory figures say {}", wrong.join(" and ")),
            );
        }
    }

    /// After shutdown, everything has to be gone.
    fn check_nothing_left(&mut self) {
        let heaps = self.heaps.values().filter(|h| h.real.is_some()).count();
        let placements: usize = self.heaps.values().map(|h| h.placed.len()).sum();
        let mut slots = self.heaps.iter().flat_map(|(id, h)| {
            let slots = h.slots.iter();
            slots.map(|(start, end, slot)| (slot.resource, About::Range(*id, start, end)))
        });
        let first = slots.next();
        let slots = slots.count() + usize::from(first.is_some());
        if heaps + placements + slots == 0 {
            return;
        }
        let left = self.heaps.iter().find(|(_, h)| h.real.is_some());
        let left = left.map_or(About::Everything, |(id, _)| About::Heap(*id));
        let (resource, about) = first.map_or((None, left), |(r, about)| (Some(r), about));
        self.broken((Rule::BooksBalance, "left after shutdown"), about, &[], resource, || {
            format!(
                "after shutdown, {heaps} heaps, {placements} placed resources and {slots} slots \
                 are left"
            )
        });
    }
}
