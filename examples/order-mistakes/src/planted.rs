//! What the mistakes are, and how each of them shows.

use crate::Place;
use ugv_judge::Rule;
use ugv_trace::synth::Scenario;

/// Which code runs for a mistake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// The code with the mistake.
    Mistake,
    /// A repair that is right.
    Fixed,
    /// A repair that looks reasonable, but only moves the gap: the same can happen in another
    /// order.
    GapMoved,
}

/// How a mistake shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finding {
    /// This rule is broken.
    Rule(Rule),
    /// All threads wait for each other.
    Deadlock,
    /// The code panics.
    Panic,
}

/// A mistake that depends on the order of the threads.
#[derive(Clone, Copy, Debug)]
pub struct Planted {
    /// A short name, for [`factory`](crate::factory).
    pub name: &'static str,
    /// The kind of short workload in which it can show.
    pub workload: Scenario,
    /// The configuration in which it can show.
    pub config: &'static str,
    /// What shows it.
    pub finding: Finding,
    /// The fewest switches that are needed: how often a thread is held up that could go on.
    pub switches: u32,
    /// The fewest fences that have to be reached earlier than recorded.
    pub moved_fences: u32,
    /// How many threads have to come between each other. Calls that only have to come before or
    /// after all of that, on whatever thread, do not count.
    pub threads: u32,
    /// What it is an example of.
    pub needs: &'static str,
    /// The mistake.
    pub what: &'static str,
    /// An order that shows it.
    pub order: &'static str,
}

/// Where the code differs for each mistake.
pub(crate) const PLACES: &[(&str, Place)] = &[
    ("value-chosen-early", Place::Value),
    ("values-not-compared-again", Place::ValuesAgain),
    ("never-below-the-start", Place::CountDown),
    ("only-uses-looked-at", Place::StillDead),
    ("flag-instead-of-count", Place::Count),
    ("too-young-to-be-done", Place::Compare),
    ("locks-crossed", Place::Order),
    ("busy-lists-left-alone", Place::Busy),
    ("newcomers-overwritten", Place::Fresh),
    ("room-before-unplace", Place::Room),
    ("memory-made-twice", Place::Install),
];

