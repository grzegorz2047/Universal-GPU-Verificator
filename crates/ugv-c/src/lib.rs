//! The library behind `ugv.h`: runs C and C++ code against the fake GPU.
//!
//! `include/ugv.h` is the documentation of everything here. It is written by hand, and a test
//! compares its numbers and the layout of its structures with [`abi`].
//!
//! `unsafe` is allowed in this crate only. What C promises (`ugv.h` lists it) is used in
//! `border.rs`, where pointers of C are read and written, and in `target.rs`, where functions
//! of C are called. The functions that C calls, in `calls.rs` and `locks.rs`, are only lists.
//!
//! No panic crosses the border. One that starts in Rust below a call from C is caught there and
//! kept, the call returns [`abi::STOPPED`], and once the function of the C side has returned, the
//! panic goes on in Rust. Then the harness ends the run and reports the message, as it does for
//! code in Rust.

pub mod abi;
mod border;
mod calls;
mod locks;
mod target;

pub use target::ugv_main;
