use crate::{HeapId, ListId, Offset, PoolId, QueueId, ResourceId, SubmissionId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What a resource is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// An image.
    #[default]
    Texture,
    /// Linear memory.
    Buffer,
    /// Something else. The settings of a recording can give the number a name.
    Other(u32),
}

/// How a resource gets its memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Memory {
    /// At a place in a heap that it may share with others.
    #[default]
    Placed,
    /// In a heap of its own.
    Dedicated,
    /// Page by page, possibly not everywhere. Can be described, but is not judged
    /// yet.
    PageMapped,
}

/// How work touches a resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UseKind {
    /// Data is written to a part of the resource. The rest keeps its contents.
    Upload,
    /// The contents are read through a view.
    View,
    /// Only a state change. The contents are neither read nor written.
    Barrier,
    /// The resource is the source of a copy, so its contents are read.
    Copy,
}

/// The shape of a resource. Only the size is required in the text form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceDesc {
    /// Size in memory.
    pub bytes: u64,
    /// Alignment it needs, a power of two. The settings may ask for more.
    #[serde(default = "one")]
    pub alignment: u64,
    /// What it is.
    #[serde(default)]
    pub kind: Kind,
    /// How it gets its memory.
    #[serde(default)]
    pub memory: Memory,
    /// The pool its memory comes from.
    #[serde(default = "first_pool")]
    pub pool: PoolId,
    /// Width in texels, or 0 if it has none.
    #[serde(default)]
    pub width: u32,
    /// Height in texels.
    #[serde(default)]
    pub height: u32,
    /// Depth in texels, or the number of array layers.
    #[serde(default)]
    pub depth: u32,
    /// Number of mip levels.
    #[serde(default)]
    pub mips: u8,
    /// Opaque format number. `ugv` never interprets it.
    #[serde(default)]
    pub format: u32,
}

fn one() -> u64 {
    1
}

fn first_pool() -> PoolId {
    PoolId(0)
}

/// Something the application or the GPU did.
///
/// "Use" records are per command list: one record for the first time a resource is
/// touched by the work in it. If they do not name a list, they belong to the work that
/// will become the next submission on that queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Input {
    /// The application created a resource. No memory is needed until first use.
    ResourceCreated {
        /// The new resource.
        id: ResourceId,
        /// Its shape.
        desc: ResourceDesc,
    },
    /// The resource now stands for this range of the application's memory.
    RangeAssigned {
        /// The resource.
        id: ResourceId,
        /// Start of the range.
        start: Offset,
        /// Length of the range.
        bytes: u64,
    },
    /// `by` took over (part of) the range of `id`, which is out of use for now.
    Covered {
        /// The resource that went out of use.
        id: ResourceId,
        /// The resource that replaced it.
        by: ResourceId,
    },
    /// The range belongs to `id` again.
    Uncovered {
        /// The resource that came back.
        id: ResourceId,
        /// The resource that had replaced it.
        by: ResourceId,
    },
    /// First use of `id` by a command list for `queue`, or by its next submission.
    FirstUse {
        /// The resource.
        id: ResourceId,
        /// The queue that will do the work.
        queue: QueueId,
        /// The kind of use.
        kind: UseKind,
        /// The command list, if the recording says it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        list: Option<ListId>,
    },
    /// A command list for `queue`, or its next submission, overwrites every byte of
    /// `id`.
    WholeUpload {
        /// The resource.
        id: ResourceId,
        /// The queue that will do the work.
        queue: QueueId,
        /// The command list, if the recording says it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        list: Option<ListId>,
    },
    /// A view outside the control of the code under test keeps `id` alive.
    Pinned {
        /// The resource.
        id: ResourceId,
    },
    /// That view is gone.
    Unpinned {
        /// The resource.
        id: ResourceId,
    },
    /// The application gave the resource up for good.
    Released {
        /// The resource.
        id: ResourceId,
    },
    /// The application submitted a command list, or else everything recorded for `queue`
    /// so far without naming a list.
    ///
    /// A list that has been submitted can be submitted again, with another
    /// [`SubmissionId`]. It then does the same work once more. Once something else is
    /// recorded for it, it is a new list with the same number.
    Submitted {
        /// The queue.
        queue: QueueId,
        /// The name of this submission. If several lists go to the queue at once, there
        /// is one record for each, in their order and with the same name.
        submission: SubmissionId,
        /// The command list, if the recording says it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        list: Option<ListId>,
    },
    /// The application threw away what was recorded for a command list, or else
    /// everything recorded for `queue` since the last submission without naming a list.
    ///
    /// The GPU never sees it. If the list was submitted before, that work still runs. It
    /// just will not be submitted again.
    Discarded {
        /// The queue.
        queue: QueueId,
        /// The command list, if the recording says it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        list: Option<ListId>,
    },
    /// The GPU finished a submission. Record this before anything that the code
    /// does because of it, for example where it reads the fence.
    FenceCompleted {
        /// The queue.
        queue: QueueId,
        /// The work that finished.
        submission: SubmissionId,
        /// Measured time from submission to completion.
        delay_ns: u64,
    },
    /// The system refused to provide memory.
    OutOfMemory {
        /// The pool that had none.
        #[serde(default = "first_pool")]
        pool: PoolId,
        /// Size of the refused request.
        requested_bytes: u64,
    },
    /// The application gave the code under test time for its regular work, for
    /// example once per frame. If a recording has none of these, a replay runs
    /// maintenance at fixed intervals.
    Maintenance,
}

