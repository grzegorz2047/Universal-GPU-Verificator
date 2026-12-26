//! Runs a search for each planted mistake and each seed, and writes a table.
//!
//! Each search is a process of its own, because threads that wait for each other never end.

use crate::Planted;
use order_mistakes::{Finding, PLANTED, SECOND};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;
use ugv_cli::{Checker, RuleSettings, Target};
use ugv_core::live::SystemClock;
use ugv_core::{Clock, FaultPlan, Nanos, Profile, ReplayConfig, ReplayError};
use ugv_judge::{JudgeConfig, Verdict};
use ugv_trace::InputTrace;
use ugv_trace::synth::Scenario;

/// A search that takes so much longer than its time has got stuck.
const STUCK: u64 = 60;

/// Seeds for the repaired code in the table with what there was before. It only has to show
/// whether a finding means something.
const REPAIR_SEEDS: u64 = 10;

struct Options {
    seconds: u64,
    seeds: u64,
    /// For each search, if it is not the time that ends it.
    orders: u64,
    without_points: bool,
    only: Option<String>,
    out: Option<PathBuf>,
}

/// What came out for one seed.
#[derive(Clone, Default)]
struct Hit {
    /// The name of the rule, `deadlock` or `panic`.
    what: String,
    switches: u64,
    fences: u64,
    /// After so many orders and seconds, it was there. What comes after that is for the report.
    found: Option<(u64, f64)>,
    repeated: u64,
    /// Nothing more could be left out.
    small: bool,
    /// What went wrong after that.
    error: Option<String>,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        seconds: 10,
        seeds: 50,
        orders: 5000,
        without_points: false,
        only: None,
        out: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        let number = |text: &String| text.parse().map_err(|_| format!("{text} is no number"));
        match arg.as_str() {
            "--seconds" => options.seconds = number(value()?)?,
            "--seeds" => options.seeds = number(value()?)?,
            "--orders" => options.orders = number(value()?)?,
            "--without-points" => options.without_points = true,
            "--only" => options.only = Some(value()?.clone()),
            "--save" => options.out = Some(value()?.into()),
            other => return Err(format!("{other} is unknown")),
        }
    }
    Ok(options)
}

/// `table METHOD …`, see the documentation of the program.
pub fn run(args: &[String]) -> Result<(), String> {
    let method = args.first().ok_or("which table?")?;
    let options = &args[1..];
    match method.as_str() {
        "explore" => explored(&self::options(options)?),
        "repairs" => repairs(&self::options(options)?),
        "repeat" => repeated(&self::options(options)?),
        "no-alarms" => no_alarms(&self::options(options)?),
        "thread-switch" | "real-time" => others(method, &self::options(options)?),
        "one" => one(options),
        other => Err(format!("{other} is unknown")),
    }
}

/// Why nothing is known about a search. These are not the same: the second one is a fault.
enum Failure {
    /// It took too long and was stopped.
    Killed,
    /// It ended with an error and this message.
    Status2(String),
}

/// The searches of a table that failed.
#[derive(Default)]
struct Failures {
    killed: usize,
    status_2: Vec<String>,
    /// What went wrong later is no failure, but it should be seen.
    after: Vec<String>,
}

impl Failures {
    fn add(&mut self, what: &str, failure: Failure) {
        match failure {
            Failure::Killed => {
                eprintln!("{what}: killed");
                self.killed += 1;
            }
            Failure::Status2(message) => self.status_2.push(format!("{what}: {message}")),
        }
    }

    /// The last two columns.
    fn cells(&self) -> String {
        format!("{} | {}", self.status_2.len(), self.killed)
    }

    fn join(&mut self, other: Self) {
        self.killed += other.killed;
        self.status_2.extend(other.status_2);
        self.after.extend(other.after);
    }

    /// The messages, below the table.
    fn print(&self) {
        if !self.after.is_empty() {
            println!("\nWhat went wrong after a mistake was found:\n");
        }
        for message in &self.after {
            println!("* {message}");
        }
        if !self.status_2.is_empty() {
            println!("\nWhat ended with status 2:\n");
        }
        for message in &self.status_2 {
            println!("* {message}");
        }
    }
}

/// Starts this program again.
fn again(args: &[String], limit: u64) -> Result<String, Failure> {
    let program = std::env::current_exe().map_err(|e| Failure::Status2(e.to_string()))?;
    started(&program, args, limit)
}

