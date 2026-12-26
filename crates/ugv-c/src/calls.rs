//! The functions of `ugv.h` that C code calls while it runs.

use crate::abi::{self, Status};
use crate::border::{Handle, Trouble, any_text, enter, keep, list, out, sized, text};
use crate::target::input_from_c;
use std::ffi::c_char;
use ugv_core::{AccessKind, BackendError, Harness, Placement, PlacementId, Work};
use ugv_trace::{HeapId, Input, ListId, Outcome, PoolId, QueueId, ResourceId};

/// Defines functions that get a harness. The body returns `Result<(), Trouble>`.
macro_rules! calls {
    ($($name:ident($($arg:ident: $type:ty),*) |$harness:ident| $body:block)*) => {$(
        /// # Safety
        ///
        /// The caller keeps the rules at the top of `ugv.h`.
        // SAFETY: `ugv.h` declares it, and nothing else has a name that begins like this.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(harness: *const Handle, $($arg: $type),*) -> Status {
            let call = |$harness: &Harness| -> Result<(), Trouble> { $body };
            // SAFETY: the harness is valid until `destroy` returns, and C promises not to use
            // it after that.
            unsafe { enter(harness, stringify!($name), call) }
        }
    )*};
}

/// The place for a result of the call, or an error.
macro_rules! result {
    ($pointer:ident) => {
        // SAFETY: C promises that it is null or belongs to this call.
        unsafe { out($pointer, stringify!($pointer)) }?
    };
}

/// A report about an unknown queue would only confuse the judge.
fn known_queue(harness: &Harness, queue: u32) -> Result<QueueId, BackendError> {
    let known = queue < harness.queues;
    known.then_some(QueueId(queue)).ok_or(BackendError::Invalid)
}

