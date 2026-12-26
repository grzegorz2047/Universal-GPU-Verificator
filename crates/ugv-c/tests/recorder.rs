//! The recorder in C, `c/ugv_record.c`: does it write what `docs/FORMAT.md` describes, also from
//! many threads, and what is left if the program or the disk gives up?

mod common;

use common::{Compiler, Language, Program, compilers, root, run, scratch, test_program};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use ugv_cli::{ReferenceTarget, RuleSettings, judge_recording};
use ugv_core::Clock;
use ugv_core::live::SystemClock;
use ugv_judge::{Rule, Status};
use ugv_trace::{Input, OtherRecord, Outcome, Record, Recorder, Recording, Settings};

const LANGUAGES: [Language; 2] = [Language::C11, Language::Cpp11];

/// A test program in `tests/c/` together with the recorder.
fn with_recorder(name: &str, language: Language) -> Program {
    let mut program = test_program(name, language);
    program.sources.push(root().join("c/ugv_record.c"));
    program
}

/// The compiler of the system, for tests in which it makes no difference.
fn any_compiler() -> Option<Compiler> {
    compilers().first().copied()
}

fn read(path: &Path) -> Recording {
    let file = std::fs::File::open(path).unwrap();
    Recording::read(std::io::BufReader::new(file)).unwrap()
}

const BLOCK: usize = 64;

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// The recorder gives each record the next number. The example has gaps, as if records in
/// between had been dropped. This is the same file with all numbers in a row.
///
/// The last record of one example has a type that only a later version could have. The recorder
/// drops it, and that is the only one. Everything else stays, and the checksum is made as
/// `docs/FORMAT.md` says.
fn as_the_recorder_numbers_it(example: &[u8]) -> Vec<u8> {
    let mut bytes = example.to_vec();
    let last = bytes.len() - 2 * BLOCK;
    let unknown = word(&bytes, last + 16) & 0xffff == 700;
    if unknown {
        bytes.drain(last..last + BLOCK);
    }
    let records = BLOCK + (word(&bytes, 16) as usize).next_multiple_of(BLOCK);
    let footer = bytes.len() - BLOCK;
    let count = (footer - records) / BLOCK;
    let blocks = bytes[records..footer].as_chunks_mut::<BLOCK>().0;
    for (number, block) in (0u64..).zip(blocks) {
        assert!(word(block, 0) >= number);
        block[..8].copy_from_slice(&number.to_le_bytes());
    }
    bytes[footer + 8..footer + 16].copy_from_slice(&(count as u64).to_le_bytes());
    bytes[footer + 16..footer + 24].copy_from_slice(&u64::from(unknown).to_le_bytes());
    let covered = bytes[..footer]
        .iter()
        .chain(&bytes[footer + 8..footer + 24]);
    let checksum = covered.fold(0xcbf2_9ce4_8422_2325, |sum: u64, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    });
    bytes[footer + 24..footer + 32].copy_from_slice(&checksum.to_le_bytes());
    bytes
}

#[test]
fn the_examples_of_the_format_come_out_byte_for_byte() {
    let dir = scratch("same-bytes");
    for compiler in compilers() {
        for language in LANGUAGES {
            let program = compiler.build(&with_recorder("every_record", language));
            for name in ["minimal", "every-record"] {
                let example = root().join("docs/format-examples");
                let example = std::fs::read(example.join(format!("{name}.ugv"))).unwrap();
                let expected = as_the_recorder_numbers_it(&example);
                // This one has no gaps, so that nothing at all may differ.
                assert_eq!(expected == example, name == "minimal");
                let settings = dir.join(format!("{name}.json"));
                let length = word(&example, 16) as usize;
                std::fs::write(&settings, &example[BLOCK..BLOCK + length]).unwrap();
                let out = dir.join(format!("{name}-{compiler:?}-{language:?}.ugv"));
                run(&program, &[&name, &settings, &out]);
                assert!(
                    std::fs::read(&out).unwrap() == expected,
                    "{name} from {compiler:?} as {language:?} differs"
                );
            }
        }
    }
}

