# Mistakes that depend on which thread comes first

Some mistakes show once in fifty runs. One thread notes that a slot has been cleared, and is held
up before it submits the clear. Another one hands the slot out in that moment. `ugv explore` runs
the same short workload again and again, each time in another order of the threads, until a rule
breaks. Then it makes the order and the workload as small as it can, shows step by step what
happened, and writes a file that repeats it each time.

```bash
cargo run --release -p ugv-cli -- explore --config first-fit,grace-ms=1 --bug revived-while-being-freed --workload shared-queues --seed 5 --runs 2000 --save found.order
```

```bash
cargo run --release -p ugv-cli -- explore --repeat found.order
```

Real threads call your code, but only one of them goes on at a time, and a scheduler decides
which. So a run depends only on the workload, the settings and the list of decisions.

## Use it with your own code

Without a change to your code, a thread can be stopped between two calls into it, and at the
points that you named for the harness. If your code announces **all** its locks, also at each
lock and at each call of `Backend`. That is what finds the mistakes that nobody suspects, so do
it if you can.

In Rust, with a guard of any kind:

```rust
use ugv_core::locks::{self, Held};

fn books(&self) -> Held<MutexGuard<'_, Books>> {
    locks::hold("books", &self.books, || {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    })
}

// in `impl Subject`
fn announces_all_locks(&self) -> bool {
    true
}
```

`locks::share` is for the reading side of an `RwLock`. `locks::try_hold` and `locks::try_share`
are for an attempt that does not wait: it can fail, and code that skips its work then is worth a
look. Code that tries again until it gets the lock works, too: the others go on first, and trying
again at once counts as a switch. So does taking a lock again that somebody else is about to try once
more. Two threads that take two locks the other way round, and each time give the first one back if
they do not get the second, get past each other in this way. In C and C++, with [`ugv.h`](../crates/ugv-c/include/ugv.h):

```cpp
class Mutex { // instead of std::mutex, also with std::lock_guard
public:
    void lock() {
        ugv_lock_wanted(this, "cache", 0);
        mutex_.lock();
    }
    void unlock() {
        mutex_.unlock();
        ugv_lock_released(this);
    }

private:
    std::mutex mutex_;
};
```

and `target.announces_all_locks = 1`. [`locks.h`](../examples/attach-vma/src/locks.h) has all of
it, also for readers and writers and for `try_lock`. VulkanMemoryAllocator has locks of its own.
Define `VMA_MUTEX` **and** `VMA_RW_MUTEX` before you include it, and they are announced without a
change to the allocator: [`vma.h`](../examples/attach-vma/src/vma.h).

* The run is found by the current thread, so a lock inside a library needs no harness. Outside of
  `explore`, these functions only take the lock.
* The address tells two locks apart. Reports and saved orders use only the name.
* `ugv` cannot see that you forgot a lock. Then a thread waits for one that is stopped, and
  nothing moves any more. After 20 seconds the command ends with a message that names the thread,
  the last place that it passed, and the locks that are taken. No decision is ever made by a time.

**What the code has to keep to.** `ugv` hears of a decision when you report it, so the order of
the reports has to be the order in which the decisions take effect:

* Report whatever a lock protects before you give the lock back.
* Do not let anybody place something in a range before `unplace` of the old resource has returned.

If a report comes without a lock while another call is open, and something is found, the finding
says so: perhaps only the order of the reports is wrong and not the code.

**Not possible:**

* Waiting on a condition variable. Whoever waits would have to give a lock back, and somebody
  would have to wake them. Code with one cannot announce all its locks.
* A lock that its owner can take again. Announce only the outermost time.
* That a waiting writer keeps out new readers, as some systems do.
* Threads that your code starts itself. If one of them calls the backend, the clock, a named point
  or the sink for reports, the run ends with a message that says so. If it does not, nobody
  notices it, and it may make a run come out differently each time; then the command says that the
  order cannot be repeated.

If threads wait for each other, that is a finding: who holds what, and who wants what. A thread that
only waits behind them is not part of it. They wait until the process ends, as code in C cannot be
interrupted there. After that, and after a panic, your code is not taken down any more, since its
destructor could wait for one of them.

A thread keeps its turn until it has ended. So destructors of its own variables (`thread_local!`)
belong to the order, too. But nobody else is chosen while they run, unless they have to wait, because
Windows has a lock of its own meanwhile that other threads need to begin and to end. If a run ends while
a thread waits there, for example in a deadlock, the command may not come to its end on Windows.

Your code has to do the same each time when the decisions are the same. The recorded order runs a few
times more at the beginning, and if the calls or reports differ, the command says so and stops. A
usual reason is the order of a `HashMap` in Rust.

## Which orders are tried

A **switch** is a place where a thread could have gone on and another one was chosen. That is also
so between two calls of one thread, if the next one could begin. If a thread has to wait, or has
nothing that it could do now, choosing the next one is no switch, but all choices are tried. This
is the definition of *iterative context bounding* (Musuvathi and Qadeer, 2007). A **moved fence**
is a fence that the code finds further than the recording says.

