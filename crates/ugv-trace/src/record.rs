use crate::{HeapId, Offset, QueueId, ResourceId, SubmissionId};

/// What a resource is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    /// A sampled texture.
    Texture,
    /// A colour target.
    RenderTarget,
    /// A depth or stencil target.
    DepthStencil,
    /// A linear buffer.
    Buffer,
}

/// How work touches a resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

/// The shape of a resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceDesc {
    /// Size in memory.
    pub bytes: u64,
    /// Required alignment. Always a power of two.
    pub alignment: u64,
    /// Purpose.
    pub class: Class,
    /// Width in texels, or bytes for a buffer.
    pub width: u32,
    /// Height in texels.
    pub height: u32,
    /// Depth in texels, or the number of array layers.
    pub depth: u32,
    /// Number of mip levels.
    pub mips: u8,
    /// Opaque format number. `ugv` never interprets it.
    pub format: u32,
}

/// Something the application or the GPU did.
///
/// "Use" records are per batch: one record for the first time a resource is
/// touched by the work that will become the next submission on that queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    /// First use of `id` by the next submission on `queue`.
    FirstUse {
        /// The resource.
        id: ResourceId,
        /// The queue whose next submission contains the use.
        queue: QueueId,
        /// The kind of use.
        kind: UseKind,
    },
    /// The next submission on `queue` overwrites every byte of `id`.
    WholeUpload {
        /// The resource.
        id: ResourceId,
        /// The queue whose next submission contains the upload.
        queue: QueueId,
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
    /// The application submitted everything recorded for `queue` so far.
    Submitted {
        /// The queue.
        queue: QueueId,
        /// The name of this piece of work.
        submission: SubmissionId,
    },
    /// The GPU finished a submission.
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
        /// Size of the refused request.
        requested_bytes: u64,
    },
}

/// Memory figures at one moment. `heap = in use + dead + free`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

/// The inputs of a recording, in sequence order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputTrace {
    records: Vec<Recorded<Input>>,
    dropped: u64,
}

/// The outcomes of a recording, in sequence order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutcomeTrace {
    records: Vec<Recorded<Outcome>>,
    dropped: u64,
}

macro_rules! trace {
    ($name:ident, $record:ty) => {
        impl $name {
            /// Builds a trace. Records are sorted by sequence number.
            pub fn new(mut records: Vec<Recorded<$record>>, dropped: u64) -> Self {
                records.sort_by_key(|r| r.seq);
                Self { records, dropped }
            }

            /// The records in sequence order.
            pub fn records(&self) -> &[Recorded<$record>] {
                &self.records
            }

            /// Number of records of either kind that the recorder had to drop.
            pub fn dropped(&self) -> u64 {
                self.dropped
            }
        }
    };
}
trace!(InputTrace, Input);
trace!(OutcomeTrace, Outcome);

