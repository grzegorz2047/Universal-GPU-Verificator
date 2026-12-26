//! What the judge says, and how it is set up.

use crate::state::ms;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use ugv_core::{Event, MemoryNow, Misnamed, Nanos};
use ugv_trace::{Content, Contents, HeapId, ListId, QueueId, Recording, ResourceId};

/// A rule that code under test must keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    /// 1. A freed slot is not reused before every queue that used it has passed
    ///    its fence, and not freed at all while something outside of the code still
    ///    refers to its resource. A write waits for earlier reads and writes of the
    ///    same memory on other queues.
    ReuseAfterFence,
    /// 2. No queue reads a reused slot before the zeroing or a full overwrite is
    ///    complete and visible to that queue.
    CleanBeforeRead,
    /// 3. A resource that stays dead is reclaimed within a configured time.
    ReclaimInTime,
    /// 4. Units, heaps and handles add up at every step, and nothing is left at
    ///    the end.
    BooksBalance,
    /// 5. Work per maintenance step does not grow with the number of waiting
    ///    resources.
    BoundedWork,
    /// A rule that a project adds, with its name.
    Custom(&'static str),
}

impl Rule {
    /// All built-in rules in order.
    pub const ALL: [Self; 5] = [
        Self::ReuseAfterFence,
        Self::CleanBeforeRead,
        Self::ReclaimInTime,
        Self::BooksBalance,
        Self::BoundedWork,
    ];

    /// The number of a built-in rule, from 1.
    pub const fn number(self) -> Option<u32> {
        match self {
            Self::ReuseAfterFence => Some(1),
            Self::CleanBeforeRead => Some(2),
            Self::ReclaimInTime => Some(3),
            Self::BooksBalance => Some(4),
            Self::BoundedWork => Some(5),
            Self::Custom(_) => None,
        }
    }

    /// The name used in reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReuseAfterFence => "reuse-after-fence",
            Self::CleanBeforeRead => "clean-before-read",
            Self::ReclaimInTime => "reclaim-in-time",
            Self::BooksBalance => "books-balance",
            Self::BoundedWork => "bounded-work",
            Self::Custom(name) => name,
        }
    }

    /// The built-in rule with this name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.name() == name)
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.number() {
            Some(number) => write!(f, "rule {number} ({})", self.name()),
            None => write!(f, "rule {}", self.name()),
        }
    }
}

/// A broken rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The rule.
    pub rule: Rule,
    /// What went wrong, in a few words without any numbers. The same mistake has the same
    /// kind in each run.
    pub kind: &'static str,
    /// The sequence number of the input that was handled last.
    pub seq: u64,
    /// When it was noticed.
    pub at_ns: Nanos,
    /// The resource, if one is to blame.
    pub resource: Option<ResourceId>,
    /// What is wrong.
    pub message: String,
    /// The last events that have to do with it, oldest first. Submissions list
    /// only the uses that matter here, or the first few.
    pub recent: Vec<Event>,
}

/// What became of a rule in a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Checked this many times and never broken.
    Passed {
        /// Number of checks, at least 1.
        checks: u64,
    },
    /// Broken this many times.
    Broken {
        /// Number of violations, including those not listed.
        times: u64,
    },
    /// Never checked. Does not count as passed.
    Skipped {
        /// The reason.
        why: &'static str,
    },
}

/// The result of a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    /// One entry for every rule, in order.
    pub rules: Vec<(Rule, Status)>,
    /// The violations, in the order in which they were found. A limited number
    /// for each rule.
    pub violations: Vec<Violation>,
    /// How often the recording leaves open whether a rule is broken: in one reading that
    /// makes sense it is, and in another one it is not. These cases are not violations and
    /// not checks. Only rules that have some, in order.
    pub open: Vec<(Rule, u64)>,
    /// The open cases, like the violations. The message says what is not certain, and
    /// which field in the recording would settle it.
    pub open_cases: Vec<Violation>,
    /// How many records `slot-used` say nothing, because the resource never had such a slot or
    /// nothing in the list uses it. The program that writes the recording is wrong there.
    /// What such a record was perhaps meant for can only be an open case.
    pub ignored_names: u64,
    /// The first of them, as many as violations are listed for a rule.
    pub first_ignored_names: Vec<IgnoredName>,
    /// How many records `slot-used` name a slot that the resource had and lost before
    /// ([`Misnamed::Lost`]). They are not among the others: either the record is wrong, or the
    /// program that is judged uses memory that it has given up. If somebody else had the memory
    /// while that work was not finished, there is an open case, too.
    pub lost_slots_named: u64,
    /// The first of them, as many as violations are listed for a rule.
    pub first_lost_slots_named: Vec<IgnoredName>,
}

