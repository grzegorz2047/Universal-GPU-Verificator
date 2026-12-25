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
    play_back(&recording, &observers).expect("few queues");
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

// Pinned resources

const LIFE: &str = r#"{"ugv":1,"contains":["resources","allocations","uses","submissions","fences","lifetimes","shutdown"]}"#;
const USED: &str = r#"{"type":"whole-upload","id":1,"queue":0}"#;
const PIN: &str = r#"{"type":"pinned","id":1}"#;
const UNPIN: &str = r#"{"type":"unpinned","id":1}"#;
const COVER: &str = r#"{"type":"covered","id":1,"by":2}"#;
const GIVE_UP: &str = r#"{"type":"released","id":1}"#;
const ALIVE: &str = r#"{"type":"resource-revived","resource":1}"#;
/// The application goes on.
const NEXT: &str = r#"{"type":"submitted","queue":0,"submission":2}"#;
/// The same resource somewhere else.
const MOVED: &str =
    r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":65536,"bytes":65536}"#;
const FREE_MOVED: &str =
    r#"{"type":"slot-freed","resource":1,"heap":0,"offset":65536,"bytes":65536}"#;

/// How often rule 1 is broken after resource 1 was used and the work is done. No
/// other rule may be.
#[track_caller]
fn after_use(records: &[&str]) -> u64 {
    let all = [&[A, USED, WORK, DONE], records].concat();
    let verdict = judge(LIFE, &all);
    let broken = broken(&verdict);
    assert!(
        broken
            .iter()
            .all(|(rule, _)| *rule == Rule::ReuseAfterFence)
    );
    broken.first().map_or(0, |(_, times)| *times)
}

#[test]
fn freeing_a_pinned_resource_breaks_rule_1_once() {
    assert_eq!(after_use(&[PIN, GIVE_UP, FREE_A, UNPIN]), 1);
    assert_eq!(after_use(&[PIN, FREE_A, NEXT]), 1);
    assert_eq!(after_use(&[PIN, GIVE_UP, UNPIN, FREE_A, NEXT]), 0);
}