1. The order as recorded comes first. If it breaks a rule, the mistake does not depend on the
   order. The command says that and stops.
2. Then all orders without a switch, then all with one switch or one moved fence, then with two,
   and so on, as long as half of the budget lasts (`--runs`, `--seconds`). The report says "all"
   only for a level that was finished. In such an order, all that is unusual is in one frame. In a
   long recording, only some frames get a turn. The report names those in which something was tried,
   which are fewer if the search ends early.
3. If a level does not fit, the rest are random orders over the whole workload, by *probabilistic
   concurrency testing* (Burckhardt and others, 2010): each thread has a random priority, the
   highest goes on, and at random places the one that goes on falls to the lowest. The paper has a
   fixed number of these places. Here it grows with the workload, because every frame is another
   chance.

No place is a choice if no other thread could go on there. A thread that waits for a lock cannot.
But a call that has not begun can, also if the lock that it will want is taken: perhaps it looks at
something before that. If yours never do, say so, and these orders are left out. The report then
says how often that was:

```rust
// in `impl Subject`: each call takes a lock before it does or looks at anything else, for the
// same input always the same one
fn begins_with_a_lock(&self) -> bool {
    true
}
```

In C and C++, that is `target.announces_all_locks = 2`. If a call begins with another lock in one of
the orders, the command ends with a message. It cannot notice that a call looks at a variable
first.

**The GPU.** A fence passes at the latest at the time in the recording, plus an injected delay. The
application may already have acted on it. It can pass at any time before, once the work before it
and all that its queue waits for is over. That matters only when the code asks, so the choice is
made at `completed` and `wait`: how many signals further is the queue? That is one moved fence,
however many signals it is. What your code submits itself, for example a copy during maintenance,
is not in the recording. It takes as long as the last recorded submission of that queue, as in a
`replay`.

**The clock** moves when no thread can go on at the present time. All inputs of a frame are due at
the same time, at its beginning. `explore` changes the times of the workload in this way before it
begins, and what it saves has these times, too. A call that has begun can be held up until the end
of the next frame. That counts as one switch, and the report lists these orders apart.

**A short workload.** Without `--size`, the generated workloads have 8 frames of about 10 inputs,
little memory, and lists that are open at the same time. A recording of yours works as well, but
the shorter it is, the more of its orders can be tried.

## What the application never does

If correct code is blamed, the tool is worthless. So `explore` lets two calls overlap only if an
application could have made them at the same time.

| Thread | Gets |
|---|---|
| application | `resource-created`, `range-assigned`, `covered`, `uncovered`, `pinned`, `unpinned`, `released` |
| recording 1 to 3 | whole command lists: the uses, and `submitted` or `discarded`. A new list goes to the thread with the fewest open ones, so lists that are open together are recorded at the same time. Inputs without a list belong to the next submission of their queue |
| maintenance | all maintenance steps |

If the recording names its threads ([`FORMAT.md`](FORMAT.md)), these are used instead.
`fence-completed` and `out-of-memory` belong to the GPU and the system.

These keep their recorded order and never overlap:

1. Two inputs that name the same resource, unless both only read it. `covered` and `uncovered`
   name two. `view` and `copy` read, and everything else changes, also a barrier and a pin.
2. A `submitted` or `discarded` names everything that its list uses, also if the list is
   submitted once more.
3. Everything in the same command list.
4. Two `submitted` or `discarded` of the same queue.
5. Two maintenance steps.
6. An input that comes after a `fence-completed` in the recording, and the submission before that
   fence. The input begins only when the fence has passed.
7. Everything on the same thread.
8. The inputs of a frame and those of an earlier one, unless a call of the earlier one is held up.

Everything else may overlap: a maintenance step with every input, uses in different lists that
have nothing in common or only read, submissions to different queues under the same condition, and
what the application does with other resources.

## The report

