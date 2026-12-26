//! The reference allocator does more than the small one in `twin.c`: every kind of input, all
//! outcomes, every call to the GPU. Here it is attached a second time, and everything crosses
//! the border in both directions as if it were in C. The report must not show it.

mod common;

use common::scratch;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use ugv_c::abi::{self, Status};
use ugv_cli::{KnownBug, ReferenceTarget, Target, run_with};
use ugv_core::{
    Backend, BackendError, Clock, Harness, InputLog, Nanos, OutcomeSink, Placement, PlacementId,
    Profile, Subject, SyncHook, SyncPoints, Work,
};
use ugv_judge::Rule;
use ugv_trace::synth::Scenario;
use ugv_trace::{
    HeapId, Input, Kind, ListId, Memory, Offset, Outcome, PoolId, QueueId, ResourceDesc,
    ResourceId, SubmissionId, UseKind,
};

type Ptr = *const c_void;

// SAFETY: as in `ugv.h`.
unsafe extern "C" {
    fn ugv_create_heap(h: Ptr, pool: u32, bytes: u64, heap: *mut u64) -> Status;
    fn ugv_destroy_heap(h: Ptr, heap: u64) -> Status;
    fn ugv_place(h: Ptr, heap: u64, offset: u64, bytes: u64, placement: *mut u64) -> Status;
    fn ugv_unplace(h: Ptr, placement: u64) -> Status;
    fn ugv_submit(h: Ptr, queue: u32, accesses: *const abi::Access, count: usize) -> Status;
    fn ugv_signal(h: Ptr, queue: u32, value: u64) -> Status;
    fn ugv_wait(h: Ptr, queue: u32, value: u64) -> Status;
    fn ugv_queue_wait(h: Ptr, queue: u32, on: u32, value: u64) -> Status;
    fn ugv_completed(h: Ptr, queue: u32, value: *mut u64) -> Status;
    fn ugv_copy_zeros(h: Ptr, queue: u32, heap: u64, offset: u64, bytes: u64) -> Status;
    fn ugv_free_memory(h: Ptr, pool: u32, bytes: *mut u64) -> Status;
    fn ugv_now(h: Ptr, now: *mut u64) -> Status;
    fn ugv_sleep_until(h: Ptr, deadline: u64) -> Status;
    fn ugv_report_slot_allocated(h: Ptr, id: u64, heap: u64, offset: u64, bytes: u64) -> Status;
    fn ugv_report_slot_freed(h: Ptr, id: u64, heap: u64, offset: u64, bytes: u64) -> Status;
    fn ugv_report_heap_created(h: Ptr, heap: u64, pool: u32, bytes: u64) -> Status;
    fn ugv_report_heap_destroyed(h: Ptr, heap: u64, bytes: u64) -> Status;
    fn ugv_report_resource_ended(h: Ptr, id: u64) -> Status;
    fn ugv_report_resource_revived(h: Ptr, id: u64) -> Status;
    fn ugv_report_zeroing_issued(h: Ptr, q: u32, heap: u64, offset: u64, bytes: u64) -> Status;
    fn ugv_report_step_done(h: Ptr, examined: u64) -> Status;
    fn ugv_report_slot_used(h: Ptr, id: u64, q: u32, list: u64, heap: u64, at: u64) -> Status;
    fn ugv_point(h: Ptr, name: *const c_char) -> Status;
}

/// `ugv_harness` as the harness of the reference allocator.
struct Border(Ptr);

// SAFETY: `ugv.h` allows all calls from any thread.
unsafe impl Send for Border {}
// SAFETY: the same.
unsafe impl Sync for Border {}

fn checked(status: Status) -> Result<(), BackendError> {
    Err(match status {
        0 => return Ok(()),
        1 => BackendError::OutOfMemory,
        2 => BackendError::Failed,
        3 => BackendError::NotSignaled,
        4 => BackendError::Invalid,
        // Caught by `guarded`.
        status => panic!("a call returned {status}"),
    })
}

/// Calls a function of `ugv.h`, if necessary with a place for its result.
macro_rules! call {
    ($name:ident($($arg:expr),*)) => {
        // SAFETY: the harness is valid while the subject lives, and so is all else here.
        checked(unsafe { $name($($arg),*) })
    };
    ($name:ident($($arg:expr),*) -> value) => {{
        let mut value = 0;
        call!($name($($arg,)* &mut value)).map(|()| value)
    }};
}