/// A record [`SlotUsed`](ugv_trace::Outcome::SlotUsed) that says nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IgnoredName {
    /// The sequence number of the record.
    pub seq: u64,
    /// Its time.
    pub at_ns: Nanos,
    /// The resource that it names.
    pub resource: ResourceId,
    /// The queue that it names.
    pub queue: QueueId,
    /// The command list that it names.
    pub list: Option<ListId>,
    /// The heap that it names.
    pub heap: HeapId,
    /// The start of the slot in the heap that it names.
    pub offset: u64,
    /// What is wrong.
    pub why: Misnamed,
}

impl fmt::Display for IgnoredName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            resource,
            queue,
            heap,
            offset,
            ..
        } = self;
        let list = self.list.map_or_else(
            || "work without a list".to_owned(),
            |list| format!("list {}", list.number()),
        );
        write!(
            f,
            "`slot-used` says that {list} for {queue} uses {resource} at {offset:#x} of {heap}, but "
        )?;
        match self.why {
            Misnamed::NoSlot => write!(f, "no slot begins there"),
            Misnamed::SlotOf(owner) => write!(f, "that slot belongs to {owner}"),
            Misnamed::NoUse => write!(f, "no use of {resource} is recorded there before"),
            Misnamed::TooLate => write!(
                f,
                "the last work there that uses {resource} was submitted before, and it has \
                 another slot or was finished before this one was allocated"
            ),
            Misnamed::Lost {
                freed_seq,
                freed_at_ns,
                now,
            } => {
                let at = ms(freed_at_ns);
                write!(
                    f,
                    "{resource} lost that slot at sequence {freed_seq} ({at}), and "
                )?;
                match now {
                    MemoryNow::Of(now) if now == *resource => {
                        write!(f, "the memory belongs to another {now} now")?;
                    }
                    MemoryNow::Of(now) => write!(f, "the memory belongs to {now} now")?,
                    MemoryNow::InAnotherSlot => write!(f, "has the memory in another slot now")?,
                    MemoryNow::Nobodys => write!(f, "nobody has the memory now")?,
                    MemoryNow::HeapDestroyed => write!(f, "the heap was destroyed after that")?,
                }
                write!(
                    f,
                    ", so either the work uses memory that was given up, or the record is wrong"
                )
            }
        }
    }
}

impl Verdict {
    /// What became of `rule`, if the verdict says anything about it.
    pub fn status(&self, rule: Rule) -> Option<&Status> {
        let mut rules = self.rules.iter();
        rules.find(|(r, _)| *r == rule).map(|(_, status)| status)
    }
}

/// Settings of a [`Judge`](crate::Judge). The default is right for a replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JudgeConfig {
    /// A dead resource must be reclaimed this long after it died, or after the
    /// GPU finished with it if that is later.
    pub reclaim_within_ns: Nanos,
    /// What the events contain. A check whose data is missing is not made, and a
    /// rule without any check left is skipped.
    pub contents: Contents,
    /// The events say for every read whether it returned the right contents, as
    /// those of the fake GPU do. Without that, rule 2 is skipped.
    pub knows_reads: bool,
    /// A resource or a heap may be destroyed while the GPU still uses it. Then
    /// only the reuse of its memory is judged. For recordings in which "freed"
    /// means "given up", with the wait for the GPU still to come.
    pub may_free_in_flight: bool,
    /// The events come from a recording of a run with several threads, not from a
    /// replay. The code may hear of an input a moment after it appears, and nothing
    /// but the absence of further inputs tells that the application has ended.
    pub recorded: bool,
    /// The recording was cut off or lost records. Then what is left at its end was not
    /// necessarily leaked.
    pub unfinished: bool,
    /// Rules that are not applied.
    pub off: BTreeSet<Rule>,
    /// For every rule, this many violations are listed. All are counted.
    pub list_at_most: usize,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self {
            reclaim_within_ns: 2_000_000_000,
            contents: Content::ALL.into(),
            knows_reads: true,
            may_free_in_flight: false,
            recorded: false,
            unfinished: false,
            off: BTreeSet::new(),
            list_at_most: 10,
        }
    }
}

