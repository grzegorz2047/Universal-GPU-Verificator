//! Code in C as a [`Target`] and a [`Subject`] of the harness.

use crate::abi::{self, OK, Status};
use crate::border::{Handle, keep, keep_list, list, sized, text};
use std::ffi::{CString, OsString, c_char, c_int, c_void};
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use ugv_cli::{KnownBug, Target, run_with};
use ugv_core::{Factory, Harness, MemoryReport, Profile, Subject, panic_message};
use ugv_judge::Rule;
use ugv_trace::synth::Scenario;
use ugv_trace::{
    Input, Kind, ListId, Memory, Offset, PoolAccess, PoolId, QueueId, ResourceDesc, ResourceId,
    SubmissionId, UseKind,
};

/// Runs the command line for code in C. The result is the exit status.
///
/// # Safety
///
/// The caller keeps the rules at the top of `ugv.h`: `argv` has `argc` texts, and `target`
/// points to a `ugv_target` in which everything is valid until this returns.
// SAFETY: `ugv.h` declares it, and nothing else has this name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ugv_main(
    argc: c_int,
    argv: *const *const c_char,
    target: *const abi::Target,
) -> c_int {
    let run = AssertUnwindSafe(|| {
        // SAFETY: this function has the same contract.
        let args = unsafe { read_arguments(argc, argv) };
        // SAFETY: the same.
        let target = unsafe { CTarget::read(target) };
        match (args, target) {
            (Ok(args), Ok(target)) => run_with(&target, args),
            (Err(message), _) | (_, Err(message)) => {
                eprintln!("error: {message}");
                2
            }
        }
    });
    let status = catch_unwind(run).unwrap_or_else(|panic| {
        eprintln!("error: `ugv` itself has failed: {}", panic_message(&*panic));
        2
    });
    // The main function is not in Rust, so nobody else does it.
    let _ = std::io::stdout().flush();
    c_int::from(status)
}

/// # Safety
///
/// `argv` is null or has `argc` texts.
unsafe fn read_arguments(argc: c_int, argv: *const *const c_char) -> Result<Vec<OsString>, String> {
    let count = usize::try_from(argc).map_err(|_| "`argc` is negative".to_owned())?;
    // SAFETY: the caller promises it.
    let args = unsafe { list(argv, count, "argv") }?;
    let read = |arg: &*const c_char| {
        // SAFETY: the caller promises that each is a text.
        Ok(unsafe { text(*arg, "argv") }?.into())
    };
    args.iter().map(read).collect()
}

/// `ugv_target`, checked.
struct CTarget {
    name: String,
    configs: Vec<String>,
    bugs: Vec<KnownBug>,
    table: Table,
}

/// The functions of the C side.
#[derive(Clone, Copy)]
struct Table {
    user: *mut c_void,
    accepts: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> Status>,
    create: unsafe extern "C" fn(*mut c_void, *const abi::Setup, *mut *mut c_void) -> Status,
    input: unsafe extern "C" fn(*mut c_void, *const abi::Input) -> Status,
    maintain: unsafe extern "C" fn(*mut c_void) -> Status,
    memory: unsafe extern "C" fn(*mut c_void, *mut abi::Memory) -> Status,
    destroy: unsafe extern "C" fn(*mut c_void) -> Status,
    records_inputs: bool,
    announces_all_locks: u32,
}

// SAFETY: `ugv.h` demands that all of these functions can be called from any thread, with the
// pointers that belong to them.
unsafe impl Send for Table {}
// SAFETY: the same, at the same time.
unsafe impl Sync for Table {}

/// Finds a name that the commands use, or says which there are.
fn named<T: Copy>(name: &str, all: &[T], of: fn(&T) -> &'static str) -> Result<T, String> {
    let found = all.iter().find(|item| of(item) == name);
    found.copied().ok_or_else(|| {
        let names: Vec<_> = all.iter().map(of).collect();
        format!("`{name}` is not one of: {}", names.join(", "))
    })
}

