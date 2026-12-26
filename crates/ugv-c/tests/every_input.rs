//! Every field of `ugv_input` arrives in C under its own name, and comes back as what it was.

mod common;

use common::{Language, compilers, scratch, test_program};
use ugv_trace::synth::{Streaming, streaming};
use ugv_trace::*;

/// The fields that C sees for an input. All others are 0.
type Fields = &'static [(&'static str, u64)];

/// Every type of input and every number of each enumeration. All fields of an input have
/// different values, except for a few that can only be small: they differ in another input.
/// The large ones do not fit into fewer bits than the field has.
fn inputs() -> Vec<(Input, Fields)> {
    const ID: u64 = 0x1_0000_0001;
    const BY: u64 = 0x2_0000_0002;
    const START: u64 = 0x3_0000_0003;
    const BYTES: u64 = 0x4_0000_0004;
    const SUBMISSION: u64 = 0x5_0000_0005;
    const LIST: u64 = 0x6_0000_0006;
    const ALIGNMENT: u64 = 1 << 35;
    const WIDTH: u32 = 0x8001_0001;
    const HEIGHT: u32 = 0x8002_0002;
    const DEPTH: u32 = 0x8003_0003;
    const FORMAT: u32 = 0x8004_0004;
    const OTHER_KIND: u32 = 0x8005_0005;
    let (id, by, list) = (ResourceId(ID), ResourceId(BY), ListId::new(LIST));
    let (submission, start, bytes) = (SubmissionId(SUBMISSION), Offset::new(START), BYTES);
    let queue = QueueId(2);
    let created = |kind, memory, pool, mips| Input::ResourceCreated {
        id,
        desc: ResourceDesc {
            bytes,
            alignment: ALIGNMENT,
            kind,
            memory,
            pool: PoolId(pool),
            width: WIDTH,
            height: HEIGHT,
            depth: DEPTH,
            mips,
            format: FORMAT,
        },
    };
    let used = |kind| Input::FirstUse {
        id,
        queue,
        kind,
        list,
    };
    /// What does not differ between the resources that are created.
    macro_rules! created {
        ($($rest:tt)*) => { &[
            ("type", 1), ("id", ID), ("bytes", BYTES), ("alignment", ALIGNMENT), $($rest)*
            ("width", WIDTH as u64), ("height", HEIGHT as u64), ("depth", DEPTH as u64),
            ("format", FORMAT as u64),
        ] };
    }
    vec![
        (
            created(Kind::Texture, Memory::Placed, 1, 255),
            created!(("pool", 1), ("mips", 255),),
        ),
        (
            created(Kind::Buffer, Memory::PageMapped, 0, 9),
            created!(("kind", 1), ("memory", 2), ("mips", 9),),
        ),
        (
            created(Kind::Other(OTHER_KIND), Memory::Dedicated, 0, 7),
            created!(
                ("kind", 2),
                ("other_kind", OTHER_KIND as u64),
                ("memory", 1),
                ("mips", 7),
            ),
        ),
        (
            Input::RangeAssigned { id, start, bytes },
            &[("type", 2), ("id", ID), ("start", START), ("bytes", BYTES)],
        ),
        (
            Input::Covered { id, by },
            &[("type", 3), ("id", ID), ("by", BY)],
        ),
        (
            Input::Uncovered { id, by },
            &[("type", 4), ("id", ID), ("by", BY)],
        ),
        (
            used(UseKind::Upload),
            &[("type", 5), ("id", ID), ("queue", 2), ("list", LIST)],
        ),
        (
            used(UseKind::View),
            &[
                ("type", 5),
                ("id", ID),
                ("queue", 2),
                ("use", 1),
                ("list", LIST),
            ],
        ),
        (
            used(UseKind::Barrier),
            &[
                ("type", 5),
                ("id", ID),
                ("queue", 2),
                ("use", 2),
                ("list", LIST),
            ],
        ),
        (
            used(UseKind::Copy),
            &[
                ("type", 5),
                ("id", ID),
                ("queue", 2),
                ("use", 3),
                ("list", LIST),
            ],
        ),
        (
            Input::WholeUpload { id, queue, list },
            &[("type", 6), ("id", ID), ("queue", 2), ("list", LIST)],
        ),
        (
            Input::WholeUpload {
                id,
                queue,
                list: None,
            },
            &[("type", 6), ("id", ID), ("queue", 2)],
        ),
        (Input::Pinned { id }, &[("type", 7), ("id", ID)]),
        (Input::Unpinned { id }, &[("type", 8), ("id", ID)]),
        (Input::Released { id }, &[("type", 9), ("id", ID)]),
        (
            Input::Submitted {
                queue,
                submission,
                list,
            },
            &[
                ("type", 10),
                ("queue", 2),
                ("submission", SUBMISSION),
                ("list", LIST),
            ],
        ),
        (
            Input::Discarded { queue, list },
            &[("type", 14), ("queue", 2), ("list", LIST)],
        ),
    ]
}

#[test]
fn every_field_of_an_input_arrives_in_c_and_comes_back() {
    let inputs = inputs();
    let what: Vec<Input> = inputs.iter().map(|(input, _)| *input).collect();
    // Any system with three queues and two pools will do, like that of the live run.
    let settings = streaming(Streaming::quick(1)).settings().clone();
    let records = (0..).zip(&what).map(|(seq, what)| Recorded {
        seq,
        at_ns: 1000 * seq,
        what: *what,
    });
    let recording = Recording::of_inputs(InputTrace::new(settings, records.collect(), 0));
    for compiler in compilers() {
        let mut program = test_program("every_input", Language::C11);
        program.with_ugv = true;
        let program = compiler.build(&program);
        let dir = scratch(&format!("every-input-{compiler:?}"));
        let [file, live, rules] =
            ["inputs.jsonl", "live.ugv", "rules.json"].map(|name| dir.join(name));
        std::fs::write(&file, recording.write_text(Vec::new()).unwrap()).unwrap();
        std::fs::write(&rules, r#"{"rules":{"bounded-work":{"enabled":false}}}"#).unwrap();
        let _ = std::fs::remove_file(&live);
        let said = common::run(&program, &[&file, &live, &rules]);

        let seen = said.lines().filter_map(|l| l.strip_prefix("input: "));
        let seen: Vec<Vec<(&str, u64)>> = seen
            .map(|line| {
                let fields = line.split_whitespace().map(|field| {
                    let (name, value) = field.split_once('=').unwrap();
                    (name, value.parse().unwrap())
                });
                fields.collect()
            })
            .collect();
        assert_eq!(seen.len(), inputs.len(), "{said}");
        for ((input, expected), seen) in inputs.iter().zip(&seen) {
            for (name, _) in *expected {
                assert!(seen.iter().any(|(seen, _)| seen == name), "{name}");
            }
            for (name, value) in seen {
                let expected = expected.iter().find(|(expected, _)| expected == name);
                let expected = expected.map_or(0, |(_, value)| *value);
                assert_eq!(*value, expected, "`{name}` in C for {input:?}");
            }
        }

        let back = Recording::read(&std::fs::read(&live).unwrap()[..]).unwrap();
        let back = back.inputs.records().iter().map(|r| r.what);
        // These come from the harness, or without a structure.
        let back = back.filter(|input| {
            !matches!(
                input,
                Input::Maintenance | Input::OutOfMemory { .. } | Input::FenceCompleted { .. }
            )
        });
        let back: Vec<Input> = back.take(what.len()).collect();
        for (back, sent) in back.iter().zip(&what) {
            assert_eq!(back, sent, "{compiler:?}, on the way back");
        }
        assert_eq!(back.len(), what.len());
    }
}
