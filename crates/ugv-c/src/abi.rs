//! The structures and numbers of `ugv.h`, in its order. The header explains them.
#![allow(missing_docs)]

use std::ffi::{c_char, c_void};
use ugv_core::BackendError;

pub const VERSION: u32 = 1;

pub type Status = u32;
pub const OK: Status = 0;
pub const INVALID: Status = BackendError::Invalid as u32;
pub const STOPPED: Status = 5;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Access {
    pub placement: u64,
    pub kind: u32,
    pub reserved: u32,
}

pub const RESOURCE_CREATED: u32 = 1;
pub const RANGE_ASSIGNED: u32 = 2;
pub const COVERED: u32 = 3;
pub const UNCOVERED: u32 = 4;
pub const FIRST_USE: u32 = 5;
pub const WHOLE_UPLOAD: u32 = 6;
pub const PINNED: u32 = 7;
pub const UNPINNED: u32 = 8;
pub const RELEASED: u32 = 9;
pub const SUBMITTED: u32 = 10;
pub const DISCARDED: u32 = 14;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Input {
    pub struct_bytes: u32,
    pub kind_of_input: u32,
    pub id: u64,
    pub by: u64,
    pub start: u64,
    pub bytes: u64,
    pub submission: u64,
    pub list: u64,
    pub queue: u32,
    pub use_kind: u32,
    pub alignment: u64,
    pub kind: u32,
    pub other_kind: u32,
    pub memory: u32,
    pub pool: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mips: u32,
    pub format: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Pool {
    pub name: *const c_char,
    pub bytes: u64,
    pub access: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Setup {
    pub struct_bytes: u32,
    pub queues: u32,
    pub harness: *const crate::border::Handle,
    pub config: *const c_char,
    pub bug: *const c_char,
    pub unit_bytes: u64,
    pub alignment: u64,
    pub heap_bytes: u64,
    pub pools: *const Pool,
    pub pool_count: usize,
    pub settings: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Memory {
    pub struct_bytes: u32,
    pub reserved: u32,
    pub heap_bytes: u64,
    pub dead_bytes: u64,
    pub free_bytes: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bug {
    pub name: *const c_char,
    pub rule: u32,
    pub reserved: u32,
    pub workload: *const c_char,
    pub faults: *const c_char,
    pub configs: *const *const c_char,
    pub config_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Target {
    pub struct_bytes: u32,
    pub version: u32,
    pub name: *const c_char,
    pub configs: *const *const c_char,
    pub config_count: usize,
    pub bugs: *const Bug,
    pub bug_count: usize,
    pub user: *mut c_void,
    pub accepts: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> Status>,
    pub create: Option<unsafe extern "C" fn(*mut c_void, *const Setup, *mut *mut c_void) -> Status>,
    pub input: Option<unsafe extern "C" fn(*mut c_void, *const Input) -> Status>,
    pub maintain: Option<unsafe extern "C" fn(*mut c_void) -> Status>,
    pub memory: Option<unsafe extern "C" fn(*mut c_void, *mut Memory) -> Status>,
    pub destroy: Option<unsafe extern "C" fn(*mut c_void) -> Status>,
    pub records_inputs: u32,
    pub announces_all_locks: u32,
}
