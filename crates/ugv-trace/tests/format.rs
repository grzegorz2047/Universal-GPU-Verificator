//! Both forms of a recording: everything survives a round trip, nothing damaged
//! is read, and the examples of `docs/FORMAT.md` stay valid.

use std::collections::BTreeSet;
use std::path::PathBuf;
use ugv_trace::synth::{Layout, Streaming, streaming};
use ugv_trace::*;

/// A recording with every type of record.
fn sample() -> Recording {
    let id = ResourceId(7);
    let by = ResourceId(8);
    let (queue, heap, pool) = (QueueId(1), HeapId(3), PoolId(1));
    let submission = SubmissionId(5);
    let list = ListId::new(9);
    let desc = ResourceDesc {
        bytes: 5_000_000,
        alignment: 65_536,
        kind: Kind::Other(3),
        memory: Memory::Dedicated,
        pool,
        width: 640,
        height: 480,
        depth: 6,
        mips: 9,
        format: 4_000_000_000,
    };
    let start = Offset::from_base(0x1000, 0x5000).unwrap();
    let kinds = [
        UseKind::Upload,
        UseKind::View,
        UseKind::Barrier,
        UseKind::Copy,
    ];
    let bytes = 5_000_000;
    let mut inputs = vec![
        Input::ResourceCreated { id, desc },
        Input::RangeAssigned { id, start, bytes },
        Input::Covered { id, by },
        Input::Uncovered { id, by },
        Input::WholeUpload { id, queue, list },
        Input::WholeUpload {
            id,
            queue,
            list: None,
        },
        Input::Pinned { id },
        Input::Unpinned { id },
        Input::Released { id },
        Input::Submitted {
            queue,
            submission,
            list,
        },
        Input::Submitted {
            queue,
            submission,
            list: None,
        },
        Input::FenceCompleted {
            queue,
            submission,
            delay_ns: 99,
        },
        Input::OutOfMemory {
            pool,
            requested_bytes: 1 << 40,
        },
        Input::Maintenance,
        Input::Discarded { queue, list },
        Input::Discarded { queue, list: None },
    ];
    for list in [list, None] {
        inputs.extend(kinds.map(|kind| Input::FirstUse {
            id,
            queue,
            kind,
            list,
        }));
    }
    let (resource, offset, bytes) = (id, 65_536, 131_072);
    let outcomes = vec![
        Outcome::HeapCreated {
            heap,
            pool,
            bytes: 1 << 24,
        },
        Outcome::SlotAllocated {
            resource,
            heap,
            offset,
            bytes,
        },
        Outcome::ZeroingIssued {
            queue,
            heap,
            offset,
            bytes,
        },
        Outcome::ResourceEnded { resource },
        Outcome::ResourceRevived { resource },
        Outcome::SlotFreed {
            resource,
            heap,
            offset,
            bytes,
        },
        Outcome::HeapDestroyed {
            heap,
            bytes: 1 << 24,
        },
        Outcome::StepDone { examined: 12 },
        Outcome::Snapshot(Snapshot {
            streamed_bytes: 1,
            heap_bytes: 2,
            dead_bytes: 3,
            // Too large for a floating-point number.
            free_bytes: u64::MAX,
        }),
        Outcome::SlotUsed {
            resource,
            queue,
            list,
            heap,
            offset,
        },
        Outcome::SlotUsed {
            resource,
            queue,
            list: None,
            heap,
            offset,
        },
    ];
    let raw = |kind| OtherRecord::Raw {
        kind,
        small: 6,
        data: [1, 2, 3, 4, u64::MAX],
    };
    let records = (inputs.into_iter().map(Record::Input))
        .chain(outcomes.into_iter().map(Record::Outcome))
        // One of the project's own, one from a later version.
        .chain([raw(40_000), raw(700)].map(Record::Other));
    let records = (0u64..).zip(records).map(|(i, what)| Recorded {
        seq: 2 * i,
        at_ns: 1000 * i,
        what,
    });
    let settings = Settings {
        producer: "example".into(),
        unit_bytes: 65_536,
        alignment: 65_536,
        heap_bytes: 1 << 24,
        pools: vec![
            Pool {
                name: "device".into(),
                bytes: 8 << 30,
                access: PoolAccess::DeviceOnly,
            },
            Pool {
                name: "upload".into(),
                bytes: 1 << 30,
                access: PoolAccess::CpuVisible,
            },
        ],
        queues: vec!["main".into(), "copy".into()],
        contains: Some(Content::ALL.map(|c| c.name().to_owned()).into()),
        kinds: [(3, "example.light-map".to_owned())].into(),
        records: [("example.frame".to_owned(), 40_000)].into(),
        other: [("example.build".to_owned(), 17.into())]
            .into_iter()
            .collect(),
        ..Settings::default()
    };
    Recording::new(settings, records.collect(), 3, true).unwrap()
}