calls! {
    ugv_create_heap(pool: u32, bytes: u64, heap: *mut u64) |h| {
        let heap = result!(heap);
        *heap = h.backend.create_heap(PoolId(pool), bytes)?.0;
        Ok(())
    }
    ugv_destroy_heap(heap: u64) |h| {
        Ok(h.backend.destroy_heap(HeapId(heap))?)
    }
    ugv_place(heap: u64, offset: u64, bytes: u64, placement: *mut u64) |h| {
        let placement = result!(placement);
        let place = Placement { heap: HeapId(heap), offset, bytes, token: 0 };
        *placement = h.backend.place(&place)?.0;
        Ok(())
    }
    ugv_unplace(placement: u64) |h| {
        Ok(h.backend.unplace(PlacementId(placement))?)
    }
    ugv_submit(queue: u32, accesses: *const abi::Access, count: usize) |h| {
        // SAFETY: C promises that it is null or has so many items.
        let accesses = unsafe { list(accesses, count, "accesses") }?;
        let access = |a: &abi::Access| {
            let kind = match a.kind {
                0 => AccessKind::Touch,
                1 => AccessKind::Read,
                2 => AccessKind::WritePart,
                3 => AccessKind::WriteAll,
                kind => return Err(format!("{kind} is not a kind of access")),
            };
            Ok(ugv_core::Access { placement: PlacementId(a.placement), kind })
        };
        let accesses = accesses.iter().map(access).collect::<Result<Vec<_>, _>>()?;
        let work = Work { accesses: &accesses, token: 0 };
        Ok(h.backend.submit(QueueId(queue), &work)?)
    }
    ugv_signal(queue: u32, value: u64) |h| {
        Ok(h.backend.signal(QueueId(queue), value)?)
    }
    ugv_wait(queue: u32, value: u64) |h| {
        Ok(h.backend.wait(QueueId(queue), value)?)
    }
    ugv_queue_wait(queue: u32, on: u32, value: u64) |h| {
        Ok(h.backend.queue_wait(QueueId(queue), QueueId(on), value)?)
    }
    ugv_completed(queue: u32, value: *mut u64) |h| {
        let value = result!(value);
        *value = h.backend.completed(QueueId(queue))?;
        Ok(())
    }
    ugv_copy_zeros(queue: u32, heap: u64, offset: u64, bytes: u64) |h| {
        Ok(h.backend.copy_zeros(QueueId(queue), HeapId(heap), offset, bytes)?)
    }
    ugv_free_memory(pool: u32, bytes: *mut u64) |h| {
        let bytes = result!(bytes);
        *bytes = h.backend.free_memory(PoolId(pool))?;
        Ok(())
    }

    ugv_now(now: *mut u64) |h| {
        let now = result!(now);
        *now = h.clock.now();
        Ok(())
    }
    ugv_sleep_until(deadline: u64) |h| {
        h.clock.sleep_until(deadline);
        Ok(())
    }

    ugv_report_slot_allocated(resource: u64, heap: u64, offset: u64, bytes: u64) |h| {
        let (resource, heap) = (ResourceId(resource), HeapId(heap));
        h.outcomes.report(Outcome::SlotAllocated { resource, heap, offset, bytes });
        Ok(())
    }
    ugv_report_slot_freed(resource: u64, heap: u64, offset: u64, bytes: u64) |h| {
        let (resource, heap) = (ResourceId(resource), HeapId(heap));
        h.outcomes.report(Outcome::SlotFreed { resource, heap, offset, bytes });
        Ok(())
    }
    ugv_report_heap_created(heap: u64, pool: u32, bytes: u64) |h| {
        let (heap, pool) = (HeapId(heap), PoolId(pool));
        if pool.0 as usize >= h.settings.pools.len() {
            return Err(BackendError::Invalid.into());
        }
        h.outcomes.report(Outcome::HeapCreated { heap, pool, bytes });
        Ok(())
    }
    ugv_report_heap_destroyed(heap: u64, bytes: u64) |h| {
        h.outcomes.report(Outcome::HeapDestroyed { heap: HeapId(heap), bytes });
        Ok(())
    }
    ugv_report_resource_ended(resource: u64) |h| {
        h.outcomes.report(Outcome::ResourceEnded { resource: ResourceId(resource) });
        Ok(())
    }
    ugv_report_resource_revived(resource: u64) |h| {
        h.outcomes.report(Outcome::ResourceRevived { resource: ResourceId(resource) });
        Ok(())
    }
    ugv_report_zeroing_issued(queue: u32, heap: u64, offset: u64, bytes: u64) |h| {
        let (queue, heap) = (known_queue(h, queue)?, HeapId(heap));
        h.outcomes.report(Outcome::ZeroingIssued { queue, heap, offset, bytes });
        Ok(())
    }
    ugv_report_step_done(examined: u64) |h| {
        h.outcomes.report(Outcome::StepDone { examined });
        Ok(())
    }
    ugv_report_slot_used(resource: u64, queue: u32, list: u64, heap: u64, offset: u64) |h| {
        h.outcomes.report(Outcome::SlotUsed {
            resource: ResourceId(resource),
            queue: known_queue(h, queue)?,
            list: ListId::new(list),
            heap: HeapId(heap),
            offset,
        });
        Ok(())
    }

    ugv_point(name: *const c_char) |h| {
        // SAFETY: C promises that it is null or a text.
        let name = unsafe { text(name, "name") }?;
        h.points.hit(keep(name));
        Ok(())
    }
    ugv_log_input(input: *const abi::Input) |h| {
        // SAFETY: C promises that it is null or a `ugv_input`, which has only integers.
        let input = unsafe { sized(input, "input") }?;
        h.inputs.record(&input_from_c(&input)?);
        Ok(())
    }
    ugv_log_maintenance() |h| {
        h.inputs.record(&Input::Maintenance);
        Ok(())
    }
    ugv_fail(message: *const c_char) |_h| {
        // SAFETY: C promises that it is null or a text.
        let message = unsafe { any_text(message, "message") }?;
        Err(Trouble::Stop(message.to_string_lossy().into_owned()))
    }
}