/// Starts a program, waits for its end and returns what it wrote.
fn started(program: &Path, args: &[String], limit: u64) -> Result<String, Failure> {
    let error = |e: std::io::Error| Failure::Status2(e.to_string());
    let child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = child.map_err(error)?;
    let (output, errors) = (child.stdout.take(), child.stderr.take());
    let output = thread::spawn(move || output.map(std::io::read_to_string));
    let errors = thread::spawn(move || errors.map(std::io::read_to_string));
    let clock = SystemClock::new();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(error)? {
            break status;
        }
        if clock.now() > limit * 1_000_000_000 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Killed);
        }
        clock.sleep_until(clock.now() + 5_000_000);
    };
    let text = |reader: thread::JoinHandle<Option<std::io::Result<String>>>| {
        let text = reader.join().ok().flatten();
        text.unwrap_or_else(|| Ok(String::new())).map_err(error)
    };
    // 0 and 1 say whether something was found, and 3 is for a saved order.
    if !matches!(status.code(), Some(0 | 1 | 3)) {
        let said = text(errors)?.trim().replace('\n', " ");
        return Err(Failure::Status2(format!("{status}, {said}")));
    }
    text(output)
}

/// How a search ended.
struct Ended {
    hit: Option<Hit>,
    /// Of a saved order: `again`, `in-another-order`, `something-else` or `nothing`.
    shown: String,
    /// Whether all steps of the saved order were still possible, if it was run at all.
    fits: Option<bool>,
}