/// Memory figures at one moment. `heap = in use + dead + free`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Bytes of all resources the application has created so far.
    pub streamed_bytes: u64,
    /// Bytes of all heaps that exist.
    pub heap_bytes: u64,
    /// Bytes of slots whose resource has ended but which cannot be reused yet.
    pub dead_bytes: u64,
    /// Bytes inside heaps that belong to no slot.
    pub free_bytes: u64,
}

/// Something the code under test decided. Never read by replay.
///
/// Report an outcome right after it took effect, before the call that caused it
/// returns to the harness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Outcome {
    /// A resource received memory.
    SlotAllocated {
        /// The resource.
        resource: ResourceId,
        /// The heap that holds the slot.
        heap: HeapId,
        /// Start of the slot in the heap.
        offset: u64,
        /// Reserved size, including alignment padding at the end.
        bytes: u64,
    },
    /// The slot of a resource went back to the allocator.
    SlotFreed {
        /// The resource.
        resource: ResourceId,
        /// The heap that holds the slot.
        heap: HeapId,
        /// Start of the slot in the heap.
        offset: u64,
        /// The size reported when it was allocated.
        bytes: u64,
    },
    /// A heap was created.
    HeapCreated {
        /// The heap.
        heap: HeapId,
        /// The pool its memory comes from.
        #[serde(default = "first_pool")]
        pool: PoolId,
        /// Its size.
        bytes: u64,
    },
    /// A heap was destroyed.
    HeapDestroyed {
        /// The heap.
        heap: HeapId,
        /// Its size.
        bytes: u64,
    },
    /// A resource is dead: it still has a slot, which should be reclaimed soon.
    ResourceEnded {
        /// The resource.
        resource: ResourceId,
    },
    /// A dead resource is in use again and keeps its slot.
    ResourceRevived {
        /// The resource.
        resource: ResourceId,
    },
    /// This is the slot that a command list uses for a resource.
    ///
    /// It names the slot for all uses of the resource in this list that were recorded
    /// since the last such report. If there are none, the list was changed, and uses this
    /// slot instead of the one reported last.
    SlotUsed {
        /// The resource.
        resource: ResourceId,
        /// The queue that the list is for.
        queue: QueueId,
        /// The command list, if the uses name one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        list: Option<ListId>,
        /// The heap that holds the slot.
        heap: HeapId,
        /// Start of the slot in the heap.
        offset: u64,
    },
    /// Zeros are being copied over a range.
    ZeroingIssued {
        /// The queue that copies.
        queue: QueueId,
        /// The heap that is written.
        heap: HeapId,
        /// Start of the range in the heap.
        offset: u64,
        /// Size of the range.
        bytes: u64,
    },
    /// A maintenance step ended.
    StepDone {
        /// How many bookkeeping entries (list, map or heap elements) the step
        /// looked at, including those it then left alone.
        examined: u64,
    },
    /// Memory figures, every 2 s.
    Snapshot(Snapshot),
}