```text
Broken: rule 1, reuse-after-fence (destroyed while in use), with 1 switch and no moved fence, not with less.
p1 at 0x0..0x200000 of h1 was destroyed although the code cannot know that the work at q0 #1 is finished

The order was run 10 more times, and the same happened in 10 of them.

What happened, one step in each line, with the 13 inputs that it needs. HELD UP: the thread could go on, but another one was chosen.

     application                   recording 1                   maintenance                     GPU
     ----------------------------  ----------------------------  ------------------------------  ------------------------------
  1  r1 is created, 2 MiB
  2                                                              maintenance step begins
  3  r4 is created, 4 MiB
  4                                list l5 for q2 writes a part
                                   of r1
  5                                creates the heap h1, 64 MiB
  6                                places r1 (p1) in h1 at 0x0
  7  r4 takes the addresses of r1
  8  reports that nobody needs r1
  9                                list l5 is submitted to q2
 10                                gives q2 work #1, which uses
                                   r1
 11                                                              maintenance step begins
 12                                                                                              q2 has finished work #1 (value
                                                                                                 1)
 13                                                              maintenance step begins
 14                                                              takes the lock `books`
 15                                                              sees q2 at value 1, so it
                                                                 knows that q2 #1 is over
 16                                                              gives the lock `books` back
 17                                                              HELD UP at "release decided,
                                                                 not done"
 18  r1 is wanted again
 19  takes the lock `books`
 20  reports that r1 is needed
 21  gives the lock `books` back
 22  the call is over
 23                                list l8 for q0 reads r1
 24                                the call is over
 25                                list l8 is submitted to q0
 26                                gives q0 work #1, which uses
                                   r1
 27                                the call is over
 28                                                              GOES ON
 29                                                              takes the lock `books`
 30                                                              destroys r1 (p1), so h1 at 0x0
                                                                 is free <-- HERE

Tried:
  all 190 orders with no switch and no moved fence
  all 311 orders with no switch and 1 moved fence
  none of the orders with 1 switch and no moved fence: too many
  none of the orders with 1 switch and no moved fence, with a call held up until the end of the next frame: too many
  4 random orders of many, over the whole workload, with the seed 1
  Except in random orders, everything unusual in an order is in one frame. Tried: each of the 8 frames.
  Two calls were open at once in 2 of these 505 orders, and 470 of them differ in what the code did.
  Memory was used again, so that rules 1 and 2 had something to check, in 505 of them.
```

This is what the first command above shows. There is a column for each thread and one for the GPU. Steps that do not matter are left out.

**Small.** The table shows the workload that is left after everything was taken out that is not
needed: fewest switches first, then as few inputs as possible, as long as the same rule breaks for
the same reason. The application could still have made it, and a plain `replay` of it breaks no
rule. "Not with less" means that all orders of the small workload with fewer switches were tried,
also those with something unusual in several frames. If there are more than 20,000, it is not said.
This may take as long as the search was allowed to, and 200,000 runs at most. If that is not enough,
the report says that less may do. With `--save`, the finding is written down before it is made small,
and once more after that.

**Repeated.** The order was run 10 more times, and the report says in how many the same happened.

**What was tried.** If nothing was found, the report says only that nothing was found in the orders
that were tried. It never says that there is no such mistake.

| Exit status | Meaning |
|---|---|
| 0 | nothing was found in the orders that were tried |
| 1 | something was found |
| 2 | the command could not run |
| 3 | with `--repeat`: the saved order does not show it any more, and no other order that was tried did |

## After a fix

`--save FILE` writes the small workload and its order as text, and `--repeat FILE` runs it. A
decision has the name of the thread, the input, the place, and how often the thread has come there
during this input. So a new lock at the beginning does not move everything after it. With
`--bug none`, a known mistake that was switched on is switched off. The file also has the settings
of the rules from `--rules`. If you give others with `--repeat`, they replace them.

If the finding does not show again, `ugv` tries the small workload in other orders: all with as many
switches and moved fences as the finding needed. If these are more than 20,000, it goes on with those
that hold up the same threads during the same inputs, and with random ones, until there were 40,000 in
all. The report says then which ones were left out. What is unusual in them can be in several frames.
`--runs` sets another number for all of them together. Then it says one of these:

* The saved order shows it again, or the same rule broke in another order. Exit status 1. It is
  the same only if the kind of the violation is, too, such as "destroyed while in use".
* The saved order, or another one, shows something else. Exit status 1.
* None of the orders that were tried broke a rule. Exit status 3. It never says "fixed".

If the saved order no longer fits, the report says so in each of these cases, and at which step. The
JSON report has it in `result.repeat`: `fits`, `misfit`, and `shown`, which is `again`,
`in-another-order`, `something-else` or `nothing`.

## What it cannot find

* Memory that two threads touch without a lock between two places for a switch. ThreadSanitizer is
  for that.
* What another thread could do in the middle of a destructor that runs while a thread ends.
* Effects of weak memory orders.
* What happens in threads that the code starts itself, see above.
* Work of the real driver, and everything else in the list `LIMITS` of each report.

## Loom and Shuttle

Both do something similar for code in Rust. Checked with Loom 0.7.3 and Shuttle 0.9.12:

| | Loom | Shuttle | `ugv explore` |
|---|---|---|---|
| The code under test | has to use Loom's own locks, threads and atomics | has to use Shuttle's own locks and threads | keeps its locks and announces them |
| C and C++ | no | no | yes |
| Threads | simulated | coroutines on one system thread | real threads, one at a time |
| Search | all orders, optionally with a limit for switches | random, PCT, depth first | by number of switches, then PCT |
| Weak memory orders | **most of C11** | no | no |
| Orders that make no difference | **left out** | tried | tried |
| Fences, virtual time, what an application may do | no | no | yes |

They do better: Loom finds mistakes of weak memory orders, and skips orders that cannot differ. Both
see every access through their types, so there is no lock that one can forget to announce. Shuttle
has replacements for much of the standard library and for async code. If a part of your code is a
data structure in Rust that knows nothing of a GPU, use one of them for it.

## How well it does

The tables are being made.
