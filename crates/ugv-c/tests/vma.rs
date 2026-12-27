//! Foreign code against the fake GPU: a texture cache on the published VulkanMemoryAllocator.
//!
//! `examples/attach-vma/fetch.sh` downloads the allocator. Without it, this test cannot run, and
//! says so. With `UGV_REQUIRE_VMA=1`, as in CI, that is a failure.

mod common;

use common::{Compiler, Language, Program, compilers, root, scratch, text};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The directory with the foreign headers.
fn vma() -> Option<PathBuf> {
    let vma = root().join("target/vma");
    if vma.join("vk_mem_alloc.h").exists() {
        return Some(vma);
    }
    let required = std::env::var_os("UGV_REQUIRE_VMA").is_some_and(|v| v == "1");
    let how = "VulkanMemoryAllocator is not there; run examples/attach-vma/fetch.sh";
    assert!(!required, "{how}");
    eprintln!("SKIPPED: {how}");
    None
}

/// `cache` is the source of the cache.
fn build(compiler: Compiler, vma: PathBuf, name: &str, cache: PathBuf) -> PathBuf {
    let here = root().join("examples/attach-vma/src");
    let sources = ["adapter", "fake_vulkan", "vma"].map(|name| here.join(format!("{name}.cpp")));
    let mut program = Program::new(name, Language::Cpp17, &[]);
    program.sources = sources.to_vec();
    program.sources.push(cache);
    program.includes.push(here);
    program.includes.push(vma);
    program.with_ugv = true;
    compiler.build(&program)
}

/// Mistakes that fewer than 80 % of the seeds find, which `calibrate` calls a failure. The
/// README of the example says why this one hides. It is not made easier to find.
const RARE: [&str; 1] = ["freed-after-coming-back"];

/// How often each mistake was found, and in how many seeds, as the README of the example says it
/// in its table.
fn found_in_the_readme() -> (u64, Vec<(String, u64)>) {
    let readme = root().join("examples/attach-vma/README.md");
    let readme = std::fs::read_to_string(readme).unwrap();
    let mut lines = readme.lines().skip_while(|l| *l != "## The mistakes");
    let row = |line: &str| {
        let cells = line.trim().trim_matches('|').split('|');
        let cells: Vec<String> = cells
            .map(|c| c.trim_matches([' ', '*', '`']).into())
            .collect();
        (cells[0].clone(), cells.last().unwrap().clone())
    };
    let (first, last) = row(lines.find(|l| l.starts_with('|')).unwrap());
    assert_eq!(first, "Mistake");
    let seeds = last.strip_prefix("Found in ");
    let seeds = seeds.and_then(|s| s.strip_suffix(" seeds")).unwrap();
    let rows = lines.skip(1).take_while(|l| l.starts_with('|')).map(row);
    let rows = rows.map(|(name, found)| (name, found.parse().unwrap()));
    (seeds.parse().unwrap(), rows.collect())
}

#[test]
fn a_cache_on_a_foreign_allocator() {
    let Some(vma) = vma() else {
        return;
    };
    let mut first: Option<Value> = None;
    for compiler in compilers() {
        let cache = root().join("examples/attach-vma/src/cache.cpp");
        let program = build(compiler, vma.clone(), "attach-vma", cache);
        let json = program.with_file_name("vma.json");
        let mut calibrate = Command::new(&program);
        calibrate.arg("calibrate");
        calibrate.args([
            "--bug-seeds",
            "50",
            "--clean-seeds",
            "15",
            "--live-seconds",
            "3",
        ]);
        let output = calibrate.arg("--json").arg(&json).output().unwrap();
        let said = text(&output);
        // Shown with `--nocapture`, and if something is wrong.
        println!("{compiler:?}:\n{said}");
        let report = std::fs::read(&json).unwrap();
        let mut report: Value = serde_json::from_slice(&report).unwrap();
        let result = report["result"].take();
        assert_eq!(output.status.code(), Some(1), "one mistake is rare");
        check(&result);
        if first.is_none() {
            nothing_is_found(&program);
        }
        // The same decisions, whatever the compiler makes of the code.
        assert_eq!(first.get_or_insert_with(|| result.clone()), &result);
    }
    // CI compares it between the systems.
    if let Some(result) = first {
        let path = scratch("results").join("vma.json");
        std::fs::write(path, format!("{result:#}\n")).unwrap();
    }
}

/// The same cache in many orders of its threads.
fn nothing_is_found(program: &Path) {
    for (seed, config) in [("1", "min-memory"), ("2", "min-time")] {
        for workload in ["streaming", "shared-queues"] {
            let mut explore = Command::new(program);
            explore.args(["explore", "--json", "-", "--config", config]);
            explore.args(["--workload", workload, "--seed", seed]);
            let output = explore.args(["--runs", "500", "--seconds", "600"]).output();
            let output = output.unwrap();
            assert_eq!(output.status.code(), Some(0), "{}", text(&output));
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            let tried = &report["result"]["tried"];
            assert_eq!(tried["orders"], 500, "{tried:#}");
            // Rules 1 and 2 had something to check.
            let reused = tried["memory_reused"]["orders"].as_u64().unwrap();
            assert!(reused > 400, "{tried:#}");
            assert_eq!(report["result"]["announces_all_locks"], true);
        }
    }
}

