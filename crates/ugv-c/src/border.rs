//! Pointers from C, and panics that must not reach it.

use crate::abi::{INVALID, OK, STOPPED, Status};
use std::collections::BTreeSet;
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{OnceLock, PoisonError, RwLock};
use ugv_core::{BackendError, Harness, panic_message};

/// `ugv_harness`: what the code under test talks to during one run.
pub struct Handle {
    pub harness: Harness,
    /// Why the run is over. The first reason stays, and every thread gets it.
    failure: OnceLock<String>,
}

/// Why a call from C did nothing.
pub enum Trouble {
    /// The GPU said no. That is part of the contract, and the run goes on.
    Backend(BackendError),
    /// The call itself was wrong, so the run ends with this message.
    Misuse(String),
    /// The code under test ends the run with this message.
    Stop(String),
}

impl From<BackendError> for Trouble {
    fn from(error: BackendError) -> Self {
        Self::Backend(error)
    }
}

impl From<String> for Trouble {
    fn from(message: String) -> Self {
        Self::Misuse(message)
    }
}

impl Handle {
    pub fn new(harness: Harness) -> Self {
        Self {
            harness,
            failure: OnceLock::new(),
        }
    }

    /// Ends the run, unless it is over already. All further calls do nothing.
    pub fn fail(&self, reason: String) {
        let _ = self.failure.set(reason);
    }

    /// If the run is over, goes on with a panic that says why. No report of it appears: nothing
    /// is wrong in Rust.
    pub fn raise_failure(&self) {
        if let Some(reason) = self.failure.get() {
            resume_unwind(Box::new(reason.clone()));
        }
    }
}

/// Everything that C calls goes through here.
///
/// # Safety
///
/// `handle` is null, or it came from a `ugv_setup` and `destroy` has not returned since.
pub unsafe fn enter(
    handle: *const Handle,
    name: &str,
    call: impl FnOnce(&Harness) -> Result<(), Trouble>,
) -> Status {
    // SAFETY: the caller promises that it is null or valid. A `Handle` is only shared.
    let Some(handle) = (unsafe { handle.as_ref() }) else {
        return INVALID;
    };
    if handle.failure.get().is_some() {
        return STOPPED;
    }
    match catch_unwind(AssertUnwindSafe(|| call(&handle.harness))) {
        Ok(Ok(())) => OK,
        Ok(Err(Trouble::Backend(error))) => error as Status,
        Ok(Err(Trouble::Misuse(message))) => {
            handle.fail(format!("wrong call of `{name}`: {message}"));
            INVALID
        }
        Ok(Err(Trouble::Stop(message))) => {
            handle.fail(message);
            STOPPED
        }
        Err(panic) => {
            handle.fail(panic_message(&*panic));
            STOPPED
        }
    }
}

/// Checks a pointer before it is used. `what` is its name in the header.
fn checked<T>(pointer: *const T, what: &str) -> Result<*const T, String> {
    if pointer.is_null() {
        return Err(format!("`{what}` is null"));
    }
    if !pointer.is_aligned() {
        return Err(format!("`{what}` does not point to such a value"));
    }
    Ok(pointer)
}

/// The place that a result goes to.
///
/// # Safety
///
/// `pointer` is null, or nobody else uses the `T` that it points to for as long as `'a`.
pub unsafe fn out<'a, T: Copy>(pointer: *mut T, what: &str) -> Result<&'a mut T, String> {
    let pointer = checked(pointer, what)?.cast_mut();
    // SAFETY: it is not null and is aligned, and the caller promises the rest. `T` is an integer
    // here, so every value that it can have is valid.
    Ok(unsafe { &mut *pointer })
}

/// A list of `count` items. It can be null if it is empty.
///
/// # Safety
///
/// `pointer` is null or points to so many valid items, which nobody changes during `'a`.
pub unsafe fn list<'a, T>(pointer: *const T, count: usize, what: &str) -> Result<&'a [T], String> {
    if count == 0 {
        return Ok(&[]);
    }
    let pointer = checked(pointer, what)?;
    if count > isize::MAX as usize / size_of::<T>().max(1) {
        return Err(format!("`{what}` cannot have {count} items"));
    }
    // SAFETY: it is not null and is aligned, its size fits, and the caller promises the rest.
    Ok(unsafe { std::slice::from_raw_parts(pointer, count) })
}

/// A structure that begins with its size.
///
/// # Safety
///
/// `pointer` is null or points to a structure whose first field, a `uint32_t`, says how long it
/// is, and nobody changes it meanwhile. `T` has only fields for which all bits are valid.
pub unsafe fn sized<T: Copy>(pointer: *const T, what: &str) -> Result<T, String> {
    let pointer = checked(pointer, what)?;
    // SAFETY: not null, aligned for `T` and so for a `u32`, and every such structure has it.
    let bytes = unsafe { pointer.cast::<u32>().read() } as usize;
    if bytes != size_of::<T>() {
        return Err(format!(
            "`{what}` says that it has {bytes} bytes, but it has {}; set `struct_bytes` to its \
             `sizeof`",
            size_of::<T>()
        ));
    }
    // SAFETY: it says itself that it has all of these bytes.
    Ok(unsafe { pointer.read() })
}

/// A text of the C side.
///
/// # Safety
///
/// `pointer` is null or points to a text that ends with a zero byte and stays as it is.
pub unsafe fn text<'a>(pointer: *const c_char, what: &str) -> Result<&'a str, String> {
    // SAFETY: this function has the same contract.
    let text = unsafe { any_text(pointer, what) }?;
    text.to_str().map_err(|_| format!("`{what}` is not UTF-8"))
}

/// The same, but it may have any bytes.
///
/// # Safety
///
/// As for [`text`].
pub unsafe fn any_text<'a>(pointer: *const c_char, what: &str) -> Result<&'a CStr, String> {
    let pointer = checked(pointer, what)?;
    // SAFETY: not null, and the caller promises the zero byte.
    Ok(unsafe { CStr::from_ptr(pointer) })
}

/// What stays until the end of the program, each only once.
type Kept<T> = RwLock<BTreeSet<&'static T>>;

/// Keeps a name until the end of the program, once. There are only a few.
pub fn keep(name: &str) -> &'static str {
    static NAMES: Kept<str> = RwLock::new(BTreeSet::new());
    keep_in(&NAMES, name)
}

/// The same for a list of such names.
pub fn keep_list(names: &[&'static str]) -> &'static [&'static str] {
    static LISTS: Kept<[&'static str]> = RwLock::new(BTreeSet::new());
    keep_in(&LISTS, names)
}

fn keep_in<T: Ord + ?Sized>(kept: &Kept<T>, value: &T) -> &'static T
where
    for<'a> Box<T>: From<&'a T>,
{
    let known = kept.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = known.get(value) {
        return known;
    }
    drop(known);
    let mut kept = kept.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = kept.get(value) {
        return known;
    }
    let value: &'static T = Box::leak(value.into());
    kept.insert(value);
    value
}
