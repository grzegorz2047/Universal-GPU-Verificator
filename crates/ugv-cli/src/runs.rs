//! `ugv runs compare`

use crate::page::STYLE;
use crate::report::{Report, write_json};
use serde::Serialize;
use std::path::{Path, PathBuf};
use ugv_core::Clock;
use ugv_core::live::SystemClock;
use ugv_runs::{Bound, Run, compare};

pub(crate) struct Request {
    pub sides: [PathBuf; 2],
    pub same: Vec<PathBuf>,
    pub axis: Option<String>,
    pub bounds: Vec<Bound>,
    pub json: Option<PathBuf>,
    pub html: Option<PathBuf>,
}

#[derive(Serialize)]
struct Timing {
    compare_ms: u64,
}

/// Reads a file. `log.jsonl#2` is the second run in it, unless there is a file with this name.
fn read(path: &Path) -> Result<Run, String> {
    let name = path.display().to_string();
    let part = name.rsplit_once('#').filter(|_| !path.exists());
    let part = part.and_then(|(file, part)| Some((file, part.parse().ok()?)));
    let (file, part) = part.map_or((name.as_str(), None), |(file, part)| (file, Some(part)));
    let bytes = if part.is_some() {
        std::fs::read(file)
    } else {
        std::fs::read(path)
    };
    let bytes = bytes.map_err(|e| format!("{file}: {e}"))?;
    Run::read(file, &bytes, part).map_err(|e| format!("{file}: {e}"))
}

pub(crate) fn run(request: &Request) -> Result<bool, String> {
    let clock = SystemClock::new();
    let [a, b] = &request.sides;
    let (a, b) = (read(a)?, read(b)?);
    let same: Result<Vec<Run>, String> = request.same.iter().map(|path| read(path)).collect();
    let comparison = compare(&a, &b, &same?, request.axis.as_deref())?;
    let mut fine = true;
    let mut exceeded = Vec::new();
    for bound in &request.bounds {
        if comparison.report.exceeds(bound)? {
            fine = false;
            exceeded.push(format!("FAILED: {bound}"));
        }
    }
    let failed = |path: &Path, e| format!("{}: {e}", path.display());
    if let Some(path) = &request.html {
        std::fs::write(path, comparison.page(STYLE)).map_err(|e| failed(path, e))?;
    }
    if request.json.as_deref() != Some("-".as_ref()) {
        print!("{}", comparison.text());
        for line in &exceeded {
            println!("\n{line}");
        }
    }
    if let Some(path) = &request.json {
        let report = Report {
            result: comparison.report,
            timing: Timing {
                compare_ms: clock.now() / 1_000_000,
            },
        };
        write_json(path, &report).map_err(|e| failed(path, e))?;
    }
    Ok(fine)
}
