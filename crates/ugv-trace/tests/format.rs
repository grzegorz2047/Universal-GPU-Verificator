//! The file format: everything survives a round trip, nothing damaged is read.

use ugv_trace::synth::{Streaming, streaming};
use ugv_trace::*;

fn sample() -> Recording {
    let id = ResourceId(7);
    let by = ResourceId(8);
    let (queue, heap) = (QueueId(1), HeapId(3));
    let submission = SubmissionId(5);
    let desc = ResourceDesc {
        bytes: 70_000,
        alignment: 65_536,
        class: Class::DepthStencil,
        width: 640,
        height: 480,
        depth: 6,
        mips: 9,
        format: u32::MAX,
    };
    let start = Offset::from_base(0x1000, 0x5000).unwrap();
    let kinds = [
        UseKind::Upload,
        UseKind::View,
        UseKind::Barrier,
        UseKind::Copy,
    ];
    let mut inputs = vec![
        Input::ResourceCreated { id, desc },
        Input::RangeAssigned {
            id,
            start,
            bytes: 70_000,
        },
        Input::Covered { id, by },
        Input::Uncovered { id, by },
        Input::WholeUpload { id, queue },
        Input::Pinned { id },
        Input::Unpinned { id },
        Input::Released { id },
        Input::Submitted { queue, submission },
        Input::FenceCompleted {
            queue,
            submission,
            delay_ns: 99,
        },
        Input::OutOfMemory {
            requested_bytes: 1 << 40,
        },
    ];
    inputs.extend(kinds.map(|kind| Input::FirstUse { id, queue, kind }));
    let outcomes = vec![
        Outcome::SlotAllocated {
            resource: id,
            heap,
            offset: 4096,
            bytes: 8192,
        },
        Outcome::SlotFreed {
            resource: id,
            heap,
            offset: 4096,
            bytes: 8192,
        },
        Outcome::HeapCreated {
            heap,
            bytes: 1 << 24,
        },
        Outcome::HeapDestroyed {
            heap,
            bytes: 1 << 24,
        },
        Outcome::ResourceEnded { resource: id },
        Outcome::ResourceRevived { resource: id },
        Outcome::ZeroingIssued {
            queue,
            heap,
            offset: 4096,
            bytes: 8192,
        },
        Outcome::StepDone { examined: 12 },
        Outcome::Snapshot(Snapshot {
            streamed_bytes: 1,
            heap_bytes: 2,
            dead_bytes: 3,
            free_bytes: 4,
        }),
    ];
    // Alternate the two kinds in the sequence.
    let inputs = (0u64..).zip(inputs).map(|(i, what)| Recorded {
        seq: 2 * i,
        at_ns: i,
        what,
    });
    let outcomes = (0u64..).zip(outcomes).map(|(i, what)| Recorded {
        seq: 2 * i + 1,
        at_ns: i,
        what,
    });
    Recording {
        inputs: InputTrace::new(inputs.collect(), 3),
        outcomes: OutcomeTrace::new(outcomes.collect(), 3),
    }
}

fn bytes(recording: &Recording) -> Vec<u8> {
    let mut out = Vec::new();
    recording.write(&mut out).unwrap();
    out
}

#[test]
fn every_record_survives_a_round_trip() {
    let recording = sample();
    assert_eq!(Recording::read(&bytes(&recording)[..]).unwrap(), recording);
}

#[test]
fn the_layout_does_not_change_silently() {
    let file = bytes(&sample());
    assert_eq!(&file[..16], b"UGVTRACE\x01\0\0\0\x40\0\0\0");
    assert_eq!(file.len(), 64 * (1 + 15 + 9 + 1));
    // First record: sequence 0, time 0, kind 1, alignment 2^16, class 2, 9 mips.
    assert_eq!(
        file[64..88],
        [
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 16, 2, 9, 0
        ]
    );
}

#[test]
fn every_flipped_byte_is_noticed() {
    let good = bytes(&sample());
    for at in 0..good.len() {
        let mut bad = good.clone();
        bad[at] ^= 0x41;
        let result = Recording::read(&bad[..]);
        // The unused end of the footer is the only place that may differ.
        let unused = good.len() - 32;
        assert!(result.is_err() || at >= unused, "byte {at} was not checked");
    }
}

#[test]
fn every_shortened_file_is_noticed() {
    let good = bytes(&sample());
    for length in 0..good.len() {
        assert!(Recording::read(&good[..length]).is_err(), "length {length}");
    }
}

#[test]
fn errors_say_what_is_wrong() {
    let message = |b: &[u8]| Recording::read(b).unwrap_err().to_string();
    let good = bytes(&sample());
    assert_eq!(message(b"PNG"), "this is not a ugv recording");
    let mut newer = good.clone();
    newer[8] = 2;
    assert_eq!(
        message(&newer),
        "recording has format version 2, but only version 1 is supported"
    );
    assert_eq!(
        message(&good[..good.len() - 64]),
        "recording is cut off: the footer is missing"
    );
}

#[test]
fn an_address_below_its_base_is_refused() {
    assert_eq!(Offset::from_base(100, 99), None);
    assert_eq!(Offset::from_base(100, 130), Some(Offset::new(30)));
}

#[test]
fn the_generator_repeats_itself() {
    let settings = Streaming::quick(3);
    assert_eq!(streaming(settings), streaming(settings));
    assert_ne!(streaming(settings), streaming(Streaming::quick(4)));
}

#[test]
fn the_generator_covers_every_kind_of_input() {
    let trace = streaming(Streaming::quick(1));
    let mut seen = std::collections::BTreeSet::new();
    for r in trace.records() {
        let name = format!("{:?}", r.what);
        seen.insert(name.split([' ', '{']).next().unwrap().to_owned());
    }
    assert_eq!(seen.len(), 12, "{seen:?}");
    let times: Vec<u64> = trace.records().iter().map(|r| r.at_ns).collect();
    assert!(times.is_sorted());
}