#[test]
fn the_violation_tells_when_the_slot_was_freed_not_when_it_became_certain() {
    let late = NEXT.replace(r#"{"type""#, r#"{"t":9000,"type""#);
    let verdict = judge(LIFE, &[A, USED, WORK, DONE, PIN, FREE_A, &late]);
    assert_eq!(verdict.violations[0].at_ns, 5000);
    assert!(verdict.violations[0].message.contains("since 0.005 ms"));
}

#[test]
fn what_is_freed_after_the_last_input_belongs_to_the_shutdown() {
    assert_eq!(after_use(&[PIN, FREE_A]), 0);
    // Fences and maintenance go on while a program ends.
    let fence = r#"{"type":"fence-completed","queue":0,"submission":2,"delay_ns":1}"#;
    let maintenance = r#"{"type":"maintenance"}"#;
    assert_eq!(after_use(&[PIN, NEXT, FREE_A, fence, maintenance]), 0);
}

#[test]
fn a_pin_that_arrives_when_the_resource_is_dead_counts_only_once_the_code_reacts() {
    // The recording cannot tell whether the code had heard of the pin.
    assert_eq!(after_use(&[DEAD, PIN, FREE_A, NEXT]), 0);
    assert_eq!(after_use(&[COVER, PIN, FREE_A, NEXT]), 0);
    assert_eq!(after_use(&[COVER, DEAD, PIN, ALIVE, FREE_A, NEXT]), 1);
    assert_eq!(
        after_use(&[COVER, FREE_A, PIN, MOVED, USED, NEXT, FREE_MOVED, NEXT]),
        1
    );
    // This one came in time.
    assert_eq!(after_use(&[PIN, COVER, DEAD, FREE_A, NEXT]), 1);
    // This one, too, and the other one did not.
    assert_eq!(after_use(&[COVER, PIN, UNCOVER, PIN, FREE_A, NEXT]), 1);
}

const UNCOVER: &str = r#"{"type":"uncovered","id":1,"by":2}"#;

#[test]
fn a_recorded_move_of_a_pinned_resource_is_fine() {
    assert_eq!(
        after_use(&[PIN, MOVED, NEXT, FREE_A, NEXT, UNPIN, FREE_MOVED]),
        0
    );
    assert_eq!(after_use(&[PIN, FREE_A, MOVED, NEXT, UNPIN, FREE_MOVED]), 0);
}

#[test]
fn pins_need_the_content_resources() {
    let head = LIFE.replace(r#""resources","#, "");
    let verdict = judge(&head, &[A, USED, WORK, DONE, PIN, FREE_A, NEXT]);
    assert_eq!(broken(&verdict), []);
    assert_eq!(passed(&verdict), [Rule::BooksBalance]);
}

#[test]
fn a_pinned_resource_that_stays_counts_as_a_check_of_rule_1() {
    let records = [A, USED, WORK, DONE, PIN, GIVE_UP, UNPIN, FREE_A];
    let verdict = judge(LIFE, &records);
    let checked = Some(Status::Passed { checks: 1 });
    assert_eq!(verdict.status(Rule::ReuseAfterFence), checked.as_ref());
    let without: Vec<&str> = records.into_iter().filter(|r| *r != PIN).collect();
    why(&judge(LIFE, &without), Rule::ReuseAfterFence);
}

#[test]
fn rule_3_waits_for_the_end_of_the_pin() {
    let at = |ms: u64, record: &str| {
        record.replace(r#"{"type""#, &format!(r#"{{"t":{},"type""#, ms * 1_000_000))
    };
    for (freed, times) in [(6_900, 0), (7_100, 1)] {
        let (unpin, free) = (at(5_000, UNPIN), at(freed, FREE_A));
        let verdict = judge(
            LIFE,
            &[A, USED, WORK, DONE, PIN, GIVE_UP, DEAD, &unpin, &free],
        );
        let expected = [(Rule::ReclaimInTime, 1)];
        assert_eq!(broken(&verdict), expected[..times]);
    }
}

#[test]
fn a_covered_or_released_resource_that_is_used_again_can_be_pinned() {
    for gone in [COVER, GIVE_UP] {
        assert_eq!(after_use(&[gone, USED, PIN, FREE_A, NEXT]), 1);
        assert_eq!(after_use(&[gone, DEAD, ALIVE, PIN, FREE_A, NEXT]), 1);
        // The use is recorded, but the code may not have reacted yet.
        assert_eq!(after_use(&[gone, DEAD, USED, PIN, FREE_A, NEXT]), 0);
        // It got a new slot after it had lost the first one.
        let again = [gone, DEAD, FREE_A, MOVED, USED, NEXT, PIN, FREE_MOVED, NEXT];
        assert_eq!(after_use(&again), 1);
    }
}

#[test]
fn a_move_may_be_interrupted_by_other_inputs() {
    let other = r#"{"type":"resource-created","id":5,"desc":{"bytes":65536}}"#;
    let end = [UNPIN, FREE_MOVED, NEXT];
    let moved = |between: &[&str]| after_use(&[&[PIN, FREE_A], between, &end].concat());
    assert_eq!(moved(&[NEXT, other, MOVED]), 0);
    // The application came back to it while it had no memory.
    for back in [USED, COVER, GIVE_UP, UNPIN, PIN] {
        assert_eq!(moved(&[back, MOVED]), 1, "{back}");
    }
}

#[test]
fn a_loss_that_nothing_explains_is_counted_at_the_end() {
    // Often enough to go beyond the violations that are listed.
    let mut records = Vec::new();
    for id in 10..30 {
        let offset = id * 65536;
        let slot = |what| {
            format!(
                r#"{{"type":"{what}","resource":{id},"heap":1,"offset":{offset},"bytes":65536}}"#
            )
        };
        records.push(slot("slot-allocated"));
        records.push(USED.replace(r#""id":1"#, &format!(r#""id":{id}"#)));
        records.push(NEXT.to_owned());
        records.push(PIN.replace(r#""id":1"#, &format!(r#""id":{id}"#)));
        records.push(slot("slot-freed"));
    }
    records.push(NEXT.to_owned());
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    let verdict = judge(LIFE, &records);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 20)]);
    let resources = verdict.violations.iter().map(|v| v.resource.map(|r| r.0));
    assert!(resources.eq((10..20).map(Some)));
}
