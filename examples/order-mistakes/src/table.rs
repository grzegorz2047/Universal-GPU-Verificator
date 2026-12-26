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
use ugv_cli::{Checker, LiveRun, RuleSettings, judge_recording};
use ugv_core::live::SystemClock;
use ugv_core::{Clock, FaultPlan, Nanos, Profile, ReplayConfig, ReplayError};
use ugv_judge::{JudgeConfig, Verdict};
use ugv_trace::InputTrace;
use ugv_trace::synth::Scenario;

/// A search that takes so much longer than it should has got stuck.
const STUCK: u64 = 40;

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
    /// Of a saved order: `again`, `in-another-order`, `something-else` or `nothing`.
    shown: String,
    /// The saved order did not fit any more at one of its steps.
    misfit: bool,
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
    let shown = report.pointer("/result/repeat/shown");
    Ok(Ended {
        hit,
        shown: shown.and_then(Value::as_str).unwrap_or_default().to_owned(),
        misfit: report.pointer("/result/repeat/fits") == Some(&Value::Bool(false)),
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

/// Many orders of correct code. An alarm is either a mistake in it or one in `ugv`.
fn no_alarms(options: &Options) -> Result<(), String> {
    println!(
        "Rules 1 and 2 only have something to check if memory is used again. The last three columns \
         count only such orders.\n\n\
         | Program | Searches | Orders | Alarms | Memory used again | Two calls open at once | \
         Different to the code |\n|---|---|---|---|---|---|---|"
    );
    let here = std::env::current_exe().map_err(|e| e.to_string())?;
    let here = here.parent().unwrap_or(&here);
    let mut pairs: BTreeMap<String, BTreeMap<&str, u64>> = BTreeMap::new();
    let mut alarms = Vec::new();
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
                orders += report["result"]["tried"]["orders"].as_u64().unwrap_or(0);
                let tried = &report["result"]["tried"]["memory_reused"];
                let number = |key: &str| tried[key].as_u64().unwrap_or(0);
                searches += 1;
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
            "| {name} | {searches} | {orders} | {found} | {reused} | {overlapped} | {distinct} |"
        );
        if reused == 0 {
            return Err(format!(
                "{name} never used memory again, so this says nothing"
            ));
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
         Repeated | Did not end |\n|---|---|---|---|---|---|---|---|---|"
    );
    for planted in chosen(options) {
        let mut hits = Vec::new();
        let mut stopped = 0;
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
            match explore(&args, options.seconds) {
                Ok(ended) => hits.extend(ended.hit),
                Err(e) => {
                    eprintln!("{} with the seed {seed}: {e}", planted.name);
                    stopped += 1;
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
        println!(
            "| `{}` | {}, {} + {} | {} of {} | {} | {:.1} | {} | {} of {} | {} of {} | {stopped} |",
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

/// Runs the saved orders on both repairs, and up to `--orders` others if one shows nothing.
fn repairs(options: &Options) -> Result<(), String> {
    let orders = options.orders.to_string();
    println!(
        "Up to {orders} orders for each file.\n\n| Mistake | Saved orders | Right repair: found | Moved gap: the same found again | \
         Moved gap: something else found | Moved gap: the file still fitted | Did not end |\n\
         |---|---|---|---|---|---|---|"
    );
    for planted in chosen(options) {
        let files = saved(options, planted.name)?;
        let [mut right, mut wrong, mut other, mut fitted, mut stopped] = [0; 5];
        for file in &files {
            let mut repeat = |variant: &str| {
                let bug = format!("{}:{variant}", planted.name);
                let args = ["--repeat", file, "--bug", &bug, "--runs", &orders];
                let ended = explore(&args.map(str::to_owned), 120);
                let ended = ended.map_err(|e| {
                    eprintln!("{file} with {bug}: {e}");
                    stopped += 1;
                });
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
                fitted += u64::from(!moved.misfit);
            }
        }
        println!(
            "| `{}` | {} | {right} | {wrong} | {other} | {fitted} | {stopped} |",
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
                let ended = match explore(&args, 60) {
                    Ok(ended) => ended,
                    Err(e) => {
                        eprintln!("{file}: {e}");
                        break;
                    }
                };
                if ended.shown == "again" && !ended.misfit {
                    times += ended.hit.map_or(0, |hit| hit.repeated);
                }
            }
            always += u64::from(times == 100);
        }
        println!("| `{}` | {} | {always} |", planted.name, files.len());
    }
    Ok(())
}

/// What `table one` says about one seed.
#[derive(Default, Serialize, Deserialize)]
struct One {
    /// What was found before the time was over: the name of the rule, or `panic`.
    what: Option<String>,
    /// Runs that ended before the time was over.
    runs: u64,
    /// Runs in which no thread went on any more.
    hung: u64,
    seconds: f64,
}

/// The same mistakes with what there was before, and the same for their right repairs. Whatever
/// is found in a repair says nothing about the mistake either.
fn others(method: &str, options: &Options) -> Result<(), String> {
    println!(
        "| Mistake | Seeds | Shown as | Seconds | Runs for a seed | Seeds with a run that hung | \
         Right repair: found | Right repair: hung | Did not end |\n\
         |---|---|---|---|---|---|---|---|---|"
    );
    // A run in real time mostly waits, so several can go on at once.
    let workers = if method == "real-time" { 4 } else { 1 };
    for planted in chosen(options) {
        // One search that is killed says nothing about the others.
        let run = |variant: &str, seeds: u64| -> (Vec<One>, u64) {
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
                            let one = again(&args, options.seconds + STUCK).and_then(|ended| {
                                let (_, text) = ended.ok_or("it got stuck")?;
                                serde_json::from_str::<One>(&text).map_err(|e| e.to_string())
                            });
                            let one = one.map_err(|e| format!("{bug} with the seed {seed}: {e}"));
                            let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
                            all.push(one);
                        }
                    });
                }
            });
            let all = all.into_inner().unwrap_or_else(PoisonError::into_inner);
            let mut stopped = 0;
            let ended = all.into_iter().filter_map(|one| {
                one.map_err(|e| {
                    stopped += 1;
                    eprintln!("{e}");
                })
                .ok()
            });
            (ended.collect(), stopped)
        };
        let ((mistake, stopped), (repair, stopped_too)) = (
            run("", options.seeds),
            run(":fixed", options.seeds.min(REPAIR_SEEDS)),
        );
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
        println!(
            "| `{}` | {} of {} | {} | {:.1} | {} | {} | {} of {} | {} | {} |",
            planted.name,
            found(&mistake),
            options.seeds,
            shown.join(", "),
            median(hits.map(|one| one.seconds).collect()),
            median(mistake.iter().map(|one| one.runs as f64).collect()),
            hung(&mistake),
            found(&repair),
            options.seeds.min(REPAIR_SEEDS),
            hung(&repair),
            stopped + stopped_too
        );
    }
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
    workload: Scenario,
    config: &'static str,
    bug: String,
    seed: u64,
    until: Nanos,
    clock: SystemClock,
}