/// `explore` once.
fn explore(args: &[String], seconds: u64) -> Result<Ended, Failure> {
    let mut all = vec!["explore".to_owned(), "--json".to_owned(), "-".to_owned()];
    all.extend_from_slice(args);
    let text = again(&all, seconds + STUCK)?;
    let report: Value = serde_json::from_str(&text).map_err(|e| Failure::Status2(e.to_string()))?;
    let number = |path: &str| report.pointer(path).and_then(Value::as_u64).unwrap_or(0);
    let what = report.pointer("/result/finding/what");
    let hit = what.and_then(Value::as_str).map(|what| Hit {
        what: what.to_owned(),
        switches: number("/result/finding/switches"),
        fences: number("/result/finding/moved_fences"),
        found: (report.pointer("/timing/found_after"))
            .and_then(Value::as_f64)
            .map(|seconds| (number("/result/tried/orders"), seconds)),
        repeated: number("/result/finding/repeated"),
        small: report.pointer("/result/finding/cut_short") == Some(&Value::Bool(false)),
        error: (report.pointer("/result/finding/error"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    });
    let shown = report.pointer("/result/repeat/shown");
    Ok(Ended {
        hit,
        shown: shown.and_then(Value::as_str).unwrap_or_default().to_owned(),
        fits: (report.pointer("/result/repeat/fits")).and_then(Value::as_bool),
    })
}

/// What `explore` had written down when it was found, if it did not come to its end.
fn written_down(file: &Path) -> Option<Hit> {
    let text = std::fs::read_to_string(file).ok()?;
    let head: Value = serde_json::from_str(text.lines().next()?).ok()?;
    Some(Hit {
        what: head["finding"].as_str()?.to_owned(),
        switches: head["switches"].as_u64()?,
        fences: head["moved_fences"].as_u64()?,
        ..Hit::default()
    })
}

/// Correct programs: the name, the file next to this one, their configurations, and rules that they
/// need. The grace periods are short, or no memory would be used again in so short a workload. The
/// planted mistakes are searched for in some of the same configurations.
const CORRECT: [(&str, &str, &[&str], Option<&str>); 5] = [
    (
        "reference allocator",
        "ugv",
        &["first-fit,grace-ms=1", "fullest-heap,grace-ms=1"],
        None,
    ),
    ("copy without a mistake", "order-mistakes", &GRACE, None),
    (
        "attach-gpu-alloc",
        "attach-gpu-alloc",
        &["buddy", "free-list"],
        None,
    ),
    (
        "attach-regions",
        "attach-regions",
        &["eighth-heap", "sixteenth-heap"],
        Some("examples/attach-regions/rules.json"),
    ),
    (
        "attach-vma",
        "../attach-vma",
        &["min-memory", "min-time"],
        None,
    ),
];

const GRACE: [&str; 4] = [
    "first-fit,grace-ms=1",
    "first-fit,grace-ms=0",
    "fullest-heap,grace-ms=1",
    "fullest-heap,grace-ms=0",
];

/// Which configuration and which faults the nth search has, from 0. As many searches as there are
/// configurations have all of them, and twice as many have each with both kinds of faults.
fn varied(nth: usize, configs: usize) -> (usize, &'static str) {
    let faults = ["none", "everything"][(nth + nth / configs) % 2];
    (nth % configs, faults)
}

/// Many orders of correct code. An alarm is either a mistake in it or one in `ugv`.
fn no_alarms(options: &Options) -> Result<(), String> {
    println!(
        "Rules 1 and 2 only have something to check if memory is used again. The last three columns \
         count only such orders.\n\n\
         | Program | Searches | Orders | Alarms | Memory used again | Two calls open at once | \
         Different to the code | Status 2 | Killed |\n|---|---|---|---|---|---|---|---|---|"
    );
    let here = std::env::current_exe().map_err(|e| e.to_string())?;
    let here = here.parent().unwrap_or(&here);
    let mut pairs: BTreeMap<String, BTreeMap<&str, u64>> = BTreeMap::new();
    let mut alarms = Vec::new();
    let mut without_reuse = Vec::new();
    let mut all_failures = Failures::default();
    for (name, file, configs, rules) in CORRECT {
        let file = here.join(format!("{file}{}", std::env::consts::EXE_SUFFIX));
        if !file.exists() {
            return Err(format!(
                "{} is not there; the documentation of {name} says how to build it",
                file.display()
            ));
        }
        let [
            mut searches,
            mut orders,
            mut reused,
            mut overlapped,
            mut distinct,
            mut found,
        ] = [0; 6];
        let mut failures = Failures::default();
        for seed in 1..=options.seeds {
            for scenario in Scenario::ALL {
                let (config, faults) = varied(seed as usize - 1, configs.len());
                let config = configs[config];
                let mut args: Vec<String> = [
                    "explore",
                    "--json",
                    "-",
                    "--config",
                    config,
                    "--workload",
                    scenario.name(),
                    "--faults",
                    faults,
                ]
                .map(str::to_owned)
                .into();
                for (option, value) in [
                    ("--seed", seed),
                    ("--fault-seed", seed),
                    ("--runs", options.orders),
                    ("--seconds", options.seconds.max(600)),
                ] {
                    args.extend([option.to_owned(), value.to_string()]);
                }
                if let Some(rules) = rules {
                    args.extend(["--rules".to_owned(), rules.to_owned()]);
                }
                searches += 1;
                let said = started(&file, &args, 1200).and_then(|said| {
                    serde_json::from_str(&said).map_err(|e| Failure::Status2(e.to_string()))
                });
                let report: Value = match said {
                    Ok(report) => report,
                    // One search says nothing about the others.
                    Err(failure) => {
                        failures.add(&format!("{name} {}", args[3..].join(" ")), failure);
                        continue;
                    }
                };
                orders += report["result"]["tried"]["orders"].as_u64().unwrap_or(0);
                let tried = &report["result"]["tried"]["memory_reused"];
                let number = |key: &str| tried[key].as_u64().unwrap_or(0);
                reused += number("orders");
                overlapped += number("overlapped");
                distinct += number("distinct");
                if !report["result"]["finding"].is_null() {
                    found += 1;
                    alarms.push(format!("{name} {}", args[3..].join(" ")));
                }
                for pair in tried["pairs"].as_array().into_iter().flatten() {
                    let names = pair["pair"].as_array().into_iter().flatten();
                    let names: Vec<_> = names.filter_map(Value::as_str).collect();
                    let times = pair["times"].as_u64().unwrap_or(0);
                    let of = pairs.entry(names.join(" and ")).or_default();
                    *of.entry(name).or_default() += times;
                }
            }
        }
        println!(
            "| {name} | {searches} | {orders} | {found} | {reused} | {overlapped} | {distinct} | {} |",
            failures.cells()
        );
        all_failures.join(failures);
        if reused == 0 {
            without_reuse.push(name);
        }
    }
    println!(
        "\nHow often two inputs were open at once in the orders in which memory was used again:\n"
    );
    let names = CORRECT.map(|(name, ..)| name);
    println!(
        "| Inputs | {} |\n|---|{}",
        names.join(" | "),
        "---|".repeat(5)
    );
    for (pair, of) in &pairs {
        let counts = names.map(|name| of.get(name).copied().unwrap_or(0).to_string());
        println!("| {pair} | {} |", counts.join(" | "));
    }
    all_failures.print();
    if !alarms.is_empty() {
        return Err(format!("something was found in: {}", alarms.join("; ")));
    }
    let failed = all_failures.killed + all_failures.status_2.len();
    if failed > 0 {
        return Err(format!("{failed} searches did not come to their end"));
    }
    if !without_reuse.is_empty() {
        let names = without_reuse.join(", ");
        return Err(format!(
            "no memory was used again, so this says nothing: {names}"
        ));
    }
    Ok(())
}

fn median(mut all: Vec<f64>) -> f64 {
    all.sort_by(f64::total_cmp);
    all.get(all.len() / 2).copied().unwrap_or(0.0)
}

fn name(finding: Finding) -> String {
    match finding {
        Finding::Rule(rule) => rule.name().to_owned(),
        Finding::Deadlock => "deadlock".to_owned(),
        Finding::Panic => "panic".to_owned(),
    }
}

fn chosen(options: &Options) -> impl Iterator<Item = &'static order_mistakes::Planted> {
    let only = options.only.clone();
    PLANTED
        .iter()
        .chain(SECOND)
        .filter(move |p| only.as_ref().is_none_or(|only| only == p.name))
}

/// Where a search saves its order.
fn order_file(dir: &Path, name: &str, seed: u64) -> PathBuf {
    dir.join(format!("{name}-{seed}.order"))
}

/// Removes the orders of a mistake that an earlier table has saved, or `repairs` and `repeat` would
/// take them for new ones.
fn remove_old(dir: &Path, name: &str) -> std::io::Result<()> {
    for file in std::fs::read_dir(dir)? {
        let file = file?.path();
        let own = file.file_name().and_then(|file| {
            let seed = file.to_str()?.strip_prefix(name)?.strip_prefix('-')?;
            seed.strip_suffix(".order")?.parse::<u64>().ok()
        });
        if own.is_some() {
            std::fs::remove_file(file)?;
        }
    }
    Ok(())
}

fn explored(options: &Options) -> Result<(), String> {
    let own = std::env::temp_dir().join(format!("ugv-orders-{}", std::process::id()));
    let dir = options.out.as_ref().unwrap_or(&own);
    let error = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::create_dir_all(dir).map_err(error)?;
    println!(
        "| Mistake | Predicted | Seeds | Orders | Found after, s | Shown as | \
         No more than predicted | Repeated | Not made small | Status 2 | Killed |\n\
         |---|---|---|---|---|---|---|---|---|---|---|"
    );
    let mut all_failures = Failures::default();
    // All at the beginning, or an interruption would leave those of the later ones.
    for planted in chosen(options) {
        remove_old(dir, planted.name).map_err(error)?;
    }
    for planted in chosen(options) {
        let mut hits: Vec<Hit> = Vec::new();
        let mut failures = Failures::default();
        for seed in 1..=options.seeds {
            let file = order_file(dir, planted.name, seed);
            let mut args: Vec<String> = vec![
                "--bug".into(),
                planted.name.into(),
                "--config".into(),
                planted.config.into(),
                "--workload".into(),
                planted.workload.name().into(),
                "--seed".into(),
                seed.to_string(),
                "--seconds".into(),
                options.seconds.to_string(),
                "--save".into(),
                file.display().to_string(),
            ];
            if options.without_points {
                args.push("--without-points".into());
            }
            // Making the finding small may take as long as the search.
            match explore(&args, 2 * options.seconds) {
                Ok(ended) => {
                    let error = ended.hit.as_ref().and_then(|hit| hit.error.as_ref());
                    let error = error.map(|e| format!("`{}`, seed {seed}: {e}", planted.name));
                    failures.after.extend(error);
                    hits.extend(ended.hit);
                }
                Err(failure) => {
                    // It can have found something before that.
                    hits.extend(written_down(&file));
                    failures.add(&format!("`{}`, seed {seed}", planted.name), failure);
                }
            }
        }
        let mut shown: BTreeMap<&str, u64> = BTreeMap::new();
        for hit in &hits {
            *shown.entry(&hit.what).or_default() += 1;
        }
        let shown: Vec<String> = shown
            .iter()
            .map(|(what, n)| format!("{what} {n}"))
            .collect();
        let few = hits.iter().filter(|h| {
            h.switches + h.fences <= u64::from(planted.switches + planted.moved_fences)
        });
        let found: Vec<(u64, f64)> = hits.iter().filter_map(|h| h.found).collect();
        println!(
            "| `{}` | {}, {} + {} | {} of {} | {} | {:.1} | {} | {} of {} | {} of {} | {} | {} |",
            planted.name,
            name(planted.finding),
            planted.switches,
            planted.moved_fences,
            hits.len(),
            options.seeds,
            median(found.iter().map(|(orders, _)| *orders as f64).collect()),
            median(found.iter().map(|(_, seconds)| *seconds).collect()),
            shown.join(", "),
            few.count(),
            hits.len(),
            hits.iter().map(|h| h.repeated).sum::<u64>(),
            10 * hits.len(),
            hits.iter().filter(|h| !h.small).count(),
            failures.cells()
        );
        all_failures.join(failures);
    }
    all_failures.print();
    if options.out.is_none() {
        std::fs::remove_dir_all(&own).map_err(error)?;
    }
    Ok(())
}

/// The orders of a mistake that `table explore --save DIR` wrote.
fn saved(options: &Options, name: &str) -> Result<Vec<String>, String> {
    let dir = options.out.as_ref();
    let dir = dir.ok_or("say with --save where `table explore --save DIR` put the orders")?;
    let files = (1..=options.seeds).map(|seed| order_file(dir, name, seed));
    let files = files.filter(|file| file.exists());
    Ok(files.map(|file| file.display().to_string()).collect())
}

/// Runs the saved orders on both repairs, and other orders if one shows nothing, up to `--orders`
/// in all.
fn repairs(options: &Options) -> Result<(), String> {
    let orders = options.orders.to_string();
    println!(
        "Up to {orders} orders for each file and each repair.\n\n\
         | Mistake | Saved orders | Right repair: found | Moved gap: the same found again | \
         Moved gap: something else found | Moved gap: the file still fitted | Status 2 | Killed |\n\
         |---|---|---|---|---|---|---|---|"
    );
    let mut all_failures = Failures::default();
    for planted in chosen(options) {
        let files = saved(options, planted.name)?;
        let [mut right, mut wrong, mut other, mut fitted] = [0; 4];
        let mut failures = Failures::default();
        for file in &files {
            let mut repeat = |variant: &str| {
                let bug = format!("{}:{variant}", planted.name);
                let args = ["--repeat", file, "--bug", &bug, "--runs", &orders];
                let ended = explore(&args.map(str::to_owned), 120);
                let ended = ended.map_err(|e| failures.add(&format!("{file} with `{bug}`"), e));
                ended.ok()
            };
            let fixed = repeat("fixed");
            right += u64::from(fixed.is_some_and(|fixed| fixed.hit.is_some()));
            if let Some(moved) = repeat("moved") {
                match moved.shown.as_str() {
                    "again" | "in-another-order" => wrong += 1,
                    "something-else" => other += 1,
                    _ => {}
                }
                fitted += u64::from(moved.fits == Some(true));
            }
        }
        println!(
            "| `{}` | {} | {right} | {wrong} | {other} | {fitted} | {} |",
            planted.name,
            files.len(),
            failures.cells()
        );
        all_failures.join(failures);
    }
    all_failures.print();
    Ok(())
}

/// Runs each saved order 100 times.
fn repeated(options: &Options) -> Result<(), String> {
    println!(
        "| Mistake | Saved orders | Showed it in all of 100 runs | Status 2 | Killed |\n\
         |---|---|---|---|---|"
    );
    let mut all_failures = Failures::default();
    for planted in chosen(options) {
        let files = saved(options, planted.name)?;
        let mut always = 0;
        let mut failures = Failures::default();
        for file in &files {
            let mut times = 0;
            // Each time, the report says how often it was in 10 runs.
            for _ in 0..10 {
                let args = ["--repeat", file].map(str::to_owned);
                let ended = match explore(&args, 60) {
                    Ok(ended) => ended,
                    Err(failure) => {
                        failures.add(file, failure);
                        break;
                    }
                };
                if ended.shown == "again" && ended.fits == Some(true) {
                    times += ended.hit.map_or(0, |hit| hit.repeated);
                }
            }
            always += u64::from(times == 100);
        }
        println!(
            "| `{}` | {} | {always} | {} |",
            planted.name,
            files.len(),
            failures.cells()
        );
        all_failures.join(failures);
    }
    all_failures.print();
    Ok(())
}

/// What `table one` says about one seed.
#[derive(Default, Serialize, Deserialize)]
struct One {
    /// What was found before the time was over: the name of the rule, or `panic`.
    what: Option<String>,
    /// Runs of the short workload that ended before the time was over, and of the usual one.
    runs: [u64; 2],
    /// Runs in which no thread went on any more.
    hung: u64,
    /// When it was found, which can be long before the run ended.
    found_after: f64,
}

/// The same mistakes with what there was before, and the same for their right repairs. Whatever
/// is found in a repair says nothing about the mistake either.
fn others(method: &str, options: &Options) -> Result<(), String> {
    if method == "real-time" {
        let seconds: Vec<u64> = (1..=options.seeds)
            .flat_map(|seed| Scenario::ALL.map(|scenario| length(&scenario.quick(seed))))
            .map(|nanos| nanos / 1_000_000_000)
            .collect();
        let bounds = (seconds.iter().min(), seconds.iter().max());
        println!(
            "Each run is of the short workload that `explore` uses, too. The usual one is left out for \
             all seeds, however long the search is: one run of it takes {} to {} s. The judge \
             watches the run itself and applies rules 1 to 4, as in a replay.\n",
            bounds.0.unwrap_or(&0),
            bounds.1.unwrap_or(&0)
        );
    } else {
        println!(
            "The replays are of the short workload that `explore` uses, too, and of the usual one, \
             in turn. Rules 1 to 4 are applied.\n"
        );
    }
    println!(
        "| Mistake | Seeds | Shown as | Found after, s | Runs for a seed: short | Usual | \
         Seeds with a run that hung | Right repair: found | Right repair: hung | Status 2 | \
         Killed |\n|---|---|---|---|---|---|---|---|---|---|---|"
    );
    let mut all_failures = Failures::default();
    // A run in real time mostly waits, so several can go on at once.
    let workers = if method == "real-time" { 4 } else { 1 };
    for planted in chosen(options) {
        // One search that is killed says nothing about the others.
        let run = |variant: &str, seeds: u64, failures: &mut Failures| -> Vec<One> {
            let next = AtomicU64::new(1);
            let all = Mutex::new(Vec::new());
            thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        loop {
                            let seed = next.fetch_add(1, Ordering::Relaxed);
                            if seed > seeds {
                                break;
                            }
                            let bug = format!("{}{variant}", planted.name);
                            let args = ["table", "one", method, &bug];
                            let mut args: Vec<String> = args.map(str::to_owned).into();
                            args.extend([seed.to_string(), options.seconds.to_string()]);
                            let one = again(&args, options.seconds + STUCK).and_then(|text| {
                                let one = serde_json::from_str::<One>(&text);
                                one.map_err(|e| Failure::Status2(e.to_string()))
                            });
                            let one = one.map_err(|e| (format!("`{bug}`, seed {seed}"), e));
                            let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
                            all.push(one);
                        }
                    });
                }
            });
            let all = all.into_inner().unwrap_or_else(PoisonError::into_inner);
            let ended = all.into_iter().filter_map(|one| {
                one.map_err(|(what, failure)| failures.add(&what, failure))
                    .ok()
            });
            ended.collect()
        };
        let mut failures = Failures::default();
        let mistake = run("", options.seeds, &mut failures);
        let repair = run(":fixed", options.seeds.min(REPAIR_SEEDS), &mut failures);
        let mut shown: BTreeMap<&str, u64> = BTreeMap::new();
        for what in mistake.iter().filter_map(|one| one.what.as_deref()) {
            *shown.entry(what).or_default() += 1;
        }
        let found = |all: &[One]| all.iter().filter(|one| one.what.is_some()).count();
        let hung = |all: &[One]| all.iter().filter(|one| one.hung > 0).count();
        let shown: Vec<String> = shown
            .iter()
            .map(|(what, n)| format!("{what} {n}"))
            .collect();
        let hits = mistake.iter().filter(|one| one.what.is_some());
        let runs = |which: usize| mistake.iter().map(|one| one.runs[which] as f64).collect();
        println!(
            "| `{}` | {} of {} | {} | {:.1} | {} | {} | {} | {} of {} | {} | {} |",
            planted.name,
            found(&mistake),
            options.seeds,
            shown.join(", "),
            median(hits.map(|one| one.found_after).collect()),
            median(runs(0)),
            median(runs(1)),
            hung(&mistake),
            found(&repair),
            options.seeds.min(REPAIR_SEEDS),
            hung(&repair),
            failures.cells()
        );
        all_failures.join(failures);
    }
    all_failures.print();
    Ok(())
}

