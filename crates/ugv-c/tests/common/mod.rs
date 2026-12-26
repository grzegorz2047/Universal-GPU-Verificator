//! Compiles C and C++ programs for the tests.
//!
//! Without a compiler, these tests cannot run, and say so. With `UGV_REQUIRE_C=1`, as in CI,
//! that is a failure.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// The root of the repository.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A directory of its own for `name`.
pub fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compiler {
    Gcc,
    Clang,
    /// Needs a developer command prompt.
    Msvc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    C11,
    Cpp11,
    Cpp17,
}

/// A program to build.
#[derive(Clone, Debug)]
pub struct Program {
    pub name: String,
    pub language: Language,
    pub sources: Vec<PathBuf>,
    pub includes: Vec<PathBuf>,
    pub defines: Vec<String>,
    /// For this compiler only, as it wants them.
    pub flags: Vec<String>,
    /// Links the static library of this crate.
    pub with_ugv: bool,
    /// Every warning is an error.
    pub strict: bool,
}

impl Program {
    pub fn new(name: &str, language: Language, sources: &[&Path]) -> Self {
        let include = [root().join("c"), root().join("crates/ugv-c/include")];
        Self {
            name: name.to_owned(),
            language,
            sources: sources.iter().map(|p| p.to_path_buf()).collect(),
            includes: include.to_vec(),
            defines: Vec::new(),
            flags: Vec::new(),
            with_ugv: false,
            strict: true,
        }
    }
}

/// The compilers to test with: GCC and Clang, or MSVC on Windows. Empty if none is there.
pub fn compilers() -> Vec<Compiler> {
    static FOUND: OnceLock<Vec<Compiler>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let wanted: &[Compiler] = if cfg!(windows) {
                &[Compiler::Msvc]
            } else {
                &[Compiler::Gcc, Compiler::Clang]
            };
            let (found, missing): (Vec<_>, Vec<_>) = wanted.iter().partition(|c| c.works());
            if !missing.is_empty() {
                let required = std::env::var_os("UGV_REQUIRE_C").is_some_and(|v| v == "1");
                assert!(!required, "not found: {missing:?}");
                eprintln!("SKIPPED for want of a compiler: {missing:?}");
            }
            found
        })
        .clone()
}

impl Compiler {
    fn command(self, language: Language) -> Command {
        Command::new(match (self, language) {
            (Self::Gcc, Language::C11) => "gcc",
            (Self::Gcc, _) => "g++",
            (Self::Clang, Language::C11) => "clang",
            (Self::Clang, _) => "clang++",
            (Self::Msvc, _) => "cl",
        })
    }

    fn works(self) -> bool {
        let mut command = self.command(Language::C11);
        if self != Self::Msvc {
            command.arg("--version");
        }
        command.output().is_ok_and(|o| o.status.success())
    }

    /// Builds `program` and returns the path of the result, or what the compiler said.
    pub fn try_build(self, program: &Program) -> Result<PathBuf, String> {
        let dir = scratch(&format!("{}-{self:?}", program.name));
        let result = dir.join(format!("{}{}", program.name, std::env::consts::EXE_SUFFIX));
        let mut command = self.command(program.language);
        // MSVC puts its object files here.
        command.current_dir(&dir);
        if self == Self::Msvc {
            command.args(["/nologo", "/O2", "/MD", "/EHsc", "/utf-8"]);
            command.arg(match program.language {
                Language::C11 => "/std:c11",
                Language::Cpp11 => "/std:c++14",
                Language::Cpp17 => "/std:c++17",
            });
            if program.strict {
                command.args(["/W4", "/WX"]);
            }
            for define in &program.defines {
                command.arg(format!("/D{define}"));
            }
            for include in &program.includes {
                command.arg(format!("/I{}", include.display()));
            }
            // In C++, a file that ends in `.c` would still be C.
            command.arg(if program.language == Language::C11 {
                "/TC"
            } else {
                "/TP"
            });
        } else {
            command.args(["-O2", "-g", "-pthread"]);
            command.arg(match program.language {
                Language::C11 => "-std=c11",
                Language::Cpp11 => "-std=c++11",
                Language::Cpp17 => "-std=c++17",
            });
            if program.strict {
                command.args(["-Wall", "-Wextra", "-Wpedantic", "-Wconversion", "-Werror"]);
            }
            command.args(program.defines.iter().map(|d| format!("-D{d}")));
            command.args(
                program
                    .includes
                    .iter()
                    .map(|i| format!("-I{}", i.display())),
            );
            command.args([
                "-x",
                if program.language == Language::C11 {
                    "c"
                } else {
                    "c++"
                },
            ]);
        }
        command.args(&program.flags).args(&program.sources);
        if self == Self::Msvc {
            command.arg(format!("/Fe:{}", result.display()));
            if program.with_ugv {
                command.arg("/link").arg(library());
                let system = "kernel32 ntdll userenv ws2_32 dbghelp synchronization";
                command.args(system.split(' ').map(|l| format!("{l}.lib")));
            }
        } else {
            command.arg("-o").arg(&result);
            if program.with_ugv {
                command
                    .args(["-x", "none"])
                    .arg(library())
                    .args(["-lm", "-ldl"]);
            }
        }
        let output = command.output().unwrap();
        if output.status.success() {
            Ok(result)
        } else {
            Err(format!("{command:?}\n{}", text(&output)))
        }
    }

    pub fn build(self, program: &Program) -> PathBuf {
        self.try_build(program).unwrap_or_else(|e| panic!("{e}"))
    }
}

/// What a program wrote, to either place.
pub fn text(output: &Output) -> String {
    let (out, err) = (&output.stdout, &output.stderr);
    format!(
        "{}{}",
        String::from_utf8_lossy(out),
        String::from_utf8_lossy(err)
    )
}

/// The static library of this crate, built in the same way as the test. Cargo has built it
/// already, but only tells where it is if it is asked again.
pub fn library() -> &'static Path {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY.get_or_init(|| {
        let mut cargo = Command::new(env!("CARGO"));
        cargo.args(["build", "-p", "ugv-c", "--lib", "--locked", "--offline"]);
        cargo.arg("--message-format=json").current_dir(root());
        if !cfg!(debug_assertions) {
            cargo.arg("--release");
        }
        let output = cargo.output().unwrap();
        assert!(output.status.success(), "{}", text(&output));
        let ending = if cfg!(windows) { ".lib" } else { ".a" };
        let lines = String::from_utf8(output.stdout).unwrap();
        let messages = lines
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap());
        let mut files = messages
            .filter(|m| m["target"]["name"] == "ugv_c")
            .flat_map(|m| m["filenames"].as_array().cloned().unwrap_or_default())
            .filter_map(|f| f.as_str().map(PathBuf::from));
        let is_library = |f: &PathBuf| {
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            name.ends_with(ending) && !name.ends_with(".dll.lib")
        };
        files
            .find(is_library)
            .expect("cargo names the static library")
    })
}
