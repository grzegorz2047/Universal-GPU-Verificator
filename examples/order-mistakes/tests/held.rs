//! With calls that overlap: a step that is held up at one place, and real threads.

use order_mistakes::{Finding, PLANTED, Variant, correct, factory};
use std::sync::Arc;
use ugv_core::explore::frames;
use ugv_core::live::{LiveConfig, run_and_record, settings};
use ugv_core::{Factory, FaultPlan, Observer, ReplayConfig, Switch, play_back, replay};
use ugv_judge::{Judge, JudgeConfig, Rule, Status, Verdict};
use ugv_trace::synth::{Scenario, Streaming, streaming};
use ugv_trace::{DEFAULT_MEMORY_BYTES, InputTrace, Recorder, Recording};

fn broken(verdict: &Verdict) -> Vec<Rule> {
    let rules = verdict.rules.iter();
    let broken = rules.filter(|(_, status)| matches!(status, Status::Broken { .. }));
    broken.map(|(rule, _)| *rule).collect()
}

/// The rules that are broken if each step is held up at its named point while the next frame
/// begins.
fn with_held_steps(trace: &InputTrace, make: &Factory<'_>) -> Vec<Rule> {
    let judge = Arc::new(Judge::new(JudgeConfig::default()));
    let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
    let switch = Switch {
        point: Some("step begun"),
        first: 0,
        every: 1,
        inputs: 100,
    };
    let faults = FaultPlan {
        switches: vec![switch],
        ..FaultPlan::default()
    };
    let config = ReplayConfig {
        faults,
        ..ReplayConfig::default()
    };
    replay(trace, &config, make, &observers).unwrap();
    broken(&judge.verdict())
}

/// Two mistakes need nothing but a step that is held up there.
#[test]
fn a_step_that_is_held_up() {
    let clean = correct("first-fit,grace-ms=1").unwrap();
    for name in ["busy-lists-left-alone", "newcomers-overwritten"] {
        let planted = PLANTED.iter().find(|p| p.name == name).unwrap();
        let make = |variant| factory(name, variant, planted.config).unwrap();
        let [mistake, moved] = [Variant::Mistake, Variant::GapMoved].map(make);
        let mut found = 0;
        for seed in 1..=50 {
            let trace = frames(&planted.workload.short(seed));
            assert_eq!(with_held_steps(&trace, &*clean), [], "seed {seed}");
            // The gap is somewhere else in this one.
            assert_eq!(with_held_steps(&trace, &*moved), [], "{name}, seed {seed}");
            let broken = with_held_steps(&trace, &*mistake);
            for rule in &broken {
                assert_eq!(Finding::Rule(*rule), planted.finding, "{name}, seed {seed}");
            }
            found += u32::from(!broken.is_empty());
        }
        println!("{name}: in {found} of 50");
        assert!(found > 25, "{name}: in {found} of 50");
    }
}

/// The correct copy with a thread for each queue and many steps.
#[test]
fn with_real_threads() {
    for seed in 1..=3 {
        let script = streaming(Streaming {
            duration_ms: 500,
            small: 900,
            large: 2,
            ..Streaming::quick(seed)
        });
        let recorder = Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES);
        let recorder = Arc::new(recorder.unwrap());
        let make = correct("first-fit,grace-ms=1").unwrap();
        let config = LiveConfig {
            step_ns: 300_000,
            ..LiveConfig::default()
        };
        run_and_record(&script, config, &*make, &recorder).unwrap();
        let file = recorder.finish().unwrap().unwrap();
        let recording = Recording::read(&file[..]).unwrap();
        let judge = Arc::new(Judge::new(JudgeConfig::for_recording(&recording)));
        let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
        play_back(&recording, &observers).unwrap();
        let verdict = judge.verdict();
        assert_eq!(verdict.violations, [], "seed {seed}");
        assert_eq!(broken(&verdict), [], "seed {seed}");
        // The same inputs in the order in which the threads brought them.
        let judge = Arc::new(Judge::new(JudgeConfig::default()));
        let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
        let config = ReplayConfig::default();
        replay(&recording.inputs, &config, &*make, &observers).unwrap();
        assert_eq!(judge.verdict().violations, [], "seed {seed}");
    }
}

/// Also in the short workloads, in which almost everything has to do with each other.
#[test]
fn the_correct_copy_with_held_steps() {
    for config in ["first-fit,grace-ms=0", "fullest-heap,grace-ms=1"] {
        let make = correct(config).unwrap();
        for (seed, scenario) in (1..=50).flat_map(|s| Scenario::ALL.map(|w| (s, w))) {
            let trace = frames(&scenario.short(seed));
            let broken = with_held_steps(&trace, &*make);
            assert_eq!(broken, [], "{config}, {}, seed {seed}", scenario.name());
        }
    }
}
