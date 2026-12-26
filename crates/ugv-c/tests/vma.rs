//! Foreign code against the fake GPU: a texture cache on the published VulkanMemoryAllocator.
//!
//! `examples/attach-vma/fetch.sh` downloads the allocator. Without it, this test cannot run, and
//! says so. With `UGV_REQUIRE_VMA=1`, as in CI, that is a failure.

mod common;

use common::{Compiler, Language, Program, compilers, root, scratch, text};
use serde_json::Value;
use std::path::PathBuf;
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

fn build(compiler: Compiler, vma: PathBuf) -> PathBuf {
    let sources = ["adapter", "cache", "fake_vulkan", "vma"];
    let sources = sources.map(|name| root().join(format!("examples/attach-vma/src/{name}.cpp")));
    let mut program = Program::new("attach-vma", Language::Cpp17, &[]);
    program.sources = sources.to_vec();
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
        let program = build(compiler, vma.clone());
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
        // The same decisions, whatever the compiler makes of the code.
        assert_eq!(first.get_or_insert_with(|| result.clone()), &result);
    }
    // CI compares it between the systems.
    if let Some(result) = first {
        let path = scratch("results").join("vma.json");
        std::fs::write(path, format!("{result:#}\n")).unwrap();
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
