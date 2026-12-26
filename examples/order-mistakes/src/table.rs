//! Runs a search for each planted mistake and each seed, and writes a table.
//!
//! Each search is a process of its own, because threads that wait for each other never end.

use crate::Planted;
use order_mistakes::{Finding, PLANTED, SECOND};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use ugv_cli::{Checker, LiveRun, RuleSettings, judge_recording};
use ugv_core::live::SystemClock;
use ugv_core::{Clock, FaultPlan, Profile, ReplayConfig, ReplayError};
use ugv_judge::Verdict;
use ugv_trace::InputTrace;
use ugv_trace::synth::Scenario;

/// A search that takes so much longer than it should has got stuck.
const STUCK: u64 = 40;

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
    orders: u64,
    seconds: f64,
    repeated: u64,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        seconds: 10,
        seeds: 50,
        orders: 2500,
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

/// Starts this program again. None if it had to be stopped.
fn again(args: &[String], limit: u64) -> Result<Option<(i32, String)>, String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    started(&program, args, limit)
}

/// Starts a program and waits for its end.
fn started(program: &Path, args: &[String], limit: u64) -> Result<Option<(i32, String)>, String> {
    let error = |e: std::io::Error| e.to_string();
    let child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = child.map_err(error)?;
    let output = child.stdout.take();
    let reader = thread::spawn(move || output.map(std::io::read_to_string));
    let clock = SystemClock::new();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(error)? {
            break status;
        }
        if clock.now() > limit * 1_000_000_000 {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        clock.sleep_until(clock.now() + 5_000_000);
    };
    let text = reader.join().ok().flatten();
    let text = text.ok_or("no output")?.map_err(error)?;
    Ok(Some((status.code().unwrap_or(-1), text)))
}

fn workload(scenario: Scenario) -> String {
    scenario.name().to_owned()
}

/// How a search ended.
struct Ended {
    hit: Option<Hit>,
    verdict: String,
}