fn binary(recording: &Recording) -> Vec<u8> {
    recording.write_binary(Vec::new()).unwrap()
}

fn text(recording: &Recording) -> String {
    String::from_utf8(recording.write_text(Vec::new()).unwrap()).unwrap()
}

fn read(bytes: impl AsRef<[u8]>) -> Result<Recording, String> {
    Recording::read(bytes.as_ref()).map_err(|e| e.to_string())
}

#[test]
fn both_forms_hold_everything() {
    let synth = Recording::of_inputs(streaming(Streaming::quick(1)));
    let mut without_end = synth.clone();
    without_end.complete = false;
    for recording in [sample(), synth, without_end] {
        assert_eq!(read(text(&recording)).unwrap(), recording);
        let mut complete = recording;
        complete.complete = true;
        let from_text = read(text(&complete)).unwrap();
        assert_eq!(read(binary(&from_text)).unwrap(), complete);
        assert_eq!(binary(&from_text), binary(&complete));
    }
}

#[test]
fn the_examples_of_the_specification_are_current() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/format-examples");
    let minimal = read(std::fs::read(folder.join("minimal.jsonl")).unwrap()).unwrap();
    for (name, recording) in [("every-record", sample()), ("minimal", minimal)] {
        let (ugv, jsonl) = (
            folder.join(format!("{name}.ugv")),
            folder.join(format!("{name}.jsonl")),
        );
        if std::env::var_os("UGV_WRITE_EXAMPLES").is_some() {
            std::fs::write(&ugv, binary(&recording)).unwrap();
            if name == "every-record" {
                std::fs::write(&jsonl, text(&recording)).unwrap();
            }
        }
        assert_eq!(std::fs::read(&ugv).unwrap(), binary(&recording), "{name}");
        assert_eq!(
            read(std::fs::read(&jsonl).unwrap()).unwrap(),
            recording,
            "{name}"
        );
    }
}

#[test]
fn every_flipped_byte_of_a_binary_file_is_noticed() {
    let good = binary(&sample());
    for at in 0..good.len() {
        let mut bad = good.clone();
        bad[at] ^= 0x41;
        // The unused end of the footer is the only place that may differ.
        let unused = good.len() - 32;
        assert!(
            read(bad).map_or(true, |r| !r.complete) || at >= unused,
            "byte {at} was not checked"
        );
    }
}

#[test]
fn every_shortened_binary_file_is_noticed() {
    let good = binary(&sample());
    let records = sample().records();
    let start = good.len() - 64 * (records.len() + 1);
    for length in 0..good.len() {
        // Without an end, it can be used up to its last whole record, like the text form.
        let cut = read(&good[..length]);
        if length < start {
            assert!(cut.is_err(), "length {length}");
        } else {
            let cut = cut.unwrap();
            assert!(!cut.complete, "length {length}");
            assert_eq!(cut.records(), records[..(length - start) / 64]);
        }
    }
}

