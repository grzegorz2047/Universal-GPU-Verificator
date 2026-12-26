//! What `docs/C.md` shows works.

mod common;

use common::{Language, Program, compilers, root, scratch, text};
use std::process::Command;

/// The programs in the document.
fn programs() -> Vec<String> {
    let document = std::fs::read_to_string(root().join("docs/C.md")).unwrap();
    let document = document.replace("\r\n", "\n");
    let blocks = document.split("```c\n").skip(1);
    blocks
        .map(|b| b.split("```").next().unwrap().to_owned())
        .collect()
}

#[test]
fn the_programs_in_the_document_work() {
    let dir = scratch("document");
    let [recorder, target] = &programs()[..] else {
        panic!("the document has two programs");
    };
    let (recorder_file, target_file) = (dir.join("recorder.c"), dir.join("target.c"));
    std::fs::write(&recorder_file, recorder).unwrap();
    std::fs::write(&target_file, target).unwrap();
    for compiler in compilers() {
        let recorder = [recorder_file.as_path(), &root().join("c/ugv_record.c")];
        let mut recorder = Program::new("document-recorder", Language::C11, &recorder);
        // `fopen` is fine here.
        recorder.defines.push("_CRT_SECURE_NO_WARNINGS".to_owned());
        let recorder = compiler.build(&recorder);
        let written = Command::new(recorder).current_dir(&dir).output().unwrap();
        assert!(written.status.success(), "{}", text(&written));

        let mut target = Program::new("document-target", Language::C11, &[&target_file]);
        target.with_ugv = true;
        let target = compiler.build(&target);
        let ugv = |args: &[&str]| {
            let output = Command::new(&target).current_dir(&dir).args(args).output();
            let output = output.unwrap();
            assert!(output.status.success(), "{}", text(&output));
            text(&output)
        };
        let report = ugv(&["judge", "my.ugv"]);
        assert!(report.contains("4 records"), "{report}");
        let report = ugv(&["replay", "--size", "quick"]);
        assert!(report.contains("my allocator (default)"), "{report}");
    }
}