impl JudgeConfig {
    /// For a recording that is judged as it is, with
    /// [`play_back`](ugv_core::play_back).
    pub fn for_recording(recording: &Recording) -> Self {
        let unfinished = !recording.complete || recording.inputs.dropped() > 0;
        let mut contents = recording.contents();
        if unfinished {
            contents.remove(&Content::Shutdown);
        }
        Self {
            contents,
            unfinished,
            knows_reads: false,
            may_free_in_flight: true,
            recorded: true,
            ..Self::default()
        }
    }
}

/// Collects checks and violations.
#[derive(Clone, Default)]
pub(crate) struct Findings {
    checks: BTreeMap<Rule, u64>,
    broken: BTreeMap<Rule, u64>,
    listed: Vec<Violation>,
    open: BTreeMap<Rule, u64>,
    /// With numbers, so that they can be found again.
    open_listed: Vec<(u64, Violation)>,
    /// The number for the next open case.
    next: u64,
}

impl Findings {
    pub fn check(&mut self, rule: Rule) {
        *self.checks.entry(rule).or_default() += 1;
    }

    /// Counts a violation. True if it should be listed, too.
    pub fn count(&mut self, rule: Rule, list_at_most: usize) -> bool {
        let times = self.broken.entry(rule).or_default();
        *times += 1;
        *times <= list_at_most as u64
    }

    /// Counts an open case, lists it unless there are too many, and returns its number.
    pub fn open_case(
        &mut self,
        rule: Rule,
        list_at_most: usize,
        case: impl FnOnce() -> Violation,
    ) -> u64 {
        *self.open.entry(rule).or_default() += 1;
        let number = self.next;
        self.next += 1;
        let listed = self.open_listed.iter().filter(|(_, c)| c.rule == rule);
        if listed.count() < list_at_most {
            self.open_listed.push((number, case()));
        }
        number
    }

    /// An open case has turned out to be a violation.
    pub fn close(&mut self, rule: Rule, number: u64) {
        if let Some(times) = self.open.get_mut(&rule) {
            *times -= 1;
        }
        self.open_listed.retain(|(other, _)| *other != number);
    }

    /// The number of open cases of each rule, and those that are listed.
    pub fn open(&self) -> (Vec<(Rule, u64)>, Vec<Violation>) {
        let open = self.open.iter().filter(|(_, times)| **times > 0);
        let open = open.map(|(rule, times)| (*rule, *times)).collect();
        let listed = self.open_listed.iter().map(|(_, case)| case.clone());
        (open, listed.collect())
    }

    /// Lists a violation and returns its position.
    pub fn list(&mut self, violation: Violation) -> usize {
        self.listed.push(violation);
        self.listed.len() - 1
    }

    /// Adds the resource to a violation, now that it is known.
    pub fn name(&mut self, position: usize, resource: Option<ResourceId>) {
        if let Some(violation) = self.listed.get_mut(position) {
            violation.resource = violation.resource.or(resource);
        }
    }

    pub fn listed(&self) -> &[Violation] {
        &self.listed
    }

    /// The status of a rule that would be skipped because of `why` if there was
    /// no check.
    pub fn status(&self, rule: Rule, why: &'static str) -> Status {
        if let Some(&times) = self.broken.get(&rule) {
            return Status::Broken { times };
        }
        match self.checks.get(&rule) {
            Some(&checks) => Status::Passed { checks },
            None => Status::Skipped { why },
        }
    }
}
