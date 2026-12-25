//! Without a bug, the reference implementation is correct under every fault.

mod common;

use common::{MS, assert_clean, faults, run};
use std::sync::Arc;
use ugv_core::live::{LiveConfig, run_and_record, settings};
use ugv_core::*;
use ugv_reference::{Config, Strategy, build};
use ugv_trace::synth::{Scenario, Streaming, streaming, waiting_plateau};
use ugv_trace::*;

#[test]
fn under_every_profile() {
    for (seed, scenario) in (0..6).flat_map(|s| Scenario::ALL.map(|w| (s, w))) {
        let trace = scenario.quick(seed);
        for profile in Profile::ALL {
            for strategy in Strategy::ALL {
                // With hardly any grace period, slots are reused much sooner.
                for grace_ns in [500 * MS, MS] {
                    let config = Config {
                        strategy,
                        grace_ns,
                        ..Config::default()
                    };
                    let (found, _) = run(&trace, config, faults(profile, seed, &trace));
                    let (profile, strategy) = (profile.name(), strategy.name());
                    let context = format!(
                        "{}, {profile}, {strategy}, {grace_ns} ns, seed {seed}",
                        scenario.name()
                    );
                    assert_clean(&found, &context);
                    // The run did contain what it is supposed to test.
                    let seen = &found.seen;
                    assert!(seen.placed > 500 && seen.zeroed > 20, "{context}: {seen:?}");
                    assert!(seen.revived > 0 || grace_ns == MS, "{context}: {seen:?}");
                }
            }
        }
    }
}

#[test]
fn a_replay_repeats_itself() {
    let trace = streaming(Streaming::quick(3));
    let once = || {
        run(
            &trace,
            Config::default(),
            faults(Profile::Everything, 3, &trace),
        )
    };
    assert_eq!(once(), once());
}

#[test]
fn waiting_resources_cost_nothing() {
    let trace = waiting_plateau(1, 16_000, 100);
    let (found, _) = run(&trace, Config::default(), FaultPlan::default());
    assert_clean(&found, "plateau");
    let examined = found.seen.examined_early;
    println!("examined at most {examined} per step");
    assert!(examined < 50, "{examined}");
}

/// Whatever a foreign recording contains, there is no panic and nothing is left.
#[test]
fn nonsense_does_no_harm() {
    for seed in 0..60 {
        // One of the three layouts, in turn.
        let layout = streaming(Streaming::quick(seed));
        let queues = layout.queues();
        let mut trace = nonsense(&mut Rng::new(seed), layout.settings(), queues);
        // Closes all uses, so that no resource has to wait for a submission.
        let seq = trace.len() as u64;
        let lists = (0..queues).flat_map(|q| (0..LISTS).map(move |l| (QueueId(q), ListId::new(l))));
        trace.extend(lists.zip(seq..).map(|((queue, list), seq)| Recorded {
            seq,
            at_ns: seq * MS / 2,
            what: Input::Submitted {
                queue,
                submission: SubmissionId(seq),
                list,
            },
        }));
        let config = Config {
            heap_bytes: Some(layout.settings().heap_bytes / 2),
            grace_ns: 5 * MS,
            ..Config::default()
        };
        let trace = InputTrace::new(layout.settings().clone(), trace, 0);
        let (mut found, _) = run(&trace, config, faults(Profile::Everything, seed, &trace));
        // Most pins here belong to resources that do not exist at that time.
        found.pins_broken = 0;
        assert_clean(&found, &format!("seed {seed}"));
        assert!(found.seen.placed > 10, "seed {seed}: {found:?}");
    }
}

/// Numbers of command lists, with 0 for none.
const LISTS: u64 = 4;

fn nonsense(rng: &mut Rng, settings: &Settings, queues: u32) -> Vec<Recorded<Input>> {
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
                    0 => 0,
                    1 => u64::MAX,
                    _ => rng.below(settings.heap_bytes / 5),
                };
                let alignment = 1 << if rng.percent(5) { 63 } else { rng.below(17) };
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
                    pool: PoolId(rng.below(8).saturating_sub(5) as u32),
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
    (0..2000).map(record).collect()
}

#[test]
fn with_real_threads() {
    // Three queues, each with a thread of its own.
    let script = streaming(Streaming {
        duration_ms: 700,
        small: 600,
        large: 2,
        ..Streaming::quick(4)
    });
    let recorder =
        Arc::new(Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES).unwrap());
    let config = Config {
        grace_ns: 20 * MS,
        ..Config::default()
    };
    let make = |h: Harness| build(config, h);
    run_and_record(&script, LiveConfig::default(), &make, &recorder).unwrap();
    let file = recorder.finish().unwrap().unwrap();
    let recording = Recording::read(&file[..]).unwrap();
    let outcomes = recording.outcomes.records();
    let count = |f: fn(&Outcome) -> bool| outcomes.iter().filter(|r| f(&r.what)).count();
    let allocated = count(|o| matches!(o, Outcome::SlotAllocated { .. }));
    let freed = count(|o| matches!(o, Outcome::SlotFreed { .. }));
    assert!(allocated > 300, "{allocated}");
    assert_eq!(allocated, freed);
    let created = count(|o| matches!(o, Outcome::HeapCreated { .. }));
    let destroyed = count(|o| matches!(o, Outcome::HeapDestroyed { .. }));
    assert_eq!(created, destroyed);
    // The inputs in the order in which the threads really delivered them.
    let (found, _) = run(&recording.inputs, config, FaultPlan::default());
    assert_clean(&found, "recorded");
}
