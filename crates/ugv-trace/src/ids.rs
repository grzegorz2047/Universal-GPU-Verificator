use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident, $inner:ty, $prefix:literal) => {
        $(#[$doc])*
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub $inner);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }
    };
}

id!(
    /// A resource, numbered by whoever records it. Never a pointer.
    ResourceId,
    u64,
    "r"
);
id!(
    /// A queue. Queues are numbered from 0.
    QueueId,
    u32,
    "q"
);
id!(
    /// A memory pool: its position in the list of pools in the settings.
    PoolId,
    u32,
    "pool"
);
id!(
    /// A piece of work the application submitted, unique within a recording.
    SubmissionId,
    u64,
    "s"
);
id!(
    /// A heap, numbered by the backend that created it.
    HeapId,
    u64,
    "h"
);

/// An address relative to a base of 0.
///
/// Recordings never contain absolute addresses. Code that has one converts it
/// with [`Offset::from_base`] and only the difference is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Offset(u64);

impl Offset {
    /// Wraps a value that is already relative to 0.
    pub const fn new(relative: u64) -> Self {
        Self(relative)
    }

    /// The distance of `address` from `base`, or `None` if it lies below.
    pub const fn from_base(base: u64, address: u64) -> Option<Self> {
        match address.checked_sub(base) {
            Some(relative) => Some(Self(relative)),
            None => None,
        }
    }

    /// The distance from 0 in bytes.
    pub const fn bytes(self) -> u64 {
        self.0
    }
}
