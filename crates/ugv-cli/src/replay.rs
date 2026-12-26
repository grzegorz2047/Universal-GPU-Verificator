//! `ugv replay`

use crate::report::{LIMITS, mib};
use crate::report::{
    Report, RunReport, VerdictReport, gaps_warning, is_none, limits, notes, write_json,
};
use crate::{Checker, Limits, RuleSettings, Target, Tolerance, largest_difference};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use ugv_core::live::SystemClock;
use ugv_core::{Clock, FaultPlan, Profile, ReplayConfig};
use ugv_judge::{Rule, Status, Verdict};
use ugv_trace::{Recording, Snapshot};

pub(crate) struct Request<'a> {
    pub target: &'a dyn Target,
    pub recording: Recording,
    pub config: String,
    pub bug: Option<String>,
    pub faults: Profile,
    pub fault_seed: u64,
    pub rules: RuleSettings,
    pub json: Option<PathBuf>,
}

#[derive(Serialize)]
struct Outcome {
    target: String,
    config: String,
    bug: Option<String>,
    faults: &'static str,
    fault_seed: u64,
    dropped_records: u64,
    /// Only for a binary recording without its end.
    #[serde(skip_serializing_if = "is_none")]
    missing_records: u64,
    notes: Vec<String>,
    /// Why the replay stopped early, if it did.
    error: Option<String>,
    run: Option<RunReport>,
    verdict: VerdictReport,
    /// Only for recordings that contain snapshots.
    recorded_difference: Option<RecordedDifference>,
    limits: [&'static str; 5],
}

#[derive(Serialize)]
struct RecordedDifference {
    snapshots: usize,
    heap_bytes: u64,
    heap_percent: f64,
    dead_bytes: u64,
    dead_percent: f64,
}

#[derive(Serialize)]
struct Timing {
    replay_ms: u64,
    work_check_ms: u64,
}

/// Puts the verdict on rule 5, which needs runs of its own, into `verdict`.
fn add_work_verdict(verdict: &mut Verdict, work: Verdict) {
    let bounded = work
        .rules
        .into_iter()
        .find(|(r, _)| *r == Rule::BoundedWork);
    if let Some((_, status)) = bounded {
        let place = verdict.rules.iter_mut();
        let place = place.filter(|(r, _)| *r == Rule::BoundedWork);
        place.for_each(|(_, s)| *s = status.clone());
    }
    verdict.violations.extend(work.violations);
}

pub(crate) fn run(request: &Request<'_>) -> Result<bool, String> {
    let checker = Checker::new(
        request.target,
        &request.config,
        request.bug.as_deref(),
        &request.rules,
    )?;
    let inputs = &request.recording.inputs;
    let duration = inputs.records().last().map_or(0, |r| r.at_ns);
    let config = ReplayConfig {
        faults: FaultPlan::seeded(
            request.faults,
            request.fault_seed,
            inputs.queues(),
            duration,
        ),
        ..ReplayConfig::default()
    };
    let clock = SystemClock::new();
    let mut judged = checker.replay(inputs, &config);
    let replayed = clock.now();
    let mut error = judged.summary.as_ref().err().map(ToString::to_string);
    if error.is_none() {
        match checker.work(1) {
            Ok(work) => add_work_verdict(&mut judged.verdict, work),
            Err(e) => error = Some(format!("in the check of rule 5: {e}")),
        }
    }
    let done = clock.now();

    let recorded = request.recording.outcomes.snapshots();
    let recorded_difference = judged.summary.as_ref().ok().and_then(|summary| {
        let replayed: Vec<Snapshot> = summary.snapshots.iter().map(|(_, s)| *s).collect();
        // Only shown. Another configuration than the recorded one is not a mistake.
        let any = Tolerance {
            percent: f64::INFINITY,
            bytes: u64::MAX,
        };
        let any = Limits {
            heap: any,
            dead: any,
        };
        let d = largest_difference(&recorded, &replayed, any);
        (d.snapshots > 0).then_some(RecordedDifference {
            snapshots: d.snapshots,
            heap_bytes: d.heap.bytes,
            heap_percent: d.heap.percent,
            dead_bytes: d.dead.bytes,
            dead_percent: d.dead.percent,
        })
    });
    let broken = judged.verdict.rules.iter();
    let broken = broken
        .filter(|(_, s)| matches!(s, Status::Broken { .. }))
        .count();
    let fine = error.is_none() && broken == 0;
    let report = Report {
        result: Outcome {
            target: request.target.name().to_owned(),
            config: request.config.clone(),
            bug: request.bug.clone(),
            faults: request.faults.name(),
            fault_seed: request.fault_seed,
            dropped_records: inputs.dropped(),
            missing_records: request.recording.missing,
            notes: notes(&request.recording),
            error,
            run: judged.summary.as_ref().ok().map(RunReport::new),
            verdict: VerdictReport::new(&judged.verdict),
            recorded_difference,
            limits: LIMITS,
        },
        timing: Timing {
            replay_ms: replayed / 1_000_000,
            work_check_ms: (done - replayed) / 1_000_000,
        },
    };
    if let Some(path) = &request.json {
        write_json(path, &report).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    if request.json.as_deref() != Some("-".as_ref()) {
        print!("{}", text(&report));
    }
    Ok(fine)
}

fn text(report: &Report<Outcome, Timing>) -> String {
    let r = &report.result;
    let mut text = gaps_warning(r.dropped_records, r.missing_records);
    let bug = r
        .bug
        .as_ref()
        .map_or(String::new(), |b| format!(", bug {b}"));
    let _ = writeln!(
        text,
        "{} ({}{bug}), faults: {}",
        r.target, r.config, r.faults
    );
    for note in &r.notes {
        let _ = writeln!(text, "note: {note}");
    }
    if let Some(error) = &r.error {
        let _ = writeln!(text, "\nERROR: {error}\n");
    }
    if let Some(run) = &r.run {
        let _ = writeln!(
            text,
            "{} inputs, {} maintenance steps, {:.1} s of virtual time, digest {}\n",
            run.inputs,
            run.steps,
            run.virtual_ns as f64 / 1e9,
            run.digest
        );
    }
    text.push_str(&r.verdict.text());
    if let Some(run) = &r.run {
        let _ = writeln!(text, "\nstreamed MiB  heap MiB  dead MiB  free MiB");
        for s in &run.snapshots {
            let _ = writeln!(
                text,
                "{:>12.1}  {:>8.1}  {:>8.1}  {:>8.1}",
                mib(s.streamed_bytes),
                mib(s.heap_bytes),
                mib(s.dead_bytes),
                mib(s.free_bytes)
            );
        }
    }
    if let Some(d) = &r.recorded_difference {
        let _ = writeln!(
            text,
            "\nLargest difference from the {} recorded snapshots: heap {:.1} MiB ({:.2} %), \
             dead {:.1} MiB ({:.2} %)",
            d.snapshots,
            mib(d.heap_bytes),
            d.heap_percent,
            mib(d.dead_bytes),
            d.dead_percent
        );
    }
    let _ = writeln!(
        text,
        "\nReplay took {} ms, the check of rule 5 {} ms.",
        report.timing.replay_ms, report.timing.work_check_ms
    );
    text.push_str(&limits());
    text
}
