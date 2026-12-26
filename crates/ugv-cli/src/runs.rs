//! `ugv runs compare`

use crate::page::STYLE;
use crate::report::{Report, write_json};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use ugv_core::Clock;
use ugv_core::live::SystemClock;
use ugv_runs::{Bound, Run, compare, sort_by_settings};

pub(crate) struct Request {
    pub sides: [PathBuf; 2],
    pub same: Vec<PathBuf>,
    /// Those of the first and of the second side.
    pub same_as: [Vec<PathBuf>; 2],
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

/// Refuses a further run that is given twice, also under another name of the same file. It would
/// look as if there was no scatter.
fn check_twice(request: &Request) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let real = |path: &PathBuf| path.canonicalize().unwrap_or_else(|_| path.clone());
    seen.extend(request.sides.iter().map(real));
    let further = request.same_as.iter().flatten().chain(&request.same);
    for path in further {
        if !seen.insert(real(path)) {
            return Err(format!(
                "{} is given twice, and a run does not differ from itself",
                path.display()
            ));
        }
    }
    Ok(())
}

pub(crate) fn run(request: &Request) -> Result<bool, String> {
    let clock = SystemClock::new();
    check_twice(request)?;
    let [a, b] = &request.sides;
    let (a, b) = (read(a)?, read(b)?);
    let all = |paths: &Vec<PathBuf>| -> Result<Vec<Run>, String> {
        paths.iter().map(|path| read(path)).collect()
    };
    let mut further = sort_by_settings(&a, &b, all(&request.same)?)?;
    for (further, paths) in further.iter_mut().zip(&request.same_as) {
        further.extend(all(paths)?);
    }
    let further = further.each_ref().map(Vec::as_slice);
    let comparison = compare(&a, &b, further, request.axis.as_deref())?;
    let mut fine = true;
    let mut exceeded = Vec::new();
    let mut unknown = Vec::new();
    for bound in &request.bounds {
        match comparison.report.exceeds(bound) {
            Ok(false) => {}
            Ok(true) => {
                fine = false;
                exceeded.push(format!("FAILED: {bound}"));
            }
            Err(why) => unknown.push(why),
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
    // The report is written before that, because it shows what is missing.
    if unknown.is_empty() {
        Ok(fine)
    } else {
        Err(unknown.join("\n"))
    }
}
