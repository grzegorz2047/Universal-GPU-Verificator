//! Recordings in text form, judged as they are.

use std::sync::Arc;
use ugv_core::{MemoryNow, Misnamed, Observer, play_back};
use ugv_judge::{Judge, JudgeConfig, Rule, Status, Verdict};
use ugv_trace::Recording;

const SMALLEST: &str = r#"{"ugv":1,"contains":["allocations","submissions","fences","shutdown"]}"#;

fn judge(head: &str, records: &[&str]) -> Verdict {
    judge_with_end(head, records, r#"{"type":"end"}"#)
}

fn judge_with_end(head: &str, records: &[&str], end: &str) -> Verdict {
    let text = format!("{head}\n{}\n{end}\n", records.join("\n"));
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

const RICH: &str = r#"{"ugv":1,"unit_bytes":65536,"alignment":65536,"contains":["allocations","uses","submissions","fences","heaps","lifetimes","shutdown"]}"#;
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

/// The same record at a time in milliseconds.
fn at(ms: u64, record: &str) -> String {
    let time = format!(r#"{{"t":{},"type""#, ms * 1_000_000);
    record.replace(r#"{"type""#, &time)
}

// Uses that are recorded before the submission

const THROWN_AWAY: &str = r#"{"type":"discarded","queue":0}"#;

/// The resource has got its slot in the given place.
const IN_A: &str = r#"{"type":"slot-used","resource":1,"queue":0,"heap":0,"offset":0}"#;
const IN_MOVED: &str = r#"{"type":"slot-used","resource":1,"queue":0,"heap":0,"offset":65536}"#;

/// The same record about a command list, if it has a field for that.
fn in_list(number: u64, record: &str) -> String {
    let kinds = [
        "first-use",
        "whole-upload",
        "submitted",
        "discarded",
        "slot-used",
    ];
    if kinds.iter().any(|kind| record.contains(kind)) {
        record.replace('}', &format!(r#","list":{number}}}"#))
    } else {
        record.to_owned()
    }
}

/// Everything in command list 1.
fn listed(records: &[&str]) -> Vec<String> {
    records.iter().map(|r| in_list(1, r)).collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Found {
    Nothing,
    /// This often.
    Broken(u64),
    /// This often, and with this field in the message.
    Open(u64, &'static str),
}
use Found::{Broken, Nothing, Open};

/// What becomes of `rule`. All others must be kept, without open cases.
#[track_caller]
fn found(rule: Rule, records: &[&str]) -> Found {
    let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), records);
    let broken = broken(&verdict);
    let others = broken.iter().chain(&verdict.open).any(|(r, _)| *r != rule);
    assert!(!others, "{verdict:#?}");
    if let Some((_, times)) = broken.first() {
        assert_eq!(verdict.open, [], "{verdict:#?}");
        return Broken(*times);
    }
    let Some((_, times)) = verdict.open.first() else {
        assert_eq!(verdict.open_cases, []);
        return Nothing;
    };
    let message = &verdict.open_cases[0].message;
    assert!(message.contains("Not certain"), "{message}");
    let fields = [
        "`slot-used`",
        "`list`",
        "an id for each",
        "up to its end",
        "`fence-completed`",
    ];
    let field = fields.into_iter().find(|field| message.contains(field));
    Open(*times, field.expect("a remedy"))
}

/// How often rule 1 is broken if all work is in command list 1. No other rule may be, and
/// nothing may be open.
#[track_caller]
fn reuse(records: &[&str]) -> u64 {
    match reuse_or_open(records) {
        Nothing => 0,
        Broken(times) => times,
        open => panic!("{open:?}"),
    }
}

/// The same, but something may be open.
#[track_caller]
fn reuse_or_open(records: &[&str]) -> Found {
    let records = listed(records);
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    found(Rule::ReuseAfterFence, &records)
}

/// The same without command lists.
#[track_caller]
fn without_lists(records: &[&str]) -> Found {
    found(Rule::ReuseAfterFence, records)
}

const BY_LIST: Found = Open(1, "`list`");
const BY_SLOT: Found = Open(1, "`slot-used`");

#[test]
fn a_use_counts_from_when_it_is_recorded_not_from_the_submission() {
    assert_eq!(reuse(&[A, USED, FREE_A, WORK, B, DONE]), 1);
    assert_eq!(reuse(&[A, USED, FREE_A, B, WORK, DONE]), 1);
    assert_eq!(reuse(&[A, USED, FREE_A, WORK, DONE, B]), 0);
    // The use was recorded before there was any memory.
    assert_eq!(reuse(&[USED, A, FREE_A, WORK, B, DONE]), 1);
    assert_eq!(reuse(&[USED, A, FREE_A, B, WORK, DONE]), 1);
}

#[test]
fn without_lists_a_use_whose_slot_was_freed_before_the_submission_is_open() {
    // Perhaps it was thrown away first, and something else was submitted.
    assert_eq!(without_lists(&[A, USED, FREE_A, WORK, B, DONE]), BY_LIST);
    assert_eq!(without_lists(&[A, USED, FREE_A, B, WORK, DONE]), BY_LIST);
    assert_eq!(without_lists(&[USED, A, FREE_A, B, WORK, DONE]), BY_LIST);
    assert_eq!(without_lists(&[A, USED, FREE_A, WORK, DONE, B]), Nothing);
    // If it was still there, nothing else makes sense.
    let reused = [A, USED, WORK, FREE_A, B, DONE];
    assert_eq!(without_lists(&reused), Broken(1));
    // A name for the slot does not tell what was submitted.
    let named = [A, USED, IN_A, FREE_A, B, WORK, DONE];
    assert_eq!(without_lists(&named), BY_LIST);
    assert_eq!(reuse(&named), 1);
}

#[test]
fn memory_that_was_given_away_before_the_submission_is_reported_with_both_resources() {
    let life = LIFE.replace(r#","shutdown""#, "");
    let records = listed(&[A, USED, USED, FREE_A, B, WORK, DONE, NEXT]);
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    // The list is submitted twice, but that is one mistake.
    let verdict = judge(&life, &records);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let violation = &verdict.violations[0];
    assert_eq!(violation.resource.map(|r| r.0), Some(1));
    let message = &violation.message;
    assert!(message.contains("r2 has got the memory"), "{message}");
}

#[test]
fn a_use_that_is_never_submitted_means_nothing() {
    assert_eq!(reuse(&[A, USED, FREE_A, B]), 0);
    assert_eq!(reuse(&[A, USED, FREE_A, B, THROWN_AWAY, WORK]), 0);
    assert_eq!(reuse(&[A, USED, THROWN_AWAY, FREE_A, WORK, B]), 0);
    // What is recorded after that counts again.
    assert_eq!(reuse(&[A, USED, THROWN_AWAY, USED, FREE_A, WORK, B]), 1);
    // Another queue has nothing to do with it.
    let other = THROWN_AWAY.replace(r#""queue":0"#, r#""queue":1"#);
    assert_eq!(reuse(&[A, USED, &other, FREE_A, WORK, B]), 1);
}

#[test]
fn without_lists_it_is_open_what_was_thrown_away() {
    let thrown_away = [A, USED, THROWN_AWAY, WORK, FREE_A, B, DONE];
    assert_eq!(without_lists(&thrown_away), BY_LIST);
    assert_eq!(reuse(&thrown_away), 0);
    let before = [A, USED, THROWN_AWAY, FREE_A, B, WORK, DONE];
    assert_eq!(without_lists(&before), BY_LIST);
    // Nothing is submitted after it, or only later work.
    let last = [A, USED, THROWN_AWAY, FREE_A, B];
    assert_eq!(without_lists(&last), Nothing);
    let later = [A, USED, THROWN_AWAY, NEXT, DONE, WORK, FREE_A, B];
    assert_eq!(without_lists(&later), BY_LIST);
    // What is recorded after that is certain.
    let again = [A, USED, THROWN_AWAY, USED, WORK, FREE_A, B, DONE];
    assert_eq!(without_lists(&again), Broken(1));
}

#[test]
fn a_use_on_two_queues_waits_for_both() {
    let on_1 = |record: &str| record.replace(r#""queue":0"#, r#""queue":1"#);
    let (used, work, done) = (on_1(USED), on_1(WORK), on_1(DONE));
    let records = [A, USED, &used, FREE_A, WORK, DONE, B, &work, &done];
    assert_eq!(reuse(&records), 1);
    assert_eq!(without_lists(&records), BY_LIST);
    let records = [A, USED, &used, FREE_A, WORK, DONE, &work, &done, B];
    assert_eq!(reuse(&records), 0);
}

#[test]
fn after_a_move_it_is_open_which_slot_recorded_work_uses() {
    for records in [
        [A, USED, MOVED, FREE_A, WORK, B],
        [A, USED, FREE_A, MOVED, WORK, B],
        [A, USED, MOVED, FREE_A, B, WORK],
    ] {
        assert_eq!(reuse_or_open(&records), BY_SLOT, "{records:?}");
        assert_eq!(without_lists(&records), BY_SLOT, "{records:?}");
        // The work was changed.
        assert_eq!(reuse(&[&records[..], &[IN_MOVED]].concat()), 0);
        // It was not.
        let mut named = records.to_vec();
        named.insert(2, IN_A);
        assert_eq!(reuse(&named), 1, "{records:?}");
    }
    assert_eq!(reuse(&[A, MOVED, USED, FREE_A, WORK, B]), 0);
    // The new slot is freed too early, or the old one goes.
    let b_moved = MOVED.replace(r#""resource":1"#, r#""resource":2"#);
    let start = [A, USED, IN_A, MOVED, IN_MOVED, FREE_A, B, WORK];
    assert_eq!(reuse(&start), 0);
    let end = [FREE_MOVED, &b_moved, DONE];
    assert_eq!(reuse(&[&start[..], &end].concat()), 1);
}

#[test]
fn a_use_of_a_resource_that_looked_given_up_is_open() {
    for given_up in [DEAD, COVER, GIVE_UP] {
        let moved = [A, given_up, USED, FREE_A, MOVED, WORK, B];
        assert_eq!(reuse_or_open(&moved), BY_SLOT, "{given_up}");
        assert_eq!(reuse(&[&moved[..], &[IN_MOVED]].concat()), 0);
        // Even without another slot. The code may have left the work out.
        let reused = [A, given_up, USED, FREE_A, WORK, B];
        assert_eq!(reuse_or_open(&reused), BY_SLOT, "{given_up}");
        let named = [A, given_up, USED, IN_A, FREE_A, WORK, B];
        assert_eq!(reuse(&named), 1, "{given_up}");
        // It has revived the resource, so it knew.
        let revived = [A, given_up, USED, ALIVE, FREE_A, WORK, B];
        assert_eq!(reuse(&revived), 1, "{given_up}");
    }
    let back = [A, COVER, UNCOVER, USED, FREE_A, WORK, B];
    assert_eq!(reuse(&back), 1);
    // After the first submission, the code has heard that it is wanted.
    let twice = [A, COVER, USED, WORK, DONE, USED, NEXT, FREE_A, B];
    assert_eq!(reuse(&twice), 1);
}

#[test]
fn the_same_memory_for_the_same_resource_is_still_in_use_by_the_recorded_work() {
    let start = [A, USED, IN_A, FREE_A, A, WORK];
    assert_eq!(reuse(&[&start[..], &[DONE, FREE_A, B]].concat()), 0);
    assert_eq!(reuse(&[&start[..], &[FREE_A, B]].concat()), 1);
    // So it cannot be reclaimed yet.
    let late = at(5_000, r#"{"type":"maintenance"}"#);
    let records = listed(&[&start[..], &[DEAD, &late]].concat());
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    assert_eq!(rules(&records), []);
}

#[test]
fn a_use_of_a_new_resource_with_an_old_id_waits_for_its_own_slot() {
    let new = r#"{"type":"resource-created","id":1,"desc":{"bytes":65536}}"#;
    assert_eq!(reuse(&[new, A, GIVE_UP, new, USED, FREE_A, B, WORK]), 0);
    assert_eq!(reuse(&[A, new, USED, FREE_A, B, WORK]), 1);
}

#[test]
fn rule_3_does_not_count_the_time_in_which_recorded_work_still_uses_the_resource() {
    let judged = |records: &[&str]| broken(&judge(&LIFE.replace(r#","shutdown""#, ""), records));
    let late = [(Rule::ReclaimInTime, 1)];
    let maintenance = r#"{"type":"maintenance"}"#;
    let (three, four, six) = (at(3_000, WORK), at(4_000, FREE_A), at(6_100, FREE_A));
    let done = at(
        3_000,
        r#"{"type":"fence-completed","queue":0,"submission":1,"delay_ns":1}"#,
    );
    assert_eq!(judged(&[A, USED, DEAD, &three, &done, &four]), []);
    assert_eq!(judged(&[A, USED, DEAD, &three, &done, &six]), late);
    // At the end of a recording.
    let end = at(9_000, maintenance);
    assert_eq!(judged(&[A, USED, DEAD, &end]), []);
    // Thrown away after three seconds.
    let away = at(3_000, THROWN_AWAY);
    assert_eq!(judged(&[A, USED, DEAD, &away, &four]), []);
    assert_eq!(judged(&[A, USED, DEAD, &away, &six]), late);
}

#[test]
fn a_dead_slot_may_stay_while_it_is_zeroed() {
    const ZEROED: &str = r#"{"type":"zeroing-issued","queue":0,"heap":0,"offset":0,"bytes":65536}"#;
    let used = in_list(1, USED);
    let named = in_list(1, IN_A);
    let thrown_away = in_list(1, THROWN_AWAY);
    let other = in_list(2, WORK);
    let done = DONE.replace("5000,", "3900000000,");
    let rule_3 = |start: &[&str], end: &[&str]| {
        let work = [&used, &named, DEAD, &thrown_away];
        found(Rule::ReclaimInTime, &[start, &work, end].concat())
    };
    let soon = at(3_903, FREE_A);
    let (almost, too_late) = (at(5_901, FREE_A), at(5_902, FREE_A));
    // The queue is busy after the copy. Free memory can be zeroed, too.
    for start in [[A, ZEROED], [ZEROED, A]] {
        assert_eq!(rule_3(&start, &[&other, &done, &soon]), Nothing);
        assert_eq!(rule_3(&start, &[&other, &done, &too_late]), Broken(1));
    }
    // What was submitted before the copy says nothing about it.
    let before = [A, &other, ZEROED];
    assert_eq!(rule_3(&before, &[&done, &too_late]), Nothing);
    let next = in_list(2, NEXT);
    let next_done = DONE.replace("5000,", "3901000000,");
    let next_done = next_done.replace(r#""submission":1"#, r#""submission":2"#);
    let end = [&next, &done, &next_done, &almost].map(String::as_str);
    assert_eq!(rule_3(&before, &end), Nothing);
    let end = [&next, &done, &next_done, &too_late].map(String::as_str);
    assert_eq!(rule_3(&before, &end), Broken(1));
    // Zeroing on another queue, or of other memory.
    let other_queue = ZEROED.replace(r#""queue":0"#, r#""queue":1"#);
    assert_eq!(rule_3(&[A, &other_queue], &[&other, &done, &soon]), Nothing);
    let elsewhere = ZEROED.replace(r#""offset":0"#, r#""offset":65536"#);
    assert_eq!(rule_3(&[A, &elsewhere], &[&other, &done, &soon]), Broken(1));
}

#[test]
fn without_uses_rule_3_is_skipped() {
    let end = at(9_000, r#"{"type":"maintenance"}"#);
    let head = LIFE.replace(r#""uses","#, "");
    let verdict = judge(&head, &[A, WORK, DONE, DEAD, &end, FREE_A]);
    assert_eq!(broken(&verdict), []);
    assert!(why(&verdict, Rule::ReclaimInTime).contains("`uses`"));
}

#[test]
fn a_new_slot_for_a_dead_resource_may_come_before_the_old_one_is_freed() {
    let life = [A, USED, WORK, DONE, COVER, DEAD];
    let reuse = |records: &[&str]| reuse(&[&life, records].concat());
    let next = at(1, NEXT);
    let b_moved = MOVED.replace(r#""resource":1"#, r#""resource":2"#);
    for tail in [
        [USED, MOVED, IN_MOVED, &next, FREE_A, B],
        [USED, MOVED, IN_MOVED, FREE_A, B, &next],
        [USED, MOVED, IN_MOVED, FREE_A, &next, B],
    ] {
        assert_eq!(reuse(&tail), 0, "{tail:?}");
    }
    // The work uses the new slot.
    assert_eq!(
        reuse(&[USED, MOVED, IN_MOVED, &next, FREE_MOVED, &b_moved]),
        1
    );
    assert_eq!(
        reuse(&[USED, MOVED, IN_MOVED, FREE_MOVED, &b_moved, &next]),
        1
    );
}

const NEW: &str = r#"{"type":"resource-created","id":1,"desc":{"bytes":65536}}"#;

/// `count` frames of 500 ms that use `resource`, starting at `ms`.
fn frames(resource: u64, ms: u64, count: u64) -> Vec<String> {
    let frame = |i: u64| {
        let time = ms + i * 500;
        let submission = i + 10;
        let id = format!(r#""id":{resource},"#);
        let done = format!(
            r#"{{"type":"fence-completed","queue":0,"submission":{submission},"delay_ns":1}}"#
        );
        [
            at(time, &USED.replace(r#""id":1,"#, &id)),
            at(
                time,
                &format!(r#"{{"type":"submitted","queue":0,"submission":{submission}}}"#),
            ),
            at(time, &done),
        ]
    };
    (0..count).flat_map(frame).collect()
}

#[track_caller]
fn rules(records: &[&str]) -> Vec<(Rule, u64)> {
    broken(&judge(&LIFE.replace(r#","shutdown""#, ""), records))
}

#[test]
fn a_leaked_dead_slot_is_found_while_its_resource_is_used_in_another_one() {
    let late = [(Rule::ReclaimInTime, 1)];
    let start = [NEW, A, USED, WORK, DONE, COVER, DEAD, MOVED];
    for resource in [1, 3] {
        let frames = frames(resource, 1, 20);
        let frames: Vec<&str> = frames.iter().map(String::as_str).collect();
        assert_eq!(rules(&[&start, &frames[..]].concat()), late, "{resource}");
    }
}

#[test]
fn a_recorded_use_keeps_the_slot_of_the_old_resource_when_its_id_is_used_again() {
    let maintenance = at(5_000, r#"{"type":"maintenance"}"#);
    let next = at(5_000, NEXT);
    let start = [NEW, A, USED, WORK, DONE];
    let rules = |records: &[&str]| rules(&[&start, records].concat());
    let kept = [USED, GIVE_UP, DEAD, NEW, &maintenance, &next];
    assert_eq!(rules(&kept), []);
    // A use of the new one says nothing about the old slot.
    let leaked = [GIVE_UP, DEAD, NEW, USED, &maintenance, &next];
    assert_eq!(rules(&leaked), [(Rule::ReclaimInTime, 1)]);
}

#[test]
fn a_new_resource_with_the_same_id_is_another_one_for_recorded_work() {
    assert_eq!(reuse(&[NEW, A, USED, GIVE_UP, FREE_A, NEW, A, WORK]), 1);
    assert_eq!(reuse(&[NEW, A, USED, GIVE_UP, FREE_A, WORK, NEW, A]), 1);
    assert_eq!(
        reuse(&[NEW, A, USED, GIVE_UP, FREE_A, WORK, DONE, NEW, A]),
        0
    );
    // The old use does not go to the new slot, although the code may not know of it.
    let start = [NEW, A, COVER, USED, IN_A, GIVE_UP, NEW, FREE_A];
    let b_moved = MOVED.replace(r#""resource":1"#, r#""resource":3"#);
    assert_eq!(reuse(&[&start[..], &[B, MOVED, WORK]].concat()), 1);
    let tail = [MOVED, WORK, FREE_MOVED, &b_moved];
    assert_eq!(reuse(&[&start[..], &tail].concat()), 0);
}

#[test]
fn a_dead_slot_does_not_excuse_the_loss_of_a_living_pinned_one() {
    let next = at(1, NEXT);
    let done = at(
        1,
        r#"{"type":"fence-completed","queue":0,"submission":2,"delay_ns":1}"#,
    );
    let start = [
        NEW, A, USED, WORK, DONE, COVER, DEAD, USED, MOVED, IN_MOVED, &next, &done,
    ];
    let last = r#"{"type":"submitted","queue":0,"submission":3}"#;
    for tail in [
        [PIN, FREE_A, FREE_MOVED, last],
        [FREE_A, PIN, FREE_MOVED, last],
    ] {
        assert_eq!(reuse(&[&start[..], &tail].concat()), 1, "{tail:?}");
    }
    assert_eq!(reuse(&[&start[..], &[PIN, FREE_A, last]].concat()), 0);
}

#[test]
fn after_a_cancelled_move_it_is_open_if_the_old_slot_is_meant() {
    // Perhaps it only stays until older work is done, and the resource gets another one.
    let start = [A, MOVED, FREE_MOVED, USED];
    let early = [&start[..], &[WORK, FREE_A, B]].concat();
    assert_eq!(reuse_or_open(&early), BY_SLOT);
    let named = [&start[..], &[IN_A, WORK, FREE_A, B]].concat();
    assert_eq!(reuse(&named), 1);
    let right = [&start[..], &[WORK, DONE, FREE_A, B]].concat();
    assert_eq!(reuse(&right), 0);
}

#[test]
fn memory_that_comes_back_in_another_size_is_in_use_where_the_work_uses_it() {
    let large = |record: &str| record.replace("65536", "131072");
    // The second half of `large`.
    let b = B.replace(r#""offset":0"#, r#""offset":65536"#);
    let (large_a, free_large) = (large(A), large(FREE_A));
    let shrunk = [&large_a, USED, IN_A, &free_large, A, WORK, &b];
    assert_eq!(reuse(&shrunk), 1);
    let grown = [A, USED, IN_A, FREE_A, &large_a, WORK, &free_large];
    assert_eq!(reuse(&[&grown[..], &[&b]].concat()), 0);
    assert_eq!(reuse(&[&grown[..], &[B]].concat()), 1);
    // Work before the use is not forgotten in the rest, either.
    assert_eq!(reuse(&[&large_a, USED, WORK, &free_large, A, &b]), 2);
}

#[test]
fn a_pin_after_a_second_creation_does_not_concern_a_first_one_that_was_not_recorded() {
    let late = at(5_000, r#"{"type":"maintenance"}"#);
    let records = [A, USED, WORK, DONE, GIVE_UP, DEAD, NEW, PIN, &late];
    assert_eq!(rules(&records), [(Rule::ReclaimInTime, 1)]);
}

// Command lists, and what is left open without them

/// The record about resource 2 instead of 1.
fn of_2(record: &str) -> String {
    let record = record.replace(r#""id":1"#, r#""id":2"#);
    let record = record.replace(r#""resource":1"#, r#""resource":2"#);
    record.replace(r#""by":2"#, r#""by":3"#)
}

/// A slot of resource 3 in the place of another one.
fn for_3(record: &str) -> String {
    let record = record.replace(r#""resource":1"#, r#""resource":3"#);
    record.replace(r#""resource":2"#, r#""resource":3"#)
}

/// Judged as it is, for rule 1.
#[track_caller]
fn as_it_is(records: &[&str]) -> Found {
    found(Rule::ReuseAfterFence, records)
}

#[test]
fn two_open_lists_of_which_one_is_thrown_away_need_numbers() {
    // Resource 2 is in the other place.
    let (a2, free_2) = (of_2(MOVED), of_2(FREE_MOVED));
    let used_2 = of_2(USED);
    let away = [&a2, A, USED, &used_2];
    // List 1 with resource 1 was thrown away, and list 2 is submitted.
    let (use_1, use_2) = (in_list(1, USED), in_list(2, &used_2));
    let (reset_1, work_2) = (in_list(1, THROWN_AWAY), in_list(2, WORK));
    let named = [&a2, A, &use_1, &use_2, &reset_1];
    for discarded in [false, true] {
        let reset: &[&str] = if discarded { &[THROWN_AWAY] } else { &[] };
        let with = |tail: &[&str]| as_it_is(&[&away[..], reset, tail].concat());
        // The memory of list 1 is free, and somebody else gets it.
        assert_eq!(with(&[FREE_A, &for_3(A), WORK, DONE]), BY_LIST);
        // The memory of list 2 is not.
        let b = for_3(MOVED);
        assert_eq!(with(&[&free_2, &b, WORK, DONE]), BY_LIST);
        let late = with(&[WORK, &free_2, &b, DONE]);
        assert_eq!(late, if discarded { BY_LIST } else { Broken(1) });
    }
    let with = |tail: &[&str]| as_it_is(&[&named[..], tail].concat());
    assert_eq!(with(&[FREE_A, &for_3(A), &work_2, DONE]), Nothing);
    assert_eq!(with(&[&free_2, &for_3(MOVED), &work_2, DONE]), Broken(1));
    assert_eq!(with(&[&work_2, &free_2, &for_3(MOVED), DONE]), Broken(1));
}

#[test]
fn a_use_that_was_dropped_for_lack_of_memory_is_open() {
    let refused = r#"{"type":"out-of-memory","requested_bytes":65536}"#;
    let (first, second) = (in_list(1, USED), in_list(2, USED));
    let (work_1, work_2) = (in_list(1, WORK), in_list(2, NEXT));
    let done_2 = DONE.replace(r#""submission":1"#, r#""submission":2"#);
    // List 2 has got the memory, and its work is over. That of list 1 is still running.
    let start = [&first, refused, &second, A, &work_2, &work_1];
    let name = |list| in_list(list, IN_A);
    let end = [&done_2, FREE_A, B, DONE];
    // The queue works in order, so the fence of the first submission is not enough.
    let on_1 = |record: &str| record.replace(r#""queue":0"#, r#""queue":1"#);
    let start = start.map(|r| {
        if r.contains(r#""list":1"#) {
            on_1(r)
        } else {
            r.to_owned()
        }
    });
    let mut records: Vec<&str> = start.iter().map(String::as_str).collect();
    let in_2 = name(2);
    records.push(&in_2);
    let done_1 = on_1(DONE);
    let end = [end[0], end[1], end[2], &done_1];
    assert_eq!(as_it_is(&[&records[..], &end].concat()), BY_SLOT);
    // It was not dropped.
    let in_1 = on_1(&name(1));
    let both = [&records[..], &[&in_1], &end].concat();
    assert_eq!(as_it_is(&both), Broken(1));
    // Freed while the list with the memory runs.
    let early = [&records[..], &[FREE_A, B, &done_2, &done_1]].concat();
    assert_eq!(as_it_is(&early), Broken(1));
}

#[test]
fn memory_that_comes_after_the_submission_is_open_unless_it_is_named() {
    let early = [USED, WORK, A, FREE_A, B, DONE];
    assert_eq!(without_lists(&early), BY_SLOT);
    assert_eq!(reuse_or_open(&early), BY_SLOT);
    let named = [USED, WORK, A, IN_A, FREE_A, B, DONE];
    assert_eq!(without_lists(&named), Broken(1));
    assert_eq!(reuse(&named), 1);
    let right = [USED, WORK, A, DONE, FREE_A, B];
    assert_eq!(without_lists(&right), Nothing);
    // A long job. The dead memory has to stay for it.
    let late = DONE.replace("5000,", "5000000000,");
    let free = at(5_001, FREE_A);
    let long = [USED, WORK, A, DEAD, &late, &free];
    let rule_3 = |records: &[&str]| found(Rule::ReclaimInTime, records);
    assert_eq!(rule_3(&long), BY_SLOT);
    let named = [USED, WORK, A, IN_A, DEAD, &late, &free];
    assert_eq!(rule_3(&named), Nothing);
    // Not even the work explains this.
    let free = at(7_100, FREE_A);
    assert_eq!(rule_3(&[USED, WORK, A, DEAD, &late, &free]), Broken(1));
}

#[test]
fn a_program_may_look_for_all_memory_at_the_submission() {
    // The resource had a slot when the use was recorded, but the program did not tie it to
    // the work.
    let start = [A, USED, FREE_A, B, WORK];
    let refused = r#"{"type":"out-of-memory","requested_bytes":65536}"#;
    assert_eq!(reuse(&start), 1);
    let moved = [&start[..], &[MOVED]].concat();
    assert_eq!(reuse_or_open(&moved), BY_SLOT);
    let dropped = [&start[..], &[refused]].concat();
    assert_eq!(reuse_or_open(&dropped), BY_SLOT);
    // It gets the new slot for something else.
    let later = [&start[..], &[USED, MOVED]].concat();
    assert_eq!(reuse(&later), 1);
    // And with a name, it is certain again.
    assert_eq!(reuse(&[&moved[..], &[IN_MOVED]].concat()), 0);
    let named = [A, USED, IN_A, FREE_A, B, WORK, MOVED];
    assert_eq!(reuse(&named), 1);
}

#[test]
fn memory_that_comes_after_another_submission_can_have_another_reason() {
    let used = in_list(1, USED);
    let (work_1, other) = (in_list(1, WORK), in_list(2, NEXT));
    let on_1 = other.replace(r#""queue":0"#, r#""queue":1"#);
    let early = [&used, &on_1, A, &work_1, FREE_A, B];
    assert_eq!(as_it_is(&early), BY_SLOT);
    let early = [&used, A, &on_1, &work_1, FREE_A, B];
    assert_eq!(as_it_is(&early), Broken(1));
}

#[test]
fn a_list_that_is_submitted_again_uses_the_same_memory_again() {
    let done_2 = DONE.replace(r#""submission":1"#, r#""submission":2"#);
    let start = [A, USED, WORK, DONE];
    let again = |records: &[&str]| reuse(&[&start[..], records].concat());
    // It was given away in between, or right after that.
    assert_eq!(again(&[FREE_A, B, NEXT]), 1);
    assert_eq!(again(&[FREE_A, NEXT, B]), 1);
    assert_eq!(again(&[NEXT, FREE_A, B]), 1);
    assert_eq!(again(&[NEXT, &done_2, FREE_A, B]), 0);
    // A list that was reset does not come back.
    assert_eq!(again(&[THROWN_AWAY, FREE_A, B, NEXT]), 0);
    // Resetting it does not touch the work that runs.
    assert_eq!(again(&[NEXT, THROWN_AWAY, FREE_A, B]), 1);
    // It has changed slots in between.
    assert_eq!(again(&[IN_A, MOVED, IN_MOVED, FREE_A, B, NEXT]), 0);
}

#[test]
fn a_submitted_list_does_not_hold_memory_until_it_is_submitted_again() {
    let rule_3 = |records: &[&str]| {
        let records = listed(records);
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        found(Rule::ReclaimInTime, &records)
    };
    let maintenance = r#"{"type":"maintenance"}"#;
    let (three, end) = (at(3_000, NEXT), at(4_000, maintenance));
    assert_eq!(rule_3(&[A, USED, WORK, DONE, DEAD, &end]), Broken(1));
    assert_eq!(rule_3(&[A, USED, IN_A, WORK, DONE, DEAD, &end]), Broken(1));
    assert_eq!(rule_3(&[A, USED, DEAD, &three, &end]), Nothing);
}

#[test]
fn several_lists_can_be_one_submission() {
    let (first, second) = (in_list(1, USED), in_list(2, &of_2(USED)));
    let (work_1, work_2) = (in_list(1, WORK), in_list(2, WORK));
    let (a2, free_2) = (of_2(MOVED), of_2(FREE_MOVED));
    let start = [A, &a2, &first, &second, &work_1, &work_2];
    let end = |records: &[&str]| as_it_is(&[&start[..], records].concat());
    let (new, new_2) = (for_3(A), for_3(MOVED));
    assert_eq!(end(&[DONE, FREE_A, &new, &free_2, &new_2]), Nothing);
    assert_eq!(end(&[FREE_A, &new, DONE, &free_2, &new_2]), Broken(1));
    assert_eq!(end(&[&free_2, &new_2, DONE]), Broken(1));
    // One completion for each list. The first one is taken as the end of both.
    assert_eq!(end(&[DONE, DONE, FREE_A, &new, &free_2, &new_2]), Nothing);
    assert_eq!(end(&[DONE, FREE_A, &new, DONE, &free_2, &new_2]), Nothing);
    assert_eq!(end(&[&free_2, &new_2, DONE, DONE]), Broken(1));
    // A fence between the two finishes only the first one.
    let start = [A, &a2, &first, &second, &work_1, DONE, &work_2];
    let end = |records: &[&str]| as_it_is(&[&start[..], records].concat());
    assert_eq!(end(&[FREE_A, &new]), Nothing);
    assert_eq!(end(&[&free_2, &new_2, DONE]), Broken(1));
    assert_eq!(end(&[DONE, &free_2, &new_2]), Nothing);
}

#[test]
fn records_with_and_without_lists_on_one_queue_leave_everything_open() {
    let used = in_list(1, USED);
    let work = in_list(1, WORK);
    let early = [A, &used, &work, FREE_A, B, DONE];
    assert_eq!(as_it_is(&early), Broken(1));
    assert_eq!(as_it_is(&[&early[..], &[NEXT]].concat()), BY_LIST);
    // The use could be in the first submission.
    let before = [A, &used, NEXT, FREE_A, B, &work];
    assert_eq!(as_it_is(&before), BY_LIST);
    // Another queue is not concerned.
    let other = NEXT.replace(r#""queue":0"#, r#""queue":1"#);
    assert_eq!(as_it_is(&[&early[..], &[&other]].concat()), Broken(1));
}

#[test]
fn one_cause_is_one_open_case() {
    // Two uses, two submissions, and the memory is given out twice.
    let records = [A, USED, USED, FREE_A, B, WORK, FREE_B, &for_3(A), NEXT];
    assert_eq!(without_lists(&records), BY_LIST);
    let records = [A, COVER, USED, WORK, NEXT, FREE_A, B, FREE_B, &for_3(A)];
    assert_eq!(reuse_or_open(&records), BY_SLOT);
    // More cases than are listed.
    let mut records = Vec::new();
    for id in 10..30 {
        let id = |record: &str| {
            let record = record.replace(r#""id":1"#, &format!(r#""id":{id}"#));
            let record = record.replace(r#""resource":1"#, &format!(r#""resource":{id}"#));
            record.replace(r#""offset":0"#, &format!(r#""offset":{}"#, id_offset(id)))
        };
        let taken = id(A).replace(r#""resource":"#, r#""resource":100"#);
        records.extend([id(A), id(USED), id(FREE_A), taken, WORK.to_owned()]);
    }
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), &records);
    assert_eq!(verdict.open, [(Rule::ReuseAfterFence, 20)]);
    assert_eq!(verdict.open_cases.len(), 10);
    assert_eq!(broken(&verdict), []);
}

fn id_offset(id: u64) -> u64 {
    id * 65536
}

#[test]
fn an_open_case_is_no_check() {
    let life = LIFE.replace(r#","shutdown""#, "");
    let verdict = judge(&life, &[A, USED, FREE_A, B, WORK]);
    assert_eq!(verdict.open, [(Rule::ReuseAfterFence, 1)]);
    why(&verdict, Rule::ReuseAfterFence);
    let off = judge(
        &life.replace(r#","fences""#, ""),
        &[A, USED, FREE_A, B, WORK],
    );
    assert_eq!(off.open, []);
}

#[test]
fn memory_that_was_given_away_counts_although_the_heap_is_gone() {
    let (created, gone) = (
        r#"{"type":"heap-created","heap":0,"bytes":65536}"#,
        r#"{"type":"heap-destroyed","heap":0,"bytes":65536}"#,
    );
    let records = [created, A, USED, FREE_A, B, FREE_B, gone, WORK];
    assert_eq!(reuse(&records), 1);
}

#[test]
fn work_that_is_submitted_after_its_heap_is_gone_breaks_the_rule() {
    let created = r#"{"type":"heap-created","heap":0,"bytes":65536}"#;
    let gone = r#"{"type":"heap-destroyed","heap":0,"bytes":65536}"#;
    let start = [created, A, USED, IN_A, FREE_A, gone];
    let with = |records: &[&str]| reuse(&[&start[..], records].concat());
    assert_eq!(with(&[WORK]), 1);
    // Another heap with the same number does not help, with or without something in it.
    assert_eq!(with(&[created, WORK, DONE, B]), 1);
    assert_eq!(with(&[created, B, WORK]), 1);
    // One mistake, although it is submitted twice.
    assert_eq!(with(&[WORK, NEXT]), 1);
    assert_eq!(with(&[THROWN_AWAY, WORK]), 0);
    // It is not certain without a list, or if the resource gets another slot.
    assert_eq!(without_lists(&[&start[..], &[WORK]].concat()), BY_LIST);
    let moved = [created, A, USED, FREE_A, gone, created, MOVED, WORK];
    assert_eq!(reuse_or_open(&moved), BY_SLOT);
    assert_eq!(reuse(&[&moved[..], &[IN_MOVED]].concat()), 0);
    // Submitted and finished before.
    let right = [created, A, USED, WORK, DONE, FREE_A, gone];
    assert_eq!(reuse(&right), 0);
}

// Which slot dies, and which one comes back

#[test]
fn a_report_of_a_death_means_the_newest_living_slot() {
    let end = at(4_000, r#"{"type":"maintenance"}"#);
    let rule_3 = |records: &[&str]| found(Rule::ReclaimInTime, records);
    let start = [A, USED, WORK, DONE];
    let with = |records: &[&str]| rule_3(&[&start[..], records].concat());
    // The resource has moved, and only its new slot is dead.
    assert_eq!(with(&[MOVED, DEAD, FREE_MOVED, &end]), Nothing);
    assert_eq!(with(&[MOVED, DEAD, FREE_A, &end]), Broken(1));
    assert_eq!(with(&[MOVED, DEAD, DEAD, FREE_MOVED, &end]), Broken(1));
    // Only the newest one comes back.
    assert_eq!(with(&[DEAD, MOVED, DEAD, ALIVE, FREE_A, &end]), Nothing);
    assert_eq!(with(&[DEAD, MOVED, DEAD, ALIVE, &end]), Broken(1));
}

#[test]
fn a_late_report_of_a_death_is_not_held_against_a_new_resource_with_the_same_id() {
    let end = at(4_000, r#"{"type":"maintenance"}"#);
    let rule_3 = |records: &[&str]| found(Rule::ReclaimInTime, records);
    let start = [NEW, A, USED, WORK, DONE, GIVE_UP, NEW, MOVED, DEAD];
    let with = |records: &[&str]| rule_3(&[&start[..], records].concat());
    assert_eq!(with(&[FREE_A, &end]), Open(1, "an id for each"));
    assert_eq!(with(&[&end, FREE_A]), Open(2, "an id for each"));
    // With a report for each of them, both are dead.
    assert_eq!(with(&[DEAD, FREE_A, &end]), Broken(1));
    assert_eq!(with(&[FREE_A, DEAD, &end]), Broken(1));
    // The new one comes back, so the other one was meant, or not.
    assert_eq!(with(&[ALIVE, FREE_A, &end]), Nothing);
    // There was a report for the old one in time.
    let start = [NEW, A, USED, WORK, DONE, GIVE_UP, DEAD, NEW, MOVED, DEAD];
    let with = |records: &[&str]| rule_3(&[&start[..], records].concat());
    assert_eq!(with(&[FREE_A, &end]), Broken(1));
}

// Pins that count later

#[test]
fn a_pin_counts_once_a_use_after_it_was_submitted() {
    let count = |records: &[&str]| after_use(&[records, &[FREE_A, NEXT]].concat());
    for gone in [COVER, GIVE_UP] {
        assert_eq!(count(&[gone, PIN, USED, NEXT]), 1);
        assert_eq!(count(&[gone, PIN, USED]), 0);
        assert_eq!(count(&[gone, PIN, USED, THROWN_AWAY, NEXT]), 0);
        // Covered again, or dead and not revived.
        assert_eq!(count(&[gone, PIN, USED, COVER, NEXT]), 0);
        assert_eq!(count(&[gone, DEAD, PIN, USED, NEXT]), 0);
        // A use that is older than the end of the resource says nothing.
        assert_eq!(count(&[USED, gone, PIN, NEXT]), 0);
        // Work on another queue.
        let other = NEXT.replace(r#""queue":0"#, r#""queue":1"#);
        assert_eq!(count(&[gone, PIN, USED, &other]), 0);
    }
}

#[test]
fn it_is_open_if_a_pinned_resource_was_perhaps_never_used() {
    let life = [A, COVER, USED, WORK, PIN, FREE_A, NEXT];
    assert_eq!(reuse_or_open(&life), BY_SLOT);
    let named = [A, COVER, USED, IN_A, WORK, PIN, FREE_A, NEXT];
    assert_eq!(reuse(&named), 1);
}

// Recordings that are not whole

#[test]
fn what_is_left_when_a_recording_is_cut_off_is_no_leak() {
    let leak = [(Rule::BooksBalance, 1)];
    let ends = [
        (r#"{"type":"end"}"#, true),
        (r#"{"type":"end","records":1,"dropped":0}"#, true),
        ("", false),
        (r#"{"type":"end","records":1,"dropped":1}"#, false),
    ];
    for (end, whole) in ends {
        let verdict = judge_with_end(SMALLEST, &[A], end);
        assert_eq!(broken(&verdict), leak[..usize::from(whole)], "{end}");
        let verdict = judge_with_end(SMALLEST, &[WORK], end);
        let cut_off = why(&verdict, Rule::BooksBalance).contains("cut off");
        assert_eq!(cut_off, !whole, "{end}");
    }
}

#[test]
fn a_move_that_is_cut_off_is_no_loss_of_a_pinned_resource() {
    let records = [A, USED, WORK, DONE, PIN, FREE_A, NEXT];
    for (end, whole) in [
        (r#"{"type":"end"}"#, true),
        ("", false),
        (r#"{"type":"end","dropped":1}"#, false),
    ] {
        let verdict = judge_with_end(LIFE, &records, end);
        let times = [(Rule::ReuseAfterFence, 1)];
        assert_eq!(broken(&verdict), times[..usize::from(whole)], "{end}");
        assert_eq!(verdict.open, times[..usize::from(!whole)], "{end}");
        // The application came back to it, so the move was over.
        let used = [&records[..], &[USED]].concat();
        assert_eq!(broken(&judge_with_end(LIFE, &used, end)), times, "{end}");
    }
}

// Only what `contains` lists

#[test]
fn heaps_that_are_not_listed_are_not_judged() {
    let small = r#"{"type":"heap-created","heap":0,"bytes":4096}"#;
    let gone = r#"{"type":"heap-destroyed","heap":0,"bytes":8192}"#;
    let records: [&[&str]; 5] = [
        &[small, A, FREE_A],
        &[gone],
        &[small, gone],
        &[HEAP, A, NO_HEAP, FREE_A],
        &[HEAP, A, FREE_A],
    ];
    for records in records {
        assert_eq!(broken(&judge(SMALLEST, records)), [], "{records:?}");
    }
}

#[test]
fn slots_that_are_not_listed_are_not_judged() {
    let head = r#"{"ugv":1,"contains":["heaps","submissions","fences","shutdown"]}"#;
    let records: [&[&str]; 6] = [
        &[HEAP, A, NO_HEAP],
        &[HEAP, A, B, NO_HEAP],
        &[HEAP, FREE_A, NO_HEAP],
        &[HEAP, A, FREE_B, NO_HEAP],
        &[A, HEAP, NO_HEAP],
        &[HEAP, NO_HEAP, A],
    ];
    for records in records {
        let verdict = judge(head, records);
        assert_eq!(broken(&verdict), [], "{records:?}");
        assert_eq!(passed(&verdict), [Rule::BooksBalance]);
    }
    // What is listed still counts.
    assert_eq!(broken(&judge(head, &[HEAP, A])), [(Rule::BooksBalance, 1)]);
}

#[test]
fn sharing_memory_is_said_to_be_unsupported() {
    let verdict = judge(SMALLEST, &[A, B, FREE_A, FREE_B]);
    let message = &verdict.violations[0].message;
    assert!(message.contains("not supported yet"), "{message}");
}

// Whole recordings that were judged wrongly once, each with its neighbours

/// Judges a file as it is.
fn judge_file(text: &str) -> Verdict {
    let (head, records) = text.split_once('\n').expect("a first line");
    let records: Vec<&str> = records.lines().filter(|l| !l.contains("\"end\"")).collect();
    judge(head, &records)
}

/// The number of open cases of each rule. Nothing may be broken.
#[track_caller]
fn only_open(verdict: &Verdict) -> Vec<(Rule, u64)> {
    assert_eq!(verdict.violations, [], "{verdict:#?}");
    verdict.open.clone()
}

const THIRD: &str =
    r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":131072,"bytes":65536}"#;
const FREE_THIRD: &str =
    r#"{"type":"slot-freed","resource":1,"heap":0,"offset":131072,"bytes":65536}"#;

#[test]
fn late_reports_of_two_deaths_are_not_held_against_a_third_resource_with_the_same_id() {
    let verdict = judge_file(include_str!("recordings/id-used-three-times.jsonl"));
    assert_eq!(only_open(&verdict), [(Rule::ReclaimInTime, 1)]);
    let end = at(4_000, r#"{"type":"maintenance"}"#);
    let rule_3 = |records: &[&str]| found(Rule::ReclaimInTime, records);
    let two = [NEW, A, USED, WORK, DONE, GIVE_UP, NEW, MOVED, DEAD];
    let with = |records: &[&str]| rule_3(&[&two[..], records].concat());
    let by_id = |times| Open(times, "an id for each");
    // The third one is freed in time.
    let third = [FREE_A, GIVE_UP, NEW, THIRD, DEAD, FREE_MOVED];
    let then = |records: &[&str]| with(&[&third[..], records].concat());
    assert_eq!(then(&[&end]), by_id(1));
    assert_eq!(then(&[FREE_THIRD, &end]), Nothing);
    // Its own report comes, too, so it is leaked.
    assert_eq!(then(&[DEAD, &end]), Broken(1));
    // Neither of the older ones is freed, and a report is missing.
    assert_eq!(with(&[GIVE_UP, NEW, THIRD, DEAD, &end]), by_id(3));
    assert_eq!(with(&[GIVE_UP, NEW, THIRD, DEAD, DEAD, &end]), Broken(3));
    // The second one has only moved. But it is freed, and perhaps that was reported.
    assert_eq!(with(&[THIRD, FREE_MOVED, DEAD, &end]), by_id(2));
    assert_eq!(with(&[THIRD, FREE_MOVED, DEAD, DEAD, &end]), Broken(2));
}

#[test]
fn a_program_may_look_for_memory_after_it_has_submitted_several_lists() {
    let verdict = judge_file(include_str!("recordings/refused-after-two-lists.jsonl"));
    assert_eq!(only_open(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let refused = r#"{"type":"out-of-memory","requested_bytes":65536}"#;
    let used = in_list(1, USED);
    let (work_1, work_2, work_3) = (in_list(1, WORK), in_list(2, WORK), in_list(3, WORK));
    let start = [A, &used, FREE_A, &for_3(A), &work_1];
    let with = |records: &[&str]| as_it_is(&[&start[..], records].concat());
    assert_eq!(with(&[refused]), BY_SLOT);
    assert_eq!(with(&[&work_2, &work_3, refused]), BY_SLOT);
    assert_eq!(with(&[&work_2, MOVED]), BY_SLOT);
    // Work for another queue, perhaps from another thread.
    let on_1 = in_list(1, NEXT).replace(r#""queue":0"#, r#""queue":1"#);
    assert_eq!(with(&[&on_1, refused]), BY_SLOT);
    // Nothing was refused, or only for the next submission.
    assert_eq!(with(&[&work_2, &work_3]), Broken(1));
    assert_eq!(with(&[&in_list(2, NEXT), refused]), Broken(1));
    // And with a name, it is certain.
    let named = in_list(1, IN_A);
    let named = [
        A,
        &used,
        &named,
        FREE_A,
        &for_3(A),
        &work_1,
        &work_2,
        refused,
    ];
    assert_eq!(as_it_is(&named), Broken(1));
}

const BY_COMPLETION: Found = Open(1, "`fence-completed`");

#[test]
fn two_completions_with_one_number_finish_one_list_after_the_other() {
    let verdict = judge_file(include_str!("recordings/two-lists-two-completions.jsonl"));
    assert_eq!(only_open(&verdict), []);
    let (a2, free_2) = (of_2(MOVED), of_2(FREE_MOVED));
    let (new, new_2) = (for_3(A), for_3(MOVED));
    let (first, second) = (in_list(1, USED), in_list(2, &of_2(USED)));
    let (work_1, work_2) = (in_list(1, WORK), in_list(2, WORK));
    let start = [A, &a2, &first, &second, &work_1, &work_2];
    let with = |records: &[&str]| as_it_is(&[&start[..], records].concat());
    // Memory of the second list between the two.
    assert_eq!(with(&[DONE, &free_2, &new_2, DONE]), BY_COMPLETION);
    assert_eq!(with(&[&free_2, DONE, &new_2, DONE]), BY_COMPLETION);
    assert_eq!(with(&[DONE, FREE_A, &new, &free_2, DONE, &new_2]), Nothing);
    assert_eq!(with(&[FREE_A, &new, DONE, DONE]), Broken(1));
    // One case, also if the memory is given out twice.
    let free_new = for_3(FREE_MOVED);
    let twice = [
        DONE,
        &free_2,
        &new_2,
        &free_new,
        &new_2.replace(":3", ":4"),
        DONE,
    ];
    assert_eq!(with(&twice), BY_COMPLETION);
    // A single completion finishes both.
    assert_eq!(with(&[DONE, FREE_A, &new, &free_2, &new_2]), Nothing);
    assert_eq!(with(&[FREE_A, &new, &free_2, &new_2, DONE]), Broken(2));
    // One too many does no harm.
    assert_eq!(with(&[DONE, DONE, &free_2, &new_2, DONE]), Nothing);
    // The same number again later has nothing to do with it.
    let again = [&work_1[..], DONE, &work_1, DONE];
    let once = [&[DONE, &free_2, &new_2], &again[..]].concat();
    assert_eq!(with(&once), BY_COMPLETION);
    let done_2 = DONE.replace("n\":1", "n\":2");
    let other = [&in_list(3, NEXT)[..], &done_2];
    let once = [&[DONE, &free_2, &new_2], &other[..], &again[..]].concat();
    assert_eq!(with(&once), Nothing);
    // A later submission is finished, and so is everything before it.
    let next = [&in_list(3, NEXT)[..], &DONE.replace("n\":1", "n\":2")];
    let end = [&free_2[..], &new_2, DONE];
    assert_eq!(
        with(&[&[DONE], &next[..], &end].concat()),
        Nothing,
        "{next:?}"
    );
    // If one completion is missing, nobody knows which.
    let third = in_list(3, WORK);
    let three = [&third[..], DONE, DONE, &free_2, &new_2];
    assert_eq!(with(&three), Nothing);
    let three = [&third[..], DONE, &free_2, &new_2, DONE];
    assert_eq!(with(&three), BY_COMPLETION);
}

#[test]
fn rule_3_counts_from_the_completion_of_the_list_that_used_the_memory() {
    let (a2, free_2) = (of_2(MOVED), of_2(FREE_MOVED));
    let (first, second) = (in_list(1, USED), in_list(2, &of_2(USED)));
    let (work_1, work_2) = (in_list(1, WORK), in_list(2, WORK));
    let dead_2 = of_2(DEAD);
    let late = at(3_000, &DONE.replace(r#""t":5000,"#, ""));
    let start = [
        A, &a2, &first, &second, &work_1, &work_2, DONE, DEAD, &dead_2,
    ];
    let rule_3 = |records: &[&str]| found(Rule::ReclaimInTime, &[&start[..], records].concat());
    let (soon, in_time, too_late) = (at(1_000, FREE_A), at(4_900, &free_2), at(5_100, &free_2));
    assert_eq!(rule_3(&[&soon, &late, &in_time]), Nothing);
    assert_eq!(rule_3(&[&soon, &late, &too_late]), Broken(1));
    // The first list was finished long ago.
    let first_late = at(2_500, FREE_A);
    assert_eq!(rule_3(&[&first_late, &late, &in_time]), Broken(1));
    // Without the second completion, the first one is the end of both, or there was no more
    // time for the second one.
    let too_late = at(2_100, &free_2);
    assert_eq!(rule_3(&[&soon, &too_late]), BY_COMPLETION);
    let (next, done_2) = (in_list(3, NEXT), DONE.replace("n\":1", "n\":2"));
    assert_eq!(rule_3(&[&next, &done_2, &soon, &too_late]), Broken(1));
    assert_eq!(rule_3(&[&soon, &too_late, &next, &done_2]), Broken(1));
    // On another queue, it says nothing.
    let on_1 = |record: &str| record.replace(r#""queue":0"#, r#""queue":1"#);
    let other = [&on_1(&next)[..], &on_1(&done_2)];
    let records = [&other[..], &[&soon, &too_late]].concat();
    assert_eq!(rule_3(&records), BY_COMPLETION);
}

#[test]
fn a_pin_counts_once_any_list_with_a_later_use_was_submitted() {
    let verdict = judge_file(include_str!("recordings/pin-and-two-open-lists.jsonl"));
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let start = [A, USED, WORK, DONE].map(|r| in_list(1, r));
    let uses = [COVER, PIN, &in_list(2, USED), &in_list(3, USED)].map(str::to_owned);
    let end = [FREE_A.to_owned(), in_list(4, NEXT)];
    let with = |between: &[&str]| {
        let records = start.iter().chain(&uses).map(String::as_str);
        let records = records.chain(between.iter().copied());
        let records: Vec<&str> = records.chain(end.iter().map(String::as_str)).collect();
        as_it_is(&records)
    };
    let (work_2, work_3) = (in_list(2, NEXT), in_list(3, NEXT));
    let (away_2, away_3) = (in_list(2, THROWN_AWAY), in_list(3, THROWN_AWAY));
    assert_eq!(with(&[&away_2, &work_3]), Broken(1));
    assert_eq!(with(&[&away_3, &work_2]), Broken(1));
    assert_eq!(with(&[&work_2]), Broken(1));
    // The code has never heard of any use.
    assert_eq!(with(&[&away_2, &away_3]), Nothing);
    assert_eq!(with(&[&away_2]), Nothing);
    // It was covered again.
    assert_eq!(with(&[&away_2, COVER, &work_3]), Nothing);
}

/// Records which slot of resource 1 is used, but wrongly.
const WRONG: &str = r#"{"type":"slot-used","resource":1,"queue":0,"heap":0,"offset":256}"#;

#[test]
fn a_name_that_fits_no_slot_leaves_the_use_open() {
    let verdict = judge_file(include_str!("recordings/wrong-slot-named.jsonl"));
    assert_eq!(only_open(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let verdict_of = |records: &[&str]| {
        let records = listed(records);
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        judge(&LIFE.replace(r#","shutdown""#, ""), &records)
    };
    let (new, new_2) = (for_3(A), for_3(MOVED));
    let other_heap = IN_MOVED.replace(r#""heap":0"#, r#""heap":7"#);
    let end = [WORK, FREE_MOVED, &new_2, DONE];
    for wrong in [WRONG, &other_heap] {
        let with = |records: &[&str]| reuse_or_open(&[&[A, MOVED], records, &end].concat());
        assert_eq!(with(&[USED, wrong]), BY_SLOT);
        // Before the use, and after the submission.
        assert_eq!(with(&[wrong, USED]), BY_SLOT);
        let late = [A, MOVED, USED, WORK, wrong, FREE_MOVED, &new_2, DONE];
        assert_eq!(reuse_or_open(&late), BY_SLOT);
        let late = [A, MOVED, USED, WORK, FREE_MOVED, &new_2, wrong, DONE];
        assert_eq!(reuse_or_open(&late), BY_SLOT);
        // The list has the right name, and then its work was changed.
        assert_eq!(with(&[USED, IN_A, wrong]), BY_SLOT);
        assert_eq!(with(&[USED, IN_MOVED, wrong]), BY_SLOT);
        // The first use has a right name. The change after the wrong one can mean both.
        let changed = [A, USED, IN_A, USED, wrong, MOVED, IN_MOVED, WORK];
        let changed = [&changed[..], &[FREE_A, &new, DONE]].concat();
        assert_eq!(reuse_or_open(&changed), BY_SLOT);
        // The right name comes, too.
        assert_eq!(with(&[wrong, USED, IN_MOVED]), Broken(1));
        assert_eq!(with(&[wrong, USED, IN_A]), Nothing);
        assert_eq!(with(&[USED, wrong, IN_MOVED]), Broken(1));
        assert_eq!(with(&[USED, wrong, IN_A]), Nothing);
        // The older slot can be meant, too.
        let older = [A, MOVED, USED, wrong, WORK, FREE_A, &new, DONE];
        assert_eq!(reuse_or_open(&older), BY_SLOT);
        // Nobody gets the memory too early.
        let right = [A, MOVED, USED, wrong, WORK, DONE, FREE_MOVED, &new_2];
        assert_eq!(reuse_or_open(&right), Nothing);
        // Another resource in the same list is as certain as before.
        let on_2 = |record: &str| of_2(record);
        let free_2 = on_2(FREE_A);
        let other = [MOVED, &on_2(A), USED, wrong, &on_2(USED), WORK];
        assert_eq!(
            reuse_or_open(&[&other[..], &[&free_2, &new, DONE]].concat()),
            Broken(1)
        );
        // Each is counted.
        let verdict = verdict_of(&[A, USED, wrong, wrong, WORK, wrong, DONE]);
        assert_eq!(verdict.ignored_names, 3);
        let first = verdict.first_ignored_names[0];
        assert_eq!((first.seq, first.why), (2, Misnamed::NoSlot));
        assert_eq!((first.resource.0, first.queue.0), (1, 0));
        assert_eq!(first.list.map(|list| list.number()), Some(1));
        assert_eq!((first.heap.0, first.offset) == (0, 256), wrong == WRONG);
    }
    let many = [vec![A, USED], vec![WRONG; 30], vec![WORK]].concat();
    let verdict = verdict_of(&many);
    assert_eq!(verdict.ignored_names, 30);
    assert_eq!(verdict.first_ignored_names.len(), 10);
    // A right one is not.
    assert_eq!(verdict_of(&[A, USED, IN_A, WORK]).ignored_names, 0);
}

#[test]
fn a_name_without_the_list_or_for_another_resource_leaves_the_uses_open() {
    let in_1 = |records: &[&str]| -> Vec<String> { listed(records) };
    let judged = |records: &[String]| {
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), &records);
        let found = as_it_is(&records);
        let why: Vec<_> = verdict.first_ignored_names.iter().map(|n| n.why).collect();
        (found, why)
    };
    let new_2 = for_3(MOVED);
    let start = in_1(&[A, MOVED, USED]);
    let end = in_1(&[WORK, FREE_MOVED, &new_2, DONE]);
    let with = |name: &str| judged(&[&start[..], &[name.to_owned()], &end].concat());
    // The program names the older slot, and the field `list` is missing.
    let (found, why) = with(IN_A);
    assert_eq!((found, why), (BY_LIST, vec![Misnamed::NoUse]));
    // Another list, and another queue.
    let (found, why) = with(&in_list(2, IN_A));
    assert_eq!((found, why), (BY_SLOT, vec![Misnamed::NoUse]));
    let on_1 = in_list(1, IN_A).replace(r#""queue":0"#, r#""queue":1"#);
    assert_eq!(with(&on_1).0, BY_SLOT);
    assert_eq!(with(&in_list(1, IN_A)), (Nothing, vec![]));
    // Another resource. Perhaps the slot is right, and perhaps the resource.
    let start = in_1(&[A, &of_2(MOVED), USED, &of_2(USED)]);
    let name = in_list(1, &of_2(IN_A));
    let why = vec![Misnamed::SlotOf(ugv_trace::ResourceId(1))];
    for (free, new) in [(FREE_A, for_3(A)), (&of_2(FREE_MOVED)[..], new_2)] {
        let end = in_1(&[WORK, free, &new, DONE]);
        let records = [&start[..], std::slice::from_ref(&name), &end].concat();
        assert_eq!(judged(&records), (BY_SLOT, why.clone()));
    }
}

#[test]
fn a_name_that_says_nothing_leaves_rule_3_and_pins_open_too() {
    let rule_3 = |records: &[&str]| {
        let records = listed(records);
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        found(Rule::ReclaimInTime, &records)
    };
    // The older slot is dead and waits for the list that perhaps uses it.
    let late = at(3_000, WORK);
    let end = at(6_000, r#"{"type":"maintenance"}"#);
    let start = [A, DEAD, MOVED, USED];
    let with = |records: &[&str]| rule_3(&[&start[..], records].concat());
    let free = at(3_001, FREE_A);
    let done = at(3_000, &DONE.replace(r#""t":5000,"#, ""));
    assert_eq!(with(&[&late, &done, &free]), Broken(1));
    assert_eq!(with(&[WRONG, &late, &done, &free]), BY_SLOT);
    assert_eq!(with(&[IN_A, &late, &done, &free]), Nothing);
    // Nothing explains that it stays after that.
    assert_eq!(with(&[WRONG, &late, &done, &end]), Broken(1));
    // A pinned resource whose slot was perhaps never used.
    let pinned = [A, USED, WRONG, WORK, DONE, PIN, FREE_A, NEXT];
    assert_eq!(reuse_or_open(&pinned), BY_SLOT);
    let pinned = [A, USED, IN_A, WORK, DONE, PIN, FREE_A, NEXT];
    assert_eq!(reuse(&pinned), 1);
}

#[test]
fn a_first_name_after_the_submission_can_mean_the_next_one() {
    let verdict = judge_file(include_str!(
        "recordings/slot-named-after-the-submission.jsonl"
    ));
    assert_eq!(only_open(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let (new, new_2) = (for_3(A), for_3(MOVED));
    // The resource had a slot, so the work that runs can use either.
    let start = [A, USED, WORK, MOVED, IN_MOVED];
    let with = |records: &[&str]| reuse_or_open(&[&start[..], records].concat());
    assert_eq!(with(&[FREE_MOVED, &new_2, DONE]), BY_SLOT);
    assert_eq!(with(&[FREE_A, &new, DONE]), BY_SLOT);
    assert_eq!(with(&[DONE, FREE_A, &new]), Nothing);
    // The next submission uses the new one for certain.
    let next = [DONE, NEXT];
    assert_eq!(
        with(&[&next[..], &[FREE_MOVED, &new_2]].concat()),
        Broken(1)
    );
    assert_eq!(with(&[&next[..], &[FREE_A, &new]].concat()), Nothing);
    // It had none, and got one while the submission was handled.
    let end = [FREE_MOVED, &new_2, DONE];
    let with = |records: &[&str]| reuse_or_open(&[records, &end].concat());
    assert_eq!(with(&[USED, WORK, MOVED, IN_MOVED]), Broken(1));
    let refused = r#"{"type":"out-of-memory","requested_bytes":65536}"#;
    assert_eq!(with(&[USED, WORK, refused, MOVED, IN_MOVED]), Broken(1));
    let freed = [A, USED, FREE_A, WORK, MOVED, IN_MOVED];
    assert_eq!(with(&freed), Broken(1));
    // The name comes much later.
    let other = in_list(2, NEXT);
    let late = [USED, WORK, MOVED, &other, USED, IN_MOVED];
    let late = [&listed(&late[..3])[..], std::slice::from_ref(&other)].concat();
    let late: Vec<&str> = late.iter().map(String::as_str).collect();
    let (named, end) = (in_list(1, IN_MOVED), end.map(str::to_owned));
    let end: Vec<&str> = end.iter().map(String::as_str).collect();
    assert_eq!(
        as_it_is(&[&late[..], &[&named], &end[..]].concat()),
        Broken(1)
    );
    // It got one only after other work was submitted, perhaps for something else.
    let (used, work) = (in_list(1, USED), in_list(1, WORK));
    let records = [&[&used[..], &work, &other, MOVED, &named], &end[..]].concat();
    assert_eq!(as_it_is(&records), BY_SLOT);
    // A slot that existed at the submission is the one.
    assert_eq!(with(&[A, MOVED, USED, WORK, IN_A]), Nothing);
    assert_eq!(with(&[A, MOVED, USED, WORK, IN_MOVED]), Broken(1));
}

/// The submission and the completion of a frame. There is one every 16 ms, and each takes
/// 20 ms.
fn frame(n: u64, numbers: u64) -> (String, String) {
    let number = n % numbers;
    let submitted = format!(
        r#"{{"t":{},"type":"submitted","queue":0,"submission":{number},"list":{}}}"#,
        n * 16_000_000,
        n + 1
    );
    let took = 20_000_000;
    let done = format!(
        r#"{{"t":{},"type":"fence-completed","queue":0,"submission":{number},"delay_ns":{took}}}"#,
        n * 16_000_000 + took
    );
    (submitted, done)
}

#[test]
fn a_submission_number_can_be_used_again() {
    // Every frame uses a slot of its own. It is free again after the frame, or too early.
    let slot = |what: &str, n: u64, resource: u64| {
        format!(
            r#"{{"type":"slot-{what}","resource":{resource},"heap":0,"offset":{},"bytes":65536}}"#,
            n * 65536
        )
    };
    // Always the same number, and the index of the frame modulo 3.
    for numbers in [1, 3] {
        for early in [None, Some(1), Some(2), Some(4)] {
            let mut records = Vec::new();
            let free = |records: &mut Vec<String>, n: u64| {
                records.push(slot("freed", n, n + 1));
                records.push(slot("allocated", n, n + 100));
            };
            for n in 0..6 {
                records.push(slot("allocated", n, n + 1));
                let used = USED.replace(r#""id":1"#, &format!(r#""id":{}"#, n + 1));
                records.push(in_list(n + 1, &used));
            }
            // The next frame is submitted before this one is finished.
            for n in 0..6 {
                records.push(frame(n, numbers).0);
                if early == Some(n) {
                    free(&mut records, n);
                }
                if n > 0 {
                    records.push(frame(n - 1, numbers).1);
                    if early != Some(n - 1) {
                        free(&mut records, n - 1);
                    }
                }
            }
            records.push(frame(5, numbers).1);
            let records: Vec<&str> = records.iter().map(String::as_str).collect();
            let expected = early.map_or(Nothing, |_| Broken(1));
            assert_eq!(as_it_is(&records), expected, "{numbers} {early:?}");
        }
    }
}

#[test]
fn dead_memory_is_an_open_case_if_no_completion_is_certain_to_mean_its_work() {
    // Three lists have the same number, and there are two completions.
    let (work, other) = (in_list(1, WORK), in_list(2, WORK));
    let third = in_list(3, WORK);
    let used = in_list(3, USED);
    let start = [A, &used, &work, &other, &third, DEAD, DONE, DONE];
    let rule_3 = |end: &str| found(Rule::ReclaimInTime, &[&start[..], &[end]].concat());
    assert_eq!(rule_3(&at(1_900, FREE_A)), Nothing);
    assert_eq!(rule_3(&at(2_100, FREE_A)), Open(1, "`fence-completed`"));
}

#[test]
fn a_new_resource_in_one_place_does_not_hide_a_doubt_about_the_slot_before_it() {
    let (use_1, work_1) = (in_list(1, USED), in_list(1, WORK));
    let (use_2, work_2) = (in_list(2, USED), in_list(2, NEXT));
    // The first slot is given away for certain while list 1 uses it, and list 2 was
    // recorded with it, too.
    let start = [A, &use_1, &work_1, &use_2, FREE_A, A, &work_2];
    let (new, dead) = (for_3(A), FREE_A);
    let verdict = |records: &[&str]| {
        let records = [&start[..], records].concat();
        let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), &records);
        (broken(&verdict), verdict.open)
    };
    let rule = Rule::ReuseAfterFence;
    assert_eq!(verdict(&[]), (vec![(rule, 1)], vec![]));
    // The second one is given away, too.
    assert_eq!(verdict(&[dead, &new]), (vec![(rule, 1)], vec![(rule, 1)]));
}

#[test]
fn a_dead_slot_may_stay_while_it_is_not_known_which_one_new_work_will_use() {
    // The use is recorded when the resource is dead, and the slot is only chosen at the
    // submission.
    let (use_1, work_1, in_new) = (in_list(1, USED), in_list(1, WORK), in_list(1, IN_MOVED));
    let (free, new) = (at(2_100, FREE_A), at(2_200, MOVED));
    let (work_1, in_new) = (at(2_200, &work_1), at(2_200, &in_new));
    let done = at(2_300, &DONE.replace(r#""t":5000,"#, ""));
    let rule_3 = |records: &[&str]| found(Rule::ReclaimInTime, records);
    let end = [&free[..], &work_1, &new, &in_new, &done];
    let waits = [&[A, DEAD, &use_1, PIN, UNPIN], &end[..]].concat();
    assert_eq!(rule_3(&waits), Open(1, "`slot-used`"));
    // It has chosen at once.
    let (use_1, moved) = (at(1_000, &use_1), at(1_000, MOVED));
    let in_new = at(1_000, &in_list(1, IN_MOVED));
    let end = [&free[..], &work_1, &done];
    let at_once = [&[A, DEAD, &use_1, &moved, &in_new], &end[..]].concat();
    assert_eq!(rule_3(&at_once), Broken(1));
}

#[test]
fn two_reports_for_one_resource_are_not_held_against_an_older_one_with_its_id() {
    // The first resource was moved and still has a slot. The second one has two slots, and
    // both reports can mean it.
    let start = [
        NEW, A, USED, WORK, DONE, GIVE_UP, NEW, MOVED, DEAD, THIRD, DEAD,
    ];
    let rule_3 = |records: &[&str]| {
        let records = [&start[..], records].concat();
        found(Rule::ReclaimInTime, &records)
    };
    let end = at(3_000, r#"{"type":"maintenance"}"#);
    assert_eq!(
        rule_3(&[FREE_MOVED, FREE_THIRD, &end]),
        Open(1, "an id for each")
    );
    // A third one says that all are dead.
    assert_eq!(rule_3(&[FREE_MOVED, FREE_THIRD, DEAD, &end]), Broken(1));
}

#[test]
fn a_report_that_becomes_certain_late_can_have_meant_the_slot_before() {
    let (dead, free) = (at(1_500, DEAD), at(2_500, FREE_MOVED));
    let start = [NEW, A, USED, WORK, DONE, GIVE_UP, NEW, MOVED, DEAD];
    let rule_3 = |records: &[&str]| {
        let records = [&start[..], records].concat();
        found(Rule::ReclaimInTime, &records)
    };
    let free_a = at(1_600, FREE_A);
    assert_eq!(rule_3(&[&dead, &free_a, &free]), Open(1, "an id for each"));
    let late = at(3_600, FREE_MOVED);
    assert_eq!(rule_3(&[&dead, &free_a, &late]), Broken(1));
    let soon = at(1_900, FREE_MOVED);
    assert_eq!(rule_3(&[&dead, &free_a, &soon]), Nothing);
}

#[test]
fn the_time_after_the_last_pin_leaves_nothing_open() {
    let unpin = at(1_500, UNPIN);
    let rule_3 = |free: &str| {
        let records = [A, USED, WORK, DONE, PIN, COVER, DEAD, &unpin, free];
        found(Rule::ReclaimInTime, &records)
    };
    assert_eq!(rule_3(&at(3_000, FREE_A)), Nothing);
    assert_eq!(rule_3(&at(3_600, FREE_A)), Broken(1));
}

#[test]
fn if_a_recording_ends_after_one_of_several_completions_dead_memory_is_open() {
    let (used, work_1, work_2) = (in_list(2, USED), in_list(1, WORK), in_list(2, WORK));
    let late = at(3_000, r#"{"type":"maintenance"}"#);
    let (next, done_2) = (at(2_900, &in_list(3, NEXT)), DONE.replace("n\":1", "n\":2"));
    let done_2 = at(2_900, &done_2.replace(r#""t":5000,"#, ""));
    let start = [A, &used, &work_1, &work_2, DONE, DEAD];
    let head = LIFE.replace(r#","shutdown""#, "");
    let rule = Rule::ReclaimInTime;
    for (end, whole) in [
        (r#"{"type":"end"}"#, true),
        ("", true),
        (r#"{"type":"end","dropped":1}"#, false),
    ] {
        let verdict = judge_with_end(&head, &[&start[..], &[&late]].concat(), end);
        assert_eq!(only_open(&verdict), [(rule, 1)], "{end}");
        // Later work is finished, too. So the one completion was for both, unless the
        // other one is missing.
        let records = [&start[..], &[&next, &done_2, &late]].concat();
        let verdict = judge_with_end(&head, &records, end);
        let times = [(rule, 1)];
        assert_eq!(broken(&verdict), times[..usize::from(whole)], "{end}");
        assert_eq!(verdict.open, times[..usize::from(!whole)], "{end}");
    }
}

#[test]
fn times_that_contradict_each_other_say_nothing() {
    // For different work, one completion each.
    let verdict = judge_file(include_str!("recordings/rounded-times.jsonl"));
    assert_eq!(only_open(&verdict), []);
    let exact = |text: &str, times: [(&str, &str); 2]| {
        let [(a, to_a), (b, to_b)] = times;
        judge_file(&text.replace(a, to_a).replace(b, to_b))
    };
    let of = |delay: &'static str| move |time: u64| format!("\"{delay}\":{time}");
    let ns = of("delay_ns");
    let reuse = [(Rule::ReuseAfterFence, 1)];
    let late = include_str!("recordings/completion-learned-late.jsonl");
    assert_eq!(only_open(&judge_file(late)), reuse);
    let right = [(&ns(14_000_000)[..], &ns(24_000_000)[..]), ("", "")];
    let verdict = exact(late, [right[0], (&ns(30_000_000), &ns(31_000_000))]);
    assert_eq!((broken(&verdict), verdict.open), (reuse.to_vec(), vec![]));
    let dead = include_str!("recordings/completion-learned-late-and-dead.jsonl");
    assert_eq!(only_open(&judge_file(dead)), []);
    // For the lists of one submission.
    let two = include_str!("recordings/two-lists-learned-late.jsonl");
    assert_eq!(only_open(&judge_file(two)), []);
    // Two times mean the first list, but there are two lists and two completions.
    let twice = include_str!("recordings/two-times-for-one-list.jsonl");
    let verdict = judge_file(twice);
    let expected = vec![(Rule::ReclaimInTime, 1)];
    assert_eq!((broken(&verdict), verdict.open), (expected, vec![]));
    // Nothing measured, and one completion for two lists.
    let frames = judge_file(include_str!("recordings/two-lists-in-each-frame.jsonl"));
    assert_eq!(only_open(&frames), reuse);
}

#[test]
fn a_violation_of_one_slot_does_not_hide_the_doubt_about_another_one() {
    let text = include_str!("recordings/two-slots-between-completions.jsonl");
    let rule = Rule::ReuseAfterFence;
    let verdict = judge_file(text);
    assert_eq!(broken(&verdict), [(rule, 1)]);
    assert_eq!(verdict.open, [(rule, 1)]);
    let resources = |list: &[ugv_judge::Violation]| -> Vec<u64> {
        list.iter()
            .filter_map(|v| v.resource)
            .map(|r| r.0)
            .collect()
    };
    assert_eq!(resources(&verdict.violations), [1]);
    assert_eq!(resources(&verdict.open_cases), [2]);
    // Each slot is a case of its own.
    let lines = text.lines().filter(|l| !l.contains(r#""list":3"#));
    let lines: Vec<&str> = lines.filter(|l| !l.contains(r#""submission":2"#)).collect();
    let verdict = judge_file(&lines.join("\n"));
    assert_eq!(only_open(&verdict), [(rule, 2)]);
}

#[test]
fn a_dead_slot_may_stay_until_the_submission_that_follows_the_use() {
    // The slot is chosen at the submission, and nothing else happens in between.
    let (used, work, in_new) = (in_list(1, USED), in_list(1, WORK), in_list(1, IN_MOVED));
    let done = at(1_501, &DONE.replace(r#""t":5000,"#, ""));
    let end = [&done[..], &at(2_100, FREE_A)];
    let rule_3 = |records: &[&str]| {
        let records = [&[A, DEAD], records, &end].concat();
        found(Rule::ReclaimInTime, &records)
    };
    let used = at(100, &used);
    let late = [
        &at(1_500, &work)[..],
        &at(1_500, MOVED),
        &at(1_500, &in_new),
    ];
    let late = [&[&used[..]], &late[..]].concat();
    assert_eq!(rule_3(&late), Open(1, "`slot-used`"));
    // The new slot was there before, but nothing says that the work uses it.
    let (moved, work_later) = (at(100, MOVED), at(1_500, &work));
    let (other, named) = (at(100, &in_list(1, &of_2(USED))), at(1_500, &in_new));
    let there = [&used[..], &moved, &other, &named, &work_later];
    assert_eq!(rule_3(&there), Open(1, "`slot-used`"));
    // It is chosen before that.
    let soon = [
        &used[..],
        &at(100, MOVED),
        &at(100, &in_new),
        &at(1_500, &work),
    ];
    assert_eq!(rule_3(&soon), Broken(1));
}

#[test]
fn a_report_can_have_meant_any_slot_that_is_freed_later() {
    let rule = [(Rule::ReclaimInTime, 1)];
    // The old resource had two slots, and both reports were about them.
    let several = include_str!("recordings/late-reports-and-several-slots.jsonl");
    assert_eq!(only_open(&judge_file(several)), rule);
    let more = |text: &str, record: &str| {
        let (start, end) = text.split_once(r#"{"t":2000,"#).expect("a freed slot");
        judge_file(&format!("{start}{record}\n{{\"t\":2000,{end}"))
    };
    // With a third report, the new resource has ended, too.
    let verdict = more(several, DEAD);
    assert_eq!(
        (broken(&verdict), &verdict.open[..]),
        (rule.to_vec(), &[][..])
    );
    // Two reports about the slots of the new resource, of which one stays.
    let leaks = include_str!("recordings/one-of-two-slots-leaks.jsonl");
    assert_eq!(only_open(&judge_file(leaks)), rule);
    let verdict = more(leaks, DEAD);
    assert_eq!(
        (broken(&verdict), &verdict.open[..]),
        (rule.to_vec(), &[][..])
    );
}

#[test]
fn a_pin_counts_perhaps_if_a_report_means_perhaps_another_resource() {
    let text = include_str!("recordings/pinned-with-a-used-id.jsonl");
    let rule = [(Rule::ReuseAfterFence, 1)];
    assert_eq!(only_open(&judge_file(text)), rule);
    let without = |record: &str| {
        let lines: Vec<&str> = text.lines().filter(|l| !l.contains(record)).collect();
        judge_file(&lines.join("\n"))
    };
    assert_eq!(broken(&without("resource-ended")), rule);
    assert_eq!(only_open(&without("pinned")), []);
    // Without the older resource, the report can only mean the pinned one.
    let start = [NEW, A, DEAD, USED, WORK, PIN, FREE_A, USED];
    assert_eq!(reuse_or_open(&start), Nothing);
}

#[test]
fn a_use_after_the_death_of_the_newest_slot_can_mean_the_older_one() {
    let (new, new_2) = (for_3(A), for_3(MOVED));
    let start = [A, MOVED, DEAD, USED];
    let with = |records: &[&str]| reuse_or_open(&[&start[..], records].concat());
    assert_eq!(with(&[WORK, FREE_A, &new, DONE]), BY_SLOT);
    assert_eq!(with(&[WORK, FREE_MOVED, &new_2, DONE]), BY_SLOT);
    assert_eq!(
        with(&[WORK, DONE, FREE_A, &new, FREE_MOVED, &new_2]),
        Nothing
    );
    assert_eq!(with(&[IN_A, WORK, FREE_A, &new, DONE]), Broken(1));
    assert_eq!(with(&[IN_MOVED, WORK, FREE_A, &new, DONE]), Nothing);
    // The dead one is used again.
    assert_eq!(with(&[ALIVE, WORK, FREE_A, &new, DONE]), Nothing);
    assert_eq!(with(&[ALIVE, WORK, FREE_MOVED, &new_2, DONE]), Broken(1));
    // Or it was before the use.
    let revived = [A, MOVED, DEAD, ALIVE, USED, WORK];
    let with = |records: &[&str]| reuse_or_open(&[&revived[..], records].concat());
    assert_eq!(with(&[FREE_A, &new, DONE]), Nothing);
    assert_eq!(with(&[FREE_MOVED, &new_2, DONE]), Broken(1));
    // Both are dead, so there is no reason to prefer the older one.
    let both = [A, MOVED, DEAD, DEAD, USED, WORK, FREE_A, &new, DONE];
    assert_eq!(reuse_or_open(&both), Nothing);
}

#[test]
fn a_wrong_name_for_changed_work_leaves_it_open() {
    let new = for_3(A);
    let on_1 = |record: &str| record.replace(r#""queue":0"#, r#""queue":1"#);
    let (used, in_a, right) = (in_list(1, USED), in_list(1, IN_A), in_list(1, IN_MOVED));
    let start = [A, &used, &in_a, MOVED];
    let work = in_list(1, WORK);
    let end = [FREE_A, &new, &work, DONE];
    let with = |name: &str| {
        let records = [&start[..], &[name], &end].concat();
        let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), &records);
        (as_it_is(&records), verdict.ignored_names)
    };
    // The resource, the list, the queue, and the offset.
    for name in [
        &in_list(1, &of_2(IN_MOVED)),
        &in_list(2, IN_MOVED),
        &on_1(&right),
        &in_list(1, WRONG),
    ] {
        assert_eq!(with(name), (BY_SLOT, 1), "{name}");
        // The right one comes, too.
        let both = format!("{name}\n{right}");
        assert_eq!(with(&both), (Nothing, 1), "{name}");
    }
    assert_eq!(with(&right), (Nothing, 0));
    // The wrong name is about a slot that the list has already, so it is no change.
    assert_eq!(with(&in_list(2, IN_A)), (Broken(1), 1));
}

#[test]
fn a_use_that_was_refused_before_the_submission_is_open() {
    let refused = r#"{"type":"out-of-memory","requested_bytes":65536}"#;
    let new = for_3(A);
    let end = [&new, DONE];
    let with = |records: &[&str]| reuse_or_open(&[&[A], records, &end].concat());
    // Its slot was freed, and it got no other.
    assert_eq!(with(&[USED, FREE_A, refused, WORK]), BY_SLOT);
    assert_eq!(with(&[USED, refused, FREE_A, WORK]), BY_SLOT);
    // Nobody was refused after the use, or the slot was still there.
    assert_eq!(with(&[USED, FREE_A, WORK]), Broken(1));
    assert_eq!(with(&[refused, USED, FREE_A, WORK]), Broken(1));
    assert_eq!(with(&[USED, refused, WORK, FREE_A]), Broken(1));
    // A name says that the use was not left out.
    assert_eq!(with(&[USED, IN_A, FREE_A, refused, WORK]), Broken(1));
    // The next submission of the list is refused nothing.
    let next = [USED, FREE_A, refused, WORK, NEXT];
    assert_eq!(with(&next), BY_SLOT);
}

#[test]
fn a_report_that_was_taken_back_is_not_counted_with_the_next_one() {
    // The second resource with the id ends, is used again, and ends again. The first one
    // still has its slot.
    let start = [NEW, A, USED, WORK, DONE, GIVE_UP, NEW, MOVED, DEAD];
    let end = at(3_000, r#"{"type":"maintenance"}"#);
    let rule_3 = |records: &[&str]| {
        let records = [&start[..], records, &[FREE_MOVED, &end]].concat();
        found(Rule::ReclaimInTime, &records)
    };
    let by_id = Open(1, "an id for each");
    assert_eq!(rule_3(&[ALIVE, DEAD]), by_id);
    assert_eq!(rule_3(&[ALIVE, DEAD, DEAD]), Broken(1));
}

#[test]
fn an_open_case_of_rule_3_becomes_a_violation_once_later_work_is_finished() {
    let used = in_list(3, USED);
    let works = [1, 2, 3].map(|n| in_list(n, WORK));
    let next = in_list(4, NEXT);
    let done_2 = DONE.replace("n\":1", "n\":2").replace(r#""t":5000,"#, "");
    let done_2 = at(1_000, &done_2);
    let step = |ms: u64| at(ms, r#"{"type":"maintenance"}"#);
    let (first, soon, late) = (step(2_100), step(2_900), step(3_100));
    // One completion of three is missing.
    let start = [A, &used, &works[0], &works[1], &works[2], &next, DEAD];
    let rule_3 = |last: &str| {
        let records = [&start[..], &[DONE, DONE, &done_2, &first, last]].concat();
        found(Rule::ReclaimInTime, &records)
    };
    assert_eq!(rule_3(&soon), BY_COMPLETION);
    assert_eq!(rule_3(&late), Broken(1));
}

#[test]
fn wrong_names_keep_what_was_known_before() {
    let (new, new_2) = (for_3(A), for_3(MOVED));
    // The slot that a wrong name perhaps replaced is still possible, also if it is gone.
    let gone = [A, MOVED, USED, IN_A, FREE_A, WRONG, WORK, &new, DONE];
    assert_eq!(reuse_or_open(&gone), BY_SLOT);
    // After a right one, the next use has nothing to do with the wrong one.
    let next = [A, WRONG, USED, IN_A, MOVED, USED];
    let next = [&next[..], &[WORK, FREE_MOVED, &new_2, DONE]].concat();
    assert_eq!(reuse_or_open(&next), Broken(1));
    // The list was submitted and begins again. The names can be for both.
    let both = [A, MOVED, USED, WORK, USED, WRONG, IN_A];
    let with = |records: &[&str]| reuse_or_open(&[&both[..], records].concat());
    assert_eq!(with(&[FREE_A, &new, DONE]), BY_SLOT);
    assert_eq!(with(&[FREE_MOVED, &new_2, DONE]), BY_SLOT);
    // Nothing else in the new list uses the resource, so the name is for the one before.
    let old = [A, MOVED, USED, WORK, &of_2(USED), IN_A];
    let with = |records: &[&str]| reuse_or_open(&[&old[..], records].concat());
    assert_eq!(with(&[FREE_A, &new, DONE]), Broken(1));
    assert_eq!(with(&[FREE_MOVED, &new_2, DONE]), Nothing);
}

const NEXT_STEP: &str = r#"{"type":"maintenance"}"#;

#[test]
fn a_dead_slot_perhaps_stays_for_a_use_that_a_wrong_name_was_meant_for() {
    let (late, free) = (at(3_000, WORK), at(3_001, FREE_A));
    let done = at(3_000, &DONE.replace(r#""t":5000,"#, ""));
    let end = [&late[..], &done, &free];
    let rule_3 = |records: &[&str]| {
        let records = listed(&[&[A, DEAD, MOVED], records, &end].concat());
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        found(Rule::ReclaimInTime, &records)
    };
    assert_eq!(rule_3(&[USED]), Broken(1));
    assert_eq!(rule_3(&[WRONG, USED]), BY_SLOT);
    // The resource dies after the use.
    let free_moved = at(3_001, FREE_MOVED);
    let rule_3 = |name: &str| {
        let start = [A, MOVED, name, USED, DEAD, DEAD];
        let records = listed(&[&start[..], &end, &[&free_moved]].concat());
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        found(Rule::ReclaimInTime, &records)
    };
    assert_eq!(rule_3(NEXT_STEP), Broken(1));
    assert_eq!(rule_3(WRONG), Open(2, "`slot-used`"));
}

#[test]
fn a_report_that_makes_an_open_case_certain_closes_it() {
    let step = |ms: u64| at(ms, r#"{"type":"maintenance"}"#);
    let start = [NEW, A, USED, WORK, DONE, GIVE_UP, NEW, MOVED, DEAD];
    let (first, dead, last) = (step(2_100), at(2_200, DEAD), step(4_300));
    let rule_3 = |records: &[&str]| {
        let records = [&start[..], records].concat();
        found(Rule::ReclaimInTime, &records)
    };
    assert_eq!(rule_3(&[&first, &last]), Open(2, "an id for each"));
    assert_eq!(rule_3(&[&first, &dead, &last]), Broken(2));
}

#[test]
fn an_open_case_about_a_completion_is_no_check_and_shows_it() {
    let late = include_str!("recordings/completion-learned-late.jsonl");
    let verdict = judge_file(late);
    let why = why(&verdict, Rule::ReuseAfterFence);
    assert!(why.contains("no memory was reused"), "{why}");
    let shown = format!("{:?}", verdict.open_cases[0].recent);
    assert!(shown.contains("PerhapsFinished"), "{shown}");
}

#[test]
fn two_new_resources_in_one_old_slot_are_one_open_case() {
    let (first, second) = (in_list(1, USED), in_list(2, &of_2(USED)));
    let (work_1, work_2) = (in_list(1, WORK), in_list(2, WORK));
    let big = |record: &str| of_2(record).replace(r#""bytes":65536"#, r#""bytes":131072"#);
    let (free, new) = (big(FREE_MOVED), for_3(MOVED));
    let start = [A, &big(MOVED), &first, &second, &work_1, &work_2, DONE];
    let next = for_3(THIRD).replace(":3", ":4");
    let records = [&start[..], &[&free, &new, &next, DONE]].concat();
    assert_eq!(as_it_is(&records), BY_COMPLETION);
}

#[test]
fn many_lists_with_one_number_can_wait_for_memory() {
    // Each has lost its slot, and nothing else is submitted before memory is refused.
    let count = 1_000;
    let slot = |what: &str, n: u64, resource: u64| {
        let (heap, offset) = (n / 16, n % 16 * 65536);
        format!(
            r#"{{"type":"slot-{what}","resource":{resource},"heap":{heap},"offset":{offset},"bytes":65536}}"#
        )
    };
    let mut records = Vec::new();
    for n in 0..count {
        let used = USED.replace(r#""id":1"#, &format!(r#""id":{}"#, n + 1));
        records.push(slot("allocated", n, n + 1));
        records.push(in_list(n + 1, &used));
        records.push(slot("freed", n, n + 1));
    }
    records.extend((0..count).map(|n| in_list(n + 1, WORK)));
    records.push(r#"{"type":"out-of-memory","requested_bytes":65536}"#.to_owned());
    records.extend((0..count).map(|n| slot("allocated", n, n + 10_000)));
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    assert_eq!(as_it_is(&records), Open(count, "`slot-used`"));
}

#[test]
fn a_pin_after_an_unclear_report_is_as_certain_as_the_report() {
    let by_id = Open(1, "an id for each");
    let start = [NEW, A, GIVE_UP, NEW, MOVED, DEAD];
    let used = [USED, IN_MOVED, WORK, DONE];
    let end = [FREE_MOVED, USED];
    let with = |records: &[&[&str]]| reuse_or_open(&records.concat());
    assert_eq!(with(&[&start, &used, &[PIN], &end]), by_id);
    // The report was about this one, and then it was taken back.
    assert_eq!(with(&[&start, &used, &[PIN, ALIVE], &end]), Broken(1));
    // Without the report, or without another resource that it can mean.
    assert_eq!(with(&[&start[..5], &used, &[PIN], &end]), Broken(1));
    // The code hears of the pin with the first use after it.
    let covered = [COVER, PIN, USED, IN_MOVED, DEAD, WORK, DONE];
    assert_eq!(with(&[&start[..5], &covered, &end]), by_id);
    let covered = [COVER, PIN, USED, IN_MOVED, WORK, DONE];
    assert_eq!(with(&[&start[..5], &covered, &end]), Broken(1));
    // It is a check only if it had to stay for certain.
    let checked = |records: &[&[&str]]| {
        let records = listed(&records.concat());
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        passed(&judge(LIFE, &records)).contains(&Rule::ReuseAfterFence)
    };
    assert!(checked(&[&start[..5], &used, &[PIN, UNPIN]]));
    assert!(!checked(&[&start, &used, &[PIN, UNPIN]]));
}

#[test]
fn a_name_that_got_lost_makes_the_next_one_uncertain_for_older_uses() {
    let new = for_3(A);
    let with = |records: &[&str]| {
        let end = listed(&[WORK, FREE_A, &new, DONE]);
        let end = end.iter().map(String::as_str);
        let records: Vec<&str> = records.iter().copied().chain(end).collect();
        as_it_is(&records)
    };
    let (used, in_a, in_new) = (in_list(1, USED), in_list(1, IN_A), in_list(1, IN_MOVED));
    // The first name has the wrong list, and the second one is for the next use.
    let (lost, wrong) = (in_list(2, IN_A), in_list(1, WRONG));
    let first = [A, &used, &lost, MOVED, &used];
    let named = [&first[..], &[&in_new]].concat();
    assert_eq!(with(&named), BY_SLOT);
    let named = [&first[..], &[&wrong, &in_new]].concat();
    assert_eq!(with(&named), BY_SLOT);
    assert_eq!(with(&[A, &used, &in_a, MOVED, &used, &in_new]), Broken(1));
    // The first use has its name, and that of the second one is lost. Then both have moved.
    let both = [A, &used, &in_a, &used, &lost, MOVED, &in_new];
    assert_eq!(with(&both), BY_SLOT);
    assert_eq!(
        with(&[A, &used, &in_a, &used, &in_a, MOVED, &in_new]),
        Nothing
    );
}

#[test]
fn after_a_wrong_name_a_late_one_can_still_mean_the_work_that_runs() {
    let on_1 = in_list(1, IN_A).replace(r#""queue":0"#, r#""queue":1"#);
    let (no_slot, of_2) = (in_list(1, WRONG), in_list(1, &of_2(IN_A)));
    let list = in_list(2, IN_A);
    // The slot of another resource.
    let other = in_list(1, &IN_A.replace(r#""offset":0"#, r#""offset":131072"#));
    let of_7 = THIRD.replace(r#""resource":1"#, r#""resource":7"#);
    let (used, work, named) = (in_list(1, USED), in_list(1, WORK), in_list(1, IN_MOVED));
    let in_a = in_list(1, IN_A);
    let used_later = in_list(3, USED);
    let new = for_3(MOVED);
    let end = [&named[..], FREE_MOVED, &new, DONE];
    let with = |records: &[&str]| as_it_is(&[&[A, &of_7], records, &end].concat());
    assert_eq!(with(&[&used, &work, MOVED]), BY_SLOT);
    for wrong in [&no_slot, &other, &of_2, &list, &on_1] {
        // Before the use, after it, and after the submission.
        assert_eq!(with(&[wrong, &used, &work, MOVED]), BY_SLOT, "{wrong}");
        assert_eq!(with(&[&used, wrong, &work, MOVED]), BY_SLOT, "{wrong}");
        assert_eq!(with(&[&used, &work, wrong, MOVED]), BY_SLOT, "{wrong}");
        assert_eq!(with(&[&used, &work, MOVED, wrong]), BY_SLOT, "{wrong}");
        // Something else in between.
        let between = [&used[..], wrong, &work, MOVED, &used_later];
        assert_eq!(with(&between), BY_SLOT, "{wrong}");
        // Another use in the list has its name.
        let two = [&used[..], &in_a, &used, wrong, &work, MOVED];
        assert_eq!(with(&two), BY_SLOT, "{wrong}");
        // The right name comes before the submission.
        let right = [&used[..], wrong, &in_a, &work, MOVED];
        assert_eq!(with(&right), Nothing, "{wrong}");
    }
    // The work was perhaps changed, so its slot is not known at the submission.
    for wrong in [&no_slot, &other] {
        let changed = [&used[..], &in_a, wrong, &work, MOVED];
        assert_eq!(with(&changed), BY_SLOT, "{wrong}");
    }
    // Without that, it was known.
    assert_eq!(with(&[&used, &in_a, &work, MOVED]), Nothing);
}

/// Judges a file after `change` was made to its records.
fn judge_changed(text: &str, change: impl Fn(&mut Vec<String>)) -> Verdict {
    let mut records: Vec<String> = text.lines().map(str::to_owned).collect();
    let head = records.remove(0);
    records.retain(|record| !record.contains(r#""end""#));
    change(&mut records);
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    judge(&head, &records)
}

const RULE_1_OPEN: [(Rule, u64); 1] = [(Rule::ReuseAfterFence, 1)];
const GIVEN_UP: &str = "either the work uses memory that was given up";

#[test]
fn a_single_completion_with_the_time_from_the_first_list_is_the_end_of_all() {
    let text = include_str!("recordings/time-from-the-first-list.jsonl");
    let verdict = judge_file(text);
    assert_eq!(only_open(&verdict), []);
    assert!(passed(&verdict).contains(&Rule::ReuseAfterFence));
    // Without later work, the completion of the second list can still be missing.
    let verdict = judge_changed(text, |records| records.truncate(records.len() - 2));
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    let message = &verdict.open_cases[0].message;
    assert!(message.contains("`fence-completed`"), "{message}");
    // Other work lies between the two. So the number is used again while the first work runs,
    // and the time names that.
    let verdict = judge_changed(text, |records| {
        let other = records[3].replace(r#""submission":1"#, r#""submission":7"#);
        records.insert(4, other);
    });
    assert_eq!(broken(&verdict), RULE_1_OPEN);
}

#[test]
fn a_late_name_without_a_list_stays_with_the_work_that_it_is_about() {
    let text = include_str!("recordings/named-after-the-submission-without-a-list.jsonl");
    let reused_at_4 = |verdict: &Verdict| {
        assert_eq!(broken(verdict), [(Rule::ReuseAfterFence, 1)]);
        assert_eq!(verdict.violations[0].seq, 4);
        assert_eq!((verdict.ignored_names, &verdict.open[..]), (0, &[][..]));
    };
    reused_at_4(&judge_file(text));
    let used =
        |id: u64| format!(r#"{{"t":10500,"type":"first-use","id":{id},"queue":0,"kind":"view"}}"#);
    let new = r#"{"t":10500,"type":"slot-allocated","resource":4,"heap":0,"offset":196608,"bytes":65536}"#;
    let (work, away) = (
        r#"{"t":10500,"type":"submitted","queue":0,"submission":2}"#,
        r#"{"t":10500,"type":"discarded","queue":0}"#,
    );
    // The name comes when other work was begun, submitted or thrown away.
    for more in [&[][..], &[work], &[away]] {
        reused_at_4(&judge_changed(text, |records| {
            let mut other = vec![new.to_owned(), used(4)];
            other.extend(more.iter().map(|record| (*record).to_owned()));
            records.splice(10..10, other);
        }));
    }
    // It comes twice.
    reused_at_4(&judge_changed(text, |records| {
        records.insert(11, records[10].clone());
    }));
    // Whether the work uses the new slot is open, but not more.
    let verdict = judge_changed(text, |records| {
        let end = records.pop().expect("a completion");
        let free = r#"{"t":12500,"type":"slot-freed","resource":1,"heap":0,"offset":131072,"bytes":65536}"#;
        let taken = r#"{"t":12500,"type":"slot-allocated","resource":5,"heap":0,"offset":131072,"bytes":65536}"#;
        records.extend([free.to_owned(), taken.to_owned(), end]);
    });
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!(verdict.open, RULE_1_OPEN);
    // Without any use on the queue, it is wrong.
    let verdict = judge_changed(text, |records| {
        records.remove(7);
    });
    assert_eq!(verdict.first_ignored_names[0].why, Misnamed::NoUse);
}

#[test]
fn work_that_names_memory_of_another_resource_is_open() {
    let text = include_str!("recordings/memory-of-another-resource-named.jsonl");
    let verdict = judge_file(text);
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    let case = &verdict.open_cases[0];
    assert_eq!((case.resource.map(|r| r.0), case.seq), (Some(1), 15));
    assert!(case.message.contains("r2 has got the memory"), "{case:?}");
    assert!(case.message.contains(GIVEN_UP), "{case:?}");
    // It is counted apart from names that fit nowhere, with the release and the new owner.
    assert_eq!((verdict.ignored_names, verdict.lost_slots_named), (0, 1));
    let name = verdict.first_lost_slots_named[0];
    let lost = |now| Misnamed::Lost {
        freed_seq: 7,
        freed_at_ns: 5_000_000,
        now,
    };
    assert_eq!(
        (name.seq, name.why),
        (14, lost(MemoryNow::Of(ugv_trace::ResourceId(2))))
    );
    assert_eq!(
        name.to_string(),
        "`slot-used` says that list 3 for q0 uses r1 at 0x0 of h0, but r1 lost that slot at \
         sequence 7 (5.000 ms), and the memory belongs to r2 now, so either the work uses \
         memory that was given up, or the record is wrong"
    );
    // The name comes before the use, or after the submission.
    for at in [13, 15] {
        let verdict = judge_changed(text, |records| {
            let name = records.remove(14);
            records.insert(at, name);
        });
        assert_eq!(only_open(&verdict), RULE_1_OPEN, "{at}");
        assert_eq!(verdict.lost_slots_named, 1);
    }
    // Later, the right one comes.
    let verdict = judge_changed(text, |records| {
        let slot =
            r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":65536,"bytes":65536}"#;
        let name =
            r#"{"type":"slot-used","resource":1,"queue":0,"heap":0,"offset":65536,"list":3}"#;
        records.splice(15..15, [slot.to_owned(), name.to_owned()]);
    });
    assert_eq!(only_open(&verdict), []);
    // Nobody else has the memory, or only once the work is finished.
    let verdict = judge_changed(text, |records| drop(records.drain(8..13)));
    assert_eq!(only_open(&verdict), []);
    assert_eq!(
        verdict.first_lost_slots_named[0].why,
        lost(MemoryNow::Nobodys)
    );
    // Somebody gets it while the work runs.
    let verdict = judge_changed(text, |records| {
        let slot = records[9].clone();
        records.drain(8..13);
        records.insert(11, slot);
    });
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    assert!(verdict.open_cases[0].message.contains(GIVEN_UP));
}

#[test]
fn work_for_a_resource_that_lost_its_memory_and_got_none_is_open() {
    let text = include_str!("recordings/memory-of-another-resource-named.jsonl");
    let unnamed = |records: &mut Vec<String>| {
        records.remove(14);
    };
    let verdict = judge_changed(text, unnamed);
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    let message = &verdict.open_cases[0].message;
    assert!(message.contains(GIVEN_UP), "{message}");
    assert!(message.contains("the use was left out"), "{message}");
    // A record that fits nowhere does not hide it.
    let verdict = judge_changed(text, |records| {
        records[14] = records[14].replace(r#""offset":0"#, r#""offset":256"#);
    });
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    assert_eq!((verdict.ignored_names, verdict.lost_slots_named), (1, 0));
    // The work is thrown away, or the resource gets memory for it.
    let verdict = judge_changed(text, |records| {
        unnamed(records);
        records[14] = in_list(3, THROWN_AWAY);
    });
    assert_eq!(only_open(&verdict), []);
    let verdict = judge_changed(text, |records| {
        records[14] = MOVED.to_owned();
    });
    assert_eq!(only_open(&verdict), []);
    // The resource never had any memory.
    let verdict = judge_changed(text, |records| {
        unnamed(records);
        records[13] = records[13].replace(r#""id":1"#, r#""id":7"#);
    });
    assert_eq!(only_open(&verdict), []);
}

#[test]
fn an_older_slot_that_is_named_after_its_release_is_open() {
    let text = include_str!("recordings/older-slot-named-after-its-release.jsonl");
    let verdict = judge_file(text);
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    assert_eq!((verdict.ignored_names, verdict.lost_slots_named), (0, 1));
    let message = &verdict.open_cases[0].message;
    assert!(message.contains("at 0x0..0x10000"), "{message}");
    assert!(message.contains(GIVEN_UP), "{message}");
    // Before the submission, and for work that had a name.
    let name = 6;
    for right in [false, true] {
        let verdict = judge_changed(text, |records| {
            let wrong = records.remove(name);
            records.insert(5, wrong.clone());
            if right {
                records.insert(3, wrong.replace(r#""offset":0"#, r#""offset":65536"#));
            }
        });
        assert_eq!(only_open(&verdict), RULE_1_OPEN);
    }
    // Without a list.
    let verdict = judge_changed(text, |records| {
        for record in records {
            *record = record.replace(r#","list":1"#, "");
        }
    });
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    // The id was used again, and the new resource has the same place.
    let old = [NEW, A, USED, FREE_A, B, FREE_B, NEW, A, IN_A, WORK, DONE];
    let records = listed(&old);
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), &records);
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    assert_eq!((verdict.ignored_names, verdict.lost_slots_named), (0, 1));
}

#[test]
fn a_placement_over_several_slots_reports_the_doubt_about_each() {
    let text = include_str!("recordings/one-placement-over-two-slots.jsonl");
    let verdict = judge_file(text);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!(verdict.open, RULE_1_OPEN);
    assert_eq!(verdict.open_cases[0].resource.map(|r| r.0), Some(2));
    // The same with two placements.
    let two = judge_changed(text, |records| {
        let both = &records[10];
        let first = both.replace("131072", "65536");
        let second = first
            .replace(r#""resource":3"#, r#""resource":4"#)
            .replace(r#""offset":0"#, r#""offset":65536"#);
        records.splice(10..11, [first, second]);
    });
    assert_eq!(broken(&two), broken(&verdict));
    assert_eq!(two.open, verdict.open);
    // The doubt is about which slot the work uses.
    let slot_7 = MOVED.replace(r#""resource":1"#, r#""resource":7"#);
    let use_7 = in_list(1, &USED.replace(r#""id":1"#, r#""id":7"#));
    let (used, wrong, work) = (in_list(1, USED), in_list(1, WRONG), in_list(1, WORK));
    let both = B.replace("65536", "131072");
    let (free, work) = (
        FREE_MOVED.replace(r#""resource":1"#, r#""resource":7"#),
        &work[..],
    );
    let records = [
        A, &slot_7, &used, &wrong, &use_7, work, FREE_A, &free, &both, DONE,
    ];
    let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), &records);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!(verdict.open, RULE_1_OPEN);
}

#[test]
fn short_times_tell_which_work_a_completion_is_about() {
    // Two lists every 10 ms with one completion for both, all with the same number. The work
    // takes less than 1 ms.
    let frames = |delay: u64, reuse_early: bool| {
        let mut records = vec![A.to_owned()];
        for n in 0..4_u64 {
            let start = n * 10_000_000;
            let list = |i: u64| 2 * n + i;
            let last = n == 2;
            for i in 1..=2 {
                let id = 1;
                if !last || i == 2 {
                    records.push(format!(
                        r#"{{"t":{start},"type":"first-use","id":{id},"queue":0,"kind":"view","list":{}}}"#,
                        list(i)
                    ));
                }
                records.push(format!(
                    r#"{{"t":{start},"type":"submitted","queue":0,"submission":1,"list":{}}}"#,
                    list(i)
                ));
            }
            let done = format!(
                r#"{{"t":{},"type":"fence-completed","queue":0,"submission":1,"delay_ns":{delay}}}"#,
                start + 400_000
            );
            let taken = [FREE_A, B].map(str::to_owned);
            if last && reuse_early {
                records.extend(taken);
                records.push(done);
                break;
            }
            records.push(done);
            if last {
                records.extend(taken);
                records.push(at(30, NEXT_STEP));
                break;
            }
        }
        records
    };
    let judged = |records: Vec<String>| {
        let records: Vec<&str> = records.iter().map(String::as_str).collect();
        judge(&LIFE.replace(r#","shutdown""#, ""), &records)
    };
    let verdict = judged(frames(400_000, false));
    assert_eq!(only_open(&verdict), []);
    assert!(passed(&verdict).contains(&Rule::ReuseAfterFence));
    let verdict = judged(frames(400_000, true));
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    // Nothing was measured.
    for delay in [0, 1] {
        assert_eq!(only_open(&judged(frames(delay, false))), RULE_1_OPEN);
    }
}

#[test]
fn fences_that_are_read_newest_first_end_nothing_too_early() {
    for text in [
        include_str!("recordings/later-work-read-first-and-dead.jsonl"),
        include_str!("recordings/later-work-read-first-one-for-each-list.jsonl"),
    ] {
        let verdict = judge_file(text);
        assert_eq!(only_open(&verdict), []);
        assert!(passed(&verdict).contains(&Rule::ReclaimInTime));
    }
    let text = include_str!("recordings/later-work-read-first-and-reused.jsonl");
    let verdict = judge_file(text);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!((verdict.violations[0].seq, &verdict.open[..]), (6, &[][..]));
}

#[test]
fn a_number_that_is_used_again_without_a_time_is_open_until_its_completions_are_clear() {
    // The fences are read newest first, so a completion is about older work than it seems.
    let dead = include_str!("recordings/number-used-again-read-newest-first-and-dead.jsonl");
    assert_eq!(only_open(&judge_file(dead)), [(Rule::ReclaimInTime, 1)]);
    let reused = include_str!("recordings/number-used-again-read-newest-first-and-reused.jsonl");
    assert_eq!(only_open(&judge_file(reused)), RULE_1_OPEN);
    // There can be one completion for each submission or for each list, as the last work still
    // runs. In the second pair, this is about work with a number of its own.
    let last_runs = [
        (
            include_str!("recordings/number-used-again-and-the-last-work-runs-reused.jsonl"),
            Rule::ReuseAfterFence,
        ),
        (
            include_str!("recordings/number-used-again-and-the-last-work-runs-dead.jsonl"),
            Rule::ReclaimInTime,
        ),
        (
            include_str!("recordings/number-used-again-and-other-work-runs-reused.jsonl"),
            Rule::ReuseAfterFence,
        ),
        (
            include_str!("recordings/number-used-again-and-other-work-runs-dead.jsonl"),
            Rule::ReclaimInTime,
        ),
    ];
    // The completion of the work before comes after the number was used again.
    let in_turn = [
        (
            include_str!("recordings/number-used-in-turn-read-newest-first-reused.jsonl"),
            Rule::ReuseAfterFence,
        ),
        (
            include_str!("recordings/number-used-in-turn-read-newest-first-dead.jsonl"),
            Rule::ReclaimInTime,
        ),
        (
            include_str!("recordings/number-used-in-turn-for-two-lists-dead.jsonl"),
            Rule::ReclaimInTime,
        ),
    ];
    for (n, (text, rule)) in last_runs.into_iter().chain(in_turn).enumerate() {
        assert_eq!(only_open(&judge_file(text)), [(rule, 1)], "{n}");
    }
}

#[test]
fn a_measured_time_names_only_lists_that_follow_each_other() {
    // The recording stops soon, and other work lies between the two uses of the number.
    let text = include_str!("recordings/number-used-again-with-other-work-between.jsonl");
    let verdict = judge_file(text);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!(
        (verdict.violations[0].seq, &verdict.open[..]),
        (12, &[][..])
    );
    // Nothing was measured.
    let verdict = judge_changed(text, |records| {
        records[9] = records[9].replace(r#""delay_ns":20000000"#, r#""delay_ns":0"#);
    });
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
}

#[test]
fn a_late_name_without_a_list_is_not_about_work_that_was_thrown_away() {
    let text = include_str!("recordings/name-after-discarded-work.jsonl");
    let verdict = judge_file(text);
    assert_eq!(only_open(&verdict), []);
    assert_eq!(verdict.ignored_names, 0);
    // Several were thrown away.
    let verdict = judge_changed(text, |records| {
        let more: Vec<String> = records[4..6].to_vec();
        records.splice(6..6, more);
    });
    assert_eq!(only_open(&verdict), []);
    // The slot that the name means is reused too early.
    let verdict = judge_file(include_str!(
        "recordings/name-after-discarded-work-reused.jsonl"
    ));
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!((verdict.violations[0].seq, &verdict.open[..]), (8, &[][..]));
}

#[test]
fn work_without_memory_perhaps_uses_the_slot_that_was_freed_last() {
    // The older of two slots is freed last, and somebody else gets it.
    let text = include_str!("recordings/older-of-two-slots-freed-last.jsonl");
    let verdict = judge_file(text);
    assert_eq!(only_open(&verdict), RULE_1_OPEN);
    assert!(verdict.open_cases[0].message.contains("0x0..0x10000"));
    // The other one is freed last.
    let verdict = judge_changed(text, |records| records.swap(2, 3));
    assert_eq!(only_open(&verdict), []);
}

#[test]
fn another_name_after_the_submission_without_a_list_is_counted_and_changes_nothing() {
    let second = include_str!("recordings/second-name-after-the-submission.jsonl");
    let no_first = include_str!("recordings/name-of-a-slot-after-the-work-ended.jsonl");
    for text in [second, no_first] {
        let verdict = judge_file(text);
        assert_eq!(only_open(&verdict), []);
        assert_eq!((verdict.ignored_names, verdict.lost_slots_named), (1, 0));
        let name = verdict.first_ignored_names[0];
        assert_eq!((name.seq, name.why), (5, Misnamed::TooLate));
    }
    // Work that was thrown away in between does not hide that.
    let verdict = judge_changed(second, |records| {
        let away = r#"{"t":5000,"type":"discarded","queue":0}"#;
        records.splice(5..5, [records[1].clone(), away.to_owned()]);
    });
    assert_eq!((only_open(&verdict), verdict.ignored_names), (vec![], 1));
    assert_eq!(verdict.first_ignored_names[0].why, Misnamed::TooLate);
    // The work was finished before that slot existed. The mistake is found with and without
    // the name.
    let text = include_str!("recordings/late-name-without-a-list-after-a-mistake.jsonl");
    let verdict = judge_file(text);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!((verdict.violations[0].seq, &verdict.open[..]), (4, &[][..]));
    assert_eq!(verdict.first_ignored_names[0].why, Misnamed::TooLate);
    let without = judge_changed(text, |records| drop(records.remove(7)));
    assert_eq!(without.violations[0].message, verdict.violations[0].message);
    assert_eq!((without.ignored_names, verdict.ignored_names), (0, 1));
    // The same goes if some uses had a wrong name before.
    let text = include_str!("recordings/late-name-after-a-wrong-one-and-the-end-of-the-work.jsonl");
    let verdict = judge_file(text);
    assert_eq!((only_open(&verdict), verdict.ignored_names), (vec![], 2));
    let text = include_str!("recordings/late-name-after-a-wrong-one-and-a-mistake.jsonl");
    let verdict = judge_file(text);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!((verdict.ignored_names, &verdict.open[..]), (2, &[][..]));
    // Only the slot that was named last fits.
    let text = include_str!("recordings/late-name-of-an-earlier-slot.jsonl");
    let verdict = judge_file(text);
    assert_eq!((only_open(&verdict), verdict.ignored_names), (vec![], 1));
    // The first slot is still certain, also for other work that uses the resource.
    let verdict = judge_changed(second, |records| {
        records.splice(6..8, [FREE_A.to_owned(), B.to_owned()]);
    });
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert_eq!((verdict.ignored_names, &verdict.open[..]), (1, &[][..]));
    let verdict = judge_changed(second, |records| {
        let on_1 = |record: &String| record.replace(r#""queue": 0"#, r#""queue": 1"#);
        let other: Vec<String> = records[1..4].iter().map(on_1).collect();
        records.splice(4..4, other);
        // The work with the two names is finished.
        let done = records.remove(11);
        records.splice(9..11, [done, FREE_A.to_owned(), B.to_owned()]);
    });
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert!(verdict.violations[0].message.contains("q1 #1"));
    assert_eq!((verdict.ignored_names, &verdict.open[..]), (1, &[][..]));
    // The same name again is fine.
    let verdict = judge_changed(second, |records| {
        records[5] = records[2].clone();
    });
    assert_eq!((only_open(&verdict), verdict.ignored_names), (vec![], 0));
}

#[test]
fn a_name_without_a_list_is_only_about_the_last_work() {
    // Work before that, or on another queue, uses the resource and has no name. The mistake
    // is about that.
    let texts = [
        include_str!("recordings/same-name-again-after-the-submission.jsonl"),
        include_str!("recordings/same-name-again-after-discarded-work.jsonl"),
        include_str!("recordings/changed-slot-before-the-submission.jsonl"),
    ];
    for (n, text) in texts.into_iter().enumerate() {
        let verdict = judge_file(text);
        assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)], "{n}");
        assert_eq!((verdict.ignored_names, &verdict.open[..]), (0, &[][..]));
    }
}

#[test]
fn a_lost_slot_is_described_by_what_became_of_it() {
    let told = |verdict: &Verdict| {
        assert_eq!((verdict.ignored_names, verdict.lost_slots_named), (0, 1));
        verdict.first_lost_slots_named[0].to_string()
    };
    // The heap was destroyed, and another one has its number and an owner in that place.
    let text = include_str!("recordings/lost-slot-and-the-same-heap-number.jsonl");
    let message = told(&judge_file(text));
    assert!(
        message.contains("and the heap was destroyed after that, so"),
        "{message}"
    );
    assert!(!message.contains("r2"), "{message}");
    // The new owner is another resource with the same id.
    let text = include_str!("recordings/lost-slot-and-the-same-id.jsonl");
    let message = told(&judge_file(text));
    assert!(
        message.contains("and the memory belongs to another r1 now, so"),
        "{message}"
    );
    // The resource has got only the second half again, and the place that is named belongs to
    // another one.
    let text = include_str!("recordings/lost-slot-of-which-another-has-the-first-half.jsonl");
    let message = told(&judge_file(text));
    assert!(
        message.contains("and the memory belongs to r7 now, so"),
        "{message}"
    );
    // Its slot begins before that place.
    let message = told(&judge_changed(text, |records| {
        records[3] = records[3].replace(r#""offset":65536"#, r#""offset":131072"#);
        for i in [0, 1, 5] {
            records[i] = records[i].replace(r#""offset":0"#, r#""offset":65536"#);
        }
        records[2] = records[2].replace(r#""bytes":65536"#, r#""bytes":131072"#);
    }));
    assert!(message.contains("belongs to r7 now, so"), "{message}");
    // Nobody has the first half.
    let message = told(&judge_changed(text, |records| drop(records.remove(2))));
    assert!(message.contains("in another slot now, so"), "{message}");
    // The resource has got the memory again itself, as part of a larger slot.
    let text = include_str!("recordings/lost-slot-and-the-same-id.jsonl");
    let message = told(&judge_changed(text, |records| {
        records.remove(4);
        records[4] = records[4].replace("65536", "131072");
        records[1] = records[1].replace(r#""offset": 0"#, r#""offset": 65536"#);
        records[2] = records[2].replace(r#""offset": 0"#, r#""offset": 65536"#);
        records[5] = records[5].replace(r#""offset": 0"#, r#""offset": 65536"#);
    }));
    assert!(
        message.contains("and has the memory in another slot now, so"),
        "{message}"
    );
}
