//! What all reports have in common.

use serde::Serialize;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;
use ugv_core::{BackendOp, Event, Observed, ReplaySummary};
use ugv_judge::{Status, Verdict, Violation};
use ugv_trace::{Input, Memory, Recording, Snapshot};

/// What no result of this tool can tell. Every report ends with it.
pub(crate) const LIMITS: [&str; 5] = [
    "no real driver was involved",
    "driver memory overhead and page tables are not counted",
    "no shaders ran and no picture was checked",
    "nothing here says how fast real hardware is",
    "the application's reaction to different memory behaviour is not simulated",
];

/// A report: `result` is the same in every byte for the same input, `timing`
/// holds what was measured on this computer.
#[derive(Serialize)]
pub(crate) struct Report<R, T> {
    pub result: R,
    pub timing: T,
}

/// Writes JSON to a file, or to standard output if the path is `-`.
pub(crate) fn write_json(path: &Path, report: &impl Serialize) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(report)?;
    text.push('\n');
    if path == Path::new("-") {
        return io::stdout().write_all(text.as_bytes());
    }
    std::fs::write(path, text)
}

/// The end of every text report.
pub(crate) fn limits() -> String {
    let mut text = String::from("\nLIMITS\n");
    for limit in LIMITS {
        let _ = writeln!(text, "  - {limit}");
    }
    text
}

/// The first line of a report on an incomplete recording.
pub(crate) fn gaps_warning(dropped: u64, missing: u64) -> String {
    if missing > 0 {
        let records = match missing {
            1 => "a record before its last one is".to_owned(),
            count => format!("{count} records before its last one are"),
        };
        return format!(
            "WARNING: the recording has no end, and {records} missing: the recorder \
             dropped something or did not come to write it, or the program left out numbers. \
             Violations may be caused by the gaps.\n\n"
        );
    }
    if dropped == 0 {
        return String::new();
    }
    format!(
        "WARNING: the recorder dropped {dropped} records. The replay differs from what \
         happened, and violations may be caused by the gaps.\n\n"
    )
}

pub(crate) fn is_none(count: &u64) -> bool {
    *count == 0
}

/// What a reader has to know about the recording.
pub(crate) fn notes(recording: &Recording) -> Vec<String> {
    let mut notes = recording.notes();
    let mapped = |input: &Input| match input {
        Input::ResourceCreated { desc, .. } => desc.memory == Memory::PageMapped,
        _ => false,
    };
    let records = recording.inputs.records().iter();
    let mapped = records.filter(|r| mapped(&r.what)).count();
    if mapped > 0 {
        notes.push(format!(
            "{mapped} resources are mapped page by page, which no rule judges yet"
        ));
    }
    notes
}

#[derive(Serialize)]
pub(crate) struct RuleReport {
    /// Rules that a project added have none.
    pub number: Option<u32>,
    pub name: &'static str,
    /// `passed`, `broken` or `SKIPPED`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<&'static str>,
    /// Cases in which the recording does not say enough to tell whether the rule is
    /// broken, if there are any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_cases: Option<u64>,
}

#[derive(Serialize)]
pub(crate) struct ViolationReport {
    pub rule: &'static str,
    pub seq: u64,
    pub at_ns: u64,
    pub resource: Option<u64>,
    pub message: String,
    pub recent: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct VerdictReport {
    pub rules: Vec<RuleReport>,
    pub violations: Vec<ViolationReport>,
    /// The first open cases of each rule. Nobody is blamed for them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_cases: Vec<ViolationReport>,
    /// Records `slot-used` that name no slot which the list can use, if there are any. The
    /// judge ignores them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignored_names: Option<IgnoredNames>,
    /// Those that name a slot that the resource had and lost before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lost_slots_named: Option<IgnoredNames>,
}

#[derive(Serialize)]
pub(crate) struct IgnoredNames {
    pub count: u64,
    pub first: Vec<IgnoredName>,
}

#[derive(Serialize)]
pub(crate) struct IgnoredName {
    pub seq: u64,
    pub at_ns: u64,
    pub resource: u64,
    pub message: String,
}

/// What a finding looks like in a report.
fn finding(v: &Violation) -> ViolationReport {
    ViolationReport {
        rule: v.rule.name(),
        seq: v.seq,
        at_ns: v.at_ns,
        resource: v.resource.map(|r| r.0),
        message: v.message.clone(),
        recent: v.recent.iter().map(describe).collect(),
    }
}

fn ignored_names(count: u64, first: &[ugv_judge::IgnoredName]) -> Option<IgnoredNames> {
    (count > 0).then(|| IgnoredNames {
        count,
        first: first.iter().map(ignored).collect(),
    })
}

fn ignored(name: &ugv_judge::IgnoredName) -> IgnoredName {
    IgnoredName {
        seq: name.seq,
        at_ns: name.at_ns,
        resource: name.resource.0,
        message: name.to_string(),
    }
}

impl VerdictReport {
    pub fn new(verdict: &Verdict) -> Self {
        let rules = verdict.rules.iter().map(|(rule, status)| {
            let (status, checks, times, why) = match *status {
                Status::Passed { checks } => ("passed", Some(checks), None, None),
                Status::Broken { times } => ("broken", None, Some(times), None),
                Status::Skipped { why } => ("SKIPPED", None, None, Some(why)),
            };
            let open = verdict.open.iter().find(|(r, _)| r == rule);
            RuleReport {
                number: rule.number(),
                name: rule.name(),
                status,
                checks,
                times,
                why,
                open_cases: open.map(|(_, times)| *times),
            }
        });
        Self {
            rules: rules.collect(),
            violations: verdict.violations.iter().map(finding).collect(),
            open_cases: verdict.open_cases.iter().map(finding).collect(),
            ignored_names: ignored_names(verdict.ignored_names, &verdict.first_ignored_names),
            lost_slots_named: ignored_names(
                verdict.lost_slots_named,
                &verdict.first_lost_slots_named,
            ),
        }
    }