#[test]
fn a_binary_file_that_is_cut_off_says_what_is_missing() {
    let good = binary(&sample());
    let cut = read(&good[..good.len() - 64]).unwrap();
    // The sample has only even sequence numbers.
    assert_eq!(cut.missing, sample().records().len() as u64 - 1);
    let notes = cut.notes().join("\n");
    assert!(notes.contains("no end record"), "{notes}");
    assert_eq!(sample().missing, 0);
    // It does not become whole on the way through the other form.
    let again = read(text(&cut)).unwrap();
    assert!(!again.complete);
    assert_eq!(binary(&again), good[..good.len() - 64]);
    // A damaged footer is not taken for a record.
    let mut damaged = good.clone();
    damaged[good.len() - 64] = b'X';
    assert!(read(damaged).unwrap_err().contains("the footer"));
}

/// Only a recording without its end has to be asked for gaps, and both forms give the same
/// answer, because both have the sequence numbers.
#[test]
fn what_is_missing_is_the_same_in_both_forms() {
    let good = binary(&sample());
    let records = sample().records().len();
    let start = good.len() - 64 * (records + 1);
    let block = |at: &usize| &good[start + 64 * at..start + 64 * (at + 1)];
    // The records at these places, without an end. They have only even sequence numbers.
    let cut = |places: &[usize]| {
        let blocks: Vec<&[u8]> = places.iter().map(block).collect();
        read([&good[..start], &blocks.concat()].concat()).unwrap()
    };
    let all: Vec<usize> = (0..records).collect();
    for (places, missing) in [
        (&all[..], records as u64 - 1),
        (&[0, 1, 2], 2),
        // Before the first one, and where whole blocks are gone.
        (&[3], 6),
        (&[1, 2, 10], 18),
        // A file has them in the order in which they were written.
        (&[10, 1, 2], 18),
        (&[0], 0),
        (&[], 0),
    ] {
        let recording = cut(places);
        assert!(!recording.complete);
        assert_eq!(recording.missing, missing, "{places:?}");
        let from_text = read(text(&recording)).unwrap();
        assert_eq!(from_text.missing, missing, "{places:?} as text");
        assert_eq!(from_text, recording);
        let from_binary = read(binary(&from_text)).unwrap();
        assert_eq!(from_binary, recording, "{places:?} as text and back");
        assert_eq!(text(&from_binary), text(&recording));
    }

    // With an end, the recording says itself how many were dropped, whatever its numbers are.
    for bytes in [good.clone(), text(&sample()).into_bytes()] {
        let whole = read(bytes).unwrap();
        assert!(whole.complete);
        assert_eq!((whole.missing, whole.inputs.dropped()), (0, 3));
    }
    // Without gaps, nothing is missing.
    let synth = binary(&Recording::of_inputs(streaming(Streaming::quick(1))));
    let without_end = read(&synth[..synth.len() - 64]).unwrap();
    let from_text = read(text(&without_end)).unwrap();
    assert_eq!((without_end.missing, from_text.missing), (0, 0));

    // The same for a text that a program has written. Without a number, a record has the next.
    for (numbers, missing) in [
        (&["", "", ""][..], 0),
        (&["", "\"seq\":5,", ""], 4),
        (&["\"seq\":2,"], 2),
        // The largest number that there is.
        (&["\"seq\":18446744073709551615,"], u64::MAX - 1),
    ] {
        let line = |number: &&str| format!("{{{number}\"type\":\"released\",\"id\":1}}\n");
        let lines: String = numbers.iter().map(line).collect();
        let recording = read(format!("{{\"ugv\":1}}\n{lines}")).unwrap();
        assert_eq!(recording.missing, missing, "{numbers:?}");
        assert_eq!(read(binary(&recording)).unwrap(), recording);
    }
}