impl Task {
    fn checker<'a>(&self, rules: &'a RuleSettings) -> Result<Checker<'a>, String> {
        Checker::new(&Planted, self.config, Some(&self.bug), rules)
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

/// Runs with threads that nobody holds up, one after the other until the time is over. Every second
/// one is of the short workload that `explore` uses, and the others are of the usual one, if that
/// fits into the time. After the last input, maintenance goes on until all queues are empty and the
/// limit of rule 3 is over. So correct code breaks nothing.
fn real_time(task: Task) -> Result<One, String> {
    let settle = JudgeConfig::default().reclaim_within_ns + 500_000_000;
    let fits = |inputs: &InputTrace| {
        let last = inputs.records().last().map_or(0, |r| r.at_ns);
        last + settle < task.until
    };
    let mut workloads = vec![task.workload.short(task.seed)];
    workloads.extend(Some(task.workload.quick(task.seed)).filter(fits));
    let shared = Arc::new((task, workloads));
    let (tell, hear) = mpsc::channel::<Result<Option<String>, String>>();
    let begun = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    // A run in which the threads wait for each other never ends, and this must not wait for it.
    for _ in 0..AT_ONCE {
        let (shared, tell, begun, stop) =
            (shared.clone(), tell.clone(), begun.clone(), stop.clone());
        thread::spawn(move || {
            let (task, workloads) = &*shared;
            let rules = RuleSettings::default();
            while !stop.load(Ordering::Relaxed) && !task.is_over() {
                let nth = begun.fetch_add(1, Ordering::Relaxed);
                let run = || -> Result<Option<String>, String> {
                    let checker = task.checker(&rules)?;
                    let inputs = &workloads[nth % workloads.len()];
                    match LiveRun::until_settled(&checker, inputs, settle) {
                        Ok(run) => {
                            let verdict = judge_recording(&run.recording, &Planted, &rules);
                            Ok(broken(&verdict.map_err(|e| e.to_string())?))
                        }
                        Err(e) if e.to_string().contains("panicked") => {
                            Ok(Some("panic".to_owned()))
                        }
                        Err(e) => Err(e.to_string()),
                    }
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
            Ok(what) => {
                let what = what?;
                ended += 1;
                if !task.is_over() {
                    one.runs += 1;
                    if what.is_some() {
                        one.what = what;
                        one.seconds = task.seconds();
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
                        one.runs += 1;
                        if let Some(what) = broken(&judged.verdict).or(panic)
                            && one.what.is_none()
                        {
                            one.what = Some(what);
                            one.seconds = task.seconds();
                        }
                    }
                }
            });
        }
    });
    Ok(one.into_inner().unwrap_or_else(PoisonError::into_inner))
}