/// `explore` once. The error says what went wrong with the command.
fn explore(args: &[String], seconds: u64) -> Result<Ended, String> {
    let mut all = vec!["explore".to_owned(), "--json".to_owned(), "-".to_owned()];
    all.extend_from_slice(args);
    let Some((status, text)) = again(&all, seconds + STUCK)? else {
        return Err("it got stuck".to_owned());
    };
    if status == 2 {
        return Err(format!("`{}` failed", all.join(" ")));
    }
    let report: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let number = |path: &str| report.pointer(path).and_then(Value::as_u64).unwrap_or(0);
    let orders = number("/result/tried/orders");
    let what = report.pointer("/result/finding/what");
    let hit = what.and_then(Value::as_str).map(|what| Hit {
        what: what.to_owned(),
        switches: number("/result/finding/switches"),
        fences: number("/result/finding/moved_fences"),
        orders,
        seconds: (report.pointer("/timing/seconds"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        repeated: number("/result/finding/repeated"),
    });
    let verdict = report.pointer("/result/verdict").and_then(Value::as_str);
    let verdict = verdict.unwrap_or_default().to_owned();
    Ok(Ended { hit, verdict })
}

/// Correct programs: the name, the file next to this one, their configurations, and rules that they
/// need.
const CORRECT: [(&str, &str, &[&str], Option<&str>); 5] = [
    (
        "reference allocator",
        "ugv",
        &[
            "first-fit,grace-ms=1",
            "fullest-heap,grace-ms=1",
            "first-fit",
        ],
        None,
    ),
    (
        "copy without a mistake",
        "order-mistakes",
        &["first-fit,grace-ms=1", "fullest-heap", "first-fit"],
        None,
    ),
    (
        "attach-gpu-alloc",
        "attach-gpu-alloc",
        &["buddy", "free-list"],
        None,
    ),
    (
        "attach-regions",
        "attach-regions",
        &["whole-heap", "quarter-heap"],
        Some("examples/attach-regions/rules.json"),
    ),
    (
        "attach-vma",
        "../attach-vma",
        &["min-memory", "min-time"],
        None,
    ),
];

/// Many orders of correct code. An alarm is either a mistake in it or one in `ugv`.
fn no_alarms(options: &Options) -> Result<(), String> {
    println!(
        "| Program | Searches | Orders | Alarms | Two calls open at once | Different to the code |\n\
         |---|---|---|---|---|---|"
    );
    let here = std::env::current_exe().map_err(|e| e.to_string())?;
    let here = here.parent().unwrap_or(&here);
    let mut pairs: BTreeMap<String, BTreeMap<&str, u64>> = BTreeMap::new();
    let mut alarms = Vec::new();
    for (name, file, configs, rules) in CORRECT {
        let file = here.join(format!("{file}{}", std::env::consts::EXE_SUFFIX));
        if !file.exists() {
            println!(
                "| {name} | SKIPPED: {} is not there | | | | |",
                file.display()
            );
            continue;
        }
        let [
            mut searches,
            mut orders,
            mut overlapped,
            mut distinct,
            mut found,
        ] = [0; 5];
        for seed in 1..=options.seeds {
            for scenario in Scenario::ALL {
                // Each seed has other faults, and each configuration comes with each of them.
                let config = configs[(seed as usize / 2) % configs.len()];
                let faults = ["none", "everything"][seed as usize % 2];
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
                let said = started(&file, &args, 1200)?.ok_or("it got stuck")?.1;
                let report: Value = serde_json::from_str(&said)
                    .map_err(|e| format!("{name} {}: {e}", args.join(" ")))?;
                let tried = &report["result"]["tried"];
                let number = |key: &str| tried[key].as_u64().unwrap_or(0);
                searches += 1;
                orders += number("orders");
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
        println!("| {name} | {searches} | {orders} | {found} | {overlapped} | {distinct} |");
    }
    println!("\nHow often two inputs were open at once:\n");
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
    if alarms.is_empty() {
        return Ok(());
    }
    Err(format!("something was found in: {}", alarms.join("; ")))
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

fn explored(options: &Options) -> Result<(), String> {
    println!(
        "| Mistake | Predicted | Seeds | Orders | Seconds | Shown as | No more than predicted | \
         Repeated |\n|---|---|---|---|---|---|---|---|"
    );
    for planted in chosen(options) {
        let mut hits = Vec::new();
        for seed in 1..=options.seeds {
            let mut args: Vec<String> = vec![
                "--bug".into(),
                planted.name.into(),
                "--config".into(),
                planted.config.into(),
                "--workload".into(),
                workload(planted.workload),
                "--seed".into(),
                seed.to_string(),
                "--seconds".into(),
                options.seconds.to_string(),
            ];
            if options.without_points {
                args.push("--without-points".into());
            }
            if let Some(dir) = &options.out {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let file = dir.join(format!("{}-{seed}.order", planted.name));
                args.extend(["--save".into(), file.display().to_string()]);
            }
            let ended = explore(&args, options.seconds)
                .map_err(|e| format!("{} with the seed {seed}: {e}", planted.name))?;
            hits.extend(ended.hit);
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
        println!(
            "| `{}` | {}, {} + {} | {} of {} | {} | {:.1} | {} | {} of {} | {} of {} |",
            planted.name,
            name(planted.finding),
            planted.switches,
            planted.moved_fences,
            hits.len(),
            options.seeds,
            median(hits.iter().map(|h| h.orders as f64).collect()),
            median(hits.iter().map(|h| h.seconds).collect()),
            shown.join(", "),
            few.count(),
            hits.len(),
            hits.iter().map(|h| h.repeated).sum::<u64>(),
            10 * hits.len()
        );
    }
    Ok(())
}

/// The orders of a mistake that `table explore --save DIR` wrote.
fn saved(options: &Options, name: &str) -> Result<Vec<String>, String> {
    let dir = options.out.as_ref();
    let dir = dir.ok_or("say with --save where `table explore --save DIR` put the orders")?;
    let files = (1..=options.seeds).map(|seed| dir.join(format!("{name}-{seed}.order")));
    let files = files.filter(|file| file.exists());
    Ok(files.map(|file| file.display().to_string()).collect())
}

/// Runs the saved orders on both repairs.
fn repairs(options: &Options) -> Result<(), String> {
    println!(
        "| Mistake | Saved orders | Right repair: found | Moved gap: the same found again | \
         Moved gap: something else found | Moved gap: the file still fitted |\n\
         |---|---|---|---|---|---|"
    );
    for planted in chosen(options) {
        let files = saved(options, planted.name)?;
        let [mut right, mut wrong, mut other, mut fitted] = [0; 4];
        for file in &files {
            let repeat = |variant: &str| {
                let bug = format!("{}:{variant}", planted.name);
                explore(&["--repeat", file, "--bug", &bug].map(str::to_owned), 120)
            };
            right += u64::from(repeat("fixed")?.hit.is_some());
            let moved = repeat("moved")?;
            if moved.hit.is_some() {
                let says = |part: &str| moved.verdict.contains(part);
                if says("shows it again") || says("The same rule broke in another order") {
                    wrong += 1;
                } else {
                    other += 1;
                }
            }
            fitted += u64::from(!moved.verdict.contains("no longer fits"));
        }
        println!(
            "| `{}` | {} | {right} | {wrong} | {other} | {fitted} |",
            planted.name,
            files.len()
        );
    }
    Ok(())
}

/// Runs each saved order 100 times.
fn repeated(options: &Options) -> Result<(), String> {
    println!("| Mistake | Saved orders | Showed it in all of 100 runs |\n|---|---|---|");
    for planted in chosen(options) {
        let files = saved(options, planted.name)?;
        let mut always = 0;
        for file in &files {
            let mut times = 0;
            // Each time, the report says how often it was in 10 runs.
            for _ in 0..10 {
                let args = ["--repeat", file].map(str::to_owned);
                let ended = explore(&args, 60)?;
                if ended.verdict.contains("shows it again") {
                    times += ended.hit.map_or(0, |hit| hit.repeated);
                }
            }
            always += u64::from(times == 100);
        }
        println!("| `{}` | {} | {always} |", planted.name, files.len());
    }
    Ok(())
}

/// The same mistakes with what there was before.
fn others(method: &str, options: &Options) -> Result<(), String> {
    println!("| Mistake | Seeds | Shown as | Runs | Seconds |\n|---|---|---|---|---|");
    // A run in real time mostly waits, so several can go on at once.
    let workers = if method == "real-time" { 4 } else { 1 };
    for planted in chosen(options) {
        let next = AtomicU64::new(1);
        let hits = Mutex::new(Vec::new());
        thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed);
                        if seed > options.seeds {
                            break;
                        }
                        let args = ["table", "one", method, planted.name];
                        let mut args: Vec<String> = args.map(str::to_owned).into();
                        args.extend([seed.to_string(), options.seconds.to_string()]);
                        let hit = match again(&args, options.seconds + 60) {
                            Ok(Some((_, text))) => serde_json::from_str::<Value>(&text).ok(),
                            // Mostly a deadlock.
                            _ => Some(serde_json::json!({ "what": "stuck" })),
                        };
                        let hit = hit.filter(|h| h["what"].is_string());
                        let mut hits = hits.lock().unwrap_or_else(PoisonError::into_inner);
                        hits.extend(hit);
                    }
                });
            }
        });
        let hits = hits.into_inner().unwrap_or_else(PoisonError::into_inner);
        let mut shown: BTreeMap<&str, u64> = BTreeMap::new();
        for hit in &hits {
            let what = hit["what"].as_str().unwrap_or_default();
            *shown.entry(what).or_default() += 1;
        }
        let shown: Vec<String> = shown
            .iter()
            .map(|(what, n)| format!("{what} {n}"))
            .collect();
        let number = |key: &str| {
            let all = hits.iter().filter_map(|h| h[key].as_f64());
            median(all.collect())
        };
        println!(
            "| `{}` | {} of {} | {} | {} | {:.1} |",
            planted.name,
            hits.len(),
            options.seeds,
            shown.join(", "),
            number("runs"),
            number("seconds")
        );
    }
    Ok(())
}

