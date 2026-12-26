//! `ugv judge`

use crate::report::{LIMITS, gaps_warning, is_none, limits, notes, write_json};
use crate::report::{Report, VerdictReport};
use crate::{RuleSettings, Target, judge_recording};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use ugv_core::Clock;
use ugv_core::live::SystemClock;
use ugv_judge::Status;
use ugv_trace::Recording;

pub(crate) struct Request<'a> {
    pub target: &'a dyn Target,
    pub recording: Recording,
    pub rules: RuleSettings,
    pub json: Option<PathBuf>,
}

#[derive(Serialize)]
struct Outcome {
    producer: String,
    records: usize,
    dropped_records: u64,
    /// Only for a binary recording without its end.
    #[serde(skip_serializing_if = "is_none")]
    missing_records: u64,
    contains: Vec<&'static str>,
    notes: Vec<String>,
    verdict: VerdictReport,
    limits: [&'static str; 5],
}

#[derive(Serialize)]
struct Timing {
    judge_ms: u64,
}

pub(crate) fn run(request: &Request<'_>) -> Result<bool, String> {
    let recording = &request.recording;
    let clock = SystemClock::new();
    let verdict = judge_recording(recording, request.target, &request.rules);
    let verdict = verdict.map_err(|e| e.to_string())?;
    let judge_ms = clock.now() / 1_000_000;
    let fine = !verdict
        .rules
        .iter()
        .any(|(_, s)| matches!(s, Status::Broken { .. }));
    let report = Report {
        result: Outcome {
            producer: recording.settings().producer.clone(),
            records: recording.records().len(),
            dropped_records: recording.inputs.dropped(),
            missing_records: recording.missing,
            contains: recording.contents().iter().map(|c| c.name()).collect(),
            notes: notes(recording),
            verdict: VerdictReport::new(&verdict),
            limits: LIMITS,
        },
        timing: Timing { judge_ms },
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
    let from = if r.producer.is_empty() {
        "an unnamed program"
    } else {
        &r.producer
    };
    let _ = writeln!(text, "{} records of {from}, judged as they are", r.records);
    let _ = writeln!(text, "contains: {}", r.contains.join(", "));
    for note in &r.notes {
        let _ = writeln!(text, "note: {note}");
    }
    let _ = writeln!(text, "\n{}", r.verdict.text());
    let _ = writeln!(text, "Took {} ms.", report.timing.judge_ms);
    text.push_str(&limits());
    text
}
