//! Recordings in text form, judged as they are.

use std::sync::Arc;
use ugv_core::{Observer, play_back};
use ugv_judge::{Judge, JudgeConfig, Rule, Status, Verdict};
use ugv_trace::Recording;

const SMALLEST: &str = r#"{"ugv":1,"contains":["allocations","submissions","fences","shutdown"]}"#;

fn judge(head: &str, records: &[&str]) -> Verdict {
    let text = format!("{head}\n{}\n{{\"type\":\"end\"}}\n", records.join("\n"));
    let recording = Recording::read(text.as_bytes()).expect("a valid recording");
    let judge = Arc::new(Judge::new(JudgeConfig::for_recording(&recording)));
    let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
    play_back(&recording, &observers);
    judge.verdict()
}

fn passed(verdict: &Verdict) -> Vec<Rule> {
    let rules = verdict.rules.iter();
    let rules = rules.filter(|(_, s)| matches!(s, Status::Passed { .. }));
    rules.map(|(rule, _)| *rule).collect()
}

/// The rules that are broken, each with the number of violations.
fn broken(verdict: &Verdict) -> Vec<(Rule, u64)> {
    let rules = verdict.rules.iter();
    let times = |(rule, s): &(Rule, Status)| match s {
        Status::Broken { times } => Some((*rule, *times)),
        _ => None,
    };
    rules.filter_map(times).collect()
}

fn why(verdict: &Verdict, rule: Rule) -> &'static str {
    match verdict.status(rule) {
        Some(Status::Skipped { why }) => why,
        other => panic!("{rule}: {other:?}"),
    }
}

const A: &str = r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":0,"bytes":65536}"#;
const FREE_A: &str = r#"{"type":"slot-freed","resource":1,"heap":0,"offset":0,"bytes":65536}"#;
const B: &str = r#"{"type":"slot-allocated","resource":2,"heap":0,"offset":0,"bytes":65536}"#;
const FREE_B: &str = r#"{"type":"slot-freed","resource":2,"heap":0,"offset":0,"bytes":65536}"#;
const WORK: &str = r#"{"type":"submitted","queue":0,"submission":1}"#;
const DONE: &str =
    r#"{"t":5000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":5000}"#;

#[test]
fn the_smallest_useful_recording_checks_rules_1_and_4() {
    let verdict = judge(SMALLEST, &[A, WORK, FREE_A, DONE, B, FREE_B]);
    assert_eq!(verdict.violations, []);
    assert_eq!(
        passed(&verdict),
        [Rule::ReuseAfterFence, Rule::BooksBalance]
    );
    assert!(why(&verdict, Rule::CleanBeforeRead).contains("waits"));
    assert!(why(&verdict, Rule::ReclaimInTime).contains("`lifetimes`"));
}

#[test]
fn the_published_example_is_right() {
    let text = include_str!("../../../docs/format-examples/minimal.jsonl");
    let (head, records) = text.split_once('\n').expect("a first line");
    let records: Vec<&str> = records.lines().filter(|l| !l.contains("\"end\"")).collect();
    let verdict = judge(head, &records);
    assert_eq!(
        passed(&verdict),
        [Rule::ReuseAfterFence, Rule::BooksBalance]
    );
}

#[test]
fn reuse_before_the_fence_breaks_rule_1_only() {
    let verdict = judge(SMALLEST, &[A, WORK, FREE_A, B, DONE, FREE_B]);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let violation = &verdict.violations[0];
    assert_eq!(violation.resource.map(|r| r.0), Some(2));
    assert!(
        violation.message.contains("assumed"),
        "{}",
        violation.message
    );
}

#[test]
fn reuse_of_memory_that_no_work_used_is_fine_if_the_uses_are_known() {
    let head = r#"{"ugv":1,"contains":["allocations","uses","submissions","fences"]}"#;
    let used = r#"{"type":"first-use","id":1,"queue":0,"kind":"view"}"#;
    assert_eq!(broken(&judge(head, &[A, WORK, FREE_A, B])), []);
    let verdict = judge(head, &[A, used, WORK, FREE_A, B]);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert!(!verdict.violations[0].message.contains("assumed"));
}

#[test]
fn overlap_breaks_rule_4_only_and_counts_once() {
    let verdict = judge(SMALLEST, &[A, B, FREE_A, FREE_B]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
}

#[test]
fn freeing_twice_breaks_rule_4_only() {
    let verdict = judge(SMALLEST, &[A, FREE_A, FREE_A]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
}

#[test]
fn a_leak_breaks_rule_4_if_the_recording_has_the_shutdown() {
    let verdict = judge(SMALLEST, &[A]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
    let open = SMALLEST.replace(r#","shutdown""#, "");
    assert_eq!(broken(&judge(&open, &[A])), []);
}

#[test]
fn a_recording_without_fences_or_allocations_says_so() {
    let verdict = judge(
        r#"{"ugv":1,"contains":["allocations","submissions"]}"#,
        &[A, WORK],
    );
    assert!(why(&verdict, Rule::ReuseAfterFence).contains("`fences`"));
    let verdict = judge(r#"{"ugv":1}"#, &[WORK, DONE]);
    for rule in [
        Rule::ReuseAfterFence,
        Rule::ReclaimInTime,
        Rule::BooksBalance,
    ] {
        assert!(why(&verdict, rule).contains("`allocations`"));
    }
}

const RICH: &str = r#"{"ugv":1,"unit_bytes":65536,"alignment":65536,"contains":["allocations","submissions","fences","heaps","lifetimes","shutdown"]}"#;
const HEAP: &str = r#"{"type":"heap-created","heap":0,"bytes":1048576}"#;
const NO_HEAP: &str = r#"{"type":"heap-destroyed","heap":0,"bytes":1048576}"#;
const DEAD: &str = r#"{"type":"resource-ended","resource":1}"#;

#[test]
fn with_lifetimes_rule_3_is_checked() {
    for (time, times) in [(2_000_000_000u64, 0), (2_100_000_000, 1)] {
        let late = FREE_A.replace(r#"{"type""#, &format!(r#"{{"t":{time},"type""#));
        let verdict = judge(RICH, &[HEAP, A, WORK, DEAD, DONE, &late, NO_HEAP]);
        let expected = [(Rule::ReclaimInTime, 1)];
        assert_eq!(broken(&verdict), expected[..times], "{time}");
        if times == 0 {
            assert_eq!(passed(&verdict), [Rule::ReclaimInTime, Rule::BooksBalance]);
        }
    }
}

#[test]
fn with_heaps_slots_have_to_lie_in_one() {
    let verdict = judge(RICH, &[A, FREE_A]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
    let small = HEAP.replace("1048576", "4096");
    let gone = NO_HEAP.replace("1048576", "4096");
    let verdict = judge(RICH, &[&small, A, FREE_A, &gone]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
    let verdict = judge(RICH, &[HEAP, A, NO_HEAP]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
}