/// One mistake with one seed: `METHOD NAME SEED SECONDS`.
fn one(args: &[String]) -> Result<(), String> {
    let [method, name, seed, seconds] = args else {
        return Err("METHOD NAME SEED SECONDS".to_owned());
    };
    let planted = PLANTED.iter().chain(SECOND).find(|p| p.name == *name);
    let planted = planted.ok_or("unknown mistake")?;
    let number = |text: &String| text.parse::<u64>().map_err(|e| e.to_string());
    let (seed, seconds) = (number(seed)?, number(seconds)?);
    let rules = RuleSettings::default();
    let checker = Checker::new(&Planted, planted.config, Some(planted.name), &rules)?;
    let clock = SystemClock::new();
    let (what, runs) = if method == "real-time" {
        let what = real_time(&checker, planted.workload, seed, &rules)?;
        // The steps end with the last input, but a queue can be busy for seconds after that. Then
        // correct code breaks rule 3, too, and nobody would take that for a hint.
        let right = format!("{}:fixed", planted.name);
        let right = Checker::new(&Planted, planted.config, Some(&right), &rules)?;
        let same = match &what {
            Some(_) => real_time(&right, planted.workload, seed, &rules)?,
            None => None,
        };
        (what.filter(|what| same.as_ref() != Some(what)), 1)
    } else {
        thread_switches(&checker, planted.workload, seed, seconds)
    };
    let seconds = clock.now() as f64 / 1e9;
    println!(
        "{}",
        serde_json::json!({ "what": what, "runs": runs, "seconds": seconds })
    );
    Ok(())
}