    pub fn text(&self) -> String {
        let mut text = String::new();
        for r in &self.rules {
            let detail = match (r.checks, r.times, r.why) {
                (Some(n), ..) => format!("{n} checks"),
                (_, Some(n), _) => format!("{n} times"),
                (.., why) => why.unwrap_or_default().to_owned(),
            };
            let open = match r.open_cases {
                None => String::new(),
                Some(1) => "; 1 case is open".to_owned(),
                Some(n) => format!("; {n} cases are open"),
            };
            let _ = writeln!(
                text,
                "  {:<2}{:<18} {:<8} {detail}{open}",
                r.number.map_or(String::new(), |n| n.to_string()),
                r.name,
                r.status
            );
        }
        let some = |names: &IgnoredNames| match names.count {
            1 => "1 record `slot-used` names".to_owned(),
            n => format!("{n} records `slot-used` name"),
        };
        let lost = self.lost_slots_named.iter().map(|names| {
            let what = "a slot that the resource has lost. Either the work uses memory that was \
                        given up, for example with a handle that is out of date, or the record is \
                        wrong. The judge cannot tell which.";
            (names, format!("{} {what}", some(names)))
        });
        let ignored = self.ignored_names.iter().map(|names| {
            let what = "a slot that does not fit what was recorded before. The judge ignores \
                        this, and cases that depend on it are open. Mostly the record is wrong \
                        or in the wrong place. But if it is right that the work uses a slot of \
                        another resource, the mistake is in the work.";
            (names, format!("{} {what}", some(names)))
        });
        for (names, warning) in lost.chain(ignored) {
            let _ = writeln!(text, "\nWARNING: {warning}");
            for name in &names.first {
                let at = name.at_ns as f64 / 1e9;
                let _ = writeln!(text, "  sequence {}, {at:.6} s: {}", name.seq, name.message);
            }
            let more = names.count - names.first.len() as u64;
            if more > 0 {
                let _ = writeln!(text, "  … and {more} more");
            }
        }
        let broken = self.violations.iter().map(|v| ("broken", v));
        let open = self.open_cases.iter().map(|v| ("open", v));
        for (what, v) in broken.chain(open) {
            let resource = v
                .resource
                .map_or(String::new(), |r| format!(", resource r{r}"));
            let _ = writeln!(
                text,
                "\n{} {what} at sequence {}, {:.6} s{resource}\n  {}",
                v.rule,
                v.seq,
                v.at_ns as f64 / 1e9,
                v.message
            );
            for event in &v.recent {
                let _ = writeln!(text, "    {event}");
            }
        }
        text
    }
}

/// An event on one line.
fn describe(event: &Event) -> String {
    let what = match &event.what {
        // The list of accesses can be very long.
        Observed::Op(BackendOp::Submitted {
            queue,
            point,
            accesses,
            ..
        }) => format!(
            "Submitted {{ {queue}, point: {point}, {} accesses }}",
            accesses.len()
        ),
        Observed::Op(op) => format!("{op:?}"),
        Observed::Outcome(outcome) => format!("reported {outcome:?}"),
        other => format!("{other:?}"),
    };
    format!(
        "[seq {} at {:.6} s] {what}",
        event.seq,
        event.at_ns as f64 / 1e9
    )
}

#[derive(Serialize)]
pub(crate) struct SnapshotReport {
    pub at_ms: u64,
    pub streamed_bytes: u64,
    pub heap_bytes: u64,
    pub dead_bytes: u64,
    pub free_bytes: u64,
}

impl SnapshotReport {
    fn new(at_ns: u64, s: &Snapshot) -> Self {
        Self {
            at_ms: at_ns / 1_000_000,
            streamed_bytes: s.streamed_bytes,
            heap_bytes: s.heap_bytes,
            dead_bytes: s.dead_bytes,
            free_bytes: s.free_bytes,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct RunReport {
    pub inputs: u64,
    pub steps: u64,
    pub events: u64,
    /// Checksum of everything that happened.
    pub digest: String,
    pub virtual_ns: u64,
    pub snapshots: Vec<SnapshotReport>,
}

impl RunReport {
    pub fn new(summary: &ReplaySummary) -> Self {
        let snapshots = summary.snapshots.iter();
        Self {
            inputs: summary.inputs,
            steps: summary.steps,
            events: summary.events,
            digest: format!("{:016x}", summary.digest),
            virtual_ns: summary.duration_ns,
            snapshots: snapshots
                .map(|(at, s)| SnapshotReport::new(*at, s))
                .collect(),
        }
    }
}

pub(crate) fn mib(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1 << 20)
}