impl Backend for Border {
    fn create_heap(&self, pool: PoolId, bytes: u64) -> Result<HeapId, BackendError> {
        call!(ugv_create_heap(self.0, pool.0, bytes) -> value).map(HeapId)
    }
    fn destroy_heap(&self, heap: HeapId) -> Result<(), BackendError> {
        call!(ugv_destroy_heap(self.0, heap.0))
    }
    fn place(&self, p: &Placement) -> Result<PlacementId, BackendError> {
        call!(ugv_place(self.0, p.heap.0, p.offset, p.bytes) -> value).map(PlacementId)
    }
    fn unplace(&self, placement: PlacementId) -> Result<(), BackendError> {
        call!(ugv_unplace(self.0, placement.0))
    }
    fn submit(&self, queue: QueueId, work: &Work<'_>) -> Result<(), BackendError> {
        let accesses = work.accesses.iter().map(|a| abi::Access {
            placement: a.placement.0,
            kind: a.kind as u32,
            reserved: 0,
        });
        let accesses: Vec<_> = accesses.collect();
        // `ugv.h` allows null if there are none.
        let first = accesses.first().map_or(null(), |a| &raw const *a);
        call!(ugv_submit(self.0, queue.0, first, accesses.len()))
    }
    fn signal(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        call!(ugv_signal(self.0, queue.0, value))
    }
    fn wait(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        call!(ugv_wait(self.0, queue.0, value))
    }
    fn queue_wait(&self, queue: QueueId, on: QueueId, value: u64) -> Result<(), BackendError> {
        call!(ugv_queue_wait(self.0, queue.0, on.0, value))
    }
    fn completed(&self, queue: QueueId) -> Result<u64, BackendError> {
        call!(ugv_completed(self.0, queue.0) -> value)
    }
    fn copy_zeros(
        &self,
        queue: QueueId,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), BackendError> {
        call!(ugv_copy_zeros(self.0, queue.0, heap.0, offset, bytes))
    }
    fn free_memory(&self, pool: PoolId) -> Result<u64, BackendError> {
        call!(ugv_free_memory(self.0, pool.0) -> value)
    }
}

impl Clock for Border {
    fn now(&self) -> Nanos {
        call!(ugv_now(self.0) -> value).unwrap()
    }
    fn sleep_until(&self, deadline: Nanos) {
        call!(ugv_sleep_until(self.0, deadline)).unwrap();
    }
}

impl SyncHook for Border {
    fn reached(&self, name: &'static str) {
        let name = CString::new(name).unwrap();
        call!(ugv_point(self.0, name.as_ptr())).unwrap();
    }
}

impl OutcomeSink for Border {
    #[rustfmt::skip]
    fn report(&self, outcome: Outcome) {
        let h = self.0;
        match outcome {
            Outcome::SlotAllocated { resource, heap, offset, bytes } =>
                call!(ugv_report_slot_allocated(h, resource.0, heap.0, offset, bytes)),
            Outcome::SlotFreed { resource, heap, offset, bytes } =>
                call!(ugv_report_slot_freed(h, resource.0, heap.0, offset, bytes)),
            Outcome::HeapCreated { heap, pool, bytes } =>
                call!(ugv_report_heap_created(h, heap.0, pool.0, bytes)),
            Outcome::HeapDestroyed { heap, bytes } =>
                call!(ugv_report_heap_destroyed(h, heap.0, bytes)),
            Outcome::ResourceEnded { resource } =>
                call!(ugv_report_resource_ended(h, resource.0)),
            Outcome::ResourceRevived { resource } =>
                call!(ugv_report_resource_revived(h, resource.0)),
            Outcome::ZeroingIssued { queue, heap, offset, bytes } =>
                call!(ugv_report_zeroing_issued(h, queue.0, heap.0, offset, bytes)),
            Outcome::StepDone { examined } => call!(ugv_report_step_done(h, examined)),
            Outcome::SlotUsed { resource, queue, list, heap, offset } => {
                let list = list.map_or(0, ListId::number);
                call!(ugv_report_slot_used(h, resource.0, queue.0, list, heap.0, offset))
            }
            other => panic!("ugv.h has no function for {other:?}"),
        }
        .unwrap();
    }
}

