//! Inputs in an order that no program produces.

use super::watch::MS;
use ugv_trace::synth::{Streaming, streaming};
use ugv_trace::*;

/// Numbers of command lists, with 0 for none.
const LISTS: u64 = 4;

/// Inputs in any order. With `foreign`, resources can also have sizes and pools that do not
/// exist. In the end, all lists are submitted, so that no resource has to wait for one.
pub fn nonsense(seed: u64, foreign: bool) -> InputTrace {
    // One of the three layouts, in turn.
    let layout = streaming(Streaming::quick(seed));
    let (settings, queues) = (layout.settings(), layout.queues());
    let rng = &mut Rng::new(seed);
    let last_pool = settings.pools.len() as u32 - 1;
    let mut input = |seq| {
        let id = ResourceId(rng.below(12));
        let by = ResourceId(rng.below(12));
        let queue = QueueId(rng.below(u64::from(queues)) as u32);
        let submission = SubmissionId(seq);
        let list = ListId::new(rng.below(LISTS));
        let kinds = [
            UseKind::Upload,
            UseKind::View,
            UseKind::Barrier,
            UseKind::Copy,
        ];
        match rng.below(13) {
            0 => {
                let bytes = match rng.below(20) {
                    0 if foreign => 0,
                    1 if foreign => u64::MAX,
                    _ => rng.below(settings.heap_bytes / 5),
                };
                let alignment = 1
                    << if rng.percent(5) && foreign {
                        63
                    } else {
                        rng.below(17)
                    };
                let pool = rng.below(8).saturating_sub(5) as u32;
                let desc = ResourceDesc {
                    bytes,
                    alignment,
                    kind: Kind::Other(7),
                    memory: match rng.below(8) {
                        0 => Memory::PageMapped,
                        1 => Memory::Dedicated,
                        _ => Memory::Placed,
                    },
                    // Sometimes one too many.
                    pool: PoolId(if foreign { pool } else { pool.min(last_pool) }),
                    width: 0,
                    height: 0,
                    depth: 0,
                    mips: 1,
                    format: 0,
                };
                Input::ResourceCreated { id, desc }
            }
            1 => Input::Covered { id, by },
            2 => Input::Uncovered { id, by },
            3 => Input::Pinned { id },
            4 => Input::Unpinned { id },
            5 => Input::Released { id },
            6 => Input::WholeUpload { id, queue, list },
            7 | 8 => Input::Submitted {
                queue,
                submission,
                list,
            },
            9 => Input::Discarded { queue, list },
            _ => Input::FirstUse {
                id,
                queue,
                kind: kinds[rng.below(4) as usize],
                list,
            },
        }
    };
    let record = |seq| Recorded {
        seq,
        at_ns: seq * MS / 2,
        what: input(seq),
    };
    let mut records: Vec<Recorded<Input>> = (0..2000).map(record).collect();
    let lists = (0..queues).flat_map(|q| (0..LISTS).map(move |l| (QueueId(q), ListId::new(l))));
    records.extend(lists.zip(2000..).map(|((queue, list), seq)| Recorded {
        seq,
        at_ns: seq * MS / 2,
        what: Input::Submitted {
            queue,
            submission: SubmissionId(seq),
            list,
        },
    }));
    InputTrace::new(settings.clone(), records, 0)
}
