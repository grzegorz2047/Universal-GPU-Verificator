//! Each bug has the symptom that is expected of it.

mod common;

use common::{Findings, MS, faults, run};
use ugv_core::{FaultPlan, Nanos, Profile};
use ugv_reference::{Bug, Config};
use ugv_trace::synth::{Scenario, Streaming, streaming, waiting_plateau};

/// Work of the generated workloads never runs for as long as the default grace
/// period, which therefore hides slots that are freed too early.
const SHORT: Nanos = MS;
const DEFAULT: Nanos = 500 * MS;

/// Prints for how many of 20 seeds a bug has its symptom: without faults, with the
/// ones it needs, and with all of them. Returns the second number.
fn share(bug: Bug, needs: Profile, grace_ns: Nanos, symptom: fn(&Findings) -> bool) -> usize {
    let config = Config {
        bug: Some(bug),
        grace_ns,
        ..Config::default()
    };
    let hits = [Profile::None, needs, Profile::Everything].map(|p| {
        let hit = |seed: &u64| {
            let trace = streaming(Streaming::quick(*seed));
            symptom(&run(&trace, config, faults(p, *seed, &trace)).0)
        };
        (p, (0..20).filter(hit).count())
    });
    let list = hits.map(|(p, n)| format!("{} {n}/20", p.name()));
    let grace = grace_ns / MS;
    println!("{}, grace {grace} ms: {}", bug.name(), list.join(", "));
    hits[1].1
}

#[test]
fn a_lost_candidate_is_never_reclaimed() {
    let lost = |f: &Findings| f.lost > 0;
    let bug = Bug::LostRevivedCandidate;
    assert!(share(bug, Profile::None, DEFAULT, lost) > 0);
}

#[test]
fn an_early_return_leads_to_early_reuse() {
    let reused = |f: &Findings| f.early_reuse > 0;
    let bug = Bug::EarlyReturnAfterSignalFailure;
    assert!(share(bug, Profile::FailedSignal, SHORT, reused) > 0);
}

#[test]
fn an_early_value_leads_to_early_reuse() {
    let reused = |f: &Findings| f.early_reuse > 0;
    let bug = Bug::FencePublishedBeforeSignal;
    assert!(share(bug, Profile::ThreadSwitch, SHORT, reused) > 0);
}

#[test]
fn without_zeroing_old_contents_are_read() {
    let stale = |f: &Findings| f.stale_reads > 0;
    let bug = Bug::ReuseWithoutZeroing;
    assert!(share(bug, Profile::None, DEFAULT, stale) > 0);
}

#[test]
fn a_forgotten_queue_leads_to_early_reuse() {
    let reused = |f: &Findings| f.early_reuse > 0;
    assert!(share(Bug::LastQueueOnly, Profile::LateFence, SHORT, reused) > 0);
}

/// With resources that several queues share, both mistakes about other queues do
/// harm for every seed.
#[test]
fn mistakes_about_other_queues_show_when_queues_share() {
    for (bug, grace_ns) in [
        (Bug::LastQueueOnly, SHORT),
        (Bug::ClearNotAnnounced, DEFAULT),
    ] {
        let config = Config {
            bug: Some(bug),
            grace_ns,
            ..Config::default()
        };
        for seed in 0..12 {
            let trace = Scenario::Sharing.quick(seed);
            let (found, _) = run(&trace, config, FaultPlan::default());
            let harm = match bug {
                Bug::LastQueueOnly => found.early_unplace,
                _ => found.stale_reads,
            };
            assert!(harm > 0, "{}, seed {seed}: {found:?}", bug.name());
        }
    }
}

#[test]
fn a_failed_placement_leaves_a_heap_behind() {
    let left = |f: &Findings| f.left > 0;
    let bug = Bug::LeakAfterFailedPlacement;
    assert!(share(bug, Profile::FlakyCalls, DEFAULT, left) > 0);
}

#[test]
fn after_a_lost_upload_old_contents_are_read() {
    let stale = |f: &Findings| f.stale_reads > 0;
    let bug = Bug::UploadTrustedTooEarly;
    assert!(share(bug, Profile::FlakyCalls, DEFAULT, stale) > 0);
}

#[test]
fn rebuilding_costs_more_with_more_waiting() {
    let config = Config {
        bug: Some(Bug::RebuildAndSortEveryStep),
        ..Config::default()
    };
    let [few, many] = [1_000, 16_000].map(|waiting| {
        let trace = waiting_plateau(1, waiting, 100);
        let (found, _) = run(&trace, config, FaultPlan::default());
        found.seen.examined_early
    });
    println!("examined with 1,000 waiting: {few}, with 16,000: {many}");
    assert!(few >= 1_000 && many >= 16_000);
}