/// The same as `mix` in `record_threads.c`.
fn mix(x: u64) -> u64 {
    let x = (x ^ (x >> 31)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (x ^ (x >> 29)) >> 1 | 1
}

/// Lets 8 threads record while another one flushes, and looks at every record. Returns how
/// many there are, and how many were dropped.
fn check_threads(program: &Path, each: u64, memory: u64) -> (u64, u64) {
    const THREADS: u64 = 8;
    let out = program.with_extension(format!("{memory}.ugv"));
    let printed = run(
        program,
        &[
            &THREADS.to_string(),
            &each.to_string(),
            &memory.to_string(),
            &"0",
            &out,
        ],
    );
    let dropped: u64 = printed.split(' ').next().unwrap().parse().unwrap();
    // Reading fails if a sequence number occurs twice, or if the checksum is wrong.
    let recording = read(&out);
    std::fs::remove_file(&out).unwrap();
    assert!(recording.complete);
    let records = recording.records();
    let count = records.len() as u64;
    assert_eq!(recording.inputs.dropped(), dropped);
    // All numbers are below the total and none is there twice. So each is there or dropped.
    assert_eq!(count + dropped, THREADS * each);
    assert!(records.iter().all(|r| r.seq < THREADS * each));
    let mut next = [0; THREADS as usize];
    for r in &records {
        let (name, a, b, c, own) = match r.what {
            Record::Other(OtherRecord::Raw {
                kind: 40000,
                small,
                data,
            }) => {
                let [name, a, b, c, sum] = data;
                assert_eq!((small, sum), (c as u32, mix(c)), "{r:?}");
                (name, a, b, c, true)
            }
            Record::Outcome(Outcome::SlotAllocated {
                resource,
                heap,
                offset,
                bytes,
            }) => (resource.0, heap.0, offset, bytes, false),
            _ => panic!("nobody has recorded {r:?}"),
        };
        assert_eq!([a, b, c], [mix(name), mix(a), mix(b)], "{r:?}");
        let (thread, index) = ((name >> 32) as usize, name & 0xffff_ffff);
        assert_eq!((r.at_ns, own), (index, index % 2 == 0), "{r:?}");
        assert!(
            index >= next[thread],
            "thread {thread} is out of order: {r:?}"
        );
        next[thread] = index + 1;
    }
    (count, dropped)
}

#[test]
fn eight_threads_record_while_another_one_flushes() {
    let Some(compiler) = any_compiler() else {
        return;
    };
    let program = compiler.build(&with_recorder("record_threads", Language::C11));
    // Room for 2^21 records of 72 bytes, more than there are.
    let (count, dropped) = check_threads(&program, 250_000, 160 << 20);
    assert_eq!((count, dropped), (2_000_000, 0));
    // The least memory that is allowed.
    let (count, dropped) = check_threads(&program, 500_000, 8 << 10);
    println!("a queue that is too small: {count} written, {dropped} dropped");
    assert!(count > 1000 && dropped > 1_000_000);
}

/// `record_threads.c` compares the count of the recorder with what it could write.
fn check_a_disk_that_gets_full(program: &Path) {
    let out = program.with_extension("full.ugv");
    for memory in ["8192", "1000000"] {
        run(program, &[&"8", &"20000", &memory, &"0", &out, &"200000"]);
        let recording = read(&out);
        assert!(!recording.complete);
        assert!(recording.records().len() >= 200_000 / BLOCK);
    }
}

#[test]
fn a_disk_that_gets_full_while_threads_record_loses_nothing_uncounted() {
    if let Some(compiler) = any_compiler() {
        let mut program = with_recorder("record_threads", Language::C11);
        program.name = "record_threads-full".to_owned();
        check_a_disk_that_gets_full(&compiler.build(&program));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn the_sanitizers_find_nothing_in_the_recorder() {
    let mut jobs = Vec::new();
    for compiler in compilers() {
        for language in LANGUAGES {
            for (short, sanitizer) in [("tsan", "thread"), ("asan", "address,undefined")] {
                if compiler.sanitizes(sanitizer) {
                    jobs.push((compiler, language, short, sanitizer));
                }
            }
        }
    }
    std::thread::scope(|scope| {
        for (compiler, language, short, sanitizer) in jobs {
            scope.spawn(move || {
                let build = |source: &str| {
                    let mut program = with_recorder(source, language);
                    program.name = format!("{source}-{short}-{language:?}");
                    program.flags = vec![
                        format!("-fsanitize={sanitizer}"),
                        "-fno-sanitize-recover=all".to_owned(),
                    ];
                    compiler.build(&program)
                };
                let threads = build("record_threads");
                assert_eq!(check_threads(&threads, 20_000, 32 << 20).1, 0);
                assert!(check_threads(&threads, 20_000, 8 << 10).1 > 0);
                check_a_disk_that_gets_full(&threads);
                run(&build("record_bad_calls"), &[]);
            });
        }
    });
}

/// Judges a file as `ugv judge` does. Returns the notes of the report, too.
fn judge(path: &Path) -> (Recording, Vec<String>, Vec<(Rule, Status)>) {
    let recording = read(path);
    let verdict = judge_recording(&recording, &ReferenceTarget, &RuleSettings::default());
    let args = ["ugv", "judge", path.to_str().unwrap()].map(Into::into);
    assert_eq!(ugv_cli::run_with(&ReferenceTarget, args), 0);
    let notes = recording.notes();
    (recording, notes, verdict.unwrap().rules)
}

/// The program `cut_off.c`, and where its recording goes.
fn cut_off(how: &str) -> Option<PathBuf> {
    static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
    let build = |c: Compiler| c.build(&with_recorder("cut_off", Language::C11));
    let program = PROGRAM.get_or_init(|| any_compiler().map(build)).as_ref()?;
    let out = scratch("cut-off").join(format!("{how}.ugv"));
    run(program, &[&how, &out]);
    Some(out)
}

const NO_END: &str = "the recording has no end record and may be cut off";

fn reuse_was_checked(rules: &[(Rule, Status)]) -> bool {
    matches!(
        rules[0],
        (Rule::ReuseAfterFence, Status::Passed { checks: 1.. })
    )
}

#[test]
fn a_program_that_just_ends_leaves_everything_up_to_the_last_flush() {
    let Some(out) = cut_off("crash") else { return };
    let (recording, notes, rules) = judge(&out);
    assert!(!recording.complete);
    let records = recording.records();
    // 10 frames, a full queue, and one more frame after the lost records.
    let steps = records
        .iter()
        .filter(|r| r.what == Record::Input(Input::Maintenance));
    assert_eq!(records.len(), 44 + steps.count());
    assert_eq!(records.last().unwrap().seq, records.len() as u64 + 100 - 1);
    assert_eq!(recording.missing, 100);
    assert_eq!(notes, [NO_END]);
    assert!(reuse_was_checked(&rules), "{rules:?}");
    // Nothing is left of the frame that was not flushed.
    assert_eq!(records.last().unwrap().at_ns / 1_000_000, 12);
}

#[test]
fn a_disk_that_is_full_leaves_everything_that_was_written() {
    let Some(out) = cut_off("write-fails") else {
        return;
    };
    let (recording, notes, rules) = judge(&out);
    assert_eq!(std::fs::metadata(&out).unwrap().len() % 64, 10);
    // 10 frames before, frame 11, and what fitted of the others: one frame and one record.
    let seqs: Vec<u64> = recording.records().iter().map(|r| r.seq).collect();
    assert_eq!(seqs, (0..49).collect::<Vec<u64>>());
    assert!(!recording.complete);
    assert_eq!(notes, [NO_END]);
    assert!(reuse_was_checked(&rules), "{rules:?}");
}

#[test]
fn bad_calls_of_the_recorder_are_refused() {
    for compiler in compilers() {
        for language in LANGUAGES {
            run(
                &compiler.build(&with_recorder("record_bad_calls", language)),
                &[],
            );
        }
    }
}

#[test]
fn wrong_settings_are_noticed_by_the_reader_at_the_latest() {
    let Some(compiler) = any_compiler() else {
        return;
    };
    let program = with_recorder("record_bad_calls", Language::Cpp17);
    let program = compiler.build(&program);
    let out = program.with_extension("ugv");
    for (settings, works) in [
        (" \n{\"ugv\":1}\n", true),
        ("{}", true),
        ("{\"ugv\":1", false),
        ("{\"unit_bytes\":3}", false),
    ] {
        run(&program, &[&"settings", &settings, &out]);
        let bytes = std::fs::read(&out).unwrap();
        let recording = Recording::read(&bytes[..]);
        match recording {
            Ok(recording) => assert!(works && recording.records().len() == 1),
            Err(e) => {
                assert!(!works, "{settings}: {e}");
                assert!(e.to_string().starts_with("recording is damaged: "), "{e}");
            }
        }
    }
}

#[test]
fn one_wrong_value_does_not_spoil_the_recording() {
    for compiler in compilers() {
        let program = compiler.build(&with_recorder("record_bad_calls", Language::C11));
        let out = program.with_extension("values.ugv");
        let wrong: u64 = run(&program, &[&"values", &out]).trim().parse().unwrap();
        let recording = read(&out);
        let records = recording.records();
        let last = records.last().unwrap().seq;
        assert!(recording.complete);
        assert_eq!(records.len() as u64 + recording.inputs.dropped(), last + 1);
        assert!(recording.inputs.queues() <= 1024);
        // A good record before and after each wrong one, whose number is missing.
        for (n, record) in (0..=wrong).zip(&records) {
            let what = Record::Outcome(Outcome::StepDone { examined: n });
            assert_eq!((record.seq, &record.what), (2 * n, &what));
        }
    }
}

/// Only prints. `cargo test -p ugv-c --release --test recorder -- --ignored --nocapture`
#[test]
#[ignore = "measures time"]
fn what_a_record_costs_next_to_the_recorder_in_rust() {
    const RECORDS: u64 = 1_600_000;
    let compiler = any_compiler().unwrap();
    let program = compiler.build(&with_recorder("record_threads", Language::C11));
    println!("ns for one record, as a thread sees it, and how many were dropped");
    for (memory, kind) in [(256 << 20, "queue with room for all"), (2 << 20, "2 MiB")] {
        for threads in [1, 8] {
            let each = RECORDS / threads;
            for language in ["C", "Rust"] {
                let mut runs: Vec<(f64, u64)> = (0..7)
                    .map(|_| match language {
                        "C" => {
                            let numbers = [threads, each, memory, 2].map(|n| n.to_string());
                            let printed = run(&program, &numbers.each_ref().map(|n| n as _));
                            let (dropped, ns) = printed.trim().split_once(' ').unwrap();
                            (ns.parse().unwrap(), dropped.parse().unwrap())
                        }
                        _ => cost_in_rust(threads, each, memory as usize),
                    })
                    .collect();
                runs.sort_by(|a, b| a.0.total_cmp(&b.0));
                let (ns, dropped) = runs[3];
                println!("{kind:<24} {threads} threads {language:<5} {ns:>7.1} {dropped:>9}");
            }
        }
    }
}

/// The same as `record_threads.c` with the recorder of `ugv-trace`.
fn cost_in_rust(threads: u64, each: u64, memory: usize) -> (f64, u64) {
    let recorder = Recorder::new(std::io::sink(), &Settings::default(), memory).unwrap();
    let clock = SystemClock::new();
    let start = std::sync::Barrier::new(threads as usize);
    let times: Vec<(u64, u64)> = std::thread::scope(|scope| {
        let record = |thread: u64| {
            start.wait();
            let began = clock.now();
            for i in 0..each {
                let name = thread << 32 | i;
                let a = mix(name);
                let (b, c) = (mix(a), mix(mix(a)));
                if i % 2 == 0 {
                    recorder.custom(i, 40000, c as u32, [name, a, b, c, mix(c)]);
                } else {
                    let outcome = Outcome::SlotAllocated {
                        resource: ugv_trace::ResourceId(name),
                        heap: ugv_trace::HeapId(a),
                        offset: b,
                        bytes: c,
                    };
                    recorder.outcome(i, &outcome);
                }
            }
            (began, clock.now())
        };
        let all: Vec<_> = (0..threads)
            .map(|t| scope.spawn(move || record(t)))
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let began = times.iter().map(|t| t.0).min().unwrap();
    let ended = times.iter().map(|t| t.1).max().unwrap();
    let dropped = recorder.stats().dropped;
    recorder.finish().unwrap();
    ((ended - began) as f64 / each as f64, dropped)
}