impl CTarget {
    /// # Safety
    ///
    /// `target` is null or points to a `ugv_target` in which everything is valid.
    unsafe fn read(target: *const abi::Target) -> Result<Self, String> {
        // SAFETY: the caller promises it, and null function pointers are allowed in it.
        let t = unsafe { sized(target, "target") }?;
        if t.version != abi::VERSION {
            return Err(format!(
                "the program was built with version {} of `ugv.h`, but this library has version \
                 {}",
                t.version,
                abi::VERSION
            ));
        }
        // SAFETY: the caller promises that it is null or a text.
        let name = unsafe { text(t.name, "target.name") }?.to_owned();
        // SAFETY: the caller promises that it is null or has so many texts.
        let configs = unsafe { read_names(t.configs, t.config_count, "target.configs") }?;
        if configs.is_empty() {
            return Err("`target.configs` is empty".to_owned());
        }
        // SAFETY: the caller promises that it is null or has so many items.
        let bugs = unsafe { list(t.bugs, t.bug_count, "target.bugs") }?;
        // SAFETY: the caller promises that everything in them is null or valid.
        let bugs = bugs.iter().map(|bug| unsafe { read_bug(bug) });
        let missing = |what: &str| format!("`target.{what}` is null");
        Ok(Self {
            name,
            bugs: bugs.collect::<Result<_, _>>()?,
            configs: configs.into_iter().map(str::to_owned).collect(),
            table: Table {
                user: t.user,
                accepts: t.accepts,
                create: t.create.ok_or_else(|| missing("create"))?,
                input: t.input.ok_or_else(|| missing("input"))?,
                maintain: t.maintain.ok_or_else(|| missing("maintain"))?,
                memory: t.memory.ok_or_else(|| missing("memory"))?,
                destroy: t.destroy.ok_or_else(|| missing("destroy"))?,
                records_inputs: t.records_inputs != 0,
                announces_all_locks: t.announces_all_locks,
            },
        })
    }
}

/// # Safety
///
/// `names` is null or has `count` texts.
unsafe fn read_names<'a>(
    names: *const *const c_char,
    count: usize,
    what: &str,
) -> Result<Vec<&'a str>, String> {
    // SAFETY: the caller promises it.
    let names = unsafe { list(names, count, what) }?;
    // SAFETY: the same.
    let read = |name: &*const c_char| unsafe { text(*name, what) };
    names.iter().map(read).collect()
}

/// # Safety
///
/// Everything in `bug` is null or valid.
unsafe fn read_bug(bug: &abi::Bug) -> Result<KnownBug, String> {
    // SAFETY: the caller promises it.
    let name = unsafe { text(bug.name, "target.bugs[].name") }?;
    let in_bug = |message: String| format!("bug `{name}`: {message}");
    // SAFETY: the same.
    let workload = unsafe { text(bug.workload, "workload") }.map_err(in_bug)?;
    let faults = if bug.faults.is_null() {
        Profile::None.name()
    } else {
        // SAFETY: the same.
        unsafe { text(bug.faults, "faults") }.map_err(in_bug)?
    };
    // SAFETY: the same.
    let configs = unsafe { read_names(bug.configs, bug.config_count, "configs") };
    let configs: Vec<&'static str> = configs.map_err(in_bug)?.into_iter().map(keep).collect();
    let rule = Rule::ALL.into_iter().find(|r| r.number() == Some(bug.rule));
    Ok(KnownBug {
        name: keep(name),
        rule: rule.ok_or_else(|| in_bug(format!("there is no rule {}", bug.rule)))?,
        scenario: named(workload, &Scenario::ALL, |s| s.name()).map_err(in_bug)?,
        profile: named(faults, &Profile::ALL, |p| p.name()).map_err(in_bug)?,
        configs: keep_list(&configs),
        blind: false,
    })
}

