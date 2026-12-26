use crate::record::{FIRST_CUSTOM, Record};
use crate::{
    Content, Contents, Input, OtherRecord, Outcome, QueueId, Recorded, Settings, Snapshot,
    TraceError,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The inputs of a recording, in sequence order, with its settings. Clones share
/// the records.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputTrace {
    settings: Arc<Settings>,
    records: Arc<[Recorded<Input>]>,
    dropped: u64,
    /// By sequence number. Only those that the recording names.
    threads: Arc<BTreeMap<u64, u16>>,
}

/// The outcomes of a recording, in sequence order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutcomeTrace {
    records: Vec<Recorded<Outcome>>,
    dropped: u64,
}

impl InputTrace {
    /// Builds a trace. Records are sorted by sequence number.
    pub fn new(
        settings: impl Into<Arc<Settings>>,
        mut records: Vec<Recorded<Input>>,
        dropped: u64,
    ) -> Self {
        records.sort_by_key(|r| r.seq);
        Self {
            settings: settings.into(),
            records: records.into(),
            dropped,
            threads: Arc::default(),
        }
    }

    /// Says on which thread of the program some inputs happened: a number from 1 for each
    /// sequence number. Only `ugv explore` uses it.
    #[must_use]
    pub fn with_threads(mut self, mut threads: BTreeMap<u64, u16>) -> Self {
        threads.retain(|_, thread| *thread != 0);
        self.threads = threads.into();
        self
    }

    /// The threads by sequence number, as far as the recording names them.
    pub fn threads(&self) -> &BTreeMap<u64, u16> {
        &self.threads
    }

    /// The settings of the recording.
    pub fn settings(&self) -> &Arc<Settings> {
        &self.settings
    }

    /// The records in sequence order.
    pub fn records(&self) -> &[Recorded<Input>] {
        &self.records
    }

    /// Number of records of any kind that the recorder had to drop.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Number of queues: those with a name and those in use.
    pub fn queues(&self) -> u32 {
        let used = self.records.iter().filter_map(|r| queue_of(&r.what));
        let used = used.map(|q| q.0.saturating_add(1)).max().unwrap_or(0);
        used.max(self.settings.queues.len() as u32).max(1)
    }
}

fn queue_of(input: &Input) -> Option<QueueId> {
    match *input {
        Input::FirstUse { queue, .. }
        | Input::WholeUpload { queue, .. }
        | Input::Submitted { queue, .. }
        | Input::Discarded { queue, .. }
        | Input::FenceCompleted { queue, .. } => Some(queue),
        _ => None,
    }
}

impl OutcomeTrace {
    /// Builds a trace. Records are sorted by sequence number.
    pub fn new(mut records: Vec<Recorded<Outcome>>, dropped: u64) -> Self {
        records.sort_by_key(|r| r.seq);
        Self { records, dropped }
    }

    /// The records in sequence order.
    pub fn records(&self) -> &[Recorded<Outcome>] {
        &self.records
    }

    /// Number of records of any kind that the recorder had to drop.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The memory snapshots, in order.
    pub fn snapshots(&self) -> Vec<Snapshot> {
        let snapshot = |r: &Recorded<Outcome>| match r.what {
            Outcome::Snapshot(s) => Some(s),
            _ => None,
        };
        self.records.iter().filter_map(snapshot).collect()
    }
}

/// A complete recording, split by kind.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    /// What replay reads.
    pub inputs: InputTrace,
    /// What a replay may be compared with, and what can be judged directly.
    pub outcomes: OutcomeTrace,
    /// Records of types that this version does not know.
    pub others: Vec<Recorded<OtherRecord>>,
    /// False if the end is missing, mostly because the program crashed.
    pub complete: bool,
    /// If the end is missing, so many sequence numbers before the last record are missing, too.
    /// With an end, it says itself how many records were dropped.
    pub missing: u64,
    /// So many blocks of zeros were at the end of a binary file, and were left out.
    pub zero_blocks: u64,
}