impl OutcomeTrace {
    /// The memory snapshots, in order.
    pub fn snapshots(&self) -> Vec<Snapshot> {
        let snapshot = |r: &Recorded<Outcome>| match r.what {
            Outcome::Snapshot(s) => Some(s),
            _ => None,
        };
        self.records.iter().filter_map(snapshot).collect()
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

/// Kinds from here on are outcomes, below are inputs.
const FIRST_OUTCOME: u16 = 0x100;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Either {
    Input(Input),
    Outcome(Outcome),
}

pub(crate) fn encode_input(seq: u64, at_ns: u64, input: &Input) -> Words {
    let body =
        |kind, small, p: [u64; 5]| [seq, at_ns, head(kind, small), p[0], p[1], p[2], p[3], p[4]];
    match *input {
        Input::ResourceCreated { id, desc } => {
            let class = match desc.class {
                Class::Texture => 0,
                Class::RenderTarget => 1,
                Class::DepthStencil => 2,
                Class::Buffer => 3,
            };
            let small = desc.alignment.trailing_zeros() | class << 8 | u32::from(desc.mips) << 16;
            let size = pair(desc.width, desc.height);
            body(
                1,
                small,
                [id.0, desc.bytes, size, pair(desc.depth, desc.format), 0],
            )
        }
        Input::RangeAssigned { id, start, bytes } => body(2, 0, [id.0, start.bytes(), bytes, 0, 0]),
        Input::Covered { id, by } => body(3, 0, [id.0, by.0, 0, 0, 0]),
        Input::Uncovered { id, by } => body(4, 0, [id.0, by.0, 0, 0, 0]),
        Input::FirstUse { id, queue, kind } => {
            let kind = match kind {
                UseKind::Upload => 0,
                UseKind::View => 1,
                UseKind::Barrier => 2,
                UseKind::Copy => 3,
            };
            body(5, queue.0, [id.0, kind, 0, 0, 0])
        }
        Input::WholeUpload { id, queue } => body(6, queue.0, [id.0, 0, 0, 0, 0]),
        Input::Pinned { id } => body(7, 0, [id.0, 0, 0, 0, 0]),
        Input::Unpinned { id } => body(8, 0, [id.0, 0, 0, 0, 0]),
        Input::Released { id } => body(9, 0, [id.0, 0, 0, 0, 0]),
        Input::Submitted { queue, submission } => body(10, queue.0, [submission.0, 0, 0, 0, 0]),
        Input::FenceCompleted {
            queue,
            submission,
            delay_ns,
        } => body(11, queue.0, [submission.0, delay_ns, 0, 0, 0]),
        Input::OutOfMemory { requested_bytes } => body(12, 0, [requested_bytes, 0, 0, 0, 0]),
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
        Outcome::HeapCreated { heap, bytes } => body(3, 0, [heap.0, bytes, 0, 0, 0]),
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
    }
}

/// Decodes a record, or names the first field that makes no sense.
pub(crate) fn decode(words: &Words) -> Result<Either, &'static str> {
    let [_, _, header, a, b, c, d, _] = *words;
    let kind = header as u16;
    if (header >> 16) as u16 != 0 {
        return Err("reserved bits are set");
    }
    let small = (header >> 32) as u32;
    let queue = QueueId(small);
    let id = ResourceId(a);
    if kind >= FIRST_OUTCOME {
        return decode_outcome(kind - FIRST_OUTCOME, words).map(Either::Outcome);
    }
    Ok(Either::Input(match kind {
        1 => {
            let (width, height) = unpair(c);
            let (depth, format) = unpair(d);
            Input::ResourceCreated {
                id,
                desc: ResourceDesc {
                    bytes: b,
                    alignment: 1u64.checked_shl(small & 0xff).ok_or("alignment")?,
                    class: match small >> 8 & 0xff {
                        0 => Class::Texture,
                        1 => Class::RenderTarget,
                        2 => Class::DepthStencil,
                        3 => Class::Buffer,
                        _ => return Err("resource class"),
                    },
                    width,
                    height,
                    depth,
                    mips: (small >> 16) as u8,
                    format,
                },
            }
        }
        2 => {
            b.checked_add(c).ok_or("address range")?;
            Input::RangeAssigned {
                id,
                start: Offset::new(b),
                bytes: c,
            }
        }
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
        },
        6 => Input::WholeUpload { id, queue },
        7 => Input::Pinned { id },
        8 => Input::Unpinned { id },
        9 => Input::Released { id },
        10 => Input::Submitted {
            queue,
            submission: SubmissionId(a),
        },
        11 => Input::FenceCompleted {
            queue,
            submission: SubmissionId(a),
            delay_ns: b,
        },
        12 => Input::OutOfMemory { requested_bytes: a },
        _ => return Err("record kind"),
    }))
}

fn decode_outcome(kind: u16, words: &Words) -> Result<Outcome, &'static str> {
    let [_, _, header, a, b, c, d, _] = *words;
    let resource = ResourceId(a);
    Ok(match kind {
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
        _ => return Err("record kind"),
    })
}
