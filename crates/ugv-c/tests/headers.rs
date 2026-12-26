//! The headers alone, and `ugv.h` next to the side in Rust.

mod common;

use common::{Language, Program, compilers, root, scratch, test_program};
use std::mem::{offset_of, size_of};
use std::path::Path;
use std::process::Command;
use ugv_c::abi::{self, Access, Bug, Input, Memory, Pool, Setup, Target};
use ugv_core::BackendError;

const LANGUAGES: [Language; 3] = [Language::C11, Language::Cpp11, Language::Cpp17];

#[test]
fn both_headers_need_nothing_else_and_give_no_warnings() {
    for compiler in compilers() {
        for language in LANGUAGES {
            for (order, define) in [None, Some("RECORDER_FIRST")].into_iter().enumerate() {
                let mut program = test_program("alone", language);
                program.name = format!("alone-{language:?}-{order}");
                program.defines.extend(define.map(str::to_owned));
                let program = compiler.build(&program);
                assert!(Command::new(program).status().unwrap().success());
            }
        }
    }
}

#[test]
fn a_recorder_that_is_switched_off_needs_no_library_and_writes_nothing() {
    let library = root().join("c/ugv_record.c");
    let settings = scratch("switched-off").join("settings.json");
    std::fs::write(&settings, "{}").unwrap();
    for compiler in compilers() {
        for language in LANGUAGES {
            for with_library in [false, true] {
                let mut program = test_program("every_record", language);
                program.name = format!("switched-off-{language:?}-{with_library}");
                program.defines.push("UGV_RECORD_OFF".to_owned());
                if with_library {
                    program.sources.push(library.clone());
                }
                let program = compiler.build(&program);
                let out = program.with_extension("ugv");
                common::run(&program, &[&"every-record", &settings, &out]);
                assert_eq!(std::fs::metadata(&out).unwrap().len(), 0);
            }
        }
    }
}

/// The size of a field.
fn size_of_field<T, F>(_: fn(&T) -> &F) -> usize {
    size_of::<F>()
}

/// The lines of `layout.c`, for the same structure in Rust. `as` is for a name that C has and
/// Rust does not.
macro_rules! layout {
    ($lines:ident, $c:ident = $type:ident { $($field:ident $(as $name:ident)?),* }) => {
        $lines.push(format!("{} {}", stringify!($c), size_of::<$type>()));
        $(
            let name = [stringify!($field) $(, stringify!($name))?];
            let name = name[name.len() - 1].trim_start_matches("r#");
            let offset = offset_of!($type, $field);
            let size = size_of_field(|t: &$type| &t.$field);
            $lines.push(format!("{}.{name} {offset} {size}", stringify!($c)));
        )*
    };
}