#[test]
fn zeros_after_a_loss_of_power_are_left_out() {
    let good = binary(&sample());
    let cut = &good[..good.len() - 64];
    let expected = read(cut).unwrap();
    let with = |start: &[u8], zeros: usize| [start, &vec![0; zeros][..]].concat();
    // Also if the last record was only written in part.
    for (zeros, blocks) in [(4096, 64), (64, 1), (4096 + 20, 64), (20, 0)] {
        let mut recording = read(with(cut, zeros)).unwrap();
        assert_eq!(recording.zero_blocks, blocks);
        let notes = recording.notes().join("\n");
        let expected_note = match blocks {
            1 => "ends with a block of zeros",
            64 => "ends with 64 blocks of zeros",
            _ => "",
        };
        assert!(notes.contains(expected_note), "{notes}");
        assert_eq!(notes.contains("zeros"), blocks > 0, "{notes}");
        recording.zero_blocks = 0;
        assert_eq!(recording, expected);
    }
    // The recording itself may be whole.
    let whole = read(with(&good, 4096)).unwrap();
    assert!(whole.complete);
    assert_eq!(
        (whole.zero_blocks, whole.records()),
        (64, sample().records())
    );
    // In the middle, they are an error.
    let last = &cut[cut.len() - 64..];
    let middle = [&with(&cut[..cut.len() - 64], 128), last].concat();
    let error = read(middle).unwrap_err();
    assert!(error.contains("has a bad type"), "{error}");
    // Nothing is left if the settings were lost, too.
    assert!(read(with(&good[..64], 4096)).is_err());
}