/// A text for C. A zero byte within it would end it early.
fn for_c(text: &str) -> CString {
    let bytes: Vec<u8> = text.bytes().filter(|b| *b != 0).collect();
    CString::new(bytes).unwrap_or_default()
}

impl Target for CTarget {
    fn name(&self) -> &str {
        &self.name
    }

    fn configs(&self) -> Vec<String> {
        self.configs.clone()
    }

    fn bugs(&self) -> Vec<KnownBug> {
        self.bugs.clone()
    }

    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let table = self.table;
        let known = self.configs.iter().any(|c| c == config);
        let name = for_c(config);
        let accepted = known
            || table.accepts.is_some_and(|accepts| {
                // SAFETY: `user` belongs to it, and the name is valid until it returns.
                (unsafe { accepts(table.user, name.as_ptr()) }) == OK
            });
        if !accepted {
            let configs = self.configs.join(", ");
            return Err(format!(
                "`{config}` is not a configuration; use one of: {configs}"
            ));
        }
        if let Some(bug) = bug
            && !self.bugs.iter().any(|b| b.name == bug)
        {
            let names: Vec<_> = self.bugs.iter().map(|b| b.name).collect();
            let names = names.join(", ");
            return Err(format!("`{bug}` is not a bug; use one of: {names}"));
        }
        let bug = bug.map(for_c);
        Ok(Box::new(move |harness| {
            Box::new(CSubject::create(table, harness, &name, bug.as_ref()))
        }))
    }
}

/// The code under test in one run.
struct CSubject {
    table: Table,
    subject: *mut c_void,
    handle: Arc<Handle>,
    destroyed: AtomicBool,
}

// SAFETY: `ugv.h` demands that its functions can be called with it from any thread.
unsafe impl Send for CSubject {}
// SAFETY: the same, at the same time.
unsafe impl Sync for CSubject {}

impl CSubject {
    fn create(table: Table, harness: Harness, config: &CString, bug: Option<&CString>) -> Self {
        let settings = harness.settings.clone();
        let names: Vec<CString> = settings.pools.iter().map(|p| for_c(&p.name)).collect();
        let pools: Vec<abi::Pool> = settings
            .pools
            .iter()
            .zip(&names)
            .map(|(pool, name)| abi::Pool {
                name: name.as_ptr(),
                bytes: pool.bytes,
                access: match pool.access {
                    PoolAccess::DeviceOnly => 0,
                    PoolAccess::CpuVisible => 1,
                    PoolAccess::Shared => 2,
                },
                reserved: 0,
            })
            .collect();
        let json = serde_json::to_string(&*settings).unwrap_or_default();
        let json = for_c(&json);
        let handle = Arc::new(Handle::new(harness));
        let setup = abi::Setup {
            struct_bytes: size_of::<abi::Setup>() as u32,
            queues: handle.harness.queues,
            harness: Arc::as_ptr(&handle),
            config: config.as_ptr(),
            bug: bug.map_or(null(), |b| b.as_ptr()),
            unit_bytes: settings.unit_bytes,
            alignment: settings.alignment,
            heap_bytes: settings.heap_bytes,
            pools: pools.as_ptr(),
            pool_count: pools.len(),
            settings: json.as_ptr(),
        };
        let mut this = Self {
            table,
            subject: null_mut(),
            handle,
            destroyed: AtomicBool::new(false),
        };
        let mut subject = null_mut();
        // SAFETY: `user` belongs to this function, and everything in `setup` is valid until it
        // returns, the harness until `destroy` does.
        let status = unsafe { (table.create)(table.user, &setup, &mut subject) };
        this.check("create", status);
        this.subject = subject;
        this
    }

    /// Ends the run if something was wrong while C code ran.
    fn check(&self, name: &str, status: Status) {
        if status != OK {
            // If a call has failed before, that is the reason.
            let reason = format!("`{name}` of the code under test returned {status}");
            self.handle.fail(reason);
        }
        self.handle.raise_failure();
    }

