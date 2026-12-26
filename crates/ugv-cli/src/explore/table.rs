//! What happened, side by side: one column for each thread and one for the GPU.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use ugv_core::explore::{Did, Place, Plan, Step};
use ugv_core::{BackendOp, Observed, PlacementId, QueuePoints, Stage};
use ugv_trace::{HeapId, Input, ListId, Outcome, ResourceId, UseKind};

/// Columns are not wider than this.
const WIDTH: usize = 30;

/// One line for the report.
pub(crate) struct Row {
    /// The name of the thread, or `GPU`.
    pub column: String,
    pub text: String,
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 && b.is_multiple_of(1 << 20) => format!("{} MiB", b >> 20),
        b if b >= 1 << 10 && b.is_multiple_of(1 << 10) => format!("{} KiB", b >> 10),
        b => format!("{b} bytes"),
    }
}

fn list(list: Option<ListId>) -> String {
    list.map_or("the next list".to_owned(), |l| format!("list {l}"))
}

fn place(place: &Place) -> String {
    match place {
        Place::Begins => "before the next call".to_owned(),
        Place::Ended => "after its call".to_owned(),
        Place::Point(name) => format!("at \"{name}\""),
        Place::Call(name) => format!("before it calls `{name}`"),
        Place::Lock(name) => format!("before it takes the lock `{name}`"),
        Place::TryLock(name) => format!("before it tries to take the lock `{name}`"),
        Place::Waits(queue) => format!("while it waits for {queue}"),
        Place::Sleeps => "while it sleeps".to_owned(),
        Place::Fence(queue) => format!("before it asks {queue}"),
        Place::Time(_) => "for a while".to_owned(),
    }
}

/// Knows what the numbers in the events stand for.
struct Names {
    placed: BTreeMap<PlacementId, (HeapId, u64, u64)>,
    slots: Vec<(ResourceId, HeapId, u64)>,
    of: BTreeMap<PlacementId, ResourceId>,
}

impl Names {
    fn new(steps: &[Step]) -> Self {
        let mut names = Self {
            placed: BTreeMap::new(),
            slots: Vec::new(),
            of: BTreeMap::new(),
        };
        // A report can come before or after the call that it is about.
        let mut last = BTreeMap::new();
        for step in steps {
            match &step.what {
                Did::Event(Observed::Op(BackendOp::Placed {
                    placement,
                    heap,
                    offset,
                    bytes,
                })) => {
                    names.placed.insert(*placement, (*heap, *offset, *bytes));
                    last.insert((*heap, *offset), *placement);
                }
                Did::Event(Observed::Outcome(Outcome::SlotAllocated {
                    resource,
                    heap,
                    offset,
                    ..
                })) => {
                    names.slots.push((*resource, *heap, *offset));
                    if let Some(placement) = last.get(&(*heap, *offset)) {
                        names.of.entry(*placement).or_insert(*resource);
                    }
                }
                _ => {}
            }
        }
        names
    }

    fn placement(&self, id: PlacementId) -> String {
        let of = self.of.get(&id);
        of.map_or_else(|| id.to_string(), ToString::to_string)
    }

    fn range(&self, id: PlacementId) -> String {
        let range = self.placed.get(&id);
        range.map_or(String::new(), |(heap, offset, _)| {
            format!("{heap} at {offset:#x}")
        })
    }
}

fn input(input: &Input) -> String {
    match *input {
        Input::ResourceCreated { id, desc } => format!("{id} is created, {}", size(desc.bytes)),
        Input::RangeAssigned { id, .. } => format!("{id} gets its addresses"),
        Input::Covered { id, by } => format!("{by} takes the addresses of {id}"),
        Input::Uncovered { id, .. } => format!("{id} is wanted again"),
        Input::FirstUse {
            id,
            queue,
            kind,
            list: l,
        } => {
            let how = match kind {
                UseKind::Upload => "writes a part of",
                UseKind::View => "reads",
                UseKind::Barrier => "has a barrier for",
                UseKind::Copy => "copies from",
            };
            format!("{} for {queue} {how} {id}", list(l))
        }
        Input::WholeUpload { id, queue, list: l } => {
            format!("{} for {queue} writes all of {id}", list(l))
        }
        Input::Pinned { id } => format!("{id} is pinned"),
        Input::Unpinned { id } => format!("a pin of {id} is over"),
        Input::Released { id } => format!("{id} is given up for good"),
        Input::Submitted { queue, list: l, .. } => {
            format!(
                "{} is submitted to {queue}",
                l.map_or("everything recorded".to_owned(), |l| list(Some(l)))
            )
        }
        Input::Discarded { list: l, .. } => format!("{} is thrown away", list(l)),
        Input::Maintenance => "maintenance step begins".to_owned(),
        ref other => other.name().to_owned(),
    }
}

fn points(points: &QueuePoints) -> String {
    let done = points.iter().enumerate().filter(|(_, p)| **p > 0);
    let done: Vec<String> = done.map(|(q, p)| format!("q{q} #{p}")).collect();
    if done.is_empty() {
        "nothing".to_owned()
    } else {
        done.join(", ")
    }
}

