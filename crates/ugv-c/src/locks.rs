//! The functions of `ugv.h` that announce locks. They need no harness, see [`ugv_core::locks`].

use crate::border::any_text;
use std::borrow::Cow;
use std::ffi::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use ugv_core::locks;

/// Only for the report, so anything will do.
///
/// # Safety
///
/// `name` is null or a text.
unsafe fn name<'a>(name: *const c_char) -> Cow<'a, str> {
    // SAFETY: the caller promises it.
    let name = unsafe { any_text(name, "name") };
    name.map_or("without a name".into(), |name| name.to_string_lossy())
}

/// No panic may reach C.
fn quietly(call: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(call));
}

/// # Safety
///
/// `name` is null or a text.
// SAFETY: `ugv.h` declares it, and nothing else has a name that begins like this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ugv_lock_wanted(lock: *const c_void, text: *const c_char, shared: c_int) {
    // SAFETY: this function has the same contract.
    quietly(|| locks::wanted(lock as usize, &unsafe { name(text) }, shared != 0));
}

/// # Safety
///
/// `name` is null or a text.
// SAFETY: as above.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ugv_lock_trying(lock: *const c_void, text: *const c_char, shared: c_int) {
    // SAFETY: this function has the same contract.
    quietly(|| locks::trying(lock as usize, &unsafe { name(text) }, shared != 0));
}

/// # Safety
///
/// `name` is null or a text.
// SAFETY: as above.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ugv_lock_tried(
    lock: *const c_void,
    text: *const c_char,
    shared: c_int,
    taken: c_int,
) {
    quietly(|| {
        // SAFETY: this function has the same contract.
        let name = unsafe { name(text) };
        locks::tried(lock as usize, &name, shared != 0, taken != 0);
    });
}

/// The address is only compared, never used.
// SAFETY: as above.
#[unsafe(no_mangle)]
pub extern "C" fn ugv_lock_released(lock: *const c_void) {
    quietly(|| locks::released(lock as usize));
}