    /// Nothing may be called after `destroy`, or after a failure on another thread.
    fn alive(&self) {
        if self.destroyed.load(Ordering::SeqCst) {
            let reason = "the code under test was used after `destroy`";
            self.handle.fail(reason.to_owned());
        }
        self.handle.raise_failure();
    }
}

impl Drop for CSubject {
    fn drop(&mut self) {
        if !self.destroyed.load(Ordering::SeqCst) {
            // The run has failed. The C side was not told, and may still have threads that use
            // the harness. So it stays for good, and says so to them.
            self.handle.fail("the run is over".to_owned());
            std::mem::forget(self.handle.clone());
        }
    }
}

impl Subject for CSubject {
    fn input(&self, input: &Input) {
        // A later version of the recordings can have an input that `ugv.h` does not know yet.
        let Some(input) = input_to_c(input) else {
            return;
        };
        self.alive();
        // SAFETY: `create` made the subject and `destroy` was not called.
        let status = unsafe { (self.table.input)(self.subject, &input) };
        self.check("input", status);
    }

    fn maintain(&self) {
        self.alive();
        // SAFETY: as in `input`.
        let status = unsafe { (self.table.maintain)(self.subject) };
        self.check("maintain", status);
    }

    fn records_inputs(&self) -> bool {
        self.table.records_inputs
    }

    fn announces_all_locks(&self) -> bool {
        self.table.announces_all_locks != 0
    }

    fn begins_with_a_lock(&self) -> bool {
        self.table.announces_all_locks == 2
    }

    fn memory(&self) -> MemoryReport {
        self.alive();
        let mut memory = abi::Memory {
            struct_bytes: size_of::<abi::Memory>() as u32,
            ..abi::Memory::default()
        };
        // SAFETY: as in `input`, and only this call uses `memory`.
        let status = unsafe { (self.table.memory)(self.subject, &mut memory) };
        self.check("memory", status);
        MemoryReport {
            heap_bytes: memory.heap_bytes,
            dead_bytes: memory.dead_bytes,
            free_bytes: memory.free_bytes,
        }
    }

    fn finish(&self) {
        self.alive();
        // SAFETY: as in `input`. It is called only once, because nothing gets past `alive` after
        // that.
        let status = unsafe { (self.table.destroy)(self.subject) };
        self.check("destroy", status);
        self.destroyed.store(true, Ordering::SeqCst);
    }
}