/// What a call of the backend does, and who does it: the thread, or the GPU.
fn operation(op: &BackendOp, names: &Names) -> Option<(bool, String)> {
    let mine = |text: String| Some((false, text));
    let gpu = |text: String| Some((true, text));
    match op {
        BackendOp::HeapCreated { heap, bytes, .. } => {
            mine(format!("creates the heap {heap}, {}", size(*bytes)))
        }
        BackendOp::HeapDestroyed { heap, .. } => mine(format!("destroys the heap {heap}")),
        BackendOp::Placed { placement, .. } => mine(format!(
            "places {} ({placement}) in {}",
            names.placement(*placement),
            names.range(*placement)
        )),
        BackendOp::Unplaced { placement } => mine(format!(
            "destroys {} ({placement}), so {} is free",
            names.placement(*placement),
            names.range(*placement)
        )),
        BackendOp::Submitted {
            queue,
            point,
            accesses,
            ..
        } => {
            let used: BTreeSet<_> = accesses.iter().map(|a| a.placement).collect();
            let used: Vec<String> = used.iter().map(|p| names.placement(*p)).collect();
            let used = if used.is_empty() {
                "nothing".to_owned()
            } else {
                used.join(", ")
            };
            mine(format!("gives {queue} work #{point}, which uses {used}"))
        }
        BackendOp::ZerosCopied {
            queue,
            point,
            heap,
            offset,
            ..
        } => mine(format!(
            "gives {queue} work #{point}, which clears {heap} at {offset:#x}"
        )),
        BackendOp::QueueWaited { queue, on, value } => mine(format!(
            "makes {queue} wait for {on} to reach value {value}"
        )),
        BackendOp::FenceObserved {
            queue,
            value,
            finished,
        } => mine(format!(
            "sees {queue} at value {value}, so it knows that {} is over",
            points(finished)
        )),
        BackendOp::FenceReached {
            queue,
            value,
            point,
            ..
        } => gpu(format!(
            "{queue} has finished work #{point} (value {value})"
        )),
        BackendOp::StaleRead {
            queue,
            point,
            placement,
            ..
        } => gpu(format!(
            "{queue} work #{point} reads {} and finds wrong contents",
            names.placement(*placement)
        )),
        BackendOp::UnorderedWrite {
            queue,
            point,
            placement,
            other,
            other_at,
            ..
        } => gpu(format!(
            "{queue} work #{point} writes {}, while {other} work #{other_at} may still use it",
            names.placement(*placement)
        )),
        BackendOp::Failed { call, error, .. } => mine(format!("{call:?} fails: {error}")),
        _ => None,
    }
}

fn reported(outcome: &Outcome, names: &Names, steps: &[Step]) -> Option<String> {
    // The call of the backend says the same.
    let called = |f: &dyn Fn(&BackendOp) -> bool| {
        let mut all = steps.iter();
        all.any(|s| matches!(&s.what, Did::Event(Observed::Op(op)) if f(op)))
    };
    match outcome {
        Outcome::ResourceEnded { resource } => {
            Some(format!("reports that nobody needs {resource}"))
        }
        Outcome::ResourceRevived { resource } => Some(format!("reports that {resource} is needed")),
        Outcome::SlotAllocated {
            resource,
            heap,
            offset,
            ..
        } => {
            let same = |op: &BackendOp| matches!(op, BackendOp::Placed { heap: h, offset: o, .. } if h == heap && o == offset);
            let text = format!("reports that {resource} has {heap} at {offset:#x}");
            (!called(&same)).then_some(text)
        }
        Outcome::SlotFreed {
            resource,
            heap,
            offset,
            ..
        } => {
            let same = |op: &BackendOp| {
                let BackendOp::Unplaced { placement } = op else {
                    return false;
                };
                let range = names.placed.get(placement);
                range.is_some_and(|(h, o, _)| h == heap && o == offset)
            };
            let text = format!("reports that {resource} has lost {heap} at {offset:#x}");
            (!called(&same)).then_some(text)
        }
        _ => None,
    }
}

fn add(rows: &mut Vec<Row>, column: &str, text: String) {
    rows.push(Row {
        column: column.to_owned(),
        text,
    });
}

