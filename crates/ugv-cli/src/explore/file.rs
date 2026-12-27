//! A saved order: a line with what it shows, one line for each decision, then the workload.

use super::shrink::Case;
use super::trial::{Chosen, Decision, What};
use crate::RuleSettings;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ugv_core::explore::Place;
use ugv_core::{FaultPlan, Profile};
use ugv_judge::Rule;
use ugv_trace::{QueueId, Recording};

const VERSION: u32 = 1;

/// How the finding came about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Head {
    /// The version of the file.
    pub ugv_order: u32,
    /// The name of a rule, `deadlock` or `panic`.
    pub finding: String,
    /// What makes it the same finding.
    pub kind: String,
    pub config: String,
    pub bug: Option<String>,
    pub faults: String,
    pub fault_seed: u64,
    /// The faults were made for a workload of this length and so many queues.
    pub fault_ns: u64,
    pub fault_queues: u32,
    /// Named points count as places for a switch.
    pub points: bool,
    /// The settings of the rules with which it was found, if they are not the usual ones.
    #[serde(default, skip_serializing_if = "RuleSettings::is_empty")]
    pub rules: RuleSettings,
    pub switches: u32,
    pub moved_fences: u32,
    /// Making it small did not come to its end, so perhaps not all of it is needed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut_short: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thread: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input: Option<u64>,
    place: String,
    nth: u32,
    then: String,
}

/// A file as a whole.
pub(crate) struct Saved {
    pub head: Head,
    pub decisions: Vec<Decision>,
    pub workload: Recording,
}

/// What a finding is called in the file.
pub(crate) fn finding(what: &What) -> (String, String) {
    match what {
        What::Rule(rule, kind) => (rule.name().to_owned(), kind.clone()),
        What::Deadlock(locks) => {
            let one = |(holds, wants): &(Vec<String>, Option<String>)| {
                let wants = wants.as_deref().unwrap_or("nothing");
                format!("{} -> {wants}", holds.join(" + "))
            };
            let all: Vec<String> = locks.iter().map(one).collect();
            ("deadlock".to_owned(), all.join(", "))
        }
        What::Panic(message) => ("panic".to_owned(), message.clone()),
    }
}

impl Head {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: &str,
        bug: Option<&str>,
        faults: Profile,
        fault_seed: u64,
        fault_ns: u64,
        fault_queues: u32,
        points: bool,
        rules: RuleSettings,
    ) -> Self {
        Self {
            ugv_order: VERSION,
            finding: String::new(),
            kind: String::new(),
            config: config.to_owned(),
            bug: bug.map(str::to_owned),
            faults: faults.name().to_owned(),
            fault_seed,
            fault_ns,
            fault_queues,
            points,
            rules,
            switches: 0,
            moved_fences: 0,
            cut_short: false,
        }
    }

    pub fn fault_plan(&self) -> Result<FaultPlan, String> {
        let mut all = Profile::ALL.into_iter();
        let profile = all.find(|p| p.name() == self.faults);
        let profile = profile.ok_or_else(|| format!("there are no faults `{}`", self.faults))?;
        let mut plan =
            FaultPlan::seeded(profile, self.fault_seed, self.fault_queues, self.fault_ns);
        plan.switches.clear();
        Ok(plan)
    }

    /// What [`finding`] says about the same finding.
    pub fn what(&self) -> (String, String) {
        (self.finding.clone(), self.kind.clone())
    }

    /// The same as [`title`](Self::title), with what else makes it the same finding.
    pub fn title_with_kind(&self) -> String {
        format!("{} ({})", self.title(), self.kind)
    }

    /// The name of the rule for a sentence, or what else it was.
    pub fn title(&self) -> String {
        match Rule::from_name(&self.finding) {
            Some(rule) => match rule.number() {
                Some(n) => format!("rule {n}, {}", rule.name()),
                None => format!("rule {}", rule.name()),
            },
            None => self.finding.clone(),
        }
    }
}

fn read_place(text: &str) -> Option<Place> {
    let (word, rest) = text.split_once(' ').unwrap_or((text, ""));
    let queue = || Some(QueueId(rest.strip_prefix('q')?.parse().ok()?));
    let name = || -> Arc<str> { rest.into() };
    Some(match word {
        "begins" => Place::Begins,
        "ended" => Place::Ended,
        "point" => Place::Point(name()),
        "call" => Place::Call(call(rest)?),
        "lock" => Place::Lock(name()),
        "try-lock" => Place::TryLock(name()),
        "waits" => Place::Waits(queue()?),
        "sleeps" => Place::Sleeps,
        "fence" => Place::Fence(queue()?),
        "time" => Place::Time(rest.parse().ok()?),
        _ => return None,
    })
}

fn call(name: &str) -> Option<&'static str> {
    let mut all = ugv_core::explore::CALLS.iter().copied();
    all.find(|call| *call == name)
}

