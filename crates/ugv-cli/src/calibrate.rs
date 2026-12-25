//! `ugv calibrate`: does the harness find mistakes, and only mistakes?

use crate::report::{LIMITS, Report, VerdictReport, limits, mib, write_json};
use crate::run::parallel;
use crate::{
    Checker, Deviation, Judged, KnownBug, RuleSettings, Target, Tolerance, judge_recording,
    largest_difference,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use ugv_core::live::{self, LiveConfig, SystemClock, run_and_record};
use ugv_core::{Clock, Factory, FaultPlan, Profile, ReplayConfig, replay};
use ugv_judge::{Rule, Status, Verdict};
use ugv_trace::synth::{Layout, Scenario, Streaming, streaming};
use ugv_trace::{DEFAULT_MEMORY_BYTES, InputTrace, Recorder, Recording, Snapshot};

pub(crate) struct Request<'a> {
    pub target: &'a dyn Target,
    pub bug_seeds: u64,
    pub clean_seeds: u64,
    pub live_seconds: u64,
    /// How many bytes the replay of the live run may be off. One heap if not given.
    pub live_allow_bytes: Option<u64>,
    pub rules: RuleSettings,
    pub json: Option<PathBuf>,
}

/// A bug counts as found if the right rule is named for at least this share of
/// the seeds.
const REQUIRED_PERCENT: u64 = 80;

/// A replay may differ this much from the live run it was recorded from, or by the
/// fixed amount in the request, whichever is more.
const LIVE_TOLERANCE_PERCENT: f64 = 3.0;

/// The name of the workload of rule 5.
const WORK: &str = "waiting";

const PASSED: &str = "passed";
const FAILED: &str = "FAILED";
const SKIPPED: &str = "SKIPPED";