fn check(result: &Value) {
    let list = |value: &Value| value.as_array().unwrap().clone();
    let number = |value: &Value| value.as_u64().unwrap();
    for check in list(&result["checks"]) {
        let expected = match check["name"].as_str().unwrap() {
            "finds the known bugs" => "FAILED",
            _ => "passed",
        };
        assert_eq!(check["status"], expected, "{check:#}");
    }

    let clean = &result["clean"];
    assert_eq!(clean["alarms"], 0, "{clean:#}");
    let faults = list(&clean["faults"]);
    assert!(faults.contains(&"out-of-memory".into()), "{faults:?}");
    assert_eq!(list(&clean["workloads"]).len(), 2);
    // Rule 5 has runs of its own. All others have something to check in every run.
    let work = number(&clean["seeds"]);
    let replays = number(&clean["runs"]) - work;
    assert!(replays >= 200, "{replays}");
    let coverage = list(&clean["coverage"]);
    assert_eq!(coverage.len(), 5);
    for rule in coverage {
        let expected = if rule["rule"] == "bounded-work" {
            work
        } else {
            replays
        };
        assert_eq!(rule["runs_checked"], expected, "{rule}");
    }

    let (all_seeds, in_the_readme) = found_in_the_readme();
    let mut found = Vec::new();
    let mut rare = Vec::new();
    for bug in list(&result["bugs"]) {
        let (caught, seeds) = (number(&bug["caught"]), number(&bug["seeds"]));
        eprintln!("{}: {caught} of {seeds} seeds", bug["name"]);
        assert!(caught > 0 && bug["stopped"] == 0, "{bug:#}");
        assert_eq!(seeds, all_seeds, "the seeds of the table in the README");
        found.push((bug["name"].as_str().unwrap().to_owned(), caught));
        if caught * 100 < seeds * 80 {
            rare.push(bug["name"].clone());
        }
    }
    assert_eq!(rare, RARE);
    assert_eq!(found, in_the_readme, "the table in the README");
}

/// Handing work to a queue can be slow in a real driver. So somebody gives the lock back
/// meanwhile, in a copy of the cache. But the value of the fence is already noted. A maintenance
/// step that comes in between signals it, as it makes good for signals that are missing. Then
/// the fence says that work is done which the queue has not even got.
const PLANTED: [(&str, &str); 2] = [
    (
        "void TextureCache::submit(List list) {\n    std::lock_guard<Mutex> lock(mutex_);",
        "void TextureCache::submit(List list) {\n    std::unique_lock<Mutex> lock(mutex_);",
    ),
    (
        "    sent = sent && persist([&] { return gpu_.submit(queue, work); });\n",
        "    lock.unlock();\n    \
         sent = sent && persist([&] { return gpu_.submit(queue, work); });\n    \
         lock.lock();\n",
    ),
];

#[test]
fn explore_finds_a_mistake_that_depends_on_the_order() {
    let Some(vma) = vma() else {
        return;
    };
    let cache = root().join("examples/attach-vma/src/cache.cpp");
    let mut source = std::fs::read_to_string(&cache)
        .unwrap()
        .replace("\r\n", "\n");
    for (right, wrong) in PLANTED {
        assert_eq!(source.matches(right).count(), 1, "{right}");
        source = source.replace(right, wrong);
    }
    let copy = scratch("planted").join("cache.cpp");
    std::fs::write(&copy, source).unwrap();
    // One compiler will do: the sources differ from the others in these lines only.
    let Some(compiler) = compilers().first().copied() else {
        return;
    };
    let program = build(compiler, vma, "planted", copy);
    let run = |args: &[&str]| {
        let output = Command::new(&program).args(args).output().unwrap();
        (output.status.code(), text(&output))
    };
    for seed in ["1", "2", "3"] {
        let (status, said) = run(&["replay", "--size", "short", "--seed", seed]);
        assert_eq!(status, Some(0), "a replay cannot find it: {said}");
    }
    let saved = scratch("planted").join("saved.order");
    let saved = saved.to_str().unwrap();
    let limits = ["--runs", "20000", "--seconds", "600", "--save", saved];
    let mut args = vec!["explore", "--workload", "streaming"];
    args.extend(limits);
    let (status, said) = run(&args);
    println!("{said}");
    assert_eq!(status, Some(1), "{said}");
    // The other queue starts too early. If the image had died, it would be freed too early.
    assert!(said.contains("Broken: rule 2, clean-before-read"), "{said}");
    assert!(said.contains("HELD UP before it calls"), "{said}");
    let (status, said) = run(&["explore", "--repeat", saved]);
    assert_eq!(status, Some(1), "{said}");
}