/// A record that this version does not know, or that belongs to a project. It is
/// kept and otherwise ignored.
#[derive(Clone, Debug, PartialEq)]
pub enum OtherRecord {
    /// In the common shape, which both forms of a recording can hold.
    Raw {
        /// The number of its type.
        kind: u16,
        /// A small field.
        small: u32,
        /// Five more fields.
        data: [u64; 5],
    },
    /// With fields of its own, which only the text form can hold.
    Text {
        /// The name of its type.
        name: String,
        /// Its fields.
        fields: Map<String, Value>,
    },
}

/// Any record.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    /// What the application or the GPU did.
    Input(Input),
    /// What the code under test decided.
    Outcome(Outcome),
    /// Neither, as far as this version knows.
    Other(OtherRecord),
}

/// A record with its place in the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Recorded<T> {
    /// Global sequence number. Replay follows this order.
    pub seq: u64,
    /// Time since the recording began.
    pub at_ns: u64,
    /// The record.
    pub what: T,
}

impl<T> Recorded<T> {
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> Recorded<U> {
        Recorded {
            seq: self.seq,
            at_ns: self.at_ns,
            what: f(self.what),
        }
    }
}

/// A record as eight little-endian words: sequence, time, kind and small
/// fields, then five words of payload.
pub(crate) type Words = [u64; 8];

fn head(kind: u16, small: u32) -> u64 {
    u64::from(kind) | u64::from(small) << 32
}

fn pair(low: u32, high: u32) -> u64 {
    u64::from(low) | u64::from(high) << 32
}

fn unpair(word: u64) -> (u32, u32) {
    (word as u32, (word >> 32) as u32)
}

/// The thread that made an input, from 1, or 0.
pub(crate) fn thread_of(words: &Words) -> u16 {
    (words[2] >> 16) as u16
}

pub(crate) fn set_thread(words: &mut Words, thread: u16) {
    words[2] |= u64::from(thread) << 16;
}

/// Types below are inputs, from here on outcomes, both reserved for `ugv`.
pub(crate) const FIRST_OUTCOME: u16 = 0x100;
/// Types from here on belong to projects.
pub(crate) const FIRST_CUSTOM: u16 = 0x8000;

pub(crate) fn encode_raw(seq: u64, at_ns: u64, kind: u16, small: u32, data: [u64; 5]) -> Words {
    let [a, b, c, d, e] = data;
    [seq, at_ns, head(kind, small), a, b, c, d, e]
}

/// Checks what the types alone do not ensure.
pub(crate) fn check(record: &Record) -> Result<(), &'static str> {
    match record {
        Record::Input(Input::ResourceCreated { desc, .. }) if !desc.alignment.is_power_of_two() => {
            Err("alignment")
        }
        Record::Input(Input::RangeAssigned { start, bytes, .. })
            if start.bytes().checked_add(*bytes).is_none() =>
        {
            Err("address range")
        }
        Record::Outcome(
            Outcome::SlotAllocated { offset, bytes, .. }
            | Outcome::SlotFreed { offset, bytes, .. }
            | Outcome::ZeroingIssued { offset, bytes, .. },
        ) if offset.checked_add(*bytes).is_none() => Err("range in a heap"),
        Record::Outcome(Outcome::SlotAllocated { bytes: 0, .. }) => Err("size"),
        _ => Ok(()),
    }
}