#[test]
fn errors_say_what_is_wrong() {
    let message = |b: &[u8]| read(b).unwrap_err();
    let good = binary(&sample());
    assert_eq!(message(b"PNG"), "this is not a ugv recording");
    assert_eq!(message(b"{\"a\":1}"), "this is not a ugv recording");
    let newer = "recording has format version 2, but only version 1 is supported";
    let mut bytes = good.clone();
    bytes[8] = 2;
    assert_eq!(message(&bytes), newer);
    assert_eq!(message(b"{\"ugv\":2}"), newer);
    assert_eq!(
        message(&good[..100]),
        "recording is cut off within its settings"
    );
    let line = |second: &str| message(format!("{{\"ugv\":1}}\n{second}\n").as_bytes());
    assert_eq!(
        line(r#"{"type":"released"}"#),
        "line 2: released: missing field `id`"
    );
    assert!(line(r#"{"type":"released","id":1,"it":2}"#).contains("unknown field `it`"));
    assert_eq!(line(r#"{"id":1}"#), "line 2: a record needs a `type`");
    assert_eq!(
        line(r#"{"type":"pinned","id":1,"t":-1}"#),
        "line 2: bad `t`"
    );
    assert!(line("{").starts_with("line 2: "));
    let pool = r#"{"type":"heap-created","heap":1,"pool":1,"bytes":8}"#;
    assert_eq!(
        line(pool),
        "recording is damaged: a record names a pool that the settings do not have"
    );
    // 0 means in the binary form that nothing is said.
    let nothing = line(r#"{"type":"submitted","queue":0,"submission":1,"list":0}"#);
    assert!(nothing.contains("nonzero"), "{nothing}");
    // A record of a type that is known would look like one that is not.
    for number in [1, 14, 257, 266] {
        let text = format!(r##"{{"type":"#{number}"}}"##);
        let expected = format!("line 2: `#{number}` has a name: use it");
        assert_eq!(line(&text), expected);
    }
    let odd = r#"{"type":"resource-created","id":1,"desc":{"bytes":8,"alignment":3}}"#;
    assert_eq!(line(odd), "line 2: bad alignment");
    assert_eq!(
        message(b"{\"ugv\":1,\"unit_bytes\":5000}"),
        "recording is damaged: `unit_bytes` is not a power of two"
    );
}

#[test]
fn a_small_start_is_enough() {
    let recording = read("{\"ugv\":1}\n{\"type\":\"released\",\"id\":1}\n").unwrap();
    assert_eq!(recording.contents(), [Content::Resources].into());
    let notes = recording.notes().join("\n");
    assert!(notes.contains("no end record"), "{notes}");
    assert!(notes.contains("do not say what"), "{notes}");
}

#[test]
fn what_is_not_known_is_kept() {
    let file = concat!(
        r#"{"ugv":1,"unit_byte":1,"mine.x":[1],"records":{"mine.a":32768},"contains":["resources"]}"#,
        "\n",
        r#"{"seq":0,"t":0,"type":"mine.a","small":2,"data":[7]}"#,
        "\n",
        r##"{"seq":1,"t":0,"type":"#600"}"##,
        "\n",
        r#"{"seq":2,"t":5,"type":"mine.b","deep":{"list":[1,2.5,null]}}"#,
        "\n",
        r#"{"type":"end","records":3}"#,
        "\n"
    );
    let recording = read(file).unwrap();
    assert_eq!(recording.others.len(), 3);
    assert_eq!(read(text(&recording)).unwrap(), recording);
    let notes = recording.notes().join("\n");
    assert!(notes.contains("`unit_byte` is not known"), "{notes}");
    assert!(!notes.contains("mine.x"), "{notes}");
    assert!(notes.contains("2 records of project-defined"), "{notes}");
    assert!(notes.contains("1 records of unknown"), "{notes}");
    // Free fields exist in the text form only.
    let error = recording.write_binary(Vec::new()).unwrap_err().to_string();
    assert!(error.contains("`mine.b`"), "{error}");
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
    assert_ne!(streaming(settings), streaming(Streaming::quick(6)));
}

#[test]
fn the_generator_covers_every_kind_of_input_in_every_layout() {
    for seed in 0..3 {
        let settings = Streaming::quick(seed);
        assert_eq!(settings.layout, Layout::ALL[seed as usize]);
        let trace = streaming(settings);
        let mut seen = BTreeSet::new();
        for r in trace.records() {
            let name = format!("{:?}", r.what);
            seen.insert(name.split([' ', '{']).next().unwrap().to_owned());
        }
        assert_eq!(seen.len(), 13, "{seen:?}");
        assert_eq!(trace.queues(), settings.layout.queues);
        let times: Vec<u64> = trace.records().iter().map(|r| r.at_ns).collect();
        assert!(times.is_sorted());
    }
}

/// What the workload for shared resources promises.
#[test]
fn most_resources_are_shared_while_a_queue_is_late() {
    use std::collections::{BTreeMap, BTreeSet};
    use ugv_trace::synth::{Scenario, Sharing};
    for seed in 0..9 {
        let trace = Scenario::Sharing.quick(seed);
        assert_eq!(trace, Scenario::Sharing.quick(seed));
        assert_eq!(trace.queues(), Sharing::quick(seed).layout.queues);
        // On which queues work that uses a resource is running.
        let mut lists: BTreeMap<Option<ListId>, Vec<ResourceId>> = BTreeMap::new();
        let mut running: BTreeMap<(QueueId, SubmissionId), Vec<ResourceId>> = BTreeMap::new();
        let (mut created, mut shared, mut late) = (0, BTreeSet::<ResourceId>::new(), 0);
        for r in trace.records() {
            match r.what {
                Input::ResourceCreated { .. } => created += 1,
                Input::FirstUse { id, list, .. } | Input::WholeUpload { id, list, .. } => {
                    lists.entry(list).or_default().push(id);
                }
                Input::Submitted {
                    queue,
                    submission,
                    list,
                } => {
                    let ids = lists.get(&list).cloned().unwrap_or_default();
                    for ((other, _), used) in &running {
                        if *other != queue {
                            shared.extend(ids.iter().filter(|id| used.contains(id)));
                        }
                    }
                    running.entry((queue, submission)).or_default().extend(ids);
                }
                Input::FenceCompleted {
                    queue,
                    submission,
                    delay_ns,
                } => {
                    late += usize::from(delay_ns > 25_000_000);
                    running.remove(&(queue, submission));
                }
                _ => {}
            }
        }
        assert!(
            created > 500 && late > 100,
            "seed {seed}: {created}, {late}"
        );
        assert!(
            shared.len() * 10 > created * 7,
            "seed {seed}: {} of {created}",
            shared.len()
        );
    }
}

/// One queue is busy for seconds with resources that die at once, resources are
/// pinned twice, and a queue overwrites what another one reads.
#[test]
fn shared_queues_have_a_long_job_second_pins_and_overwrites() {
    use std::collections::{BTreeMap, BTreeSet};
    use ugv_trace::synth::Scenario;
    for seed in 0..9 {
        let trace = Scenario::Sharing.quick(seed);
        let records = trace.records();
        let long: Vec<(QueueId, SubmissionId)> = (records.iter())
            .filter_map(|r| match r.what {
                Input::FenceCompleted {
                    queue,
                    submission,
                    delay_ns: 4_500_000_000..,
                } => Some((queue, submission)),
                _ => None,
            })
            .collect();
        assert_eq!(long.len(), 1, "seed {seed}");
        let begin = records.iter().position(|r| {
            matches!(r.what, Input::Submitted { queue, submission, .. }
                if (queue, submission) == long[0])
        });
        let on = |input: &Input| match *input {
            Input::Submitted { queue, .. } => Some(queue),
            _ => None,
        };
        let after = records[begin.unwrap() + 1..].iter();
        let after: Vec<QueueId> = after.filter_map(|r| on(&r.what)).collect();
        assert!(after.len() > 5, "seed {seed}: {after:?}");
        assert!(!after.contains(&long[0].0), "seed {seed}: {after:?}");

        let mut pins: BTreeMap<ResourceId, u32> = BTreeMap::new();
        let mut twice = 0;
        let mut readers: BTreeMap<ResourceId, BTreeSet<QueueId>> = BTreeMap::new();
        let mut overwrites = 0;
        for r in records {
            match r.what {
                Input::Pinned { id } => {
                    let count = pins.entry(id).or_default();
                    *count += 1;
                    twice += u32::from(*count == 2);
                }
                Input::FirstUse {
                    id,
                    queue,
                    kind: UseKind::View,
                    ..
                } => {
                    readers.entry(id).or_default().insert(queue);
                }
                Input::FirstUse { id, queue, .. } | Input::WholeUpload { id, queue, .. } => {
                    let read = readers.remove(&id).unwrap_or_default();
                    overwrites += u32::from(read.iter().any(|q| *q != queue));
                }
                _ => {}
            }
        }
        assert!(
            twice >= 3 && overwrites >= 3,
            "{seed}: {twice}, {overwrites}"
        );
    }
}

/// Command lists are recorded at the same time, stay open for seconds, are thrown away,
/// go to the queue together or twice. What is submitted again is still in use, and no list
/// is left at the end.
#[test]
fn several_command_lists_are_open_for_a_queue() {
    use std::collections::{BTreeMap, BTreeSet};
    use ugv_trace::synth::Scenario;

    #[derive(Default)]
    struct List {
        uses: Vec<ResourceId>,
        uploads: bool,
        since: u64,
        submitted: u32,
    }
    for scenario in Scenario::ALL {
        let mut found: BTreeMap<&str, u32> = BTreeMap::new();
        for seed in 0..20 {
            let trace = scenario.quick(seed);
            let mut lists: BTreeMap<(QueueId, ListId), List> = BTreeMap::new();
            // Used by an open list and by one that was thrown away in the meantime.
            let mut both: BTreeSet<ResourceId> = BTreeSet::new();
            let mut gone: BTreeSet<ResourceId> = BTreeSet::new();
            // Covered or released.
            let mut away: BTreeSet<ResourceId> = BTreeSet::new();
            let mut last = None;
            let mut pinned = None;
            for r in trace.records() {
                let mut count = |what, yes| *found.entry(what).or_default() += u32::from(yes);
                match r.what {
                    Input::FirstUse {
                        id, queue, list, ..
                    }
                    | Input::WholeUpload { id, queue, list } => {
                        let key = (queue, list.expect("a list for every use"));
                        let new = List {
                            since: r.at_ns,
                            ..List::default()
                        };
                        let list = lists.entry(key).or_insert(new);
                        assert_eq!(list.submitted, 0, "numbers are not used twice");
                        list.uses.push(id);
                        list.uploads |= matches!(r.what, Input::WholeUpload { .. });
                        let open = |((q, _), l): &(&(QueueId, ListId), &List)| {
                            *q == queue && l.submitted == 0
                        };
                        count("two open", lists.iter().filter(open).count() > 1);
                    }
                    Input::Submitted {
                        queue,
                        submission,
                        list,
                    } => {
                        let list = lists.entry((queue, list.unwrap())).or_default();
                        list.submitted += 1;
                        let all_there = list.uses.iter().all(|id| !away.contains(id));
                        let fine = list.submitted == 1 || all_there;
                        assert!(fine, "{scenario:?}, seed {seed}, {r:?}");
                        count("submitted twice", list.submitted == 2);
                        count("together", last.replace(submission) == Some(submission));
                        let held = !list.uses.is_empty() && r.at_ns - list.since > 2_000_000_000;
                        count("held", held);
                        let ended = list.uses.iter().any(|id| gone.contains(id));
                        count("held, thrown away and gone", ended);
                    }
                    Input::Discarded { queue, list } => {
                        let list = lists.remove(&(queue, list.unwrap())).unwrap_or_default();
                        count("reset", list.submitted > 0);
                        if list.submitted == 0 {
                            count("thrown away", !list.uses.is_empty());
                            count("upload thrown away", list.uploads);
                            let open = lists.values().filter(|l| l.submitted == 0);
                            let held: BTreeSet<_> = open.flat_map(|l| &l.uses).collect();
                            let used = list.uses.iter().filter(|id| held.contains(id));
                            both.extend(used);
                        }
                    }
                    Input::Covered { id, .. } | Input::Released { id } => {
                        gone.extend(both.take(&id));
                        away.insert(id);
                    }
                    Input::Uncovered { id, .. } => {
                        away.remove(&id);
                    }
                    Input::Pinned { id } => {
                        count("pinned twice", pinned.replace(id) == Some(id));
                    }
                    _ => {}
                }
            }
            let open = lists.values().filter(|l| l.submitted == 0).count();
            assert_eq!(open, 0, "{scenario:?}, seed {seed}");
        }
        let missing = |what: &&str| found.get(what).is_none_or(|n| *n == 0);
        let mut expected = vec![
            "two open",
            "submitted twice",
            "together",
            "thrown away",
            "reset",
            "pinned twice",
        ];
        if scenario == Scenario::Streaming {
            expected.extend(["held", "upload thrown away", "held, thrown away and gone"]);
        }
        let missing: Vec<_> = expected.into_iter().filter(missing).collect();
        assert!(missing.is_empty(), "{scenario:?}: {missing:?} in {found:?}");
    }
}

#[test]
fn an_input_can_name_its_thread() {
    let mut recording = sample();
    let threads = [(0, 1), (4, 65_535)];
    recording.inputs = recording.inputs.with_threads(threads.into());
    let binary = recording.write_binary(Vec::new()).unwrap();
    assert_eq!(Recording::read(&binary[..]).unwrap(), recording);
    let text = recording.write_text(Vec::new()).unwrap();
    assert_eq!(Recording::read(&text[..]).unwrap(), recording);
    assert!(
        String::from_utf8(text)
            .unwrap()
            .contains(r#""thread":65535"#)
    );

    // Outcomes have none, and 0 is none.
    let head = r#"{"ugv":1,"unit_bytes":65536}"#;
    for (line, why) in [
        (r#"{"type":"maintenance","thread":0}"#, "from 1 to 65535"),
        (
            r#"{"type":"maintenance","thread":65536}"#,
            "from 1 to 65535",
        ),
        (
            r#"{"type":"step-done","examined":1,"thread":1}"#,
            "unknown field",
        ),
    ] {
        let error = Recording::read(format!("{head}\n{line}\n").as_bytes()).unwrap_err();
        assert!(error.to_string().contains(why), "{error}");
    }
}
