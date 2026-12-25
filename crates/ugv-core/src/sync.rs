use std::fmt;
use std::sync::Arc;

/// Reacts to named points in the code under test.
pub trait SyncHook: Send + Sync {
    /// The calling thread is at the point `name`.
    fn reached(&self, name: &'static str);
}

/// Named points at which the harness may switch to another thread.
///
/// Call [`hit`](Self::hit) where an unlucky switch would matter, for example
/// between submitting work and signalling its fence, or between deciding to free a
/// slot and freeing it. Before `hit` returns, the harness runs a whole maintenance
/// step on another thread or, at a point inside a maintenance step, lets another
/// thread deliver the next inputs. **Do not hold a lock there that these need.**
///
/// In production, use [`SyncPoints::none`], which costs one branch, or build
/// `ugv-core` without the feature `sync-points`, which leaves nothing at all.
#[derive(Clone, Default)]
pub struct SyncPoints {
    #[cfg(feature = "sync-points")]
    hook: Option<Arc<dyn SyncHook>>,
}

impl SyncPoints {
    /// Points that do nothing.
    pub fn none() -> Self {
        Self::default()
    }

    /// Points that call `hook`. Without the feature `sync-points`, the hook is
    /// never called.
    pub fn new(hook: Arc<dyn SyncHook>) -> Self {
        #[cfg(feature = "sync-points")]
        return Self { hook: Some(hook) };
        #[cfg(not(feature = "sync-points"))]
        {
            drop(hook);
            Self {}
        }
    }

    /// Marks the point `name`.
    #[inline(always)]
    pub fn hit(&self, name: &'static str) {
        #[cfg(feature = "sync-points")]
        if let Some(hook) = &self.hook {
            hook.reached(name);
        }
        #[cfg(not(feature = "sync-points"))]
        let _ = name;
    }
}

impl fmt::Debug for SyncPoints {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SyncPoints")
    }
}