pub(crate) fn encode_input(seq: u64, at_ns: u64, input: &Input) -> Words {
    let body =
        |kind, small, p: [u64; 5]| [seq, at_ns, head(kind, small), p[0], p[1], p[2], p[3], p[4]];
    match *input {
        Input::ResourceCreated { id, desc } => {
            let (kind, number) = match desc.kind {
                Kind::Texture => (0, 0),
                Kind::Buffer => (1, 0),
                Kind::Other(number) => (2, number),
            };
            let memory = match desc.memory {
                Memory::Placed => 0,
                Memory::Dedicated => 1,
                Memory::PageMapped => 2,
            };
            let small = desc.alignment.trailing_zeros()
                | kind << 8
                | u32::from(desc.mips) << 16
                | memory << 24;
            let size = pair(desc.width, desc.height);
            body(
                1,
                small,
                [
                    id.0,
                    desc.bytes,
                    size,
                    pair(desc.depth, desc.format),
                    pair(number, desc.pool.0),
                ],
            )
        }
        Input::RangeAssigned { id, start, bytes } => body(2, 0, [id.0, start.bytes(), bytes, 0, 0]),
        Input::Covered { id, by } => body(3, 0, [id.0, by.0, 0, 0, 0]),
        Input::Uncovered { id, by } => body(4, 0, [id.0, by.0, 0, 0, 0]),
        Input::FirstUse {
            id,
            queue,
            kind,
            list,
        } => {
            let kind = match kind {
                UseKind::Upload => 0,
                UseKind::View => 1,
                UseKind::Barrier => 2,
                UseKind::Copy => 3,
            };
            body(5, queue.0, [id.0, kind, ListId::word(list), 0, 0])
        }
        Input::WholeUpload { id, queue, list } => {
            body(6, queue.0, [id.0, 0, ListId::word(list), 0, 0])
        }
        Input::Pinned { id } => body(7, 0, [id.0, 0, 0, 0, 0]),
        Input::Unpinned { id } => body(8, 0, [id.0, 0, 0, 0, 0]),
        Input::Released { id } => body(9, 0, [id.0, 0, 0, 0, 0]),
        Input::Submitted {
            queue,
            submission,
            list,
        } => body(10, queue.0, [submission.0, 0, ListId::word(list), 0, 0]),
        Input::FenceCompleted {
            queue,
            submission,
            delay_ns,
        } => body(11, queue.0, [submission.0, delay_ns, 0, 0, 0]),
        Input::OutOfMemory {
            pool,
            requested_bytes,
        } => body(12, pool.0, [requested_bytes, 0, 0, 0, 0]),
        Input::Maintenance => body(13, 0, [0; 5]),
        Input::Discarded { queue, list } => body(14, queue.0, [0, 0, ListId::word(list), 0, 0]),
    }
}

pub(crate) fn encode_outcome(seq: u64, at_ns: u64, outcome: &Outcome) -> Words {
    let body = |kind: u16, small, p: [u64; 5]| {
        let kind = FIRST_OUTCOME + kind;
        [seq, at_ns, head(kind, small), p[0], p[1], p[2], p[3], p[4]]
    };
    match *outcome {
        Outcome::SlotAllocated {
            resource,
            heap,
            offset,
            bytes,
        } => body(1, 0, [resource.0, heap.0, offset, bytes, 0]),
        Outcome::SlotFreed {
            resource,
            heap,
            offset,
            bytes,
        } => body(2, 0, [resource.0, heap.0, offset, bytes, 0]),
        Outcome::HeapCreated { heap, pool, bytes } => body(3, pool.0, [heap.0, bytes, 0, 0, 0]),
        Outcome::HeapDestroyed { heap, bytes } => body(4, 0, [heap.0, bytes, 0, 0, 0]),
        Outcome::ResourceEnded { resource } => body(5, 0, [resource.0, 0, 0, 0, 0]),
        Outcome::ResourceRevived { resource } => body(6, 0, [resource.0, 0, 0, 0, 0]),
        Outcome::ZeroingIssued {
            queue,
            heap,
            offset,
            bytes,
        } => body(7, queue.0, [heap.0, offset, bytes, 0, 0]),
        Outcome::StepDone { examined } => body(8, 0, [examined, 0, 0, 0, 0]),
        Outcome::Snapshot(s) => body(
            9,
            0,
            [
                s.streamed_bytes,
                s.heap_bytes,
                s.dead_bytes,
                s.free_bytes,
                0,
            ],
        ),
        Outcome::SlotUsed {
            resource,
            queue,
            list,
            heap,
            offset,
        } => body(
            10,
            queue.0,
            [resource.0, heap.0, offset, ListId::word(list), 0],
        ),
    }
}

