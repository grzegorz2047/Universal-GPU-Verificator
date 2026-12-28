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
    // Another possible write does not bring the first state back.
    assert_eq!(
        lines(&[ONE, WRITE, &a, FILL, PERHAPS, &b, PERHAPS, READ, SUBMIT]),
        [OLD]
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
fn an_unknown_part_is_a_fault_if_it_is_lost_wherever_it_was() {
    let some = "gpu-written 'texture':1,'levels':[0,0],'part':'some','queue':0\n";
    assert_eq!(lines(&[ONE, WRITE, FILL, some, READ, SUBMIT]), [RIGHT]);
    assert_eq!(lines(&[ONE, WRITE, some, FILL, READ, SUBMIT]), [OLD]);
    assert_eq!(lines(&[ONE, WRITE, FILL, some, FILL, READ, SUBMIT]), [OVER]);
    // It could be just what was missing.
    assert_eq!(
        lines(&[ONE, WRITE, some, READ, SUBMIT]),
        [Outcome::Open(Why::SomePart)]
    );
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