fn in_rust() -> Vec<String> {
    let mut lines = Vec::new();
    layout!(
        lines,
        ugv_access = Access {
            placement,
            kind,
            reserved
        }
    );
    layout!(lines, ugv_input = Input { struct_bytes, kind_of_input as r#type, id, by, start, bytes, submission, list, queue, use_kind as r#use, alignment, kind, other_kind, memory, pool, width, height, depth, mips, format, reserved });
    layout!(
        lines,
        ugv_pool = Pool {
            name,
            bytes,
            access,
            reserved
        }
    );
    layout!(
        lines,
        ugv_setup = Setup {
            struct_bytes,
            queues,
            harness,
            config,
            bug,
            unit_bytes,
            alignment,
            heap_bytes,
            pools,
            pool_count,
            settings
        }
    );
    layout!(
        lines,
        ugv_memory = Memory {
            struct_bytes,
            reserved,
            heap_bytes,
            dead_bytes,
            free_bytes
        }
    );
    layout!(
        lines,
        ugv_bug = Bug {
            name,
            rule,
            reserved,
            workload,
            faults,
            configs,
            config_count
        }
    );
    layout!(
        lines,
        ugv_target = Target {
            struct_bytes,
            version,
            name,
            configs,
            config_count,
            bugs,
            bug_count,
            user,
            accepts,
            create,
            input,
            maintain,
            memory,
            destroy,
            records_inputs,
            announces_all_locks
        }
    );
    // The numbers without a constant in Rust stand here in words of the documentation.
    let numbers = [
        ("UGV_VERSION", abi::VERSION),
        ("UGV_OK", abi::OK),
        ("UGV_OUT_OF_MEMORY", BackendError::OutOfMemory as u32),
        ("UGV_FAILED", BackendError::Failed as u32),
        ("UGV_NOT_SIGNALED", BackendError::NotSignaled as u32),
        ("UGV_INVALID", abi::INVALID),
        ("UGV_STOPPED", abi::STOPPED),
        ("UGV_TOUCH", 0),
        ("UGV_READ", 1),
        ("UGV_WRITE_PART", 2),
        ("UGV_WRITE_ALL", 3),
        ("UGV_RESOURCE_CREATED", abi::RESOURCE_CREATED),
        ("UGV_RANGE_ASSIGNED", abi::RANGE_ASSIGNED),
        ("UGV_COVERED", abi::COVERED),
        ("UGV_UNCOVERED", abi::UNCOVERED),
        ("UGV_FIRST_USE", abi::FIRST_USE),
        ("UGV_WHOLE_UPLOAD", abi::WHOLE_UPLOAD),
        ("UGV_PINNED", abi::PINNED),
        ("UGV_UNPINNED", abi::UNPINNED),
        ("UGV_RELEASED", abi::RELEASED),
        ("UGV_SUBMITTED", abi::SUBMITTED),
        ("UGV_DISCARDED", abi::DISCARDED),
        ("UGV_USE_UPLOAD", 0),
        ("UGV_USE_VIEW", 1),
        ("UGV_USE_BARRIER", 2),
        ("UGV_USE_COPY", 3),
        ("UGV_KIND_TEXTURE", 0),
        ("UGV_KIND_BUFFER", 1),
        ("UGV_KIND_OTHER", 2),
        ("UGV_MEMORY_PLACED", 0),
        ("UGV_MEMORY_DEDICATED", 1),
        ("UGV_MEMORY_PAGE_MAPPED", 2),
        ("UGV_DEVICE_ONLY", 0),
        ("UGV_CPU_VISIBLE", 1),
        ("UGV_SHARED", 2),
    ];
    lines.extend(numbers.map(|(name, number)| format!("{name} {number}")));
    lines
}

#[test]
fn the_header_and_rust_agree_on_every_field_and_number() {
    for compiler in compilers() {
        for language in [Language::C11, Language::Cpp11] {
            let program = compiler.build(&test_program("layout", language));
            let lines = common::run(&program, &[]);
            let lines: Vec<&str> = lines.lines().map(str::trim_end).collect();
            assert_eq!(lines, in_rust(), "{compiler:?} {language:?}");
        }
    }
}

/// `layout.c` is a list, too, so nothing may be missing there.
#[test]
fn no_field_and_no_number_of_the_header_is_left_out() {
    let header = include_str!("../include/ugv.h").replace("\r\n", "\n");
    let layout = include_str!("c/layout.c");
    let mut names = 0;
    let mut structure = None;
    let mut rest = header.as_str();
    let mut code = String::new();
    while let Some((before, comment)) = rest.split_once("/*") {
        code.push_str(before);
        rest = comment.split_once("*/").unwrap().1;
    }
    code.push_str(rest);
    for line in code.lines() {
        let line = line.trim_end();
        if let Some(name) = line.strip_prefix("typedef struct ") {
            structure = name.strip_suffix(" {");
        } else if line.starts_with('}') {
            structure = None;
        } else if let (Some(structure), Some(line)) = (structure, line.strip_suffix(';')) {
            let name = match line.split_once("(*") {
                Some((_, function)) => function.split_once(')').unwrap().0,
                None => line.rsplit([' ', '*']).next().unwrap(),
            };
            let field = format!("FIELD({structure}, {name});");
            assert!(layout.contains(&field), "{field}");
            names += 1;
        } else if let Some((name, _)) = line.trim().split_once(" = ")
            && name.starts_with("UGV_")
        {
            assert!(layout.contains(&format!("NUMBER({name});")), "{name}");
            names += 1;
        }
    }
    assert!(names > 80, "only {names} found");
}

/// Everywhere else, the static one is used.
#[test]
fn the_shared_library_has_every_function() {
    let library = common::shared_library();
    for compiler in compilers() {
        let mut program: Program = test_program("bad_calls", Language::C11);
        program.name = "with-shared-library".to_owned();
        (program.with_ugv, program.shared) = (true, true);
        let program = compiler.build(&program);
        let dir: &Path = library.parent().unwrap();
        let mut command = Command::new(program);
        // The library is next to the import library, and Windows also looks in PATH.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::env::split_paths(&path);
        let paths = std::iter::once(dir.to_path_buf()).chain(paths);
        command.env("PATH", std::env::join_paths(paths).unwrap());
        command.env("LD_LIBRARY_PATH", dir);
        let output = command.args(["none", "replay", "--size=quick"]).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{}", common::text(&output));
    }
}