/// Decodes a record, or names the first field that makes no sense.
pub(crate) fn decode(words: &Words) -> Result<Record, &'static str> {
    let [_, _, header, a, b, c, d, e] = *words;
    let kind = header as u16;
    // Only an input that is known here can name its thread.
    if thread_of(words) != 0 && !(1..=14).contains(&kind) {
        return Err("reserved bits are set");
    }
    let small = (header >> 32) as u32;
    let queue = QueueId(small);
    let id = ResourceId(a);
    let list = ListId::new(c);
    if kind >= FIRST_OUTCOME {
        let outcome = decode_outcome(kind - FIRST_OUTCOME, words);
        return Ok(outcome.map_or_else(|| raw(words), Record::Outcome));
    }
    Ok(Record::Input(match kind {
        1 => {
            let (width, height) = unpair(c);
            let (depth, format) = unpair(d);
            let (number, pool) = unpair(e);
            Input::ResourceCreated {
                id,
                desc: ResourceDesc {
                    bytes: b,
                    alignment: 1u64.checked_shl(small & 0xff).ok_or("alignment")?,
                    kind: match small >> 8 & 0xff {
                        0 => Kind::Texture,
                        1 => Kind::Buffer,
                        2 => Kind::Other(number),
                        _ => return Err("resource kind"),
                    },
                    memory: match small >> 24 {
                        0 => Memory::Placed,
                        1 => Memory::Dedicated,
                        2 => Memory::PageMapped,
                        _ => return Err("kind of memory"),
                    },
                    pool: PoolId(pool),
                    width,
                    height,
                    depth,
                    mips: (small >> 16) as u8,
                    format,
                },
            }
        }
        2 => Input::RangeAssigned {
            id,
            start: Offset::new(b),
            bytes: c,
        },
        3 => Input::Covered {
            id,
            by: ResourceId(b),
        },
        4 => Input::Uncovered {
            id,
            by: ResourceId(b),
        },
        5 => Input::FirstUse {
            id,
            queue,
            kind: match b {
                0 => UseKind::Upload,
                1 => UseKind::View,
                2 => UseKind::Barrier,
                3 => UseKind::Copy,
                _ => return Err("use kind"),
            },
            list,
        },
        6 => Input::WholeUpload { id, queue, list },
        7 => Input::Pinned { id },
        8 => Input::Unpinned { id },
        9 => Input::Released { id },
        10 => Input::Submitted {
            queue,
            submission: SubmissionId(a),
            list,
        },
        11 => Input::FenceCompleted {
            queue,
            submission: SubmissionId(a),
            delay_ns: b,
        },
        12 => Input::OutOfMemory {
            pool: PoolId(small),
            requested_bytes: a,
        },
        13 => Input::Maintenance,
        14 => Input::Discarded { queue, list },
        _ => return Ok(raw(words)),
    }))
}

fn raw(words: &Words) -> Record {
    let [_, _, header, data @ ..] = *words;
    Record::Other(OtherRecord::Raw {
        kind: header as u16,
        small: (header >> 32) as u32,
        data,
    })
}

fn decode_outcome(kind: u16, words: &Words) -> Option<Outcome> {
    let [_, _, header, a, b, c, d, _] = *words;
    let resource = ResourceId(a);
    Some(match kind {
        1 => Outcome::SlotAllocated {
            resource,
            heap: HeapId(b),
            offset: c,
            bytes: d,
        },
        2 => Outcome::SlotFreed {
            resource,
            heap: HeapId(b),
            offset: c,
            bytes: d,
        },
        3 => Outcome::HeapCreated {
            heap: HeapId(a),
            pool: PoolId((header >> 32) as u32),
            bytes: b,
        },
        4 => Outcome::HeapDestroyed {
            heap: HeapId(a),
            bytes: b,
        },
        5 => Outcome::ResourceEnded { resource },
        6 => Outcome::ResourceRevived { resource },
        7 => Outcome::ZeroingIssued {
            queue: QueueId((header >> 32) as u32),
            heap: HeapId(a),
            offset: b,
            bytes: c,
        },
        8 => Outcome::StepDone { examined: a },
        9 => Outcome::Snapshot(Snapshot {
            streamed_bytes: a,
            heap_bytes: b,
            dead_bytes: c,
            free_bytes: d,
        }),
        10 => Outcome::SlotUsed {
            resource,
            queue: QueueId((header >> 32) as u32),
            list: ListId::new(d),
            heap: HeapId(b),
            offset: c,
        },
        _ => return None,
    })
}
