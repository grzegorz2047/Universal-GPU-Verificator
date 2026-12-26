//! Compiles C and C++ programs for the tests.
//!
//! Without a compiler, these tests cannot run, and say so. With `UGV_REQUIRE_C=1`, as in CI,
//! that is a failure.
#![allow(dead_code)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    /// Then the shared one instead.
    pub shared: bool,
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
            shared: false,
            strict: true,
        }
    }
}

fn required() -> bool {
    std::env::var_os("UGV_REQUIRE_C").is_some_and(|v| v == "1")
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
                assert!(!required(), "not found: {missing:?}");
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

    /// Whether this compiler has what `-fsanitize=KIND` needs. It is often a package of its own.
    /// Without it, these tests cannot run, see above.
    pub fn sanitizes(self, kind: &str) -> bool {
        if self == Self::Msvc {
            return false;
        }
        static SOURCE: OnceLock<PathBuf> = OnceLock::new();
        let source = SOURCE.get_or_init(|| {
            let source = scratch("sanitizers").join("empty.c");
            std::fs::write(&source, "int main(void) { return 0; }\n").unwrap();
            source
        });
        let name = format!("sanitizer-{}", kind.replace(',', "-"));
        let mut program = Program::new(&name, Language::C11, &[source]);
        program.flags.push(format!("-fsanitize={kind}"));
        match self.try_build(&program) {
            Ok(_) => true,
            Err(message) => {
                assert!(!required(), "{message}");
                eprintln!("SKIPPED: {self:?} cannot build with -fsanitize={kind}");
                false
            }
        }
    }

    /// Builds `program` and returns the path of the result, or what the compiler said.
    pub fn try_build(self, program: &Program) -> Result<PathBuf, String> {
        // A directory for each, since several tests can build the same program at the same time.
        static BUILDS: AtomicUsize = AtomicUsize::new(0);
        let build = BUILDS.fetch_add(1, Ordering::Relaxed);
        let dir = scratch(&format!("{}-{self:?}-{build}", program.name));
        let result = dir.join(format!("{}{}", program.name, std::env::consts::EXE_SUFFIX));
        let mut command = self.command(program.language);
        let ugv = || {
            if program.shared {
                shared_library()
            } else {
                library().to_owned()
            }
        };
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
                command.arg("/link").arg(ugv());
                let system = "kernel32 ntdll userenv ws2_32 dbghelp synchronization";
                command.args(system.split(' ').map(|l| format!("{l}.lib")));
            }
        } else {
            command.arg("-o").arg(&result);
            if program.with_ugv {
                command
                    .args(["-x", "none"])
                    .arg(ugv())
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

/// The program `tests/c/NAME.c`.
pub fn test_program(name: &str, language: Language) -> Program {
    let source = root().join(format!("crates/ugv-c/tests/c/{name}.c"));
    let mut program = Program::new(name, language, &[&source]);
    if cfg!(windows) {
        // `fopen` is fine here. The headers come first, so `system.h` cannot say so in time.
        program.defines.push("_CRT_SECURE_NO_WARNINGS".to_owned());
    }
    if language != Language::C11 {
        // Apart from the same program in C.
        program.name = format!("{name}-{language:?}");
    }
    program
}

/// Runs a program that has to succeed. Returns what it printed.
pub fn run(program: &Path, args: &[&dyn AsRef<OsStr>]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{program:?}: {}\n{}",
        output.status,
        text(&output)
    );
    String::from_utf8(output.stdout).unwrap()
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

/// The static library of this crate.
pub fn library() -> &'static Path {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY.get_or_init(|| {
        built(if cfg!(windows) {
            "ugv_c.lib"
        } else {
            "libugv_c.a"
        })
    })
}

/// The shared library of this crate, or what one links on Windows.
pub fn shared_library() -> PathBuf {
    let ending = std::env::consts::DLL_SUFFIX;
    if cfg!(windows) {
        built("ugv_c.dll.lib")
    } else {
        built(&format!("libugv_c{ending}"))
    }
}

/// A file of the library, built in the same way as the test. Cargo has built it already, but
/// only tells where it is if it is asked again.
fn built(file: &str) -> PathBuf {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "-p", "ugv-c", "--lib", "--locked", "--offline"]);
    cargo.arg("--message-format=json").current_dir(root());
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    let output = cargo.output().unwrap();
    assert!(output.status.success(), "{}", text(&output));
    let lines = String::from_utf8(output.stdout).unwrap();
    let messages = lines
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap());
    let mut files = messages
        .filter(|m| m["target"]["name"] == "ugv_c")
        .flat_map(|m| m["filenames"].as_array().cloned().unwrap_or_default())
        .filter_map(|f| f.as_str().map(PathBuf::from));
    files
        .find(|f| f.file_name() == Some(OsStr::new(file)))
        .unwrap_or_else(|| panic!("cargo does not name {file}"))
}
