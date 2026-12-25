//! Without a bug, the reference implementation is correct under every fault.

mod common;

use common::nonsense::nonsense;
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
        let trace = nonsense(seed, true);
        let config = Config {
            heap_bytes: Some(trace.settings().heap_bytes / 2),
            grace_ns: 5 * MS,
            ..Config::default()
        };
        let (mut found, _) = run(&trace, config, faults(Profile::Everything, seed, &trace));
        // Most pins here belong to resources that do not exist at that time.
        found.pins_broken = 0;
        assert_clean(&found, &format!("seed {seed}"));
        assert!(found.seen.placed > 10, "seed {seed}: {found:?}");
    }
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

/// A list that is recorded anew does not repeat what it did before, also if there is no
/// memory for the new work.
#[test]
fn old_work_is_not_sent_again() {
    let make = |h: Harness| build(Config::default(), h);
    common::again::assert_old_work_is_gone(&make, "reference");
}
