//! Runs a workload with several threads of which only one goes on at a time, in an order that is
//! decided from outside and can be repeated.

mod frames;

pub use frames::frames;