/// What the header says about each type of input, read as code in C would.
fn read(c: &abi::Input) -> Input {
    let (id, by) = (ResourceId(c.id), ResourceId(c.by));
    let (queue, list) = (QueueId(c.queue), ListId::new(c.list));
    match c.kind_of_input {
        1 => {
            let kind = match c.kind {
                0 => Kind::Texture,
                1 => Kind::Buffer,
                2 => Kind::Other(c.other_kind),
                other => panic!("kind {other}"),
            };
            let desc = ResourceDesc {
                bytes: c.bytes,
                alignment: c.alignment,
                kind,
                memory: [Memory::Placed, Memory::Dedicated, Memory::PageMapped][c.memory as usize],
                pool: PoolId(c.pool),
                width: c.width,
                height: c.height,
                depth: c.depth,
                mips: c.mips.try_into().unwrap(),
                format: c.format,
            };
            Input::ResourceCreated { id, desc }
        }
        2 => {
            let (start, bytes) = (Offset::new(c.start), c.bytes);
            Input::RangeAssigned { id, start, bytes }
        }
        3 => Input::Covered { id, by },
        4 => Input::Uncovered { id, by },
        5 => {
            let uses = [
                UseKind::Upload,
                UseKind::View,
                UseKind::Barrier,
                UseKind::Copy,
            ];
            let kind = uses[c.use_kind as usize];
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            }
        }
        6 => Input::WholeUpload { id, queue, list },
        7 => Input::Pinned { id },
        8 => Input::Unpinned { id },
        9 => Input::Released { id },
        10 => {
            let submission = SubmissionId(c.submission);
            Input::Submitted {
                queue,
                submission,
                list,
            }
        }
        14 => Input::Discarded { queue, list },
        other => panic!("input {other}"),
    }
}

/// No panic of this side may cross the border either.
fn guarded(run: impl FnOnce()) -> Status {
    catch_unwind(AssertUnwindSafe(run)).map_or(2, |()| 0)
}

/// A text that lives while the setup does.
///
/// # Safety
///
/// `text` is null or a text.
unsafe fn text<'a>(text: *const c_char) -> Option<&'a str> {
    // SAFETY: the caller promises it.
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_str().unwrap())
}

unsafe extern "C" fn create(
    _: *mut c_void,
    setup: *const abi::Setup,
    subject: *mut *mut c_void,
) -> Status {
    guarded(|| {
        // SAFETY: `ugv.h` promises that all in it is valid until this returns.
        let setup = unsafe { &*setup };
        // SAFETY: the same.
        let [config, bug, settings] =
            [setup.config, setup.bug, setup.settings].map(|t| unsafe { text(t) });
        let border = Arc::new(Border(setup.harness.cast()));
        let harness = Harness {
            settings: Arc::new(serde_json::from_str(settings.unwrap()).unwrap()),
            queues: setup.queues,
            clock: border.clone(),
            backend: border.clone(),
            outcomes: border.clone(),
            points: SyncPoints::new(border),
            inputs: InputLog::none(),
        };
        let factory = ReferenceTarget.factory(config.unwrap(), bug).unwrap();
        // Twice in a box, since a pointer to a trait object is too large for C.
        let made: *mut Box<dyn Subject> = Box::into_raw(Box::new(factory(harness)));
        // SAFETY: the place for the result.
        unsafe { *subject = made.cast() };
    })
}

/// # Safety
///
/// `subject` comes from [`create`] and was not destroyed.
unsafe fn subject<'a>(subject: *mut c_void) -> &'a dyn Subject {
    // SAFETY: the caller promises it.
    unsafe { &**subject.cast::<Box<dyn Subject>>() }
}

unsafe extern "C" fn input(this: *mut c_void, input: *const abi::Input) -> Status {
    // SAFETY: `ugv.h` promises both.
    guarded(|| unsafe { subject(this).input(&read(&*input)) })
}

unsafe extern "C" fn maintain(this: *mut c_void) -> Status {
    // SAFETY: `ugv.h` promises it.
    guarded(|| unsafe { subject(this).maintain() })
}

unsafe extern "C" fn memory(this: *mut c_void, figures: *mut abi::Memory) -> Status {
    guarded(|| {
        // SAFETY: `ugv.h` promises both.
        let (memory, figures) = unsafe { (subject(this).memory(), &mut *figures) };
        figures.heap_bytes = memory.heap_bytes;
        figures.dead_bytes = memory.dead_bytes;
        figures.free_bytes = memory.free_bytes;
    })
}

unsafe extern "C" fn destroy(this: *mut c_void) -> Status {
    // SAFETY: `ugv.h` promises that this is the last call.
    guarded(|| unsafe { Box::from_raw(this.cast::<Box<dyn Subject>>()).finish() })
}

/// Texts for C. A test may leak a few.
fn for_c<'a>(texts: impl IntoIterator<Item = &'a str>) -> &'static [*const c_char] {
    let text = |t: &str| CString::new(t).unwrap().into_raw().cast_const();
    Vec::leak(texts.into_iter().map(text).collect())
}

