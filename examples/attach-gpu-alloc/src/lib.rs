//! Tests somebody else's allocator: the published crate `gpu-alloc`.
//!
//! * [`cache`] is the code a project would already have: a texture cache with its
//!   own types, built on `gpu-alloc`. It was changed in one way only: it calls
//!   the traits [`Backend`](ugv_core::Backend) and [`Clock`](ugv_core::Clock)
//!   instead of the graphics API and the system clock.
//! * [`adapter`] is what is written for `ugv`: it translates inputs into calls of
//!   the cache.
//!
//! `ARCHITECTURE.md` in the root of the repository goes through both.

pub mod adapter;
pub mod cache;