/// All mistakes.
///
/// In the orders, "app" is the application thread, "A" and "B" are recording threads and "step"
/// is the maintenance thread. `N` is a resource that is new in the frame, and `R` is one that
/// dies in it. "Held at" names the place where a thread is held up although it could go on.
pub const PLANTED: &[Planted] = &[
    Planted {
        name: "value-chosen-early",
        workload: Scenario::Sharing,
        config: "first-fit,grace-ms=1",
        finding: Finding::Rule(Rule::CleanBeforeRead),
        switches: 1,
        moved_fences: 0,
        threads: 2,
        needs: "any: a value that somebody else signals first",
        what: "The fence value that follows a submission is chosen when the list is prepared, \
               and not after the queue has the work. If somebody makes the queue signal in \
               between, that value comes before the work. Repair: look after the submission \
               whether the value was signalled, and choose again. Moved gap: a step does not \
               signal while a batch is under way, but another queue that has to wait still does.",
        order: "Frame f-1: the step runs first, so that a submission on queue q after it leaves a \
                signal owed. Frame f: 1. A begins `Submitted` of the list on q that uploads N: \
                prepares it, chooses value v, and is held at the backend call `submit` (switch \
                1). 2. The step runs from start to end: q owes a signal, so it signals v. 3. A \
                goes on: submits the upload, notes v for N. 4. B, `Submitted` of the list on \
                another queue that views N: lets its queue wait for v, which does not cover the \
                upload, and submits the read.",
    },
    Planted {
        name: "values-not-compared-again",
        workload: Scenario::Streaming,
        config: "first-fit,grace-ms=0",
        finding: Finding::Rule(Rule::ReuseAfterFence),
        switches: 2,
        moved_fences: 0,
        threads: 2,
        needs: "two in the middle",
        what: "Before a step takes the slot of a dead resource, it looks again whether the \
               resource is still dead and no batch is under way, but not at its fence values. \
               They can have been noted by a batch that was under way when the step looked first. \
               Moved gap: the values are compared again, but the lock is given back before the \
               slot is taken.",
        order: "Frame f: R is viewed in a list and then covered or released. 1. A begins \
                `Submitted` of that list: prepares it, which ends the open use of R, and is held \
                at the backend call `submit` (switch 1). 2. The step begins: finds R in the \
                books, all noted values of R are reached, so its turn has come; held at the \
                point `step begun` or at the next lock of the books (switch 2). 3. A goes on: \
                submits, notes the new value, ends. 4. The step goes on: no batch is under way, \
                takes the slot and calls `unplace` while the work of A runs.",
    },
    Planted {
        name: "never-below-the-start",
        workload: Scenario::Sharing,
        config: "first-fit,grace-ms=1",
        finding: Finding::Rule(Rule::ReclaimInTime),
        switches: 2,
        moved_fences: 0,
        threads: 2,
        needs: "two in the middle",
        what: "The number of batches under way is not lowered below what a submission found when \
               it began. If two overlap and the first one ends first, the second one does not \
               count itself out, and no slot is given up any more. Moved gap: the number of the \
               others is looked up after the submission and written in the next section.",
        order: "Two lists for different queues that have nothing in common. 1. A begins \
                `Submitted`: finds 0, makes it 1, and is held at the backend call `submit` \
                (switch 1). 2. B begins `Submitted`: finds 1, makes it 2, and is held at `submit` \
                (switch 2). 3. A goes on: 2 is more than 0, makes it 1, ends. 4. B goes on: 1 is \
                not more than 1, leaves it, ends. From now on each step puts every dead resource \
                off, until rule 3 is broken after the last frame.",
    },
    Planted {
        name: "only-uses-looked-at",
        workload: Scenario::Streaming,
        config: "first-fit,grace-ms=1",
        finding: Finding::Rule(Rule::BooksBalance),
        switches: 2,
        moved_fences: 0,
        threads: 3,
        needs: "three threads",
        what: "Before a step takes the slot of a dead resource, it looks again at its uses, open \
               and submitted, but not whether it is still dead. A resource that came back and \
               whose memory a list has looked up, but not recorded yet, loses its slot. Moved \
               gap: it does look whether it is dead, but gives the lock back before the slot is \
               taken.",
        order: "U was covered in the frame before and comes back in this one. 1. The step begins: \
                the turn of U has come; held at the point `step begun` or at the next lock of the \
                books (switch 1). 2. App: `Uncovered` of U, from start to end. 3. A begins \
                `FirstUse` of U: finds its memory, and is held at the point `memory looked up` or \
                at the lock of the books after it (switch 2). 4. The step goes on: U has no open \
                use and all its values are reached, so it takes the slot and calls `unplace`. 5. \
                A goes on: records the use of the old memory. 6. A, `Submitted` of that list: the \
                backend refuses `submit`, since it names a placement that is gone.",
    },
    Planted {
        name: "flag-instead-of-count",
        workload: Scenario::Sharing,
        config: "first-fit,grace-ms=0",
        finding: Finding::Rule(Rule::ReuseAfterFence),
        switches: 1,
        moved_fences: 0,
        threads: 3,
        needs: "three threads",
        what: "That batches are under way is a flag and not a number. The first of two that ends \
               clears it for both. Moved gap: only the one that has set the flag clears it, so a \
               second one that begins later is not protected after that.",
        order: "R is viewed in a list for queue q and then covered or released in frame f. 1. B \
                begins `Submitted` of that list: sets the flag, submits, and is held at the lock \
                of the books before it notes the value (switch 1). 2. A, `Submitted` of a list \
                for another queue without anything in common, in frame f or f+1, from start to \
                end: clears the flag. 3. The step, from start to end: the turn of R has come, no \
                batch seems to be under way, so it takes the slot and calls `unplace` while the \
                work of B runs. 4. B goes on.",
    },
    Planted {
        name: "too-young-to-be-done",
        workload: Scenario::Streaming,
        config: "first-fit,grace-ms=1",
        finding: Finding::Rule(Rule::ReclaimInTime),
        switches: 0,
        moved_fences: 1,
        threads: 1,
        needs: "a moved fence",
        what: "Work that was handed over at this very moment, by the clock, is taken for \
               unfinished without a look at the fence. If the fence has passed all the same, the \
               dead resource waits for a value whose turn is over, for ever. Moved gap: the \
               fence is compared, but when a resource dies, what it waits for is found out \
               before the books are given back, and it is put on the list later.",
        order: "Frame f, no overlap at all: R is viewed in a list on q and then covered or \
                released, the list is submitted, and the value v after it is noted. Then the \
                step: signals v on q; at the backend call `completed` for q the fence has already \
                reached v (moved fence). R is sorted in: noted at this moment, so it waits for v. \
                All that wait for v are taken out, and R is put back to wait for v, which nobody \
                looks at any more. Rule 3 is broken after the last frame, unless R comes back.",
    },
    Planted {
        name: "locks-crossed",
        workload: Scenario::Sharing,
        config: "fullest-heap,grace-ms=1",
        finding: Finding::Deadlock,
        switches: 1,
        moved_fences: 0,
        threads: 2,
        needs: "a deadlock",
        what: "Who changes the books keeps them while waiting for the lists of dead resources, \
               and a step has the lists while it waits for the books. Repair: give the books back \
               first, then wait. Moved gap: a step takes the books before the lists, too, but \
               only at its beginning.",
        order: "1. The step begins: takes the lock `release`, and is held at the lock of the \
                books (switch 1; at the point `step begun` or a later lock of the books works as \
                well). 2. App, `Covered` or `Released`: takes the books, and waits for `release`. \
                3. The step goes on and waits for the books.",
    },
    Planted {
        name: "busy-lists-left-alone",
        workload: Scenario::Streaming,
        config: "first-fit,grace-ms=1",
        finding: Finding::Rule(Rule::ReclaimInTime),
        switches: 1,
        moved_fences: 0,
        threads: 2,
        needs: "try_lock",
        what: "If somebody has the lists of dead resources when a resource dies, the attempt to \
               take their lock fails, and the resource is not put on any list, now or later. \
               Repair: wait for the lock. Moved gap: a flag tells the step to look for such \
               resources before it ends, but the flag is cleared when the next one begins, so \
               that a death between that look and the end of the step is lost.",
        order: "1. The step begins: takes the lock `release`, and is held at the lock of the \
                books or any later place (switch 1). 2. App, `Covered` or `Released` of R, from \
                start to end: tries `release` in vain and forgets R. 3. The step goes on. Rule 3 \
                is broken after the last frame, unless R comes back.",
    },
    Planted {
        name: "newcomers-overwritten",
        workload: Scenario::Sharing,
        config: "first-fit,grace-ms=1",
        finding: Finding::Rule(Rule::ReclaimInTime),
        switches: 1,
        moved_fences: 0,
        threads: 2,
        needs: "any: an update that is lost",
        what: "A step takes the newcomers out of the books, and at its end puts those back that \
               have to wait, in place of what is there now. A resource that died in between is \
               lost. Moved gap: it adds them to what is there, but reads and writes in two \
               sections.",
        order: "1. The step begins: takes the newcomers, and is held at the point `step begun` or \
                at a later lock of the books (switch 1). 2. App, `Covered` or `Released` of R, \
                from start to end: `release` is taken, so it puts R to the newcomers. 3. The step \
                goes on: writes its own list over them. Rule 3 is broken after the last frame, \
                unless R comes back.",
    },
    Planted {
        name: "room-before-unplace",
        workload: Scenario::Streaming,
        config: "first-fit,grace-ms=1",
        finding: Finding::Rule(Rule::BooksBalance),
        switches: 1,
        moved_fences: 0,
        threads: 2,
        needs: "any: a gap at a backend call",
        what: "The room of a slot is given back before what lies in it is destroyed. Moved gap: \
               it is blocked until then, but only after it was given back.",
        order: "1. The step gives back the slot of a resource that died a frame ago: its room is \
                free, and the step is held at the backend call `unplace` (switch 1). 2. App: \
                `ResourceCreated` of N. 3. A, the first use of N: gets the same room and calls \
                `place` while the old placement is there. 4. The step goes on.",
    },
    Planted {
        name: "memory-made-twice",
        workload: Scenario::Sharing,
        config: "first-fit,grace-ms=0",
        finding: Finding::Panic,
        switches: 1,
        moved_fences: 0,
        threads: 2,
        needs: "any: a panic",
        what: "Who makes a slot takes for granted that the resource still has none when the slot \
               is ready. Two lists that use it for the first time at once both make one. Moved \
               gap: it looks again, but gives the lock back before the slot is put in.",
        order: "Two lists view the same resource, which has no memory. 1. A begins `FirstUse`: \
                finds none, and is held at the lock of the heaps or any place up to the next lock \
                of the books (switch 1). 2. B, `FirstUse` in the other list, from start to end: \
                finds none, makes a slot and puts it in. 3. A goes on: makes another one, and \
                panics when it puts it in.",
    },
];