/// Runs a command with the reference allocator behind the border.
fn run_through_c(args: &[&str]) -> i32 {
    let configs = ReferenceTarget.configs();
    let configs = for_c(configs.iter().map(String::as_str));
    let bug = |b: KnownBug| {
        let of = for_c([b.name, b.scenario.name(), b.profile.name()]);
        let configs = for_c(b.configs.iter().copied());
        abi::Bug {
            name: of[0],
            rule: b.rule.number().unwrap(),
            reserved: 0,
            workload: of[1],
            faults: of[2],
            configs: configs.as_ptr(),
            config_count: configs.len(),
        }
    };
    let bugs: Vec<_> = ReferenceTarget.bugs().into_iter().map(bug).collect();
    let target = abi::Target {
        struct_bytes: size_of::<abi::Target>() as u32,
        version: abi::VERSION,
        name: for_c([ReferenceTarget.name()])[0],
        configs: configs.as_ptr(),
        config_count: configs.len(),
        bugs: bugs.as_ptr(),
        bug_count: bugs.len(),
        user: null_mut(),
        accepts: None,
        create: Some(create),
        input: Some(input),
        maintain: Some(maintain),
        memory: Some(memory),
        destroy: Some(destroy),
        records_inputs: 0,
        announces_all_locks: 0,
    };
    let args = for_c(args.iter().copied());
    // SAFETY: everything is valid until it returns.
    unsafe { ugv_c::ugv_main(args.len() as c_int, args.as_ptr(), &target) }
}

/// Runs a replay on both sides and compares. Returns the exit status.
fn both(name: &str, more: &[&str]) -> u8 {
    let dir = scratch("border");
    let args = |file: &Path| {
        let mut args = vec!["ugv".to_owned(), "replay".into(), "--size=quick".into()];
        args.extend(more.iter().map(|a| (*a).to_owned()));
        args.extend(["--json".to_owned(), file.to_str().unwrap().to_owned()]);
        args
    };
    let result = |file: &Path| {
        let report = std::fs::read_to_string(file).unwrap();
        std::fs::remove_file(file).unwrap();
        // The measured times come after the result.
        let end = report.find("\"timing\"").unwrap();
        report[..end].to_owned()
    };
    let [direct, through] = ["direct", "through"].map(|s| dir.join(format!("{name}.{s}.json")));
    let status = run_with(&ReferenceTarget, args(&direct).into_iter().map(Into::into));
    let through_args = args(&through);
    let through_args: Vec<&str> = through_args.iter().map(String::as_str).collect();
    assert_eq!(run_through_c(&through_args), i32::from(status), "{name}");
    let (direct, through) = (result(&direct), result(&through));
    assert!(
        direct == through,
        "{name} differs:\n{direct}\n---\n{through}"
    );
    status
}

#[test]
fn the_reference_allocator_gets_the_same_verdict_through_the_border() {
    let rules = scratch("border").join("without-rule-5.json");
    std::fs::write(&rules, r#"{"rules":{"bounded-work":{"enabled":false}}}"#).unwrap();
    let rules = format!("--rules={}", rules.display());
    let mut jobs: Vec<Vec<String>> = Vec::new();
    let mut add = |seed: u64, config: &str, scenario: Scenario, faults: Profile| {
        jobs.push(vec![
            format!("--seed={seed}"),
            format!("--fault-seed={seed}"),
            format!("--config={config}"),
            format!("--workload={}", scenario.name()),
            format!("--faults={}", faults.name()),
        ]);
        jobs.len() - 1
    };
    let mut bugs = Vec::new();
    for (seed, faults) in (1..).zip(Profile::ALL) {
        for config in ReferenceTarget.configs() {
            for scenario in Scenario::ALL {
                add(seed, &config, scenario, faults);
            }
        }
    }
    for (seed, bug) in (1..).zip(ReferenceTarget.bugs()) {
        let config = bug.configs.first().copied().unwrap_or("first-fit");
        bugs.push((add(seed, config, bug.scenario, bug.profile), bug));
    }
    for job in &mut jobs {
        job.push(rules.clone());
    }
    for (job, bug) in &bugs {
        if bug.rule == Rule::BoundedWork {
            jobs[*job].pop();
        }
        jobs[*job].push(format!("--bug={}", bug.name));
    }
    let next = AtomicUsize::new(0);
    let found = AtomicUsize::new(0);
    let first_bug = bugs[0].0;
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, usize::from) {
            scope.spawn(|| {
                while let index = next.fetch_add(1, Ordering::Relaxed)
                    && let Some(job) = jobs.get(index)
                {
                    let args: Vec<&str> = job.iter().map(String::as_str).collect();
                    let status = both(&index.to_string(), &args);
                    if index >= first_bug {
                        found.fetch_add(usize::from(status == 1), Ordering::Relaxed);
                    } else {
                        assert_eq!(status, 0, "{job:?}");
                    }
                }
            });
        }
    });
    let found = found.into_inner();
    println!(
        "{} runs compared, {found} of {} bugs found",
        jobs.len(),
        bugs.len()
    );
    // One seed for each bug does not find all of them.
    assert!(found * 2 > bugs.len(), "{found} of {}", bugs.len());
}