fn read_chosen(text: &str) -> Option<Chosen> {
    if text == "time" {
        return Some(Chosen::Time);
    }
    let (word, number) = text.split_once(' ')?;
    match word {
        "thread" => Some(Chosen::Go(number.parse().ok()?)),
        "signals" => Some(Chosen::Fences(number.parse().ok()?)),
        _ => None,
    }
}

fn chosen(chosen: Chosen) -> String {
    match chosen {
        Chosen::Go(thread) => format!("thread {thread}"),
        Chosen::Time => "time".to_owned(),
        Chosen::Fences(count) => format!("signals {count}"),
    }
}

/// Writes a finding.
pub(crate) fn save(path: &Path, head: &Head, case: &Case) -> Result<(), String> {
    let write = |mut out: BufWriter<File>| {
        serde_json::to_writer(&mut out, head)?;
        writeln!(out)?;
        for d in &case.decisions {
            let line = Line {
                thread: d.thread,
                input: d.seq,
                place: d.place.to_string(),
                nth: d.nth,
                then: chosen(d.choice),
            };
            serde_json::to_writer(&mut out, &line)?;
            writeln!(out)?;
        }
        let workload = Recording::of_inputs(case.inputs.clone());
        workload.write_text(out)?.flush()
    };
    replace(path, write).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes a file under another name first. So what is there already stays as it is if that fails.
fn replace(path: &Path, write: impl FnOnce(BufWriter<File>) -> io::Result<()>) -> io::Result<()> {
    // Behind a link is the file that is meant.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if path.exists() && !path.is_file() {
        // For example `/dev/stdout`, which must not be replaced.
        return write(BufWriter::new(File::create(path)?));
    }
    let mut new = path.clone().into_os_string();
    new.push(".new");
    let new = PathBuf::from(new);
    let written = write(BufWriter::new(File::create(&new)?)).and_then(|()| fs::rename(&new, &path));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

/// Reads what [`save`] wrote.
pub(crate) fn read(path: &Path) -> Result<Saved, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn parse(text: &str) -> Result<Saved, String> {
    let mut rest = text;
    let mut next = || {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let whole = rest;
        rest = after;
        (line, whole)
    };
    let (first, _) = next();
    let head: Head = serde_json::from_str(first)
        .map_err(|e| format!("this is not a saved order of `ugv explore`: {e}"))?;
    if head.ugv_order != VERSION {
        return Err(format!(
            "the order has version {}, but only {VERSION} is supported",
            head.ugv_order
        ));
    }
    head.rules.check()?;
    let mut decisions = Vec::new();
    for nth in 2.. {
        let (line, whole) = next();
        if line.starts_with("{\"ugv\"") {
            let workload = Recording::read(whole.as_bytes());
            let workload = workload.map_err(|e| format!("in the workload: {e}"))?;
            return Ok(Saved {
                head,
                decisions,
                workload,
            });
        }
        let bad = |e: &dyn std::fmt::Display| format!("line {nth}: {e}");
        let line: Line = serde_json::from_str(line).map_err(|e| bad(&e))?;
        decisions.push(Decision {
            thread: line.thread,
            seq: line.input,
            place: read_place(&line.place).ok_or_else(|| bad(&"unknown `place`"))?,
            nth: line.nth,
            choice: read_chosen(&line.then).ok_or_else(|| bad(&"unknown `then`"))?,
        });
    }
    Err("the workload is missing".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Otherwise, a disk that is full would take the order that was saved before.
    #[test]
    fn what_cannot_be_written_leaves_the_old_file_as_it_is() {
        let dir = std::env::temp_dir().join(format!("ugv-replace-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("found.order");
        let good = |text: &'static str| {
            move |mut out: BufWriter<File>| {
                out.write_all(text.as_bytes())?;
                out.flush()
            }
        };
        replace(&path, good("the first one, which is long")).unwrap();
        let failed = replace(&path, |mut out| {
            out.write_all(b"half of")?;
            out.flush()?;
            Err(io::Error::other("the disk is full"))
        });
        assert_eq!(failed.unwrap_err().to_string(), "the disk is full");
        let text = || fs::read_to_string(&path).unwrap();
        assert_eq!(text(), "the first one, which is long");
        replace(&path, good("the second one")).unwrap();
        assert_eq!(text(), "the second one");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn places_and_choices_can_be_read_again() {
        let places = [
            Place::Begins,
            Place::Ended,
            Place::Point("a name with spaces".into()),
            Place::Call("place"),
            Place::Lock("books".into()),
            Place::TryLock("a b".into()),
            Place::Waits(QueueId(2)),
            Place::Sleeps,
            Place::Fence(QueueId(0)),
            Place::Time(16_666_667),
        ];
        for place in places {
            assert_eq!(read_place(&place.to_string()), Some(place));
        }
        for choice in [Chosen::Go(3), Chosen::Time, Chosen::Fences(2)] {
            assert_eq!(read_chosen(&chosen(choice)), Some(choice));
        }
    }
}