#[derive(Serialize)]
struct Calibration {
    target: String,
    configs: Vec<String>,
    checks: Vec<Check>,
    bugs: Vec<BugReport>,
    clean: CleanReport,
    /// The systems that the seeds take turns with.
    layouts: Vec<LayoutReport>,
    limits: [&'static str; 5],
}

#[derive(Serialize)]
struct LayoutReport {
    workload: &'static str,
    name: &'static str,
    unit_bytes: u64,
    queues: u32,
    pools: usize,
}

#[derive(Serialize)]
struct Check {
    name: &'static str,
    /// `passed`, `FAILED` or `SKIPPED`.
    status: &'static str,
    detail: String,
}

#[derive(Serialize)]
struct BugReport {
    name: &'static str,
    /// Added after the judge was finished, by somebody else.
    blind: bool,
    workload: &'static str,
    faults: &'static str,
    expected_rule: &'static str,
    seeds: u64,
    /// Seeds for which the expected rule was named.
    caught: u64,
    /// Seeds for which any rule was named.
    noticed: u64,
    /// How often each rule was named.
    rules: BTreeMap<&'static str, u64>,
    /// Seeds for which the code panicked.
    stopped: u64,
}

#[derive(Serialize)]
struct CleanReport {
    seeds: u64,
    workloads: Vec<&'static str>,
    faults: Vec<&'static str>,
    /// Replays that were checked.
    runs: u64,
    /// Those with a violation or a panic.
    alarms: u64,
    /// For each rule, in how many runs it was checked, and how often.
    coverage: Vec<Coverage>,
    /// The first alarm.
    #[serde(skip_serializing_if = "Option::is_none")]
    example: Option<Example>,
}

#[derive(Serialize)]
struct Coverage {
    rule: &'static str,
    runs_checked: u64,
    checks: u64,
}

#[derive(Serialize)]
struct Example {
    seed: u64,
    config: String,
    workload: &'static str,
    faults: &'static str,
    error: Option<String>,
    verdict: VerdictReport,
}

/// Measured in real time, so different every time.
#[derive(Default, Serialize)]
struct Timing {
    live_ms: u64,
    bugs_ms: u64,
    clean_ms: u64,
    repeat_ms: u64,
    total_ms: u64,
    /// Not a time, but it comes from a run in real time.
    live_snapshots: usize,
    live_heap_difference: Deviation,
    live_dead_difference: Deviation,
    /// The largest figures in the recording, to compare the differences with.
    live_heap_bytes: u64,
    live_dead_bytes: u64,
    live_allowed_percent: f64,
    live_allowed_bytes: u64,
    live_records_dropped: u64,
}

fn broken_rules(verdict: &Verdict) -> impl Iterator<Item = Rule> {
    let rules = verdict.rules.iter();
    rules
        .filter(|(_, s)| matches!(s, Status::Broken { .. }))
        .map(|(r, _)| *r)
}

/// Replays the quick workload of `seed` with the faults of `profile`.
fn run_quick(seed: u64, scenario: Scenario, profile: Profile, checker: &Checker<'_>) -> Judged {
    let inputs = scenario.quick(seed);
    let duration = scenario.quick_duration_ns();
    let config = ReplayConfig {
        faults: FaultPlan::seeded(profile, seed, inputs.queues(), duration),
        ..ReplayConfig::default()
    };
    checker.replay(&inputs, &config)
}

pub(crate) fn run(request: &Request<'_>) -> Result<bool, String> {
    let target = request.target;
    let configs = target.configs();
    let mut checkers = Vec::new();
    for config in &configs {
        checkers.push(Checker::new(target, config, None, &request.rules)?);
    }
    if checkers.is_empty() {
        return Err("the target has no configuration".to_owned());
    }
    let clock = SystemClock::new();
    let mut timing = Timing::default();
    let mut checks = Vec::new();

    // First, while nothing else keeps the processor busy.
    let (live, direct) = check_live(request, &checkers[0], &mut timing)?;
    checks.push(live);
    checks.push(direct);
    let after_live = clock.now();
    let (check, bugs) = check_bugs(request, &configs)?;
    checks.push(check);
    let after_bugs = clock.now();
    let (check, work_check, clean) =
        check_clean(&request.rules, &configs, &checkers, request.clean_seeds);
    checks.push(check);
    checks.push(work_check);
    let after_clean = clock.now();
    checks.push(check_repeatable(&checkers));
    let end = clock.now();
    timing.live_ms = after_live / 1_000_000;
    timing.bugs_ms = (after_bugs - after_live) / 1_000_000;
    timing.clean_ms = (after_clean - after_bugs) / 1_000_000;
    timing.repeat_ms = (end - after_clean) / 1_000_000;
    timing.total_ms = end / 1_000_000;

    let fine = checks.iter().all(|c| c.status != FAILED);
    let report = Report {
        result: Calibration {
            target: target.name().to_owned(),
            configs,
            checks,
            bugs,
            clean,
            layouts: layouts(),
            limits: LIMITS,
        },
        timing,
    };
    if let Some(path) = &request.json {
        write_json(path, &report).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    if request.json.as_deref() != Some("-".as_ref()) {
        print!("{}", text(&report));
    }
    Ok(fine)
}

fn layouts() -> Vec<LayoutReport> {
    let report = |workload, l: Layout| LayoutReport {
        workload,
        name: l.name,
        unit_bytes: l.unit_bytes,
        queues: l.queues,
        pools: l.settings().pools.len(),
    };
    let all = Scenario::ALL.into_iter();
    all.flat_map(|s| s.layouts().map(|l| report(s.name(), l)))
        .collect()
}

/// The configurations take turns, each with every layout.
fn turn<T>(items: &[T], index: usize) -> &T {
    &items[index / Layout::ALL.len() % items.len()]
}

fn check_bugs(
    request: &Request<'_>,
    configs: &[String],
) -> Result<(Check, Vec<BugReport>), String> {
    let (target, seeds) = (request.target, request.bug_seeds);
    let mut reports = Vec::new();
    for bug in target.bugs() {
        let mut checkers = Vec::new();
        let own: Vec<String> = bug.configs.iter().map(|c| (*c).to_owned()).collect();
        for config in if own.is_empty() { configs } else { &own } {
            checkers.push(Checker::new(
                target,
                config,
                Some(bug.name),
                &request.rules,
            )?);
        }
        reports.push(try_bug(&bug, &checkers, seeds));
    }
    let found = |r: &&BugReport| r.caught * 100 >= REQUIRED_PERCENT * r.seeds;
    let count = reports.iter().filter(found).count();
    let (status, detail) = if reports.is_empty() || seeds == 0 {
        (SKIPPED, "no bugs to switch on".to_owned())
    } else {
        let status = if count == reports.len() {
            PASSED
        } else {
            FAILED
        };
        let detail = format!(
            "{count} of {} bugs found for at least {REQUIRED_PERCENT} % of the seeds",
            reports.len()
        );
        (status, detail)
    };
    let name = "finds the known bugs";
    Ok((
        Check {
            name,
            status,
            detail,
        },
        reports,
    ))
}

fn try_bug(bug: &KnownBug, checkers: &[Checker<'_>], seeds: u64) -> BugReport {
    let results = parallel(seeds as usize, |index| {
        let seed = index as u64 + 1;
        let checker = turn(checkers, index);
        if bug.rule == Rule::BoundedWork {
            return checker.work(seed).ok().map(|v| broken_rules(&v).collect());
        }
        let judged = run_quick(seed, bug.scenario, bug.profile, checker);
        let rules: Vec<Rule> = broken_rules(&judged.verdict).collect();
        judged.summary.ok().map(|_| rules)
    });
    let mut report = BugReport {
        name: bug.name,
        blind: bug.blind,
        workload: if bug.rule == Rule::BoundedWork {
            WORK
        } else {
            bug.scenario.name()
        },
        faults: bug.profile.name(),
        expected_rule: bug.rule.name(),
        seeds,
        caught: 0,
        noticed: 0,
        rules: BTreeMap::new(),
        stopped: 0,
    };
    for rules in results {
        let Some(rules) = rules else {
            report.stopped += 1;
            continue;
        };
        report.caught += u64::from(rules.contains(&bug.rule));
        report.noticed += u64::from(!rules.is_empty());
        for rule in rules {
            *report.rules.entry(rule.name()).or_default() += 1;
        }
    }
    report
}

fn check_clean(
    rules: &RuleSettings,
    configs: &[String],
    checkers: &[Checker<'_>],
    seeds: u64,
) -> (Check, Check, CleanReport) {
    let mut jobs = Vec::new();
    for seed in 1..=seeds {
        for config in 0..checkers.len() {
            for scenario in Scenario::ALL {
                jobs.extend(Profile::ALL.map(|p| (seed, config, Some((scenario, p)))));
            }
            // Rule 5 has workloads of its own.
            jobs.push((seed, config, None));
        }
    }
    let results = parallel(jobs.len(), |index| {
        let (seed, config, run) = jobs[index];
        let checker = &checkers[config];
        match run {
            Some((scenario, profile)) => {
                let judged = run_quick(seed, scenario, profile, checker);
                let error = judged.summary.err();
                (Some(judged.verdict), error)
            }
            None => match checker.work(seed) {
                Ok(verdict) => (Some(verdict), None),
                Err(error) => (None, Some(error)),
            },
        }
    });
    let mut coverage: BTreeMap<Rule, (u64, u64)> = Rule::ALL.map(|r| (r, (0, 0))).into();
    let mut alarms = 0;
    let mut work_alarms = 0;
    let mut example = None;
    for ((seed, config, run), (verdict, error)) in jobs.iter().zip(results) {
        let broken = verdict.iter().flat_map(broken_rules).count() > 0;
        if broken || error.is_some() {
            alarms += 1;
            work_alarms += u64::from(run.is_none());
            example.get_or_insert_with(|| Example {
                seed: *seed,
                config: configs[*config].clone(),
                workload: run.map_or(WORK, |(scenario, _)| scenario.name()),
                faults: run.map_or(Profile::None, |(_, p)| p).name(),
                error: error.map(|e| e.to_string()),
                verdict: VerdictReport::new(verdict.as_ref().unwrap_or(&Verdict {
                    rules: Vec::new(),
                    violations: Vec::new(),
                })),
            });
        }
        for (rule, status) in verdict.iter().flat_map(|v| &v.rules) {
            // Rules of the target come up here for the first time.
            let (runs, total) = coverage.entry(*rule).or_default();
            if let Status::Passed { checks } = status {
                *runs += 1;
                *total += checks;
            }
        }
    }
    let runs = jobs.len() as u64;
    let report = CleanReport {
        seeds,
        workloads: Scenario::ALL.iter().map(|s| s.name()).collect(),
        faults: Profile::ALL.iter().map(|p| p.name()).collect(),
        runs,
        alarms,
        coverage: coverage
            .iter()
            .map(|(rule, &(runs_checked, checks))| Coverage {
                rule: rule.name(),
                runs_checked,
                checks,
            })
            .collect(),
        example,
    };
    let verdict = |alarms: u64, checked: bool| match (alarms, checked) {
        (1.., _) => FAILED,
        (0, true) => PASSED,
        (0, false) => SKIPPED,
    };
    let work_checked = coverage[&Rule::BoundedWork].0 > 0;
    let other = coverage.iter().filter(|(r, _)| **r != Rule::BoundedWork);
    let (unchecked, off): (Vec<&str>, Vec<&str>) = other
        .filter(|(_, (n, _))| *n == 0)
        .map(|(r, _)| r.name())
        .partition(|name| rules.enabled(name));
    let mut detail = format!(
        "{} alarms in {} runs: {seeds} seeds, {} configurations, {} workloads, \
         {} kinds of faults, {} memory layouts each",
        alarms - work_alarms,
        runs - seeds * checkers.len() as u64,
        checkers.len(),
        Scenario::ALL.len(),
        Profile::ALL.len(),
        Layout::ALL.len()
    );
    if !off.is_empty() {
        let _ = write!(detail, "; switched off: {}", off.join(", "));
    }
    if !unchecked.is_empty() {
        let _ = write!(detail, "; never checked: {}", unchecked.join(", "));
    }
    let clean = Check {
        name: "no false alarms, all rules but rule 5",
        status: verdict(alarms - work_alarms, unchecked.is_empty()),
        detail,
    };
    let work = Check {
        name: "no false alarms, rule 5",
        status: verdict(work_alarms, work_checked),
        detail: format!(
            "{work_alarms} alarms in {} runs with up to 32,000 waiting resources",
            seeds * checkers.len() as u64
        ),
    };
    (clean, work, report)
}

fn check_repeatable(checkers: &[Checker<'_>]) -> Check {
    const SEEDS: usize = 20;
    let same = parallel(SEEDS, |index| {
        let checker = turn(checkers, index);
        let scenario = Scenario::ALL[index % Scenario::ALL.len()];
        let run = || run_quick(index as u64 + 1, scenario, Profile::Everything, checker);
        run() == run()
    });
    let count = same.iter().filter(|s| **s).count();
    Check {
        name: "repeats itself on this computer",
        status: if count == SEEDS { PASSED } else { FAILED },
        detail: format!("{count} of {SEEDS} runs with all faults were the same twice"),
    }
}

/// Runs the code with real threads and real time, replays what was recorded and
/// compares the memory at every snapshot.
///
/// The second check judges the recording as it is, like one from a program in
/// another language. The rules have to come to the same result there.
fn check_live(
    request: &Request<'_>,
    checker: &Checker<'_>,
    timing: &mut Timing,
) -> Result<(Check, Check), String> {
    let check = |status, detail| Check {
        name: "replay matches a live run",
        status,
        detail,
    };
    let direct = |status, detail| Check {
        name: "no false alarms in the recording of the live run",
        status,
        detail,
    };
    let seconds = request.live_seconds;
    if seconds == 0 {
        let off = || "switched off".to_owned();
        return Ok((check(SKIPPED, off()), direct(SKIPPED, off())));
    }
    let factory = checker.factory();
    let script = streaming(Streaming {
        // Long enough for the last snapshot to be taken.
        duration_ms: seconds * 1000 + 100,
        small: seconds * 700,
        large: seconds * 3,
        live_bytes: 128 << 20,
        address_space: 256 << 20,
        ..Streaming::quick(1)
    });
    let (recording, dropped) = match record(&script, factory) {
        Ok(result) => result,
        Err(e) => {
            let direct = direct(SKIPPED, "there is no usable recording".to_owned());
            return Ok((check(FAILED, e.to_string()), direct));
        }
    };
    timing.live_records_dropped = dropped;
    let verdict = judge_recording(&recording, request.target, &request.rules);
    let verdict = verdict.map_err(|e| e.to_string())?;
    let passed = verdict.rules.iter();
    let passed = passed.filter(|(_, s)| matches!(s, Status::Passed { .. }));
    let passed: Vec<&str> = passed.map(|(r, _)| r.name()).collect();
    let direct = match verdict.violations.first() {
        Some(v) => direct(FAILED, format!("{}: {}", v.rule, v.message)),
        None if passed.is_empty() => direct(SKIPPED, "no rule could be applied".to_owned()),
        None => direct(PASSED, format!("checked: {}", passed.join(", "))),
    };
    let recorded = recording.outcomes.snapshots();
    let replayed = match replay(&recording.inputs, &ReplayConfig::default(), factory, &[]) {
        Ok(summary) => summary.snapshots,
        Err(e) => return Ok((check(FAILED, e.to_string()), direct)),
    };
    let replayed: Vec<Snapshot> = replayed.iter().map(|(_, s)| *s).collect();
    let allowed = Tolerance {
        percent: LIVE_TOLERANCE_PERCENT,
        bytes: request
            .live_allow_bytes
            .unwrap_or(script.settings().heap_bytes),
    };
    let d = largest_difference(&recorded, &replayed, allowed);
    timing.live_snapshots = d.snapshots;
    timing.live_heap_difference = d.heap;
    timing.live_dead_difference = d.dead;
    let largest = |f: fn(&Snapshot) -> u64| recorded.iter().map(f).max().unwrap_or(0);
    timing.live_heap_bytes = largest(|s| s.heap_bytes);
    timing.live_dead_bytes = largest(|s| s.dead_bytes);
    timing.live_allowed_percent = allowed.percent;
    timing.live_allowed_bytes = allowed.bytes;
    if d.snapshots == 0 {
        return Ok((
            check(SKIPPED, "too short for a snapshot".to_owned()),
            direct,
        ));
    }
    let close = d.heap.exceeded + d.dead.exceeded == 0;
    // No measured numbers here: they are part of `timing`.
    let detail = format!(
        "heap and dead memory within {LIVE_TOLERANCE_PERCENT} % or {} MiB, whichever is \
         more, at every snapshot",
        mib(allowed.bytes)
    );
    let check = if close {
        check(PASSED, detail)
    } else {
        check(FAILED, format!("not {detail}"))
    };
    Ok((check, direct))
}

fn record(
    script: &InputTrace,
    factory: &Factory<'_>,
) -> Result<(Recording, u64), Box<dyn std::error::Error>> {
    let recorder = Arc::new(Recorder::new(
        Vec::new(),
        &live::settings(script),
        DEFAULT_MEMORY_BYTES,
    )?);
    run_and_record(script, LiveConfig::default(), factory, &recorder)?;
    let file = recorder.finish()?.unwrap_or_default();
    Ok((Recording::read(&file[..])?, recorder.stats().dropped))
}

fn text(report: &Report<Calibration, Timing>) -> String {
    let (r, t) = (&report.result, &report.timing);
    let mut text = format!("Calibration of {} ({})\n\n", r.target, r.configs.join(", "));
    for c in &r.checks {
        let _ = writeln!(text, "{:<8} {}: {}", c.status, c.name, c.detail);
    }
    if !r.bugs.is_empty() {
        let _ = writeln!(
            text,
            "\n{:<34} {:<14} {:<14} {:<18} caught  rules named",
            "bug", "workload", "faults", "expected rule"
        );
    }
    for b in &r.bugs {
        let rules: Vec<String> = b.rules.iter().map(|(r, n)| format!("{r}: {n}")).collect();
        let _ = writeln!(
            text,
            "{:<34} {:<14} {:<14} {:<18} {:>2}/{:<3}  {}{}{}",
            b.name,
            b.workload,
            b.faults,
            b.expected_rule,
            b.caught,
            b.seeds,
            rules.join(", "),
            if b.stopped > 0 {
                format!(", {} panics", b.stopped)
            } else {
                String::new()
            },
            if b.blind {
                "  (added after the judge)"
            } else {
                ""
            }
        );
    }
    text.push_str("\nThe seeds take turns with these layouts:\n");
    for l in &r.layouts {
        let _ = writeln!(
            text,
            "  {}, {}: units of {} KiB, queues: {}, pools: {}",
            l.workload,
            l.name,
            l.unit_bytes >> 10,
            l.queues,
            l.pools
        );
    }
    let _ = writeln!(text, "\nCorrect code, {} runs", r.clean.runs);
    for c in &r.clean.coverage {
        let _ = writeln!(
            text,
            "  {}: checked in {} runs, {} checks",
            c.rule, c.runs_checked, c.checks
        );
    }
    if let Some(e) = &r.clean.example {
        let (seed, config, workload, faults) = (e.seed, &e.config, e.workload, e.faults);
        let _ = writeln!(
            text,
            "\nFirst alarm: seed {seed}, {config}, workload: {workload}, faults: {faults}"
        );
        if let Some(error) = &e.error {
            let _ = writeln!(text, "ERROR: {error}");
        }
        text.push_str(&e.verdict.text());
    }
    if t.live_snapshots > 0 {
        let _ = writeln!(
            text,
            "\nLive run against its replay, {} snapshots, {} records dropped\n\
             allowed: {} % or {} MiB, whichever is more",
            t.live_snapshots,
            t.live_records_dropped,
            t.live_allowed_percent,
            mib(t.live_allowed_bytes)
        );
        for (name, d, most) in [
            ("heap", t.live_heap_difference, t.live_heap_bytes),
            ("dead", t.live_dead_difference, t.live_dead_bytes),
        ] {
            let _ = writeln!(
                text,
                "  {name}: up to {:.1} MiB, off by at most {:.2} MiB or {:.2} %",
                mib(most),
                mib(d.bytes),
                d.percent
            );
        }
    }
    let _ = writeln!(
        text,
        "\nTook {:.1} s: live {:.1}, bugs {:.1}, correct code {:.1}, repeating {:.1}.",
        t.total_ms as f64 / 1e3,
        t.live_ms as f64 / 1e3,
        t.bugs_ms as f64 / 1e3,
        t.clean_ms as f64 / 1e3,
        t.repeat_ms as f64 / 1e3
    );
    text.push_str(&limits());
    text
}