/// One mistake, or a repair of it, with one seed: `METHOD NAME SEED SECONDS`.
fn one(args: &[String]) -> Result<(), String> {
    let [method, name, seed, seconds] = args else {
        return Err("METHOD NAME SEED SECONDS".to_owned());
    };
    let mistake = name.split(':').next().unwrap_or_default();
    let planted = PLANTED.iter().chain(SECOND).find(|p| p.name == mistake);
    let planted = planted.ok_or("unknown mistake")?;
    let number = |text: &String| text.parse::<u64>().map_err(|e| e.to_string());
    let task = Task {
        target: &Planted,
        workload: planted.workload,
        config: planted.config,
        bug: name.clone(),
        seed: number(seed)?,
        until: number(seconds)? * 1_000_000_000,
        clock: SystemClock::new(),
    };
    let one = if method == "real-time" {
        real_time(task)?
    } else {
        thread_switches(&task)?
    };
    println!(
        "{}",
        serde_json::to_string(&one).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// What `table one` has to do.
struct Task {
    target: &'static dyn Target,
    workload: Scenario,
    config: &'static str,
    bug: String,
    seed: u64,
    until: Nanos,
    clock: SystemClock,
}

impl Task {
    fn checker<'a>(&self, rules: &'a RuleSettings) -> Result<Checker<'a>, String> {
        Checker::new(self.target, self.config, Some(&self.bug), rules)
    }

    fn is_over(&self) -> bool {
        self.clock.now() >= self.until
    }

    fn seconds(&self) -> f64 {
        self.clock.now() as f64 / 1e9
    }
}