impl Recording {
    /// Builds a recording and checks it.
    pub fn new(
        settings: Settings,
        records: Vec<Recorded<Record>>,
        dropped: u64,
        complete: bool,
    ) -> Result<Self, TraceError> {
        settings.check().map_err(TraceError::Damaged)?;
        let mut order: Vec<u64> = records.iter().map(|r| r.seq).collect();
        order.sort_unstable();
        if order.windows(2).any(|w| w[0] == w[1]) {
            return Err(TraceError::Damaged("a sequence number occurs twice"));
        }
        let missing = order.last().map_or(0, |last| last.saturating_add(1));
        let missing = missing.saturating_sub(order.len() as u64);
        let (mut inputs, mut outcomes, mut others) = (Vec::new(), Vec::new(), Vec::new());
        for r in records {
            let Recorded { seq, at_ns, what } = r;
            match what {
                Record::Input(what) => inputs.push(Recorded { seq, at_ns, what }),
                Record::Outcome(what) => outcomes.push(Recorded { seq, at_ns, what }),
                Record::Other(what) => others.push(Recorded { seq, at_ns, what }),
            }
        }
        others.sort_by_key(|r| r.seq);
        let input_pools = inputs
            .iter()
            .filter_map(|r: &Recorded<Input>| match r.what {
                Input::ResourceCreated { desc, .. } => Some(desc.pool),
                Input::OutOfMemory { pool, .. } => Some(pool),
                _ => None,
            });
        let heap_pools = outcomes
            .iter()
            .filter_map(|r: &Recorded<Outcome>| match r.what {
                Outcome::HeapCreated { pool, .. } => Some(pool),
                _ => None,
            });
        let pools = settings.pools.len();
        if input_pools.chain(heap_pools).any(|p| p.0 as usize >= pools) {
            let what = "a record names a pool that the settings do not have";
            return Err(TraceError::Damaged(what));
        }
        Ok(Self {
            inputs: InputTrace::new(settings, inputs, dropped),
            outcomes: OutcomeTrace::new(outcomes, dropped),
            others,
            complete,
            missing: if complete { 0 } else { missing },
            zero_blocks: 0,
        })
    }

    /// A recording that has only inputs.
    pub fn of_inputs(inputs: InputTrace) -> Self {
        let outcomes = OutcomeTrace::new(Vec::new(), inputs.dropped());
        Self {
            inputs,
            outcomes,
            others: Vec::new(),
            complete: true,
            missing: 0,
            zero_blocks: 0,
        }
    }

    /// The settings.
    pub fn settings(&self) -> &Settings {
        self.inputs.settings()
    }

    /// All records in sequence order.
    pub fn records(&self) -> Vec<Recorded<Record>> {
        let inputs = self.inputs.records().iter().map(|r| r.map(Record::Input));
        let outcomes = self
            .outcomes
            .records()
            .iter()
            .map(|r| r.map(Record::Outcome));
        let others = self.others.iter().cloned().map(|r| r.map(Record::Other));
        let mut all: Vec<_> = inputs.chain(outcomes).chain(others).collect();
        all.sort_by_key(|r| r.seq);
        all
    }

    /// What the recording contains: what its settings say, or else what is found
    /// in it. The end of the run is never assumed.
    pub fn contents(&self) -> Contents {
        if let Some(names) = &self.settings().contains {
            return names.iter().filter_map(|n| Content::from_name(n)).collect();
        }
        let inputs = self.inputs.records().iter().map(|r| match r.what {
            Input::FirstUse { .. } | Input::WholeUpload { .. } => Some(Content::Uses),
            Input::Submitted { .. } => Some(Content::Submissions),
            Input::FenceCompleted { .. } => Some(Content::Fences),
            Input::OutOfMemory { .. } | Input::Maintenance | Input::Discarded { .. } => None,
            _ => Some(Content::Resources),
        });
        let outcomes = self.outcomes.records().iter().map(|r| match r.what {
            Outcome::SlotAllocated { .. } | Outcome::SlotFreed { .. } => Some(Content::Allocations),
            Outcome::HeapCreated { .. } | Outcome::HeapDestroyed { .. } => Some(Content::Heaps),
            Outcome::ResourceEnded { .. } | Outcome::ResourceRevived { .. } => {
                Some(Content::Lifetimes)
            }
            Outcome::ZeroingIssued { .. } => Some(Content::Zeroing),
            Outcome::StepDone { .. } => Some(Content::Steps),
            Outcome::Snapshot(_) => Some(Content::Snapshots),
            // Only makes the uses more exact.
            Outcome::SlotUsed { .. } => None,
        });
        inputs.chain(outcomes).flatten().collect()
    }

    /// What a reader of a report should know about the recording.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = self.settings().notes();
        if !self.complete {
            notes.push("the recording has no end record and may be cut off".to_owned());
        }
        if self.zero_blocks > 0 {
            let blocks = match self.zero_blocks {
                1 => "a block".to_owned(),
                count => format!("{count} blocks"),
            };
            notes.push(format!(
                "the file ends with {blocks} of zeros, as after a loss of power, which was left out"
            ));
        }
        if self.settings().contains.is_none() {
            notes.push(
                "the settings do not say what the recording contains; assumed to be \
                        what is in it, without the end of the run"
                    .to_owned(),
            );
        }
        let own = |r: &&Recorded<OtherRecord>| match &r.what {
            OtherRecord::Raw { kind, .. } => *kind >= FIRST_CUSTOM,
            OtherRecord::Text { name, .. } => name.contains('.'),
        };
        let own = self.others.iter().filter(own).count();
        let unknown = self.others.len() - own;
        if own > 0 {
            notes.push(format!(
                "{own} records of project-defined types were skipped"
            ));
        }
        if unknown > 0 {
            notes.push(format!("{unknown} records of unknown types were skipped"));
        }
        notes
    }
}
