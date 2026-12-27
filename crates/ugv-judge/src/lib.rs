//! The rules.
//!
//! [`Judge`] is an [`Observer`]: it watches one run, keeps its own books of heaps,
//! slots and queue positions, and compares. It knows nothing about the code under
//! test except what the backend saw and what the code reported. [`WorkMeter`] and
//! [`judge_work`] do the same for rule 5, which needs several runs.
//!
//! A rule that found nothing to check is [`Status::Skipped`], never passed. The
//! same goes for rules whose data is missing from a recording
//! ([`JudgeConfig::contents`]).
//!
//! **Resources that share memory on purpose are not supported yet**, such as temporary
//! render targets that take turns. Two resources or two slots on the same memory break
//! rule 4 as soon as the second one is placed, even if the work is in order.
//!
//! # How the rules are applied
//!
//! * **Rule 1** goes by what the code can know
//!   ([`FenceObserved`](ugv_core::BackendOp::FenceObserved)), not by what the GPU
//!   has finished. Broken by: placing a resource over memory that work still uses;
//!   destroying a resource or a heap while a queue uses it; zeroing memory that
//!   other work uses, or writing memory that is still being zeroed, without one
//!   waiting for the other. A check is counted each time used memory gets a new
//!   resource or is zeroed. Also broken by a write that does not wait for a read or a
//!   write of the same resource on another queue, as the reader may then see the new
//!   contents, or the last writer may be the wrong one. It is reported once for every
//!   earlier read or write, and not again if the memory changed hands too early or was
//!   still being zeroed. Each write after a read or a write on another queue is a check.
//!   Recorded uses and pinned resources are part of this rule, too, see below.
//! * **Rule 2** counts every wrong read that the fake GPU reports, also in memory
//!   that was never reused: a queue that does not wait for an upload on another
//!   one reads the wrong contents either way. A check is counted for each read of
//!   reused memory.
//! * **Rule 3** measures from the death of a slot, or from the moment a fence covers the
//!   last work that used it. [`ResourceEnded`](ugv_trace::Outcome::ResourceEnded) means
//!   the newest slot that is not dead, and
//!   [`ResourceRevived`](ugv_trace::Outcome::ResourceRevived) the newest one. The rule
//!   is skipped if a recording does not say what the work uses. Time that passes while a call into
//!   the code is open does not count, because the harness cannot run maintenance
//!   then. Work without a later fence is never held against the code. While a
//!   resource is pinned it may stay, whatever the code has reported, and the time
//!   starts again when the last pin is gone. The same goes for a resource with a
//!   recorded use that is neither submitted nor thrown away. This rule trusts every
//!   pin, also those that rule 1 does not: a pin after the release, or one in a
//!   recording that does not contain `resources`.
//! * **Rule 4** compares reports with operations when no call is open. Within a
//!   call, a report may come before or after its operation, but the reports among
//!   themselves have to be in order: a slot is freed before it is given out again.
//!   Nothing is said about heaps in a recording without the content `heaps`, or about
//!   slots without `allocations`.
//! * **Rule 5** compares the 8th busiest step of runs with more and more waiting
//!   resources, see [`WorkSample::sustained`].
//!
//! ## Recorded uses
//!
//! Work uses a resource from the moment when the use is recorded, not only from the
//! submission. A use begins with [`FirstUse`](ugv_trace::Input::FirstUse) or
//! [`WholeUpload`](ugv_trace::Input::WholeUpload) and belongs to a command list. It ends
//! with the first [`Submitted`](ugv_trace::Input::Submitted) of that list, from where the
//! fences count, or with [`Discarded`](ugv_trace::Input::Discarded). A list that is
//! submitted again uses the same memory again. In between it holds nothing.
//!
//! In a replay, what the resource has when the code is done with the use must not be
//! destroyed before the submission, also not in a maintenance step that comes in the
//! middle of it.
//!
//! * It is a violation only once the code submits anything for this input, or tries
//!   to and is refused because of what it names. The violation has the time at which
//!   the memory was lost. Work that is thrown away, that fails to be submitted, or
//!   that is still open at shutdown does no harm.
//! * If the submission uses the resource in another place, the code has moved it and
//!   changed the recorded work. That is fine.
//! * Code may leave a use out of its submission, as long as it keeps the memory until
//!   then.
//! * If any call failed during a use, nobody knows whether the code has recorded it.
//!   The same goes if the resource has no memory after it, or only a slot that is
//!   still reported dead, or if the code has already submitted something that uses the
//!   resource, which may have been this use. And it goes for all uses of
//!   a queue if nothing reached the queue during the call for `Submitted`, as the code
//!   may try again later. Such a use is not held against the code: the memory may be
//!   freed, and rule 3 does not ask for it until the use is in a submission, or until
//!   the next `Submitted` that reaches the queue or `Discarded`.
//!
//! For rule 3, a use holds the newest slot that the resource has at that time, and
//! those that it gets later, as it may move. Older slots are not held. A new resource
//! with the same id is another one: it neither takes over nor ends a use of the old one.
//!
//! In a recording, a slot may be freed early. The mistake is to give the memory to
//! another resource, whether before the submission or after it but before the fence, or
//! to destroy the heap before the submission.
//! [`play_back`](ugv_core::play_back) says which slot a use belongs to. A slot that is
//! given away before the submission is one violation, no matter how often it is used.
//!
//! ## Open cases
//!
//! Some recordings do not say which list or which slot a use means. Then the judge looks
//! at every reading that makes sense. Work that only perhaps uses a slot explains why the
//! slot is kept, like any other work. What would be a violation with it is an open case:
//! it is counted in [`Verdict::open`] and described in [`Verdict::open_cases`], together
//! with what would settle it, and does not change the [`Status`]. If the same slot turns
//! out to be a violation for another reason, the open case is dropped.
//!
//! * A `slot-used` that says nothing is counted in [`Verdict::ignored_names`]. The uses that
//!   it was perhaps meant for can mean every slot of the resource. Another name for work
//!   without a list that was submitted already is only counted.
//! * A `slot-used` for a slot that the resource has lost is counted in
//!   [`Verdict::lost_slots_named`]. Either the record is wrong, or the work uses memory that
//!   was given up. If another resource had the memory before the work was finished, that is an
//!   open case.
//! * The same goes for work that was submitted for a resource that had lost all its slots and
//!   gets none. If the program has left the use out, nothing is wrong.
//! * Work can have the number of earlier work that still runs. If the completions tell by
//!   their `delay_ns` which work they are about, everything is certain.
//! * If several lists have the same submission number and several completions, the first one
//!   can also be the end of all of them. So memory of a later list that is reused between
//!   the completions is an open case. Rule 3 counts from the completion of the list. If there
//!   is not one for each, dead memory that is due after one that perhaps means the list is an
//!   open case, too.
//! * A single completion for several lists is the end of all for rule 1. Dead memory of the
//!   later lists is an open case until work with another number is finished on the same
//!   queue, as the recording can have ended before their own completion. If its `delay_ns`
//!   points to the first list, reuse of the memory of the others is an open case until then,
//!   too.
//! * A number that is used again while its work runs, if `delay_ns` was not measured or makes no
//!   sense, as when more completions are told to a submission than it has lists. Then each
//!   completion finishes only one more list for certain, and all others that were submitted
//!   before it are perhaps finished.
//! * A `ResourceEnded` that can mean another resource, see below. If the resource is pinned
//!   after such a report and then loses its memory, that is an open case of rule 1.
//!
//! A replay has open cases only for a `ResourceEnded` that comes when a new resource has
//! the same id: as long as both have a slot that is not dead, either can be meant.
//! Until there is a report for each slot, rule 3 blames nobody for them, and the dead memory
//! is not compared with the figures. Each report means the newest slot of either resource
//! that no earlier report can mean. If one of the slots that a report can mean is freed,
//! that explains one of the reports.
//!
//! ## Pinned resources
//!
//! While something outside of the code refers to a resource
//! ([`Pinned`](ugv_trace::Input::Pinned) to
//! [`Unpinned`](ugv_trace::Input::Unpinned)), its memory has to stay, even if the
//! application covers or releases the resource. Without any pin, nothing of this
//! section applies and no check is counted.
//!
//! * **What breaks the rule**: the slot is reported free, or what lies in it is
//!   destroyed. Whichever comes first decides, and the two together are one
//!   violation. If the code also ignores a fence with the same act, that is another
//!   one. What counts is whether the resource was pinned at that moment.
//! * **What is a check**: the last pin is taken back and the memory is still there,
//!   or shutdown finds a pinned resource in its place. These checks count for rule 1
//!   as a whole, so it can pass in a run in which no memory was reused.
//! * **Pins count.** `Unpinned` without a pin does nothing. A second
//!   [`ResourceCreated`](ugv_trace::Input::ResourceCreated) with the same id, or one
//!   after its release, begins a new resource without pins, and pins that come after
//!   it have nothing to do with what is left of the old one, also in rule 3. If the
//!   first one comes after the slot, it was only recorded late.
//! * **Pins belong to the resource, not to the slot.** If it has no slot yet, or
//!   loses it and gets another, the pins hold for the next slot. Pins of resources
//!   that never get a slot do nothing.
//! * **Moving is fine.** The resource then has another slot, or something new in the
//!   same slot, when the call returns. Whether the code has redirected the outside
//!   views cannot be seen here, and code that can do this should not be blamed.
//! * **Memory that no work has used may go**, such as a slot that is given back
//!   because the next step failed. There is nothing in it that anyone could miss.
//! * **Shutdown** ([`Stage::Finish`](ugv_core::Stage::Finish)) may free everything,
//!   because the application is gone.
//! * **When the code knows.** A pin counts from the moment when the call that
//!   announces it returns, whatever other calls are open. A maintenance step that
//!   comes in before that may still free the resource. If the pin arrives in the middle of a maintenance
//!   step, the rest of the step has to respect it, even if the resource was dead.
//!   So code that chooses under a lock what to free, and lets go of the lock, has to
//!   look again, or report the slot free before it lets go.
//! * A first pin that comes after
//!   [`Released`](ugv_trace::Input::Released) makes no sense and does not count,
//!   unless the resource is used again.
//! * **Used again** is a resource, covered or released, once the application uses it
//!   ([`FirstUse`](ugv_trace::Input::FirstUse) or
//!   [`WholeUpload`](ugv_trace::Input::WholeUpload)), or the code revives it or gives
//!   it a slot when it has none. [`Uncovered`](ugv_trace::Input::Uncovered) does the
//!   same for a covered one. A new range does not, as it says nothing about use, and
//!   neither does a further slot, as dead resources can be moved, too.
//!
//! Two things are different in a recording ([`JudgeConfig::recorded`]):
//!
//! * A pin can be recorded a moment before the code hears of it, while another
//!   thread frees the resource. So a pin that arrives when the resource is dead, or
//!   covered or released and not used again, counts only once the code knows that the
//!   resource is wanted: it has revived the resource, or given it a slot when it had
//!   none, or submitted a list with a use that is newer than the end of the resource.
//! * Nothing tells where a move or the shutdown begins. If a pinned resource loses
//!   its slot, it has been moved if it gets another one before the application does
//!   anything with this resource again. It was the shutdown if the application does
//!   nothing at all any more, with or without the content `shutdown`. Finished
//!   fences, refusals of memory and maintenance do not count as something that the
//!   application does. In all other cases, the rule is broken. The violation has the
//!   time at which the slot was freed. If the recording is cut off or lost records, a
//!   slot that is still missing at the end is an open case.
//!
//! # Calls that overlap
//!
//! Several calls into the code can be open at the same time, on different threads, and
//! return in any order. Each event says to which call it belongs
//! ([`Event::call`](ugv_core::Event::call)).
//!
//! * The code has heard of an input when the call that brings it returns. Until then, code
//!   that acts as if it did not know the input is right.
//! * While the application submits a list, only a submission in the same call is this one.
//!   If the code submits on a thread of its own, nobody knows the call, and it can be the
//!   one of each open call.
//! * The books are compared, and the time for rule 3 goes on, only when no call is open. If
//!   that never happens, rule 4 is [`Status::Skipped`].
//! * What the code reports has to come in the order in which it happened. So if a lock
//!   protects a decision, the code has to report it before it gives the lock back. Otherwise
//!   another thread can report first that it has taken a slot which was not reported free
//!   yet, and correct code is blamed.
//!
//! # What the judge does not see
//!
//! * New memory that is read before anything wrote it. A new heap of the fake GPU is full of
//!   zeros, but Vulkan, for example, does not promise that. So code that clears only memory
//!   which it has used before is not blamed.
//! * Zeroing the memory of a living resource after waiting for its work: the
//!   contents are lost, but no read returns old data.
//! * Zeroing that runs into work which only changed the state of a resource that
//!   had no contents yet.
//! * Pieces of one placed resource. Code that puts a buffer over a whole heap and
//!   hands out parts of it is accepted, but reuse of the parts cannot be judged,
//!   and rule 3 waits for all work on the buffer.
//! * A placed resource outside all reported slots. It could be a helper of the
//!   code itself. If its slot is freed later, that is noticed.
//! * Kinds of report that the code never makes. Without any heap report, heaps
//!   are not compared, and the same goes for slots and deaths. Memory figures
//!   that are always zero count as not reported.
//! * [`ZeroingIssued`](ugv_trace::Outcome::ZeroingIssued) reports are not compared
//!   with the copies. A copy that is missing shows up as a wrong read.
//! * A pinned resource that is freed and gets a new, empty slot within the same
//!   call, because that looks like a move. The same goes for one that has two slots
//!   and loses the one that matters.
//! * A pinned resource without any reported slot, and one whose memory only the CPU
//!   has used.
//! * Memory that is freed too early for work that the code submits later than in the
//!   call for `Submitted`.
//! * Which work a submission stands for. In a replay, any submission on the queue that
//!   uses a resource ends its recorded use, also one from a maintenance step. If the
//!   recorded work comes later, memory that is freed in between is not noticed.
//! * A leak of a resource with a use that the code may have recorded but did not, as
//!   long as nothing more is submitted or discarded in that list.
//! * A resource that is missing when a list is submitted again in a replay, if the code
//!   leaves it out. The fake GPU only sees what the submission names.
//! * A resource that is destroyed while recorded work uses it and gets new memory for
//!   a second use before the same submission. It looks like a move.
//! * A revival after the slot is gone, as long as the code does not use the old
//!   handle.
//! * Work in maintenance that grows by less than one entry per 128 waiting
//!   resources, that comes back less often than about every 12th step, or that
//!   starts only above some number of resources.
//!
//! In a recording that is judged as it is ([`JudgeConfig::for_recording`]), in
//! addition:
//!
//! * Rule 2, and zeroing and writes that do not wait for a read in rule 1: the
//!   recording does not say what waits for what.
//! * A completion that is recorded twice, while other work with the same number runs. It
//!   counts for the next list.
//! * A completion without a time that is recorded after its number was used again, if another
//!   one for the same submission came before, and later work was finished in between. It counts
//!   for the new work, so rule 3 can blame correct code.
//! * A `delay_ns` that does not run up to the record. A GPU time that is learned later can
//!   point exactly to later work with the same number. If nothing contradicts that, such as
//!   the other completions, it is believed.
//! * Memory that is given away while it is still being zeroed. Nothing tells when such a
//!   copy ends, or whether the new resource waits for it. Rule 3 does count the copy: a
//!   slot may stay until something is finished that was submitted on the same queue after
//!   it. Without such a completion, a slot that is never reclaimed is not noticed.
//! * Heaps destroyed after the submission but before the fence, because freeing may come
//!   before the fence.
//! * Memory that is given away after the first of several completions with the same
//!   `submission`, if the recording ends or is cut off before the second one. For rule 1, a
//!   single completion counts as the end of all lists that were submitted together with this
//!   number until then.
//! * That a `fence-completed` is missing, if later work is finished on the queue. The only
//!   completion for several lists is then taken for the end of all of them, so rule 3 can
//!   blame correct code for dead memory of the later ones.
//! * Dead memory that stays until its own of as many completions as lists with the same
//!   `submission`, although the first one meant all lists.
//! * A `slot-used` that names the wrong slot, if the resource has that one, too. The same
//!   goes for a wrong list or queue in which the resource is used as well. Without lists, that
//!   is every queue on which it was ever used.
//! * A use of memory that the resource has lost, if it has another slot or gets one later, and
//!   no `slot-used` names the lost one. If it lost several, only the last one is looked at.
//! * More work that uses a slot after its release, once one such case was reported for the
//!   slot. Each slot is reported once.
//! * Which of several `slot-used` is wrong if one of them is. If two for the same resource
//!   are wrong in a row, a right one can be taken for the wrong uses.
//! * The memory figures of snapshots. They are compared in a replay only.
//! * If the recording does not say what a submission uses, everything allocated at
//!   that time counts as used. Code that reuses memory at once because it knows
//!   that no work ever touched it is then blamed wrongly; the message mentions the
//!   assumption. Recording the uses avoids that.
//! * What is left at the end of a recording without an end record, or that lost
//!   records. The content `shutdown` does not count then. Lost records can also make
//!   correct code look wrong, so read the other violations with care.
//! * A pinned resource that was dead already when it was pinned and that nobody used
//!   after that, or one that is freed after the last input of the application.
//! * Pins, if `contains` does not list `resources`: then some `unpinned` could be
//!   missing. Without `submissions` or `fences`, rule 1 is skipped as a whole.
//! * A pinned resource that is freed and later gets a new slot because of a use, if
//!   the recording does not contain the uses. It looks like a move.
//! * The order in which the code got the inputs of several threads, if they were not
//!   recorded under its lock. If a pin is recorded before the code hears of it, and
//!   the code frees the resource in between, it is blamed although it could not
//!   know. That can happen if another thread covers or releases the resource at the
//!   same time and gets the lock first, or if the code frees or moves a living
//!   resource on its own account. The same goes for a recorded use instead of a pin.

mod custom;
mod points;
mod ranges;
mod state;
mod trail;
mod verdict;
mod work;

use state::State;
use std::sync::{Mutex, MutexGuard, PoisonError};
use ugv_core::{Event, Observer};

pub use custom::CustomRule;
pub use verdict::{IgnoredName, JudgeConfig, Rule, Status, Verdict, Violation};
pub use work::{WAITING, WorkConfig, WorkMeter, WorkSample, judge_work};

/// Watches one run and applies rules 1 to 4.
pub struct Judge {
    state: Mutex<State>,
}

impl Judge {
    /// A judge for one run.
    pub fn new(config: JudgeConfig) -> Self {
        Self {
            state: Mutex::new(State::new(config)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The verdict, once the run is over. Rule 5 is always skipped here.
    pub fn verdict(&self) -> Verdict {
        self.lock().verdict()
    }
}

impl Observer for Judge {
    fn observe(&self, event: &Event) {
        self.lock().observe(event);
    }
}
