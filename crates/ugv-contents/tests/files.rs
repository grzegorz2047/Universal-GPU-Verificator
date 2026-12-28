//! Small files, one for each thing that docs/CONTENTS.md says.

use ugv_contents::{Missed, Outcome, Recording, Report, Rule, Status, Why, check, check_each};

const ALL: &str = "\"textures\",\"writes\",\"fills\",\"gpu-writes\",\"write-backs\",\"reads\",\
                   \"submissions\",\"waits\",\"fences\"";

/// A file with these lines, which are written without braces and with `'` for `"`.
fn file(lines: &str) -> String {
    with_head(&format!("\"contains\":[{ALL}]"), lines)
}

fn with_head(head: &str, lines: &str) -> String {
    let mut text = format!("{{\"ugv_contents\":1,{head}}}\n");
    let mut records = 0;
    for line in lines.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        let comma = if rest.is_empty() { "" } else { "," };
        let rest = rest.replace('\'', "\"");
        text += &format!("{{\"type\":\"{kind}\"{comma}{rest}}}\n");
        records += 1;
    }
    text + &format!("{{\"type\":\"end\",\"records\":{records},\"dropped\":0}}\n")
}

fn outcomes_of(text: &str) -> Vec<Outcome> {
    let recording = Recording::read("t", text.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let mut all = Vec::new();
    check_each(recording, &mut |read| all.push(read.outcome));
    all
}

fn outcomes(lines: &str) -> Vec<Outcome> {
    outcomes_of(&file(lines))
}

fn report(text: &str) -> Report {
    check(Recording::read("t", text.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{text}")))
}

const OLD: Outcome = Outcome::Wrong(Rule::UpToDate);
const NEVER: Outcome = Outcome::Wrong(Rule::Arrived);
const OVER: Outcome = Outcome::Wrong(Rule::NotOverwritten);
const RIGHT: Outcome = Outcome::Right;

/// Texture 1 with one level of 100 bytes.
const ONE: &str = "texture 'id':1,'levels':[[0,100]]\n";
const FILL: &str = "filled 'texture':1,'levels':[0,0],'from':'memory','queue':0\n";
const READ: &str = "read 'texture':1,'levels':[0,0],'queue':0\n";
const WRITE: &str = "written 'start':0,'bytes':100\n";
const PERHAPS: &str = "written 'start':0,'bytes':100,'possible':true\n";
const DRAWN: &str = "gpu-written 'texture':1,'levels':[0,0],'queue':0\n";
const SUBMIT: &str = "submitted 'queue':0,'submission':1\n";
const SECOND: &str = "submitted 'queue':0,'submission':2\n";

fn lines(all: &[&str]) -> Vec<Outcome> {
    outcomes(&all.concat())
}

fn document() -> Vec<String> {
    let text = include_str!("../../../docs/CONTENTS.md").replace('\r', "");
    let blocks = text.split("```").skip(1).step_by(2);
    blocks.map(str::to_owned).collect()
}

#[test]
fn the_example_gives_the_report_in_the_document() {
    let blocks = document();
    let mut examples = blocks
        .iter()
        .filter_map(|block| block.strip_prefix("json\n"));
    let first = report(examples.next().unwrap());
    assert_eq!((first.reads.right, first.reads.wrong), (1, 1));
    assert_eq!(first.faults[0].rule, Rule::Arrived);
    assert_eq!(first.faults[0].place.level, 0);
    let example = report(examples.next().unwrap()).text();
    let shown = blocks.iter().find_map(|block| block.strip_prefix("text\n"));
    let example = example.split("\nLIMITS").next().unwrap().trim_end();
    assert_eq!(example, shown.unwrap().trim_end(), "\n{example}\n");
}

#[test]
fn a_level_that_got_nothing_is_a_fault_even_if_the_write_is_only_possible() {
    assert_eq!(lines(&[ONE, WRITE, READ, SUBMIT]), [NEVER]);
    assert_eq!(lines(&[ONE, PERHAPS, READ, SUBMIT]), [NEVER]);
    let hash = "hash 'start':0,'bytes':100,'hash':'a'\n";
    assert_eq!(lines(&[ONE, hash, READ, SUBMIT]), [NEVER]);
    // Nobody ever wrote there.
    assert_eq!(
        lines(&[ONE, READ, SUBMIT]),
        [Outcome::Open(Why::NeverWritten)]
    );
    let zeros = "filled 'texture':1,'levels':[0,0],'from':'zeros','queue':0\n";
    assert_eq!(lines(&[ONE, WRITE, zeros, READ, SUBMIT]), [NEVER]);
    let open = [Outcome::Open(Why::NeverWritten)];
    assert_eq!(
        lines(&[ONE, PERHAPS, zeros, READ, SUBMIT]).len(),
        open.len()
    );
    assert!(matches!(
        lines(&[ONE, PERHAPS, zeros, READ, SUBMIT])[0],
        Outcome::Open(_)
    ));
    for (is_zero, outcome) in [("true", RIGHT), ("false", NEVER)] {
        let hash = format!("hash 'start':0,'bytes':100,'hash':'a','zeros':{is_zero}\n");
        assert_eq!(
            lines(&[ONE, PERHAPS, &hash, zeros, READ, SUBMIT]),
            [outcome]
        );
        let hash = format!("hash 'start':0,'bytes':100,'zeros':{is_zero}\n");
        assert_eq!(lines(&[ONE, zeros, &hash, READ, SUBMIT]), [outcome]);
    }
    let cleared = "written 'start':0,'bytes':100,'zeros':true\n";
    assert_eq!(lines(&[ONE, WRITE, cleared, zeros, READ, SUBMIT]), [RIGHT]);
}

#[test]
fn an_upload_counts_when_the_memory_was_read() {
    assert_eq!(lines(&[ONE, WRITE, FILL, READ, SUBMIT]), [RIGHT]);
    assert_eq!(lines(&[ONE, WRITE, FILL, WRITE, READ, SUBMIT]), [OLD]);
    let staged = "staged 'stage':7,'start':0,'bytes':100\n";
    let fill = "filled 'texture':1,'levels':[0,0],'from':{'stage':7},'queue':0\n";
    assert_eq!(lines(&[ONE, WRITE, staged, fill, READ, SUBMIT]), [RIGHT]);
    assert_eq!(
        lines(&[ONE, WRITE, staged, WRITE, fill, READ, SUBMIT]),
        [OLD]
    );
    // A later copy with the same number does not change what the upload got.
    assert_eq!(
        lines(&[ONE, WRITE, staged, fill, READ, WRITE, staged, SUBMIT]),
        [RIGHT]
    );
    assert_eq!(
        lines(&[ONE, WRITE, staged, WRITE, staged, fill, READ, SUBMIT]),
        [RIGHT]
    );
    // A copy of a part of the level.
    let staged = "staged 'stage':7,'start':0,'bytes':60\n";
    assert_eq!(lines(&[ONE, WRITE, staged, fill, READ, SUBMIT]), [NEVER]);
}

#[test]
fn a_hash_settles_a_write_that_is_only_possible() {
    let hash = |text: &str| format!("hash 'start':0,'bytes':100,'hash':'{text}'\n");
    let (a, b) = (hash("a"), hash("b"));
    assert_eq!(
        lines(&[ONE, WRITE, FILL, PERHAPS, READ, SUBMIT]),
        [Outcome::Open(Why::PossibleWrite)]
    );
    assert_eq!(
        lines(&[ONE, WRITE, &a, FILL, PERHAPS, &a, READ, SUBMIT]),
        [RIGHT]
    );
    assert_eq!(
        lines(&[ONE, WRITE, &a, FILL, PERHAPS, &b, READ, SUBMIT]),
        [OLD]
    );
    // It does the same for a program that knows pages only.
    assert_eq!(
        lines(&[ONE, PERHAPS, &a, FILL, PERHAPS, &b, READ, SUBMIT]),
        [OLD]
    );
    // Another possible write can bring the first state back.
    assert_eq!(
        lines(&[ONE, WRITE, &a, FILL, PERHAPS, &b, PERHAPS, READ, SUBMIT]),
        [Outcome::Open(Why::PossibleWrite)]
    );
    // The same bytes again, although the write was called certain.
    assert_eq!(
        lines(&[ONE, WRITE, &a, FILL, WRITE, &a, READ, SUBMIT]),
        [RIGHT]
    );
    // It holds what was there in between.
    let between = [ONE, WRITE, &a, WRITE, FILL, WRITE, &a, READ, SUBMIT];
    assert_eq!(lines(&between), [Outcome::Open(Why::PossibleWrite)]);
    let between = [ONE, WRITE, &a, WRITE, &b, FILL, WRITE, &a, READ, SUBMIT];
    assert_eq!(lines(&between), [OLD]);
    // Where the GPU has written once, names do not come back, but the hashes still show it.
    let drawn = [ONE, DRAWN, SUBMIT, WRITE, &a, FILL, WRITE, &a, READ, SECOND];
    assert_eq!(lines(&drawn), [RIGHT]);
    let drawn = [ONE, DRAWN, SUBMIT, WRITE, &a, FILL, WRITE, &b, READ, SECOND];
    assert_eq!(lines(&drawn), [OLD]);
}

/// The upload took the memory before the draw was written back. Only the hashes show that the draw
/// brought the same bytes again.
#[test]
fn a_draw_can_bring_the_same_bytes_again() {
    let with = |last: &str| {
        let text = format!(
            "texture 'id':1,'levels':[[100,100],[0,100]],'loose':true,'older':true
             texture 'id':2,'levels':[[100,100]],'older':true
             hash 'start':100,'bytes':100,'hash':'a'
             filled 'texture':2,'levels':[0,0],'from':'memory','queue':1,'list':3
             read 'texture':2,'levels':[0,0],'queue':1,'list':3
             written 'start':50,'bytes':150,'possible':true,'queue':2,'list':4
             gpu-written 'texture':1,'levels':[0,0],'queue':0
             read-back 'texture':1,'level':0,'stage':5,'queue':0
             submitted 'queue':0,'submission':9
             fence-completed 'queue':0,'submission':9
             written-back 'stage':5
             {last}
             submitted 'queue':1,'submission':7,'list':3\n"
        );
        let head = format!("\"moment\":\"submitted\",\"contains\":[{ALL}]");
        outcomes_of(&with_head(&head, &text))
    };
    assert_eq!(with("hash 'start':100,'bytes':100,'hash':'a'"), [RIGHT]);
    assert_eq!(with("hash 'start':100,'bytes':100,'hash':'b'"), [OLD]);
    assert_eq!(with(""), [OLD]);
}

#[test]
fn only_what_is_read_counts() {
    let two = "texture 'id':1,'levels':[[0,100],[100,50]]
               texture 'id':2,'levels':[[20,30]]
               written 'start':0,'bytes':150
               filled 'texture':1,'levels':[1,1],'from':'memory','queue':0
               filled 'texture':2,'levels':[0,0],'from':'memory','queue':0
               read 'texture':1,'levels':[1,1],'queue':0
               read 'texture':2,'levels':[0,0],'queue':0\n";
    assert_eq!(lines(&[two, SUBMIT]), [RIGHT, RIGHT]);
    let all = "read 'texture':1,'levels':[0,1],'queue':0\n";
    assert_eq!(lines(&[two, all, SUBMIT]), [RIGHT, RIGHT, NEVER, RIGHT]);
    // A part of a level.
    let half = "filled 'texture':1,'levels':[0,0],'part':[0,50],'from':'memory','queue':0\n";
    let read =
        |from: u32| format!("read 'texture':1,'levels':[0,0],'part':[{from},50],'queue':0\n");
    let found = lines(&[ONE, WRITE, half, &read(0), &read(50), READ, SUBMIT]);
    assert_eq!(found, [RIGHT, NEVER, NEVER]);
}

#[test]
fn what_the_gpu_wrote_is_the_truth_until_the_application_writes_again() {
    assert_eq!(lines(&[ONE, WRITE, DRAWN, READ, SUBMIT]), [RIGHT]);
    assert_eq!(lines(&[ONE, WRITE, DRAWN, FILL, READ, SUBMIT]), [OVER]);
    assert_eq!(lines(&[ONE, WRITE, DRAWN, WRITE, READ, SUBMIT]), [OLD]);
    assert_eq!(
        lines(&[ONE, WRITE, DRAWN, WRITE, FILL, READ, SUBMIT]),
        [RIGHT]
    );
    // Another texture on the same range has to get it.
    let two = "texture 'id':2,'levels':[[0,100]]\n";
    let read = "read 'texture':2,'levels':[0,0],'queue':0\n";
    let fill = "filled 'texture':2,'levels':[0,0],'from':'memory','queue':0\n";
    let copy = "filled 'texture':2,'levels':[0,0],'from':{'texture':1,'level':0},'queue':0\n";
    assert_eq!(lines(&[ONE, two, WRITE, fill, DRAWN, read, SUBMIT]), [OLD]);
    assert_eq!(
        lines(&[ONE, two, WRITE, fill, DRAWN, copy, read, SUBMIT]),
        [RIGHT]
    );
    // Or it comes back through the memory.
    let back = "read-back 'texture':1,'level':0,'stage':1,'queue':0\n";
    let fence = "fence-completed 'queue':0,'submission':1\n";
    let written = "written-back 'stage':1\n";
    let submit = "submitted 'queue':0,'submission':2\n";
    let good = [
        ONE, two, WRITE, DRAWN, back, SUBMIT, fence, written, fill, read, submit,
    ];
    assert_eq!(lines(&good), [RIGHT]);
    let without = [
        ONE, two, WRITE, DRAWN, back, SUBMIT, fence, fill, read, submit,
    ];
    assert_eq!(lines(&without), [OLD]);
    // Older data written back over newer data of the application.
    let late = [
        ONE, two, WRITE, DRAWN, back, SUBMIT, fence, WRITE, written, fill, read, submit,
    ];
    assert_eq!(lines(&late), [OLD]);
}

#[test]
fn an_unknown_part_that_is_lost_is_open() {
    let some = "gpu-written 'texture':1,'levels':[0,0],'part':'some','queue':0\n";
    assert_eq!(lines(&[ONE, WRITE, FILL, some, READ, SUBMIT]), [RIGHT]);
    let open = [Outcome::Open(Why::SomePart)];
    assert_eq!(lines(&[ONE, WRITE, some, FILL, READ, SUBMIT]), open);
    assert_eq!(lines(&[ONE, WRITE, FILL, some, FILL, READ, SUBMIT]), open);
    // It could be just what was missing.
    assert_eq!(lines(&[ONE, WRITE, some, READ, SUBMIT]), open);
}

#[test]
fn work_that_writes_into_the_memory_is_seen_after_the_fence() {
    let job = "written 'start':0,'bytes':100,'queue':0\n";
    let fence = "fence-completed 'queue':0,'submission':1\n";
    let submit = "submitted 'queue':0,'submission':2\n";
    assert_eq!(
        lines(&[ONE, WRITE, job, SUBMIT, fence, FILL, READ, submit]),
        [RIGHT]
    );
    let early = lines(&[ONE, WRITE, job, SUBMIT, FILL, READ, submit]);
    assert_eq!(early, [Outcome::Open(Why::Order)]);
    // Before the submission, it surely did not happen.
    assert_eq!(lines(&[ONE, WRITE, job, FILL, READ, SUBMIT]), [OLD]);
    // The GPU itself sees it in the order of its work.
    let itself = "filled 'texture':1,'levels':[0,0],'from':'memory-when-run','queue':0\n";
    assert_eq!(lines(&[ONE, WRITE, job, itself, READ, SUBMIT]), [RIGHT]);
    assert_eq!(lines(&[ONE, WRITE, itself, job, READ, SUBMIT]), [OLD]);
    let race = lines(&[ONE, WRITE, itself, READ, SUBMIT, WRITE]);
    assert_eq!(race, [Outcome::Open(Why::WhileRead)]);
    assert_eq!(
        lines(&[ONE, WRITE, itself, READ, SUBMIT, fence, WRITE]),
        [RIGHT]
    );
}

#[test]
fn queues_are_in_order_only_if_something_says_so() {
    let fill = "filled 'texture':1,'levels':[0,0],'from':'memory','queue':1\n";
    let first = "submitted 'queue':1,'submission':1\n";
    let wait = "queue-waits 'queue':0,'for':1,'submission':1\n";
    let fence = "fence-completed 'queue':1,'submission':1\n";
    let open = [Outcome::Open(Why::Order)];
    assert_eq!(lines(&[ONE, WRITE, fill, first, READ, SUBMIT]), open);
    assert_eq!(
        lines(&[ONE, WRITE, fill, first, wait, READ, SUBMIT]),
        [RIGHT]
    );
    assert_eq!(
        lines(&[ONE, WRITE, fill, first, fence, READ, SUBMIT]),
        [RIGHT]
    );
    // The wait can come before what it waits for.
    assert_eq!(
        lines(&[ONE, WRITE, fill, wait, READ, SUBMIT, first]),
        [RIGHT]
    );
    // Wrong in every order.
    assert_eq!(
        lines(&[ONE, WRITE, fill, WRITE, first, READ, SUBMIT]),
        [OLD]
    );
    // Through a third queue.
    let third = "queue-waits 'queue':2,'for':1,'submission':1
                 submitted 'queue':2,'submission':1
                 queue-waits 'queue':0,'for':2,'submission':1\n";
    assert_eq!(
        lines(&[ONE, WRITE, fill, first, third, READ, SUBMIT]),
        [RIGHT]
    );
}

#[test]
fn work_that_was_thrown_away_or_not_submitted_does_nothing() {
    let fill = "filled 'texture':1,'levels':[0,0],'from':'memory','queue':0,'list':1\n";
    let submit = "submitted 'queue':0,'submission':2,'list':1\n";
    let gone = "discarded 'queue':0,'list':1\n";
    let found = |all: &[&str]| {
        let report = report(&file(&all.concat()));
        let [fault] = &report.faults[..] else {
            panic!("{}", report.text())
        };
        (fault.rule, fault.missed)
    };
    assert_eq!(
        found(&[ONE, WRITE, fill, gone, READ, SUBMIT]),
        (Rule::Arrived, Missed::Discarded)
    );
    assert_eq!(
        found(&[ONE, WRITE, fill, READ, SUBMIT]),
        (Rule::Arrived, Missed::NotSubmitted)
    );
    assert_eq!(
        found(&[ONE, WRITE, fill, READ, SUBMIT, submit]),
        (Rule::Arrived, Missed::TooLate)
    );
    assert_eq!(
        found(&[ONE, WRITE, READ, SUBMIT]),
        (Rule::Arrived, Missed::Never)
    );
    // Thrown away after it was submitted: that work goes on.
    let read = "read 'texture':1,'levels':[0,0],'queue':0\nsubmitted 'queue':0,'submission':3\n";
    assert_eq!(lines(&[ONE, WRITE, fill, submit, gone, read]), [RIGHT]);
}

#[test]
fn a_list_that_is_submitted_again_reads_what_is_there_then() {
    let read = "read 'texture':1,'levels':[0,0],'queue':0,'list':5\n";
    let again = |number: u32| format!("submitted 'queue':0,'submission':{number},'list':5\n");
    let fill = "submitted 'queue':0,'submission':8\n";
    let found = [
        ONE,
        WRITE,
        FILL,
        SUBMIT,
        read,
        &again(2),
        WRITE,
        &again(3),
        FILL,
        fill,
        &again(9),
    ];
    assert_eq!(lines(&found), [RIGHT, OLD, RIGHT]);
}

#[test]
fn the_moment_can_be_that_of_the_submission() {
    let all = [ONE, WRITE, FILL, READ, WRITE, SUBMIT].concat();
    assert_eq!(outcomes(&all), [RIGHT]);
    let head = format!("\"moment\":\"submitted\",\"contains\":[{ALL}]");
    assert_eq!(outcomes_of(&with_head(&head, &all)), [OLD]);
    // A newer state than the read asked for.
    let read = "read 'texture':1,'levels':[0,0],'queue':0,'list':5\n";
    let submit = "submitted 'queue':0,'submission':2,'list':5\n";
    let newer = [ONE, WRITE, read, WRITE, FILL, SUBMIT, submit].concat();
    assert_eq!(outcomes(&newer), [Outcome::Open(Why::Newer)]);
    assert_eq!(outcomes_of(&with_head(&head, &newer)), [RIGHT]);
}

#[test]
fn what_is_only_possible_is_open() {
    let bound = "read 'texture':1,'levels':[0,0],'possible':true,'queue':0\n";
    let open = [Outcome::Open(Why::PossibleRead)];
    assert_eq!(lines(&[ONE, WRITE, bound, SUBMIT]), open);
    assert_eq!(lines(&[ONE, WRITE, FILL, bound, SUBMIT]), [RIGHT]);
    let loose = "texture 'id':1,'loose':true,'levels':[[0,100]]\n";
    let part = "written 'start':50,'bytes':10\n";
    let found = lines(&[loose, WRITE, FILL, part, READ, SUBMIT]);
    assert_eq!(found, [Outcome::Open(Why::Loose)]);
    assert_eq!(lines(&[loose, WRITE, FILL, WRITE, READ, SUBMIT]), [OLD]);
    let older = "texture 'id':1,'older':true,'levels':[[0,100]]\n";
    assert_eq!(
        lines(&[older, WRITE, READ, SUBMIT]),
        [Outcome::Open(Why::Older)]
    );
}

#[test]
fn copies_are_followed() {
    let two = "texture 'id':2,'levels':[[200,100]]\nwritten 'start':200,'bytes':100\n";
    let read = "read 'texture':2,'levels':[0,0],'queue':0\n";
    let wrong = "filled 'texture':2,'levels':[0,0],'from':{'texture':1,'level':0},'queue':0\n";
    // Bytes that never belonged there.
    assert_eq!(
        lines(&[ONE, two, WRITE, FILL, wrong, read, SUBMIT]),
        [NEVER]
    );
    // The application asked for the copy, so that is what should be there.
    let copy = "gpu-written 'texture':2,'levels':[0,0],'from':{'texture':1,'level':0},'queue':0\n";
    assert_eq!(
        lines(&[ONE, two, WRITE, FILL, copy, read, SUBMIT]),
        [RIGHT, RIGHT]
    );
    assert_eq!(
        lines(&[ONE, two, WRITE, copy, read, SUBMIT]),
        [NEVER, NEVER]
    );
    // The same hash means the same bytes, wherever they are.
    let hashes = "hash 'start':0,'bytes':100,'hash':'x'\nhash 'start':200,'bytes':100,'hash':'x'\n";
    assert_eq!(
        lines(&[ONE, two, WRITE, hashes, FILL, wrong, read, SUBMIT]),
        [RIGHT]
    );
}

#[test]
fn what_is_missing_is_skipped_by_name() {
    let all = [ONE, WRITE, READ, SUBMIT].concat();
    for kind in ["writes", "fills", "gpu-writes", "submissions"] {
        let head = format!("\"contains\":[{ALL}]").replace(&format!("\"{kind}\""), "\"textures\"");
        let report = report(&with_head(&head, &all));
        assert!(!report.is_broken());
        assert_eq!(report.reads.open, 1);
        for rule in &report.rules {
            let Status::Skipped { why } = &rule.status else {
                panic!("{}", report.text())
            };
            assert!(why.contains(kind), "{why}");
        }
    }
    let dropped = file(&all).replace("\"dropped\":0", "\"dropped\":3");
    let report_of = report(&dropped);
    assert!(!report_of.is_broken());
    assert!(report_of.text().contains("WARNING: 3 records were dropped"));
    // A texture that is not described is counted, if the file says that some are missing.
    let head = format!("\"contains\":[{ALL}]").replace("\"textures\",", "");
    let report = report(&with_head(
        &head,
        &all.replace("'texture':1", "'texture':9"),
    ));
    assert!(
        report
            .text()
            .contains("1 records about textures that are not described")
    );
}

#[test]
fn a_cut_off_line_is_a_warning_and_all_else_an_error() {
    let whole = file(&[ONE, WRITE, FILL, READ, SUBMIT].concat());
    let end = whole.trim_end().rfind('\n').unwrap() + 1;
    for cut in end + 1..whole.len() - 2 {
        let report = report(&whole[..cut]);
        assert_eq!(report.reads.right, 1);
        assert!(
            report.notes[0].contains("the last line, 7, is cut off"),
            "{:?}",
            report.notes
        );
    }
    let report = report(&whole[..end]);
    assert!(report.notes[0].contains("has no `end`"));

    let error = |text: &str| Recording::read("t", text.as_bytes()).unwrap_err();
    assert_eq!(error(""), "the file is empty");
    assert!(error("{\"ugv_contents\":2}").contains("line 1: version 2 is not known"));
    assert!(error("{\"type\":\"end\",\"records\":0}").contains("line 1: "));
    assert!(error("{\"ugv_contents\":1}").contains("`contains` is missing"));
    let head = "{\"ugv_contents\":1,\"contains\":[\"write\"]}";
    assert!(error(head).contains("`write` in `contains` is not known, only textures, writes"));
    let cut_first = format!("{}\n{}", &whole[..end - 4], &whole[end..]);
    assert!(error(&cut_first).starts_with("line 6: "));

    let cases = [
        (
            "writen 'start':0,'bytes':1",
            "line 2: unknown variant `writen`",
        ),
        ("written 'start':0", "line 2: `bytes` is missing"),
        ("written 'start':0,'bytes':0", "more than 0 bytes"),
        (
            "written 'start':18446744073709551615,'bytes':2",
            "ends after 2^63",
        ),
        (
            "written 'start':0,'bytes':1,'texture':1",
            "`texture` does not belong to this type",
        ),
        (
            "written 'start':0,'bytes':1,'list':1",
            "`list` needs a `queue`",
        ),
        ("written 'start':-1,'bytes':1", "line 2: invalid value"),
        (
            "read 'texture':4,'levels':[0,0],'queue':0",
            "line 2: there is no texture 4",
        ),
        ("texture 'id':1,'levels':[]", "a texture needs a level"),
        ("texture 'id':1,'levels':[0,1]", "`levels` has to be a list"),
        ("texture 'id':1,'levels':[[0,1],3]", "are mixed in `levels`"),
        (
            "fence-completed 'queue':0,'submission':4",
            "queue 0 has no submission 4 yet",
        ),
        (
            "queue-waits 'queue':0,'for':0,'submission':4",
            "cannot wait for itself",
        ),
        (
            "written-back 'stage':4",
            "there was no `read-back` into stage 4",
        ),
        ("hash 'start':0,'bytes':1", "`hash` is missing"),
    ];
    for (line, what) in cases {
        let found = error(&file(line));
        assert!(found.contains(what), "{line}: {found}");
    }
    let after = |line: &str| error(&file(&format!("{ONE}{line}")));
    let cases = [
        (
            "read 'texture':1,'levels':[0,1],'queue':0",
            "has 1 levels, and no level 1",
        ),
        ("read 'texture':1,'levels':[1,0],'queue':0", "goes back"),
        ("read 'texture':1,'levels':[0,0]", "`queue` is missing"),
        (
            "read 'texture':1,'levels':[0,0],'queue':0,'list':0",
            "0 is not a number for a list",
        ),
        (
            "read 'texture':1,'levels':[0,0],'queue':0,'part':[50,51]",
            "the part ends at 101",
        ),
        (
            "read 'texture':1,'levels':[0,0],'queue':0,'part':'all'",
            "`part` is",
        ),
        (
            "texture 'id':1,'levels':[[0,1]]",
            "there is a texture 1 already",
        ),
        (
            "filled 'texture':1,'levels':[0,0],'queue':0",
            "`from` is missing",
        ),
        (
            "filled 'texture':1,'levels':[0,0],'queue':0,'from':'here'",
            "`from` is",
        ),
        (
            "filled 'texture':1,'levels':[0,0],'queue':0,'from':{'stage':3}",
            "nothing was `staged` as 3",
        ),
        (
            "filled 'texture':1,'levels':[0,0],'queue':0,'part':[0,5],'from':{'texture':1,'level':0}",
            "a copy of 100 bytes does not fit into 5 bytes",
        ),
    ];
    for (line, what) in cases {
        let found = after(line);
        assert!(found.contains(what), "{line}: {found}");
        assert!(found.starts_with("line 3: "), "{found}");
    }
    let twice = format!("{SUBMIT}submitted 'queue':0,'submission':2\n{SUBMIT}");
    assert!(error(&file(&twice)).contains("line 4: submission 1 was used before"));
    let more = whole.clone() + "{\"type\":\"frame\",\"frame\":1}\n";
    assert!(error(&more).contains("line 8: there is something after the `end`"));
}

#[test]
fn hashes_that_lead_back_and_forth_come_to_an_end() {
    let hash = |start: u32, bytes: u32, text: &str| {
        format!("hash 'start':{start},'bytes':{bytes},'hash':'{text}'\n")
    };
    let (p, q) = (hash(0, 60, "p"), hash(40, 60, "q"));
    let some = "written 'start':40,'bytes':20,'possible':true\n";
    // The first name leads to the second one, and later the second one to the first.
    let found = lines(&[ONE, WRITE, &p, some, &q, &p, &q, FILL, READ, SUBMIT]);
    assert_eq!(found, [RIGHT]);
}

#[test]
fn two_levels_that_nobody_filled_are_not_equal() {
    let two = "texture 'id':2,'levels':[[0,100]]\n";
    let back = "read-back 'texture':1,'level':0,'stage':1,'queue':0\n";
    let fence = "fence-completed 'queue':0,'submission':1\n";
    let hash = "hash 'start':0,'bytes':100,'hash':'a'\n";
    let read = "read 'texture':2,'levels':[0,0],'queue':0\nsubmitted 'queue':0,'submission':2\n";
    let written = "written-back 'stage':1\n";
    let all = [
        ONE, two, WRITE, back, SUBMIT, fence, written, hash, WRITE, hash, read,
    ];
    assert_ne!(lines(&all), [RIGHT]);
}

#[test]
fn a_part_that_the_gpu_left_alone_can_be_newer_than_the_read() {
    let fill = "filled 'texture':1,'levels':[0,0],'from':'memory','queue':0,'list':5\n";
    let read = "read 'texture':1,'levels':[0,0],'queue':0,'list':5\n";
    let some = "gpu-written 'texture':1,'levels':[0,0],'part':'some','queue':0\n";
    let submit = "submitted 'queue':0,'submission':2,'list':5\n";
    let found = lines(&[ONE, WRITE, fill, read, WRITE, some, SUBMIT, submit]);
    assert!(matches!(found[..], [Outcome::Open(_)]), "{found:?}");
}

#[test]
fn a_list_number_that_comes_again_is_not_certain_without_reads() {
    let fill = "filled 'texture':1,'levels':[0,0],'from':'memory','queue':0,'list':5\n";
    let again = |number: u32| format!("submitted 'queue':0,'submission':{number},'list':5\n");
    let all = [
        ONE,
        WRITE,
        fill,
        &again(2),
        WRITE,
        FILL,
        SUBMIT,
        &again(3),
        READ,
    ];
    let all = all.concat() + "submitted 'queue':0,'submission':4\n";
    // The old upload runs once more, over the new state.
    assert_eq!(outcomes(&all), [OVER]);
    let head = format!("\"contains\":[{ALL}]").replace("\"reads\",", "");
    let report = report(&with_head(&head, &all));
    assert!(!report.is_broken());
    assert!(
        report.notes[0].contains("submits a list again"),
        "{:?}",
        report.notes
    );
}

#[test]
fn two_writes_that_are_only_possible_can_both_have_brought_zeros() {
    let some = "written 'start':0,'bytes':100,'possible':true,'zeros':true\n";
    let gpu = "gpu-written 'texture':1,'levels':[0,0],'queue':0\n";
    let zeros = "gpu-written 'texture':1,'levels':[0,0],'part':'some','from':'zeros','queue':0\n";
    let found = lines(&[ONE, some, gpu, zeros, FILL, READ, SUBMIT]);
    assert!(matches!(found[..], [Outcome::Open(_)]), "{found:?}");
}

#[test]
fn one_fence_at_the_end_does_not_finish_all_lists() {
    let work = |list: u32| {
        format!(
            "filled 'texture':1,'levels':[0,0],'from':'memory-when-run','queue':0,'list':{list}\n"
        )
    };
    let submit = |list: u32| format!("submitted 'queue':0,'submission':1,'list':{list}\n");
    let fence = |number: u32| format!("fence-completed 'queue':0,'submission':{number}\n");
    let submitted = |number: u32| format!("submitted 'queue':0,'submission':{number}\n");
    let begin = [
        ONE,
        WRITE,
        &work(1),
        &work(2),
        &submit(1),
        &submit(2),
        &fence(1),
    ]
    .concat();
    // The second upload may still wait when the application writes again.
    let short = [&begin, READ, WRITE, &submitted(2)].concat();
    assert_eq!(outcomes(&short), [Outcome::Open(Why::WhileRead)]);
    assert_eq!(outcomes(&(short + &fence(2))), [RIGHT]);
}

const SOME: &str = "written 'start':0,'bytes':100,'possible':true\n";
const HASH: &str = "hash 'start':0,'bytes':100,'hash':'a'\n";
const JOB: &str = "written 'start':0,'bytes':100,'possible':true,'queue':0\n";
const LATER: &str = "submitted 'queue':0,'submission':2\n";

#[test]
fn the_same_bytes_again_can_be_newer_than_what_the_gpu_wrote() {
    let gpu = "gpu-written 'texture':1,'levels':[0,0],'queue':0\n";
    let all = [
        ONE, WRITE, gpu, SUBMIT, HASH, SOME, HASH, FILL, SOME, READ, LATER,
    ];
    let found = lines(&all);
    assert!(matches!(found[..], [Outcome::Open(_)]), "{found:?}");
}

#[test]
fn a_copy_to_an_unknown_part_brings_no_new_bytes() {
    let two = "texture 'id':2,'levels':[[200,100]]\n";
    let gpu = "gpu-written 'texture':1,'levels':[0,0],'queue':0\n";
    let there = "gpu-written 'texture':2,'levels':[0,0],'part':'some',\
                 'from':{'texture':1,'level':0},'queue':0\n";
    let back = "filled 'texture':1,'levels':[0,0],'from':{'texture':2,'level':0},'queue':0\n";
    let found = lines(&[ONE, two, gpu, there, back, READ, SUBMIT]);
    assert!(matches!(found[..], [RIGHT, Outcome::Open(_)]), "{found:?}");
}

#[test]
fn a_job_can_write_after_the_processor_until_its_fence() {
    let job = "written 'start':0,'bytes':100,'queue':0\n";
    let fence = "fence-completed 'queue':0,'submission':1\n";
    let found = lines(&[ONE, job, SUBMIT, WRITE, fence, SOME, FILL, READ, LATER]);
    assert_eq!(found, [Outcome::Open(Why::Order)]);
}

#[test]
fn bytes_that_came_back_stay_uncertain_after_a_possible_write() {
    let all = [ONE, WRITE, FILL, HASH, JOB, WRITE, HASH, READ, SUBMIT].concat();
    let head = format!("\"contains\":[{ALL}],\"moment\":\"submitted\"");
    let report = report(&with_head(&head, &all));
    assert!(!report.is_broken());
}

#[test]
fn an_upload_after_a_gpu_write_is_open_without_write_backs() {
    let all = [ONE, WRITE, DRAWN, SUBMIT, FILL, READ, LATER].concat();
    assert_eq!(outcomes(&all), [OVER]);
    let head = format!("\"contains\":[{ALL}]").replace("\"write-backs\",", "");
    let found = outcomes_of(&with_head(&head, &all));
    assert_eq!(found, [Outcome::Open(Why::WriteBacks)]);
}

#[test]
fn a_copy_that_converts_brings_something_unknown() {
    let two = "texture 'id':2,'levels':[[0,100]]\n";
    let copy = |converts: &str| {
        format!(
            "filled 'texture':2,'levels':[0,0],'from':{{'texture':1,'level':0}}{converts},'queue':0\n"
        )
    };
    let read = "read 'texture':2,'levels':[0,0],'queue':0\n";
    let plain = lines(&[ONE, two, WRITE, FILL, &copy(""), read, SUBMIT]);
    assert_eq!(plain, [RIGHT]);
    let found = lines(&[
        ONE,
        two,
        WRITE,
        FILL,
        &copy(",'converts':true"),
        read,
        SUBMIT,
    ]);
    assert_eq!(found, [Outcome::Open(Why::Converts)]);
}

#[test]
fn lines_and_queues_can_contradict_each_other() {
    let draw =
        |list: u32| format!("gpu-written 'texture':1,'levels':[0,0],'queue':0,'list':{list}\n");
    let submit = |list: u32| format!("submitted 'queue':0,'submission':{list},'list':{list}\n");
    let read = [FILL, READ, "submitted 'queue':0,'submission':3\n"].concat();
    // By their lines, the second draw is newer than the write, and the write is newer than the
    // first draw. But the first draw runs after the second one.
    let all = [
        ONE,
        &draw(1),
        WRITE,
        &draw(2),
        &submit(2),
        &submit(1),
        &read,
    ];
    assert_eq!(lines(&all), [Outcome::Open(Why::Order)]);
}

#[test]
fn bytes_that_came_back_are_known_at_another_address_too() {
    // Texture 2 lies elsewhere and gets what texture 1 held, and should hold, at two moments.
    let two = "texture 'id':2,'levels':[[200,100]]\n";
    let copy = "gpu-written 'texture':2,'levels':[0,0],'from':{'texture':1,'level':0},'queue':0\n";
    let read = "read 'texture':2,'levels':[0,0],'queue':0\n";
    let job = "written 'start':0,'bytes':100,'queue':0,'list':9\n";
    let all = [
        ONE, two, job, WRITE, FILL, HASH, WRITE, HASH, copy, read, SUBMIT,
    ];
    let found = lines(&all);
    assert!(
        !found.iter().any(|one| matches!(one, Outcome::Wrong(_))),
        "{found:?}"
    );
}

#[test]
fn a_possible_write_can_bring_what_was_written_back() {
    let back = "read-back 'texture':1,'level':0,'stage':1,'queue':0\n";
    let written = "written-back 'stage':1\n";
    let fence = "fence-completed 'queue':0,'submission':1\n";
    // Nobody filled the level. What it holds comes into the memory, and perhaps once more.
    let begin = [ONE, WRITE, back, SUBMIT, fence, written].concat();
    let all = [&begin, HASH, SOME, HASH, READ, LATER].concat();
    let found = outcomes(&all);
    assert!(matches!(found[..], [Outcome::Open(_)]), "{found:?}");
    // Without the write, nothing asked for these bytes.
    assert_eq!(outcomes(&[&begin, HASH, READ, LATER].concat()), [NEVER]);
}

#[test]
fn a_hash_of_a_larger_range_can_bring_an_earlier_state_back() {
    let hash = |bytes: u32, text: &str| format!("hash 'start':0,'bytes':{bytes},'hash':'{text}'\n");
    let large = "written 'start':0,'bytes':200\n";
    let job = "written 'start':0,'bytes':200,'queue':0,'list':9\n";
    // The level has the hash "a", then "b". Then the larger range gets back its first bytes.
    let all = [
        ONE,
        job,
        large,
        &hash(100, "a"),
        &hash(200, "x"),
        FILL,
        WRITE,
        &hash(100, "b"),
        large,
        &hash(200, "x"),
        READ,
        SUBMIT,
    ];
    let found = lines(&all);
    assert!(!matches!(found[..], [Outcome::Wrong(_)]), "{found:?}");
}

/// Without this kind in `contains`.
fn head_without(kind: &str) -> String {
    let head = format!("\"contains\":[{ALL}]");
    let shorter = head.replace(&format!("\"{kind}\""), "");
    assert_ne!(head, shorter);
    shorter
        .replace(",,", ",")
        .replace("[,", "[")
        .replace(",]", "]")
}

const FAR: &str = "texture 'id':2,'levels':[[200,100]]\n";
const FAR_COPY: &str =
    "filled 'texture':2,'levels':[0,0],'from':{'texture':1,'level':0},'queue':0\n";
const FAR_READ: &str = "read 'texture':2,'levels':[0,0],'queue':0\n";
const FAR_WRITE: &str = "written 'start':200,'bytes':100\n";

fn hash(start: u32, bytes: u32, text: &str) -> String {
    format!("hash 'start':{start},'bytes':{bytes},'hash':'{text}'\n")
}

#[test]
fn hashes_of_all_pages_together_show_that_a_level_is_right() {
    let (a, b) = (hash(0, 50, "x"), hash(50, 50, "y"));
    let (c, d) = (hash(200, 50, "x"), hash(250, 50, "y"));
    let begin = [ONE, FAR, WRITE, FAR_WRITE, &a, &b, &c].concat();
    let end = [FILL, FAR_COPY, FAR_READ, SUBMIT].concat();
    assert_eq!(outcomes(&[&begin, d.as_str(), &end].concat()), [RIGHT]);
    // One page is not enough.
    assert_eq!(outcomes(&[&begin, end.as_str()].concat()), [NEVER]);
}

#[test]
fn a_hash_can_show_that_an_unknown_part_did_not_change() {
    let two = "texture 'id':2,'levels':[[0,100]]\n";
    let fill = "filled 'texture':2,'levels':[0,0],'from':'memory','queue':0\n";
    let some = "gpu-written 'texture':1,'levels':[0,0],'part':'some','queue':0\n";
    let back = "read-back 'texture':1,'level':0,'stage':1,'queue':0\n";
    let fence = "fence-completed 'queue':0,'submission':1\nwritten-back 'stage':1\n";
    let all = [
        ONE, two, WRITE, HASH, FILL, fill, some, back, SUBMIT, fence, HASH, FAR_READ, LATER,
    ];
    let found = lines(&all);
    assert!(matches!(found[..], [Outcome::Open(_)]), "{found:?}");
    // The unknown part of a copy can be the whole level.
    let there = "gpu-written 'texture':2,'levels':[0,0],'part':'some',\
                 'from':{'texture':1,'level':0},'queue':0\n";
    let home = "filled 'texture':1,'levels':[0,0],'from':{'texture':2,'level':0},'queue':0\n";
    let found = lines(&[ONE, FAR, WRITE, FILL, some, there, home, READ, SUBMIT]);
    assert!(matches!(found[..], [RIGHT, Outcome::Open(_)]), "{found:?}");
}

#[test]
fn what_is_newer_than_the_read_is_open_even_if_it_differs() {
    let read = "read 'texture':1,'levels':[0,0],'queue':0,'list':5\n";
    let submit = "submitted 'queue':0,'submission':2,'list':5\n";
    let (a, b) = (hash(0, 100, "a"), hash(0, 100, "b"));
    let newer = [Outcome::Open(Why::Newer)];
    let all = [ONE, WRITE, &a, read, WRITE, &b, FILL, SUBMIT, submit];
    assert_eq!(lines(&all), newer);
    let some = "gpu-written 'texture':1,'levels':[0,0],'part':'some','queue':0\n";
    let all = [ONE, WRITE, some, read, WRITE, FILL, SUBMIT, submit];
    assert_eq!(lines(&all), newer);
}

#[test]
fn hashes_of_another_place_say_nothing_about_the_order_here() {
    let x = hash(0, 100, "x");
    let (a, b) = (hash(200, 100, "a"), hash(200, 100, "b"));
    let perhaps = "written 'start':200,'bytes':100,'possible':true\n";
    let begin = [ONE, FAR, PERHAPS, &x, FAR_WRITE, &a, FAR_WRITE, &b].concat();
    let all = [&begin, perhaps, FILL, FAR_COPY, FAR_READ, SUBMIT].concat();
    let found = outcomes(&all);
    assert!(matches!(found[..], [Outcome::Open(_)]), "{found:?}");
}

#[test]
fn zeros_can_come_back_without_a_hash() {
    let zeros = "hash 'start':0,'bytes':100,'zeros':true\n";
    let open = [Outcome::Open(Why::PossibleWrite)];
    let all = [ONE, zeros, WRITE, FILL, WRITE, zeros, READ, SUBMIT];
    assert_eq!(lines(&all), open);
    let cleared = "written 'start':0,'bytes':100,'zeros':true\n";
    let all = [ONE, cleared, WRITE, FILL, WRITE, zeros, READ, SUBMIT];
    assert_eq!(lines(&all), open);
    // It was never zeros before.
    assert_eq!(
        lines(&[ONE, WRITE, FILL, WRITE, zeros, READ, SUBMIT]),
        [OLD]
    );
}

#[test]
fn a_range_that_was_never_written_can_hold_anything() {
    let open = [Outcome::Open(Why::NeverWritten)];
    let all = [ONE, FAR, WRITE, FILL, FAR_COPY, FAR_READ, SUBMIT];
    assert_eq!(lines(&all), open);
    // The other way round: what was in memory before comes to a range that is written then.
    let all = [ONE, FAR, FAR_WRITE, FILL, FAR_COPY, FAR_READ, SUBMIT];
    assert_eq!(lines(&all), open);
    // At its own place, it is old.
    assert_eq!(lines(&[ONE, FILL, WRITE, READ, SUBMIT]), [OLD]);
}

#[test]
fn levels_that_nobody_filled_stay_unequal_after_a_draw() {
    let two = "texture 'id':2,'levels':[[0,100]]\n";
    let back = "read-back 'texture':1,'level':0,'stage':1,'queue':0\n";
    let fence = "fence-completed 'queue':0,'submission':1\nwritten-back 'stage':1\n";
    let some = "gpu-written 'texture':2,'levels':[0,0],'part':'some','queue':0\n";
    let all = [
        ONE, two, WRITE, back, SUBMIT, fence, HASH, WRITE, HASH, some, FAR_READ, LATER,
    ];
    assert_eq!(lines(&all), [Outcome::Open(Why::NeverWritten)]);
}

#[test]
fn an_answer_is_used_again_only_for_the_same_question() {
    let read = "read 'texture':2,'levels':[0,0],'queue':0,'list':5\n";
    let submit = "submitted 'queue':0,'submission':2,'list':5\n";
    let last = "submitted 'queue':0,'submission':3\n";
    let begin = [ONE, FAR, FAR_WRITE, read, WRITE, FILL, FAR_COPY, SUBMIT].concat();
    let newer = Outcome::Open(Why::Newer);
    let all = [&begin, submit, FAR_READ, last].concat();
    assert_eq!(outcomes(&all), [newer, NEVER]);
    let all = [&begin, FAR_READ, last, submit].concat();
    assert_eq!(outcomes(&all), [NEVER, newer]);
    // A decision in between belongs to the second read only.
    let decided = "decided 'texture':1,'levels':[0,0],'what':'left-out'\n";
    let report = report(&file(
        &[ONE, WRITE, READ, SUBMIT, decided, READ, LATER].concat(),
    ));
    let decisions: Vec<_> = report
        .faults
        .iter()
        .map(|f| f.decision.as_deref())
        .collect();
    assert_eq!(decisions.len(), 2, "{}", report.text());
    assert!(decisions.contains(&None) && decisions.contains(&Some("left-out")));
}

#[test]
fn one_fence_is_not_enough_if_fences_are_missing() {
    let work = |list: u32| {
        format!(
            "filled 'texture':1,'levels':[0,0],'from':'memory-when-run','queue':0,'list':{list}\n"
        )
    };
    let submit = |list: u32| format!("submitted 'queue':0,'submission':1,'list':{list}\n");
    let begin = [ONE, WRITE, &work(1), &work(2), &submit(1), &submit(2)].concat();
    let fence = |number: u32| format!("fence-completed 'queue':0,'submission':{number}\n");
    for (two, complete) in [([WRITE, READ], OLD), ([READ, WRITE], RIGHT)] {
        let all = [&begin, &fence(1), two[0], two[1], LATER, &fence(2)].concat();
        assert_eq!(outcomes(&all), [complete]);
        let found = outcomes_of(&with_head(&head_without("fences"), &all));
        assert_eq!(found, [Outcome::Open(Why::WhileRead)]);
    }
}

#[test]
fn a_list_of_reads_that_comes_again_is_not_certain_without_reads() {
    let read = "read 'texture':1,'levels':[0,0],'queue':0,'list':5\n";
    let again = |number: u32| format!("submitted 'queue':0,'submission':{number},'list':5\n");
    let all = [ONE, WRITE, FILL, SUBMIT, read, &again(2), WRITE, &again(3)].concat();
    assert_eq!(outcomes(&all), [RIGHT, OLD]);
    let report = report(&with_head(&head_without("reads"), &all));
    assert!(!report.is_broken());
    let is_skipped =
        |rule: &ugv_contents::RuleReport| matches!(rule.status, Status::Skipped { .. });
    assert!(report.rules.iter().all(is_skipped));
}

#[test]
fn work_on_an_unknown_texture_begins_a_new_list() {
    let fill = |list: u32| {
        format!("filled 'texture':1,'levels':[0,0],'from':'memory','queue':0,'list':{list}\n")
    };
    let submit = |number: u32, list: u32| {
        format!("submitted 'queue':0,'submission':{number},'list':{list}\n")
    };
    let head = head_without("textures");
    for unknown in [
        "read 'texture':99,'levels':[0,0],'queue':0,'list':1\n",
        "filled 'texture':99,'levels':[0,0],'from':'memory','queue':0,'list':1\n",
        "read-back 'texture':99,'level':0,'stage':3,'queue':0,'list':1\n",
        "read 'texture':1,'levels':[7,7],'queue':0,'list':1\n",
    ] {
        let begin = [ONE, WRITE, &fill(1), &submit(1, 1), WRITE, &fill(2)].concat();
        let end = [&submit(2, 2), unknown, &submit(3, 1), READ].concat();
        let all = begin + &end + "submitted 'queue':0,'submission':4\n";
        assert_eq!(outcomes_of(&with_head(&head, &all)), [RIGHT], "{unknown}");
    }
    // A known number can belong to a new texture that was not recorded.
    let all = [ONE, WRITE, FILL, WRITE, READ, SUBMIT].concat();
    let found = outcomes_of(&with_head(&head, &all));
    assert_eq!(found, [Outcome::Open(Why::Incomplete)]);
}

#[test]
fn two_hashes_without_a_write_in_between_contradict_each_other() {
    let (a, b) = (hash(0, 100, "a"), hash(0, 100, "b"));
    let open = [Outcome::Open(Why::Contradiction)];
    for (all, expected) in [
        // The upload took what was there after the write that is missing.
        ([ONE, PERHAPS, &a, &b, FILL, READ, SUBMIT].concat(), RIGHT),
        // Before it, or after it: nobody knows.
        ([ONE, PERHAPS, &a, FILL, &b, READ, SUBMIT].concat(), open[0]),
        ([ONE, PERHAPS, FILL, &a, &b, READ, SUBMIT].concat(), open[0]),
    ] {
        let report = report(&file(&all));
        assert!(
            report.notes[0].contains("1 times a hash differs"),
            "{:?}",
            report.notes
        );
        assert_eq!(outcomes(&all), [expected]);
    }
    let found = lines(&[ONE, PERHAPS, &a, &b, FILL, PERHAPS, READ, SUBMIT]);
    assert_eq!(found, [Outcome::Open(Why::PossibleWrite)]);
    // The next write ends it.
    let found = lines(&[ONE, PERHAPS, &a, &b, FILL, WRITE, READ, SUBMIT]);
    assert_eq!(found, [OLD]);
    let zeros = "written 'start':0,'bytes':100,'zeros':true\n";
    let not = "hash 'start':0,'bytes':100,'zeros':false\n";
    assert_eq!(lines(&[ONE, zeros, FILL, not, READ, SUBMIT]), open);
}

#[test]
fn a_list_with_uploads_that_runs_again_gets_a_note() {
    let fill = "filled 'texture':1,'levels':[0,0],'from':'memory','queue':0,'list':1\n";
    let submit = |number: u32| format!("submitted 'queue':0,'submission':{number},'list':1\n");
    let gone = "discarded 'queue':0,'list':1\n";
    let last = "submitted 'queue':0,'submission':4\n";
    let begin = [ONE, WRITE, fill, &submit(1), WRITE, FILL].concat();
    let begin = begin + "submitted 'queue':0,'submission':2\n";
    let again = report(&file(&[&begin, &submit(3), READ, last].concat()));
    assert_eq!(again.faults[0].rule, Rule::NotOverwritten);
    let note = "line 9 submits a list again, and its uploads or writes run once more";
    assert!(again.notes[0].starts_with(note), "{:?}", again.notes);
    let reset = report(&file(&[&begin, gone, &submit(3), READ, last].concat()));
    assert!(reset.notes.is_empty() && !reset.is_broken());
}

#[test]
fn records_that_do_not_fit_are_accepted_if_others_are_missing() {
    let staged = "staged 'stage':7,'start':0,'bytes':100\n";
    let back = "read-back 'texture':1,'level':0,'stage':7,'queue':0\n";
    let fill = "filled 'texture':1,'levels':[0,0],'from':{'stage':7},'queue':0\n";
    let written = "written-back 'stage':7\n";
    let part = "read 'texture':1,'levels':[0,0],'part':[90,20],'queue':0\n";
    let level = "read 'texture':1,'levels':[2,3],'queue':0\n";
    let copy = "filled 'texture':1,'levels':[0,0],'from':{'texture':1,'level':0,'part':[0,9]},\
                'queue':0\n";
    let again = "texture 'id':1,'levels':[[200,50]]\n";
    for (kind, all) in [
        ("textures", [ONE, again].concat()),
        ("textures", [ONE, part].concat()),
        ("textures", [ONE, level].concat()),
        ("textures", [ONE, copy].concat()),
        ("fills", [ONE, back, fill].concat()),
        ("write-backs", [ONE, staged, written].concat()),
    ] {
        let whole = file(&all);
        let error = Recording::read("t", whole.as_bytes()).unwrap_err();
        let line = whole.lines().count() - 1;
        assert!(error.starts_with(&format!("line {line}: ")), "{error}");
        report(&whole.replace("\"dropped\":0", "\"dropped\":1"));
        report(&with_head(&head_without(kind), &all));
    }
    // The new texture takes the place of the old one.
    let read = "written 'start':200,'bytes':50\nread 'texture':1,'levels':[0,0],'queue':0\n";
    let all = [ONE, WRITE, FILL, again, read, SUBMIT].concat();
    let found = outcomes_of(&with_head(&head_without("textures"), &all));
    assert_eq!(found, [Outcome::Open(Why::Incomplete)]);
}

#[test]
fn an_id_can_be_used_again_after_released() {
    let new = "released 'id':1\ntexture 'id':1,'levels':[[200,100]]\n";
    let found = lines(&[ONE, WRITE, FILL, READ, new, FAR_WRITE, READ, SUBMIT]);
    assert_eq!(found, [RIGHT, NEVER]);
}

#[test]
fn single_levels_can_be_loose() {
    let rest = "written 'start':0,'bytes':196608
                filled 'texture':1,'levels':[0,2],'from':'memory','queue':0
                written 'start':0,'bytes':65536
                written 'start':131072,'bytes':4096
                read 'texture':1,'levels':[0,2],'queue':0
                submitted 'queue':0,'submission':1\n";
    let texture = |loose: &str| {
        format!(
            "texture 'id':1,'loose':{loose},'levels':[[0,131072],[131072,65536],[131072,65536]]\n"
        )
    };
    let open = Outcome::Open(Why::Loose);
    for (loose, expected) in [
        ("[1,2]", [OLD, open, open]),
        ("[0,0]", [open, OLD, OLD]),
        ("true", [open; 3]),
        ("false", [OLD; 3]),
    ] {
        assert_eq!(outcomes(&(texture(loose) + rest)), expected, "{loose}");
    }
    for loose in ["[1,3]", "[2,1]"] {
        let text = file(&(texture(loose) + rest));
        let error = Recording::read("t", text.as_bytes()).unwrap_err();
        assert!(error.starts_with("line 2: `loose` is"), "{error}");
    }
}

#[test]
fn possible_reads_are_named_in_a_list_of_their_own() {
    let text = file(
        "texture 'id':1,'levels':[[0,4096]]
         texture 'id':2,'levels':[[4096,4096]]
         texture 'id':3,'levels':[[8192,4096]]
         written 'start':0,'bytes':12288
         filled 'texture':3,'levels':[0,0],'from':'memory','queue':0
         written 'start':8192,'bytes':4096,'possible':true
         read 'texture':1,'levels':[0,0],'possible':true,'queue':0
         read 'texture':2,'levels':[0,0],'possible':true,'queue':0
         read 'texture':3,'levels':[0,0],'possible':true,'queue':0
         submitted 'queue':0,'submission':1",
    );
    let report = report(&text);
    assert!(!report.is_broken());
    let named: Vec<_> = report
        .possible
        .iter()
        .map(|f| (f.place.texture, f.rule))
        .collect();
    assert_eq!(named, [(1, Rule::Arrived), (2, Rule::Arrived)]);
    let open: Vec<_> = report.open.iter().map(|open| open.reads).collect();
    assert_eq!(open, [2, 1], "{}", report.text());
    assert!(report.text().contains("WRONG IF THEY ARE READ"));
}

#[test]
fn writes_that_the_processor_overruled_are_not_too_many() {
    let drawn = "gpu-written 'texture':1,'levels':[0,0],'queue':1\n".repeat(9);
    let submit = "submitted 'queue':1,'submission':1\n";
    let two = "texture 'id':2,'levels':[[0,100]]\n";
    let fill = "filled 'texture':2,'levels':[0,0],'from':'memory','queue':0\n";
    let begin = [ONE, two, &drawn, submit, WRITE].concat();
    assert_eq!(
        outcomes(&[&begin, fill, FAR_READ, SUBMIT].concat()),
        [RIGHT]
    );
    assert_eq!(outcomes(&[&begin, FAR_READ, SUBMIT].concat()), [NEVER]);
}

#[test]
fn uploads_of_other_parts_do_not_hide_what_was_right() {
    let mut all = "texture 'id':1,'levels':[[0,90]]\nwritten 'start':0,'bytes':90\n".to_owned();
    all += DRAWN;
    for part in (0..90).rev() {
        all += &format!(
            "filled 'texture':1,'levels':[0,0],'part':[{part},1],'from':'memory','queue':0\n"
        );
    }
    assert_eq!(outcomes(&(all + READ + SUBMIT)), [OVER]);
}

#[test]
fn a_time_does_not_hide_another_key() {
    let error = |line: &str| Recording::read("t", file(line).as_bytes()).unwrap_err();
    assert!(error("frame 'frame':1,'t':5,'dropped':7").contains("`dropped` does not belong"));
    report(&file("frame 'frame':1,'t':5"));
}

#[test]
fn a_hash_counts_for_each_state_that_the_range_can_be_in() {
    let (x, y) = (hash(0, 100, "x"), hash(200, 100, "x"));
    let copy = "gpu-written 'texture':2,'levels':[0,0],'from':{'texture':1,'level':0},'queue':0\n";
    let fill = "filled 'texture':2,'levels':[0,0],'from':'memory','queue':0\n";
    // Another queue writes there, and nothing tells when.
    let other = "gpu-written 'texture':3,'levels':[0,0],'queue':1\n\
                 submitted 'queue':1,'submission':1\n";
    let third = "texture 'id':3,'levels':[[200,100]]\n";
    let begin = [ONE, FAR, third, WRITE, &x, FAR_WRITE].concat();
    let end = [FILL, copy, fill, FAR_READ, SUBMIT, other].concat();
    let found = |hash: &str| outcomes(&[&begin, hash, &end].concat());
    assert_eq!(found(&y)[1..], [Outcome::Open(Why::PossibleWrite)]);
    assert_eq!(found("")[1..], [OVER]);
}

#[test]
fn a_hash_counts_for_bytes_that_a_copy_should_have_brought() {
    let copy = "gpu-written 'texture':2,'levels':[0,0],'from':{'texture':1,'level':0},'queue':0\n";
    let fill = "filled 'texture':2,'levels':[0,0],'from':'memory','queue':0\n";
    let found = |here: &str, there: &str| {
        let (here, there) = (hash(200, 100, here), hash(0, 100, there));
        let begin = [ONE, FAR, WRITE, &there, FAR_WRITE, &here].concat();
        outcomes(&[&begin, FILL, copy, fill, FAR_READ, SUBMIT].concat())
    };
    // The upload replaces what the copy left, but with the same bytes.
    assert_eq!(found("x", "x")[1..], [RIGHT]);
    // A difference says nothing yet, but then the order does.
    assert_eq!(found("x", "y")[1..], [OVER]);
}

#[test]
fn zeros_have_the_same_hash_everywhere() {
    let cleared = "written 'start':200,'bytes':100,'zeros':true\n";
    let zeros = "filled 'texture':1,'levels':[0,0],'from':'zeros','queue':0\n";
    let found = |there: &str| {
        let (here, there) = (hash(0, 100, "z"), hash(200, 100, there));
        outcomes(&[ONE, cleared, &there, WRITE, &here, zeros, READ, SUBMIT].concat())
    };
    assert_eq!(found("z"), [RIGHT]);
    assert_eq!(found("y"), [NEVER]);
}

#[test]
fn bytes_can_come_back_in_several_steps() {
    let (one, two, three) = (hash(0, 100, "a"), hash(0, 200, "b"), hash(0, 300, "c"));
    // Hashes of ever larger ranges say that each write brought the state before it. No range has
    // a hash of both the first state and the last one.
    let back = [WRITE, &three, &two, WRITE, &three, READ, SUBMIT].concat();
    let found = lines(&[ONE, WRITE, &one, FILL, WRITE, &two, &one, &back]);
    assert_eq!(found, [RIGHT]);
    assert_eq!(lines(&[ONE, WRITE, FILL, WRITE, &two, &back]), [OLD]);
}

#[test]
fn a_hash_counts_for_a_part_of_its_range() {
    let (here, there) = (hash(0, 100, "x"), hash(200, 100, "x"));
    let begin = [ONE, FAR, FAR_WRITE, &there, WRITE, &here].concat();
    let fill = "filled 'texture':2,'levels':[0,0],'from':'memory','queue':0\n";
    let copy = "filled 'texture':1,'levels':[0,0],'from':{'texture':2,'level':0},'queue':0\n";
    assert_eq!(
        outcomes(&[&begin, fill, copy, READ, SUBMIT].concat()),
        [RIGHT]
    );
    // Then the GPU draws half of it, and the hash does not fit what the level holds any more.
    let half = "gpu-written 'texture':1,'levels':[0,0],'part':[50,50],'queue':0\n";
    let found = outcomes(&[&begin, fill, copy, half, READ, SUBMIT].concat());
    assert_eq!(found, [Outcome::Open(Why::PossibleWrite)]);
    // The same if a job of the GPU perhaps changed that half in the memory.
    let some = "gpu-written 'texture':1,'levels':[0,0],'part':'some','queue':0\n";
    let found = outcomes(&[&begin, some, fill, copy, half, READ, SUBMIT].concat());
    assert!(matches!(found[..], [Outcome::Open(_)]), "{found:?}");
    let other = hash(0, 100, "y");
    let begin = [ONE, FAR, FAR_WRITE, &there, WRITE, &other].concat();
    let found = outcomes(&[&begin, fill, copy, half, READ, SUBMIT].concat());
    assert_eq!(found, [NEVER]);
}

#[test]
fn the_same_bytes_after_an_upload_are_right_although_the_gpu_wrote_there_before() {
    let x = hash(0, 100, "x");
    let begin = [ONE, DRAWN, SUBMIT, WRITE, &x, FILL, WRITE, &x].concat();
    assert_eq!(outcomes(&[&begin, READ, LATER].concat()), [RIGHT]);
}