fn broken(verdict: &Verdict) -> Option<String> {
    let first = verdict.violations.first();
    first.map(|v| v.rule.name().to_owned())
}

/// So many runs in real time go on at once for one seed. They mostly wait.
const AT_ONCE: usize = 8;

/// A run in real time that takes so much longer than the last one could has hung.
const HUNG: Nanos = 20_000_000_000;

/// Maintenance goes on for so long after the last input, so that correct code breaks nothing: the
/// limit of rule 3 is over, and a bit more.
fn settle() -> Nanos {
    JudgeConfig::default().reclaim_within_ns + 500_000_000
}

/// How long a run in real time takes.
fn length(inputs: &InputTrace) -> Nanos {
    let last = inputs.records().last().map_or(0, |r| r.at_ns);
    // The threads can be late, and the shutdown takes a moment, too.
    last + settle() + 300_000_000
}

/// Runs of the short workload with threads that nobody holds up, one after the other as long as
/// they still fit into the time. After the last input, maintenance goes on until all queues are
/// empty and the limit of rule 3 is over. The judge watches the run itself.
fn real_time(task: Task) -> Result<One, String> {
    let inputs = task.workload.short(task.seed);
    let length = length(&inputs);
    if length >= task.until {
        return Err(format!(
            "not even one run of {} ms fits",
            length / 1_000_000
        ));
    }
    let shared = Arc::new((task, inputs));
    // When something was found, by the clock of the task, and what.
    type Found = Option<(Nanos, String)>;
    let (tell, hear) = mpsc::channel::<Result<Found, String>>();
    let begun = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    // A run in which the threads wait for each other never ends, and this must not wait for it.
    for _ in 0..AT_ONCE {
        let (shared, tell, begun, stop) =
            (shared.clone(), tell.clone(), begun.clone(), stop.clone());
        thread::spawn(move || {
            let (task, inputs) = &*shared;
            let rules = RuleSettings::default();
            while !stop.load(Ordering::Relaxed) && task.clock.now() + length < task.until {
                begun.fetch_add(1, Ordering::Relaxed);
                let run = || -> Result<Found, String> {
                    let checker = task.checker(&rules)?;
                    let start = task.clock.now();
                    let run = checker.live(inputs, settle()).map_err(|e| e.to_string())?;
                    let broken = run.verdict.violations.first();
                    let broken = broken.map(|v| (start + v.at_ns, v.rule.name().to_owned()));
                    let panic = run.panic.map(|_| (task.clock.now(), "panic".to_owned()));
                    Ok(broken.or(panic))
                };
                if tell.send(run()).is_err() {
                    return;
                }
            }
        });
    }
    drop(tell);
    let task = &shared.0;
    let mut one = One::default();
    let mut ended = 0;
    loop {
        let wait = (task.until + HUNG).saturating_sub(task.clock.now());
        match hear.recv_timeout(Duration::from_nanos(wait)) {
            Ok(found) => {
                let found = found?;
                ended += 1;
                if !task.is_over() {
                    one.runs[0] += 1;
                    if let Some((at, what)) = found {
                        one.what = Some(what);
                        one.found_after = at as f64 / 1e9;
                        // Nothing more has to be known about this seed.
                        stop.store(true, Ordering::Relaxed);
                        return Ok(one);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                one.hung = (begun.load(Ordering::Relaxed) - ended) as u64;
                break;
            }
        }
    }
    Ok(one)
}

/// Replays with forced switches, on all processors, each with other places for them. Every second
/// one is of the short workload that `explore` uses, and the others are of the usual one.
fn thread_switches(task: &Task) -> Result<One, String> {
    let rules = RuleSettings::default();
    let checker = task.checker(&rules)?;
    let workloads: [InputTrace; 2] = [
        task.workload.short(task.seed),
        task.workload.quick(task.seed),
    ];
    let next = AtomicUsize::new(0);
    let one: Mutex<One> = Mutex::default();
    let look = || one.lock().unwrap_or_else(PoisonError::into_inner);
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(1, usize::from) {
            scope.spawn(|| {
                while look().what.is_none() && !task.is_over() {
                    let nth = next.fetch_add(1, Ordering::Relaxed);
                    let inputs = &workloads[nth % 2];
                    let last = inputs.records().last().map_or(0, |r| r.at_ns);
                    let profile = Profile::ThreadSwitch;
                    let faults = FaultPlan::seeded(profile, nth as u64, inputs.queues(), last);
                    let config = ReplayConfig {
                        faults,
                        ..ReplayConfig::default()
                    };
                    let judged = checker.replay(inputs, &config);
                    let (panic, hung) = match judged.summary {
                        // `ugv` gave up after 20 s. The forced switch asks for something that the
                        // held thread keeps, in correct code, too. So this says nothing.
                        Err(ReplayError::Panicked { message, .. })
                            if message.contains("did not return within") =>
                        {
                            (None, 1)
                        }
                        Err(ReplayError::Panicked { .. }) => (Some("panic".to_owned()), 0),
                        Err(_) => (None, 1),
                        Ok(_) => (None, 0),
                    };
                    let mut one = look();
                    one.hung += hung;
                    if !task.is_over() && hung == 0 {
                        one.runs[nth % 2] += 1;
                        if let Some(what) = broken(&judged.verdict).or(panic)
                            && one.what.is_none()
                        {
                            one.what = Some(what);
                            one.found_after = task.seconds();
                        }
                    }
                }
            });
        }
    });
    Ok(one.into_inner().unwrap_or_else(PoisonError::into_inner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ugv_cli::ReferenceTarget;

    /// This one does not depend on the order, so every run shows it.
    #[test]
    fn a_run_in_real_time_finds_a_mistake() {
        let one = real_time(Task {
            target: &ReferenceTarget,
            workload: Scenario::Sharing,
            config: "first-fit,grace-ms=1",
            bug: "reuse-without-zeroing".to_owned(),
            seed: 1,
            until: 10_000_000_000,
            clock: SystemClock::new(),
        });
        let one = one.unwrap();
        assert_eq!(one.what.as_deref(), Some("clean-before-read"));
        // Not at the end of the run, but when the judge saw it.
        assert!(0.0 < one.found_after && one.found_after < 2.0);
        assert_eq!((one.runs, one.hung), ([1, 0], 0));
    }

    /// CI has only 4 seeds.
    #[test]
    fn a_few_searches_have_all_configurations_and_faults() {
        for configs in [2, 4] {
            let all = |n| -> std::collections::BTreeSet<_> {
                (0..n).map(|nth| varied(nth, configs)).collect()
            };
            assert_eq!(all(2 * configs).len(), 2 * configs);
            let few: std::collections::BTreeSet<_> = all(configs).iter().map(|v| v.0).collect();
            assert_eq!(few.len(), configs);
        }
    }
}