/// The steps that matter, until the first one after which something was wrong.
///
/// `known_at` is the number of the event at which the judge noticed it. `deadlock` shows all
/// locks.
pub(crate) fn rows(
    steps: &[Step],
    plan: &Plan,
    known_at: Option<usize>,
    deadlock: bool,
) -> Vec<Row> {
    let names: Vec<&str> = plan.threads().collect();
    let words = Names::new(steps);
    let mut rows: Vec<Row> = Vec::new();
    let mut events = 0;
    // Calls during which another one was open.
    let crowded = {
        let mut open: BTreeSet<usize> = BTreeSet::new();
        let mut crowded: BTreeSet<usize> = BTreeSet::new();
        for step in steps {
            match (&step.what, step.task) {
                (Did::Event(Observed::Begin(_)), Some(task)) => {
                    open.insert(task);
                    if open.len() > 1 {
                        crowded.extend(&open);
                    }
                }
                (Did::Event(Observed::End(_)), Some(task)) => {
                    open.remove(&task);
                }
                _ => {}
            }
        }
        crowded
    };
    let mut settled = false;
    let mut held: BTreeSet<Option<usize>> = BTreeSet::new();
    for step in steps {
        let mine = step.thread.map_or("harness", |t| names[t]);
        let locks = deadlock || step.task.is_some_and(|t| crowded.contains(&t));
        match &step.what {
            Did::Event(event) => {
                match event {
                    Observed::Begin(Stage::Maintain) if step.thread.is_some() => {
                        add(&mut rows, mine, input(&Input::Maintenance));
                    }
                    Observed::Begin(Stage::Maintain) if !settled => {
                        settled = true;
                        add(
                            &mut rows,
                            mine,
                            "only maintenance steps from here on".to_owned(),
                        );
                    }
                    Observed::Begin(Stage::Finish) => {
                        add(&mut rows, mine, "the code shuts down".to_owned())
                    }
                    Observed::End(_)
                        if step.task.is_some_and(|t| crowded.contains(&t))
                            && step.thread.is_some() =>
                    {
                        add(&mut rows, mine, "the call is over".to_owned());
                    }
                    Observed::Input(what) => add(&mut rows, mine, input(what)),
                    Observed::Op(op) => {
                        if let Some((gpu, text)) = operation(op, &words) {
                            add(&mut rows, if gpu { "GPU" } else { mine }, text);
                        }
                    }
                    Observed::Outcome(outcome) => {
                        if let Some(text) = reported(outcome, &words, steps) {
                            add(&mut rows, mine, text);
                        }
                    }
                    _ => {}
                }
                if known_at == Some(events) {
                    if let Some(row) = rows.last_mut() {
                        row.text += " <-- HERE";
                    }
                    break;
                }
                events += 1;
            }
            Did::HeldUp(at) => {
                held.insert(step.thread);
                add(&mut rows, mine, format!("HELD UP {}", place(at)));
            }
            Did::GoesOn => {
                if held.remove(&step.thread) {
                    add(&mut rows, mine, "GOES ON".to_owned());
                }
            }
            Did::Tried(name, true) if locks => {
                add(&mut rows, mine, format!("tries the lock `{name}`: gets it"))
            }
            Did::Tried(name, false) => add(
                &mut rows,
                mine,
                format!("tries the lock `{name}`: does not get it"),
            ),
            Did::Early(queue, 1) => {
                add(&mut rows, "GPU", format!("{queue} is faster than recorded"))
            }
            Did::Early(queue, n) => {
                add(
                    &mut rows,
                    "GPU",
                    format!("{queue} is faster than recorded, by {n} signals"),
                );
            }
            Did::Takes(name) if locks => add(&mut rows, mine, format!("takes the lock `{name}`")),
            Did::Waits(name) => add(&mut rows, mine, format!("waits for the lock `{name}`")),
            Did::Gives(name) if locks => {
                let taken = format!("takes the lock `{name}`");
                if rows
                    .last()
                    .is_some_and(|r| r.column == mine && r.text == taken)
                {
                    // Nothing that can be seen happened under it.
                    rows.pop();
                } else {
                    add(&mut rows, mine, format!("gives the lock `{name}` back"));
                }
            }
            _ => {}
        }
    }
    rows
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().map_or(0, |l| l.chars().count());
        if line > 0 && line + 1 + word.chars().count() > width {
            lines.push(String::new());
        }
        if let Some(line) = lines.last_mut() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

/// The rows as text, with a column for each thread that does something.
pub(crate) fn text(rows: &[Row], plan: &Plan) -> String {
    let mut columns: Vec<&str> = plan.threads().chain(["harness", "GPU"]).collect();
    columns.retain(|c| rows.iter().any(|r| r.column == *c));
    let widths: Vec<usize> = (columns.iter())
        .map(|c| {
            let own = rows.iter().filter(|r| r.column == *c);
            let longest = own.flat_map(|r| wrap(&r.text, WIDTH));
            let longest = longest.map(|l| l.chars().count()).max().unwrap_or(0);
            longest.max(c.chars().count())
        })
        .collect();
    let mut out = String::new();
    let mut line = |number: String, cells: &[&str]| {
        let mut text = format!("{number:>3}");
        for (cell, width) in cells.iter().zip(&widths) {
            let _ = write!(text, "  {cell:<width$}");
        }
        let _ = writeln!(out, "{}", text.trim_end());
    };
    line(String::new(), &columns);
    let ruler: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    line(
        String::new(),
        &ruler.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    for (n, row) in rows.iter().enumerate() {
        for (i, part) in wrap(&row.text, WIDTH).iter().enumerate() {
            let cell = |c: &&str| if **c == row.column { part.as_str() } else { "" };
            let cells: Vec<&str> = columns.iter().map(cell).collect();
            line(
                if i == 0 {
                    (n + 1).to_string()
                } else {
                    String::new()
                },
                &cells,
            );
        }
    }
    out
}