/// `None` for an input that C code never gets.
fn input_to_c(input: &Input) -> Option<abi::Input> {
    let list_of = |list: Option<ListId>| list.map_or(0, ListId::number);
    let mut c = abi::Input {
        struct_bytes: size_of::<abi::Input>() as u32,
        ..abi::Input::default()
    };
    c.kind_of_input = match *input {
        Input::ResourceCreated { id, desc } => {
            c.id = id.0;
            c.bytes = desc.bytes;
            c.alignment = desc.alignment;
            (c.kind, c.other_kind) = match desc.kind {
                Kind::Texture => (0, 0),
                Kind::Buffer => (1, 0),
                Kind::Other(number) => (2, number),
            };
            c.memory = match desc.memory {
                Memory::Placed => 0,
                Memory::Dedicated => 1,
                Memory::PageMapped => 2,
            };
            c.pool = desc.pool.0;
            (c.width, c.height, c.depth) = (desc.width, desc.height, desc.depth);
            c.mips = u32::from(desc.mips);
            c.format = desc.format;
            abi::RESOURCE_CREATED
        }
        Input::RangeAssigned { id, start, bytes } => {
            (c.id, c.start, c.bytes) = (id.0, start.bytes(), bytes);
            abi::RANGE_ASSIGNED
        }
        Input::Covered { id, by } => {
            (c.id, c.by) = (id.0, by.0);
            abi::COVERED
        }
        Input::Uncovered { id, by } => {
            (c.id, c.by) = (id.0, by.0);
            abi::UNCOVERED
        }
        Input::FirstUse {
            id,
            queue,
            kind,
            list,
        } => {
            (c.id, c.queue, c.list) = (id.0, queue.0, list_of(list));
            c.use_kind = match kind {
                UseKind::Upload => 0,
                UseKind::View => 1,
                UseKind::Barrier => 2,
                UseKind::Copy => 3,
            };
            abi::FIRST_USE
        }
        Input::WholeUpload { id, queue, list } => {
            (c.id, c.queue, c.list) = (id.0, queue.0, list_of(list));
            abi::WHOLE_UPLOAD
        }
        Input::Pinned { id } => {
            c.id = id.0;
            abi::PINNED
        }
        Input::Unpinned { id } => {
            c.id = id.0;
            abi::UNPINNED
        }
        Input::Released { id } => {
            c.id = id.0;
            abi::RELEASED
        }
        Input::Submitted {
            queue,
            submission,
            list,
        } => {
            (c.queue, c.submission, c.list) = (queue.0, submission.0, list_of(list));
            abi::SUBMITTED
        }
        Input::Discarded { queue, list } => {
            (c.queue, c.list) = (queue.0, list_of(list));
            abi::DISCARDED
        }
        _ => return None,
    };
    Some(c)
}

/// The way back, for code that records its inputs itself.
pub(crate) fn input_from_c(c: &abi::Input) -> Result<Input, String> {
    let (id, by) = (ResourceId(c.id), ResourceId(c.by));
    let (queue, list) = (QueueId(c.queue), ListId::new(c.list));
    let unknown = |what: &str, number: u32| Err(format!("{number} is not a {what}"));
    Ok(match c.kind_of_input {
        abi::RESOURCE_CREATED => {
            if !c.alignment.is_power_of_two() {
                return Err(format!(
                    "the alignment {} is not a power of two",
                    c.alignment
                ));
            }
            let desc = ResourceDesc {
                bytes: c.bytes,
                alignment: c.alignment,
                kind: match c.kind {
                    0 => Kind::Texture,
                    1 => Kind::Buffer,
                    2 => Kind::Other(c.other_kind),
                    number => return unknown("kind of resource", number),
                },
                memory: match c.memory {
                    0 => Memory::Placed,
                    1 => Memory::Dedicated,
                    2 => Memory::PageMapped,
                    number => return unknown("kind of memory", number),
                },
                pool: PoolId(c.pool),
                width: c.width,
                height: c.height,
                depth: c.depth,
                mips: u8::try_from(c.mips).map_err(|_| format!("{} mips are too many", c.mips))?,
                format: c.format,
            };
            Input::ResourceCreated { id, desc }
        }
        abi::RANGE_ASSIGNED => Input::RangeAssigned {
            id,
            start: Offset::new(c.start),
            bytes: c.bytes,
        },
        abi::COVERED => Input::Covered { id, by },
        abi::UNCOVERED => Input::Uncovered { id, by },
        abi::FIRST_USE => {
            let kind = match c.use_kind {
                0 => UseKind::Upload,
                1 => UseKind::View,
                2 => UseKind::Barrier,
                3 => UseKind::Copy,
                number => return unknown("kind of use", number),
            };
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            }
        }
        abi::WHOLE_UPLOAD => Input::WholeUpload { id, queue, list },
        abi::PINNED => Input::Pinned { id },
        abi::UNPINNED => Input::Unpinned { id },
        abi::RELEASED => Input::Released { id },
        abi::SUBMITTED => Input::Submitted {
            queue,
            submission: SubmissionId(c.submission),
            list,
        },
        abi::DISCARDED => Input::Discarded { queue, list },
        number => return unknown("type of input", number),
    })
}