fn broken(verdict: &Verdict) -> Option<String> {
    let first = verdict.violations.first();
    first.map(|v| v.rule.name().to_owned())
}

/// The workload of six seconds, once, with threads that nobody holds up.
fn real_time(
    checker: &Checker<'_>,
    scenario: Scenario,
    seed: u64,
    rules: &RuleSettings,
) -> Result<Option<String>, String> {
    match LiveRun::of_script(checker, &scenario.quick(seed)) {
        Ok(run) => {
            let verdict = judge_recording(&run.recording, &Planted, rules);
            Ok(broken(&verdict.map_err(|e| e.to_string())?))
        }
        Err(e) if e.to_string().contains("panicked") => Ok(Some("panic".to_owned())),
        Err(e) => Err(e.to_string()),
    }
}

/// Replays with forced switches, on all processors, each with other places for them. Every second
/// one is of the short workload that `explore` uses, and the others are of the usual one.
fn thread_switches(
    checker: &Checker<'_>,
    scenario: Scenario,
    seed: u64,
    seconds: u64,
) -> (Option<String>, usize) {
    let workloads: [InputTrace; 2] = [scenario.short(seed), scenario.quick(seed)];
    let clock = SystemClock::new();
    let next = AtomicUsize::new(0);
    let found: Mutex<Option<String>> = Mutex::default();
    let look = || found.lock().unwrap_or_else(PoisonError::into_inner);
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(1, usize::from) {
            scope.spawn(|| {
                while look().is_none() && clock.now() < seconds * 1_000_000_000 {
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
                    let what = broken(&judged.verdict).or(match judged.summary {
                        Err(ReplayError::Panicked { .. }) => Some("panic".to_owned()),
                        Err(_) => Some("stuck".to_owned()),
                        Ok(_) => None,
                    });
                    if what.is_some() {
                        *look() = what;
                    }
                }
            });
        }
    });
    let found = look().take();
    (found, next.load(Ordering::Relaxed))
}
