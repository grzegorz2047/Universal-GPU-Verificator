//! `ugv compare`

use crate::page;
use crate::report::{LIMITS, Report, RunReport, VerdictReport};
use crate::report::{gaps_warning, is_none, limits, mib, notes, write_json};
use crate::{Checker, RuleSettings, Target};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use ugv_core::live::SystemClock;
use ugv_core::{Clock, ReplayConfig};
use ugv_judge::Status;
use ugv_trace::Recording;

pub(crate) struct Request<'a> {
    pub target: &'a dyn Target,
    pub recording: Recording,
    pub configs: [String; 2],
    pub rules: RuleSettings,
    pub json: Option<PathBuf>,
    pub html: Option<PathBuf>,
}

/// One configuration.
#[derive(Serialize)]
pub(crate) struct Side {
    pub config: String,
    pub error: Option<String>,
    pub run: Option<RunReport>,
    pub peak_heap_bytes: u64,
    pub mean_heap_bytes: u64,
    pub peak_dead_bytes: u64,
    pub verdict: VerdictReport,
}

#[derive(Serialize)]
pub(crate) struct Comparison {
    pub target: String,
    pub dropped_records: u64,
    /// Only for a binary recording without its end.
    #[serde(skip_serializing_if = "is_none")]
    pub missing_records: u64,
    pub notes: Vec<String>,
    pub sides: [Side; 2],
    pub limits: [&'static str; 5],
}

#[derive(Serialize)]
struct Timing {
    replay_ms: [u64; 2],
}

/// Snapshots are closer together than in a recording, for smooth curves.
const SNAPSHOT_NS: u64 = 100_000_000;

pub(crate) fn run(request: &Request<'_>) -> Result<bool, String> {
    let config = ReplayConfig {
        snapshot_ns: SNAPSHOT_NS,
        // After the last input nothing is streamed, so there is nothing to plot.
        settle_ns: 0,
        ..ReplayConfig::default()
    };
    let clock = SystemClock::new();
    let mut fine = true;
    let mut side = |name: &String| -> Result<(Side, u64), String> {
        let checker = Checker::new(request.target, name, None, &request.rules)?;
        let start = clock.now();
        let judged = checker.replay(&request.recording.inputs, &config);
        let took = (clock.now() - start) / 1_000_000;
        let run = judged.summary.as_ref().ok().map(RunReport::new);
        let snapshots = run.as_ref().map_or(&[][..], |r| &r.snapshots);
        let heap = || snapshots.iter().map(|s| s.heap_bytes);
        let rules = &judged.verdict.rules;
        fine &= judged.summary.is_ok();
        fine &= !rules
            .iter()
            .any(|(_, s)| matches!(s, Status::Broken { .. }));
        let side = Side {
            config: name.clone(),
            error: judged.summary.as_ref().err().map(ToString::to_string),
            peak_heap_bytes: heap().max().unwrap_or(0),
            mean_heap_bytes: heap().sum::<u64>() / (snapshots.len() as u64).max(1),
            peak_dead_bytes: snapshots.iter().map(|s| s.dead_bytes).max().unwrap_or(0),
            verdict: VerdictReport::new(&judged.verdict),
            run,
        };
        Ok((side, took))
    };
    let (a, a_ms) = side(&request.configs[0])?;
    let (b, b_ms) = side(&request.configs[1])?;
    let report = Report {
        result: Comparison {
            target: request.target.name().to_owned(),
            dropped_records: request.recording.inputs.dropped(),
            missing_records: request.recording.missing,
            notes: notes(&request.recording),
            sides: [a, b],
            limits: LIMITS,
        },
        timing: Timing {
            replay_ms: [a_ms, b_ms],
        },
    };
    let failed = |path: &PathBuf, e| format!("{}: {e}", path.display());
    if let Some(path) = &request.json {
        write_json(path, &report).map_err(|e| failed(path, e))?;
    }
    if let Some(path) = &request.html {
        std::fs::write(path, page::render(&report.result)).map_err(|e| failed(path, e))?;
    }
    if request.json.as_deref() != Some("-".as_ref()) {
        print!("{}", text(&report));
    }
    Ok(fine)
}

/// The rows of a short table: about `count` snapshots at even distances of
/// streamed data, always including the last.
pub(crate) fn rows(sides: &[Side; 2], count: u64) -> Vec<(u64, [[u64; 2]; 2])> {
    let [Some(a), Some(b)] = sides.each_ref().map(|s| s.run.as_ref()) else {
        return Vec::new();
    };
    let total = a.snapshots.last().map_or(0, |s| s.streamed_bytes);
    let step = (total / count).max(1);
    let mut next = 0;
    let mut rows = Vec::new();
    let pairs = a.snapshots.iter().zip(&b.snapshots);
    let last = a.snapshots.len().min(b.snapshots.len());
    for (i, (a, b)) in pairs.enumerate() {
        if a.streamed_bytes >= next || i + 1 == last {
            next = (a.streamed_bytes / step + 1) * step;
            let heap = [a.heap_bytes, b.heap_bytes];
            rows.push((a.streamed_bytes, [heap, [a.dead_bytes, b.dead_bytes]]));
        }
    }
    rows
}

fn text(report: &Report<Comparison, Timing>) -> String {
    let r = &report.result;
    let mut text = gaps_warning(r.dropped_records, r.missing_records);
    let _ = writeln!(
        text,
        "{}: A = {}, B = {}\n",
        r.target, r.sides[0].config, r.sides[1].config
    );
    for note in &r.notes {
        let _ = writeln!(text, "note: {note}");
    }
    let _ = writeln!(text, "MiB       heap A   heap B   dead A   dead B");
    let _ = writeln!(text, "streamed");
    for (streamed, [heap, dead]) in rows(&r.sides, 16) {
        let _ = writeln!(
            text,
            "{:>8.0} {:>8.1} {:>8.1} {:>8.1} {:>8.1}",
            mib(streamed),
            mib(heap[0]),
            mib(heap[1]),
            mib(dead[0]),
            mib(dead[1])
        );
    }
    for (letter, side) in ["A", "B"].iter().zip(&r.sides) {
        let _ = writeln!(
            text,
            "\n{letter} = {}: peak heap {:.1} MiB, mean {:.1} MiB, peak dead {:.1} MiB",
            side.config,
            mib(side.peak_heap_bytes),
            mib(side.mean_heap_bytes),
            mib(side.peak_dead_bytes)
        );
        if let Some(error) = &side.error {
            let _ = writeln!(text, "ERROR: {error}");
        }
        text.push_str(&side.verdict.text());
    }
    let [a, b] = report.timing.replay_ms;
    let _ = writeln!(text, "\nReplays took {a} ms and {b} ms.");
    text.push_str(&limits());
    text
}
