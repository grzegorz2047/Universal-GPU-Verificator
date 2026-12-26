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
they do not get the second, get past each other in this way. If all that could go on should let others go
first, they take turns. In C and C++, with [`ugv.h`](../crates/ugv-c/include/ugv.h):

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

**If something goes wrong later.** If the command cannot make a finding small, or cannot repeat it, it
still reports the finding as far as it got, with exit status 1, and the error below it. That is also so if
the file for `--save` or `--json` cannot be written. An order that was saved before stays as it was then.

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
that hold up threads only where the saved order decides something, during the same inputs, and with
random ones, until there were 40,000 in all. The report says then which ones were left out. What is unusual in them can be in several frames.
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
* What depends on when a thread ends. No order is tried in which another thread goes on between the
  last call of a thread and its destructors, or inside of them.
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

All tables below are made by commands that you can run. A **seed** selects the workload. Two authors,
who knew neither how the search works nor its results, built mistakes that depend on the order into
[a copy of the reference allocator](../examples/order-mistakes). They wrote down an order that shows
each, the rule, and the fewest switches and moved fences **before anything was run**. None of them
breaks a rule in a plain `replay` of the short workload with 50 seeds.

"Predicted" is the finding, the switches and the moved fences that the author expected. "Orders" and
"Seconds" are the middle of the searches that found something. "Repeated" is how often the order showed
the same again.

### The first table

This is what the first version of `explore` did (commit `3e13e25`), with 10 seconds for each seed and on
three of the four processors. It stays here as it was.

| Mistake | Predicted | Seeds | Orders | Seconds | Shown as | No more than predicted | Repeated |
|---|---|---|---|---|---|---|---|
| `value-chosen-early` | clean-before-read, 1 + 0 | 23 of 50 | 704 | 0.7 | clean-before-read 14, reuse-after-fence 9 | 22 of 23 | 230 of 230 |
| `values-not-compared-again` | reuse-after-fence, 2 + 0 | 1 of 50 | 10710 | 10.1 | reuse-after-fence 1 | 1 of 1 | 10 of 10 |
| `never-below-the-start` | reclaim-in-time, 2 + 0 | 2 of 50 | 10305 | 9.8 | reclaim-in-time 2 | 2 of 2 | 20 of 20 |
| `only-uses-looked-at` | books-balance, 2 + 0 | 2 of 50 | 16222 | 10.2 | books-balance 2 | 2 of 2 | 20 of 20 |
| `flag-instead-of-count` | reuse-after-fence, 1 + 0 | 13 of 50 | 4350 | 3.3 | books-balance 13 | 13 of 13 | 130 of 130 |
| `too-young-to-be-done` | reclaim-in-time, 0 + 1 | 32 of 50 | 240 | 0.3 | reclaim-in-time 32 | 32 of 32 | 320 of 320 |
| `locks-crossed` | deadlock, 1 + 0 | 48 of 50 | 532 | 0.4 | deadlock 48 | 48 of 48 | 480 of 480 |
| `busy-lists-left-alone` | reclaim-in-time, 1 + 0 | 49 of 50 | 921 | 0.8 | reclaim-in-time 49 | 49 of 49 | 490 of 490 |
| `newcomers-overwritten` | reclaim-in-time, 1 + 0 | 47 of 50 | 1000 | 0.9 | reclaim-in-time 47 | 47 of 47 | 470 of 470 |
| `room-before-unplace` | books-balance, 1 + 0 | 50 of 50 | 1001 | 0.8 | books-balance 50 | 50 of 50 | 500 of 500 |
| `memory-made-twice` | panic, 1 + 0 | 16 of 50 | 832 | 0.7 | panic 16 | 16 of 16 | 160 of 160 |

Together, that is 283 of 550, and 282 of these need no more switches and moved fences than predicted.
6 more searches ended with an error message after the mistake was found: the tool had taken so much out
of the workload that `replay` refused the rest. They count as not found.

What was changed because of it, in commit `4121b1b`:

* The levels used up all of the time even if they could not be finished, so hardly any random orders
  were tried. Now the levels get half of the budget.
* Random orders had only one to three places in the whole workload where another thread goes on. Now
  their number grows with the workload.
* Small workloads keep what a replay needs.

### What changed after that

The tool changed again, but because of a review of the code and a failed check, and not because of a
table:

* The short workloads were wrong in two ways: a list could be submitted again although its resource had
  been away in between, and no queue ever wrote what another one had used. So the numbers below are not
  from the same workloads as the ones above.
* The beginning of a call can always be chosen, trying a lock again lets others go first, and the tool
  measures how long an order takes before it decides which frames get a turn.
* A thread keeps its turn until it has really ended, which needs one more thread for each. That makes
  the search about a quarter slower.

After the tables, three more reviews changed `explore` once more: how it deals with `try_lock`, with a
thread that ends or panics, and with errors after a finding, and what the report says. None of it was
changed because of a table. To see whether the tables are still right, 17 searches ran with 5 seeds each
and `--runs 8000` before and after each of the three changes: the 15 mistakes below, and
`revived-while-being-freed` in two workloads. All 85 reports and saved orders were the same byte for byte,
60 with a finding and 25 without, apart from times and one new line in the list of limits.

### The same mistakes now

```bash
cargo run --release -p order-mistakes -- table explore --seconds 10 --save target/orders
```

On 4 processors at 2.3 GHz, all of which are used, with commit `28386ef`. "Seconds" is until the end of
the command, so it contains making the finding small and running it ten more times. The comparison below
has the time of the finding itself. "Did not end" counts searches that ended with an error or were
killed, and those in which there was no time to make the finding small. Then, a search for fewer switches
that gave up for lack of time was not counted. Now the report says that less may do.

| Mistake | Predicted | Seeds | Orders | Seconds | Shown as | No more than predicted | Repeated | Did not end |
|---|---|---|---|---|---|---|---|---|
| `value-chosen-early` | clean-before-read, 1 + 0 | 50 of 50 | 758 | 0.8 | clean-before-read 26, reuse-after-fence 24 | 49 of 50 | 500 of 500 | 0 |
| `values-not-compared-again` | reuse-after-fence, 2 + 0 | 35 of 50 | 7623 | 7.3 | reuse-after-fence 35 | 34 of 35 | 350 of 350 | 0 |
| `never-below-the-start` | reclaim-in-time, 2 + 0 | 39 of 50 | 6719 | 9.7 | reclaim-in-time 39 | 37 of 39 | 390 of 390 | 0 |
| `only-uses-looked-at` | books-balance, 2 + 0 | 48 of 50 | 7075 | 8.8 | books-balance 46, reuse-after-fence 2 | 41 of 48 | 480 of 480 | 0 |
| `flag-instead-of-count` | reuse-after-fence, 1 + 0 | 23 of 50 | 6501 | 5.3 | books-balance 12, reuse-after-fence 11 | 22 of 23 | 230 of 230 | 0 |
| `too-young-to-be-done` | reclaim-in-time, 0 + 1 | 40 of 50 | 294 | 0.4 | reclaim-in-time 40 | 31 of 40 | 400 of 400 | 0 |
| `locks-crossed` | deadlock, 1 + 0 | 50 of 50 | 509 | 0.5 | deadlock 50 | 50 of 50 | 500 of 500 | 0 |
| `busy-lists-left-alone` | reclaim-in-time, 1 + 0 | 50 of 50 | 959 | 0.9 | reclaim-in-time 50 | 50 of 50 | 500 of 500 | 0 |
| `newcomers-overwritten` | reclaim-in-time, 1 + 0 | 50 of 50 | 1019 | 0.8 | reclaim-in-time 50 | 50 of 50 | 500 of 500 | 0 |
| `room-before-unplace` | books-balance, 1 + 0 | 50 of 50 | 1004 | 1.0 | books-balance 50 | 50 of 50 | 500 of 500 | 0 |
| `memory-made-twice` | panic, 1 + 0 | 26 of 50 | 1053 | 1.7 | panic 26 | 26 of 26 | 260 of 260 | 0 |

Together, that is 461 of 550, and 440 of these need no more than predicted.

### Four new mistakes by another author

As the search was changed because of the first table, the first eleven mistakes cannot say how good it
is now. These four can. Their author had finished them, with the predictions, at 11:24 (commit
`81bbda7`, here `37cb666`). The search was changed because of the first table at 11:41, and nothing was
changed because of the results of these four.

| Mistake | Predicted | Seeds | Orders | Seconds | Shown as | No more than predicted | Repeated | Did not end |
|---|---|---|---|---|---|---|---|---|
| `same-sum-nothing-changed` | books-balance, 1 + 0 | 42 of 50 | 5711 | 8.4 | books-balance 42 | 27 of 42 | 420 of 420 | 0 |
| `enough-batches-are-over` | reuse-after-fence, 2 + 0 | 3 of 50 | 10226 | 30.5 | books-balance 1, reuse-after-fence 2 | 0 of 3 | 30 of 30 | 0 |
| `clean-before-it-is` | clean-before-read, 1 + 0 | 6 of 50 | 6418 | 5.7 | clean-before-read 6 | 5 of 6 | 60 of 60 | 0 |
| `newcomers-by-position` | panic, 1 + 0 | 47 of 50 | 6019 | 5.4 | panic 34, reclaim-in-time 13 | 39 of 47 | 470 of 470 | 0 |

Together, that is 98 of 200, and 71 of these need no more than predicted.

### Next to what there was before

`thread-switch` is what `ugv` could do until now: at the named points, one other thread runs a whole
step or gets the next inputs. In real time, nobody holds up a thread. There, 8 runs go on at once for
each seed, and four seeds at once. All have 10 seconds for each seed. The time in a cell is that of the
finding itself, before anything is made small or repeated. For `explore`, it is from a second run of the same searches with commit `6931a17`,
as are all tables below. With a limit in seconds, the plan depends on the speed that was measured: that
run found 558 of the 559 again, 542 of them with the same file. A cell says in how many of 50 seeds the
mistake was found.

**What ran.** All three have the short workload of `explore`. `thread-switch` also takes the usual one, in
turn. In real time, that one is left out for all seeds: it takes 8 to 11 s, so it does not fit into 10 s
several times. No run in real time begins that cannot end in time.

**What was checked.** Rules 1 to 4 and panics, by the same judge, which watches the run itself in all
three. In real time, each run contains at least 2.5 s in which only maintenance goes on, because rule 3
has its limit at 2 s. Submissions wait for earlier ones that use the same resources. So only few runs fit
into the time. That is a handicap of the method.

| Mistake | `explore` | `explore` without named points | `thread-switch` faults | Real time |
|---|---|---|---|---|
| `value-chosen-early` | 50, 0.6 s | 50, 0.5 s | cannot happen here | 0 |
| `values-not-compared-again` | 35, 5.1 s | 35, 5.3 s | cannot happen here | 0 |
| `never-below-the-start` | 39, 5.1 s | 39, 5.0 s | cannot happen here | 11, 4.7 s |
| `only-uses-looked-at` | 48, 5.1 s | 46, 5.3 s | cannot happen here | 0 |
| `flag-instead-of-count` | 23, 5.1 s | 23, 3.9 s | cannot happen here | 0 |
| `too-young-to-be-done` | 40, 0.2 s | 39, 0.2 s | cannot happen here | cannot happen here |
| `locks-crossed` | 50, 0.4 s | 50, 0.3 s | 0 | 0 |
| `busy-lists-left-alone` | 50, 0.8 s | 50, 0.6 s | 50, below 0.1 s | 22, 4.7 s |
| `newcomers-overwritten` | 50, 0.8 s | 50, 0.6 s | 50, below 0.1 s | 8, 7.4 s |
| `room-before-unplace` | 50, 0.8 s | 50, 0.6 s | 50, 0.1 s | 0 |
| `memory-made-twice` | 26, 0.9 s | 26, 0.7 s | cannot happen here | cannot happen here |
| `same-sum-nothing-changed` | 42, 5.0 s | 42, 5.2 s | cannot happen here | 0 |
| `enough-batches-are-over` | 3, 8.8 s | 4, 6.8 s | cannot happen here | 0 |
| `clean-before-it-is` | 6, 5.3 s | 5, 5.0 s | cannot happen here | 0 |
| `newcomers-by-position` | 47, 5.0 s | 48, 5.0 s | cannot happen here | 0 |
| **All 750** | **559** | **557** | **150** | **41** |

`explore` finds clearly more: 559 of 750, next to 150 with `thread-switch` and 41 in real time. But look
at what is behind these sums:

* **50 of the 150 are not found by a switch.** `room-before-unplace` breaks rule 4 in a plain `replay` of
  the usual workload, for each of the 50 seeds. Without this mistake, it is 509 of 700 next to 100 and 41.
  The short workload, in which `explore` looks, does not show it in a plain `replay`.
* **"Cannot happen here"** means that the method has no such order, however long it runs. With
  `thread-switch`, that is so for 11 of the 15 mistakes. So its sum says what it can do, and not how lucky
  it was.
* Where `thread-switch` can show a mistake, it needs 0.1 s at most, and so it is faster than `explore`.

Why it cannot happen with `thread-switch`: it holds a call at one of two named points. At `step begun`, the
inputs that come next run meanwhile, one after the other. At `memory looked up`, one whole step runs.

| Mistakes | What they need |
|---|---|
| `never-below-the-start`, `flag-instead-of-count`, `enough-batches-are-over` | two submissions, or a submission and a step, that are under way at once |
| `memory-made-twice` | two uses that are open at once |
| `value-chosen-early`, `clean-before-it-is` | a submission that is held in the middle, and no point is there |
| `same-sum-nothing-changed` | a use that is held while it looks for room, which is before its point |
| `newcomers-by-position` | a step that is held before its point |
| `values-not-compared-again`, `only-uses-looked-at` | a second thread that is held while the step is |
| `too-young-to-be-done` | work that is over in the nanosecond in which it was handed over. The shortest takes 0.5 ms |

Why it cannot happen in real time:

* `memory-made-twice`: a use of a resource waits until the use before it on another thread is over, so two
  of them are never open at once.
* `too-young-to-be-done`: the fence would have to pass in the nanosecond in which the work was noted.

<details><summary>All numbers for <code>thread-switch</code></summary>

| Mistake | Seeds | Shown as | Found after, s | Runs for a seed: short | Usual | Seeds with a run that hung | Right repair: found | Right repair: hung | Status 2 | Killed |
|---|---|---|---|---|---|---|---|---|---|---|
| `value-chosen-early` | cannot happen here |  |  | 1611 | 1607 | 0 | 0 of 10 | 0 | 0 | 0 |
| `values-not-compared-again` | cannot happen here |  |  | 776 | 772 | 0 | 0 of 10 | 0 | 0 | 0 |
| `never-below-the-start` | cannot happen here |  |  | 1866 | 1862 | 0 | 0 of 10 | 0 | 0 | 0 |
| `only-uses-looked-at` | cannot happen here |  |  | 795 | 791 | 0 | 0 of 10 | 0 | 0 | 0 |
| `flag-instead-of-count` | cannot happen here |  |  | 1914 | 1910 | 0 | 0 of 10 | 0 | 0 | 0 |
| `too-young-to-be-done` | cannot happen here |  |  | 776 | 772 | 0 | 0 of 10 | 0 | 0 | 0 |
| `locks-crossed` | 0 of 50 |  |  | 0 | 0 | 50 | 0 of 10 | 10 | 0 | 0 |
| `busy-lists-left-alone` | 50 of 50 | reclaim-in-time 50 | below 0.1 | 2 | 2 | 0 | 0 of 10 | 10 | 0 | 0 |
| `newcomers-overwritten` | 50 of 50 | reclaim-in-time 50 | below 0.1 | 2 | 2 | 0 | 0 of 10 | 0 | 0 | 0 |
| `room-before-unplace` | 50 of 50 | books-balance 50 | 0.1 | 4 | 4 | 0 | 0 of 10 | 0 | 0 | 0 |
| `memory-made-twice` | cannot happen here |  |  | 1709 | 1705 | 0 | 0 of 10 | 0 | 0 | 0 |
| `same-sum-nothing-changed` | cannot happen here |  |  | 765 | 761 | 0 | 0 of 10 | 0 | 0 | 0 |
| `enough-batches-are-over` | cannot happen here |  |  | 1844 | 1840 | 0 | 0 of 10 | 0 | 0 | 0 |
| `clean-before-it-is` | cannot happen here |  |  | 1851 | 1847 | 0 | 0 of 10 | 0 | 0 | 0 |
| `newcomers-by-position` | cannot happen here |  |  | 793 | 789 | 0 | 0 of 10 | 0 | 0 | 0 |

</details>

<details><summary>All numbers for real time</summary>

| Mistake | Seeds | Shown as | Found after, s | Runs for a seed: short | Usual | Seeds with a run that hung | Right repair: found | Right repair: hung | Status 2 | Killed |
|---|---|---|---|---|---|---|---|---|---|---|
| `value-chosen-early` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `values-not-compared-again` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `never-below-the-start` | 11 of 50 | reclaim-in-time 11 | 4.7 | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `only-uses-looked-at` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `flag-instead-of-count` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `too-young-to-be-done` | cannot happen here |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `locks-crossed` | 0 of 50 |  |  | 24 | 0 | 22 | 0 of 10 | 0 | 0 | 0 |
| `busy-lists-left-alone` | 22 of 50 | reclaim-in-time 22 | 4.7 | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `newcomers-overwritten` | 8 of 50 | reclaim-in-time 8 | 7.4 | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `room-before-unplace` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `memory-made-twice` | cannot happen here |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `same-sum-nothing-changed` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `enough-batches-are-over` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `clean-before-it-is` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |
| `newcomers-by-position` | 0 of 50 |  |  | 24 | 0 | 0 | 0 of 10 | 0 | 0 | 0 |

</details>

A run that hangs is not counted as a finding. With `thread-switch`, a right repair can hang in the same
way, because a thread that is stopped at a named point can hold a lock. In real time, that is not so:
`locks-crossed` hung for 22 of the 50 seeds, and its right repair for none. Whoever watches the program
would have seen this mistake there. The right repairs ran with 10 of the seeds.

### Without the named points

The column "without named points" has only the locks and the calls of the backend.

They are enough for every one of the 15 mistakes: 557 of 750 are found, next to 559 with the points. The
differences are small and go in both directions, from 48 to 46 seeds (`only-uses-looked-at`) and from 3 to 4
(`enough-batches-are-over`). `locks-crossed`, `busy-lists-left-alone`, `newcomers-overwritten`,
`room-before-unplace` and `value-chosen-early` are found in all 50 seeds in both.

### After a fix

For each mistake, its author also wrote a right repair and one that only moves the gap. Each order that
`explore` had saved ran on both, with up to 5,000 orders in all (`table repairs --save target/orders`), and
100 times on the code with the mistake (`table repeat --save target/orders`).

| Mistake | Saved orders | Showed it in all of 100 runs | Right repair: found | Moved gap: the same found again | Moved gap: something else found | Moved gap: the file still fitted | Status 2 or killed |
|---|---|---|---|---|---|---|---|
| `value-chosen-early` | 50 | 50 | 0 | 0 | 0 | 50 | 0 |
| `values-not-compared-again` | 35 | 35 | 0 | 32 | 0 | 35 | 0 |
| `never-below-the-start` | 39 | 39 | 0 | 39 | 0 | 39 | 0 |
| `only-uses-looked-at` | 48 | 48 | 0 | 37 | 0 | 47 | 0 |
| `flag-instead-of-count` | 23 | 23 | 0 | 3 | 1 | 23 | 0 |
| `too-young-to-be-done` | 40 | 40 | 0 | 12 | 0 | 40 | 0 |
| `locks-crossed` | 50 | 50 | 0 | 50 | 0 | 50 | 0 |
| `busy-lists-left-alone` | 50 | 50 | 0 | 50 | 0 | 50 | 0 |
| `newcomers-overwritten` | 50 | 50 | 0 | 50 | 0 | 50 | 0 |
| `room-before-unplace` | 50 | 50 | 0 | 50 | 0 | 50 | 0 |
| `memory-made-twice` | 26 | 26 | 0 | 26 | 0 | 26 | 0 |
| `same-sum-nothing-changed` | 42 | 42 | 0 | 42 | 0 | 42 | 0 |
| `enough-batches-are-over` | 3 | 3 | 0 | 2 | 1 | 3 | 0 |
| `clean-before-it-is` | 6 | 6 | 0 | 4 | 2 | 6 | 0 |
| `newcomers-by-position` | 47 | 47 | 0 | 12 | 33 | 47 | 0 |
| **Together** | **559** | **559** | **0** | **409** | **37** | **558** | **0** |

No right repair was blamed, in up to 5,000 orders for each of the 559 files. Of the repairs that only move
the gap, 446 were found: 409 with the same rule and kind, and 37 with something else, mostly another
consequence of the same mistake. The other 113 are missed:

* 50 of `value-chosen-early`: the moved gap needs another queue that waits. The small workload that was saved
  does not have one, because the mistake does not need it.
* 28 of `too-young-to-be-done`: the moved gap needs the resource to die later than in the small workload.
* 19 of `flag-instead-of-count`: the moved gap needs two switches. After a fix, only orders with as many as
  the finding needed are tried, and that was one.
* 11 of `only-uses-looked-at`, 3 of `values-not-compared-again` and 2 of `newcomers-by-position`: 5,000
  orders are too few. With the 40,000 that `--repeat` tries without `--runs`, 15 of these 16 are found. Why
  the last one is not, `values-not-compared-again` with seed 35, was not looked at.

So a file that shows nothing any more says little about a gap that has moved. Search again without the
file, too.

### Correct programs

```bash
cargo run --release -p order-mistakes -- table no-alarms --seeds 20 --orders 2500
```

Two layouts each, both workloads, with and without injected faults. The layouts have a grace period of
1 ms or less, so that memory is used again in so short a workload: without that, rules 1 and 2 have
nothing to check. The last three columns count only orders in which memory was used again.

| Program | Searches | Orders | Alarms | Memory used again | Two calls open at once | Different to the code | Status 2 | Killed |
|---|---|---|---|---|---|---|---|---|
| reference allocator | 40 | 100000 | 0 | 97307 | 58768 | 85817 | 0 | 0 |
| copy without a mistake | 40 | 100000 | 0 | 95337 | 59522 | 84765 | 0 | 0 |
| attach-gpu-alloc | 40 | 100000 | 0 | 96451 | 57340 | 82010 | 0 | 0 |
| attach-regions | 40 | 100000 | 0 | 46822 | 26778 | 36558 | 0 | 0 |
| attach-vma | 40 | 100000 | 0 | 91073 | 59917 | 72843 | 0 | 0 |

<details><summary>How often each pair of inputs was open at once, in these orders</summary>

| Inputs | reference allocator | copy without a mistake | attach-gpu-alloc | attach-regions | attach-vma |
|---|---|---|---|---|---|
| covered and discarded | 86 | 109 | 49 | 73 | 81 |
| covered and first-use | 6514 | 14999 | 7975 | 3043 | 9321 |
| covered and maintenance | 26831 | 37803 | 11060 | 4689 | 34445 |
| covered and submitted | 9809 | 5742 | 7151 | 1029 | 5587 |
| covered and whole-upload | 738 | 2127 | 946 | 315 | 964 |
| discarded and first-use | 447 | 797 | 365 | 219 | 413 |
| discarded and maintenance | 3347 | 4486 | 1192 | 672 | 3779 |
| discarded and pinned | 51 | 70 | 25 | 28 | 59 |
| discarded and released | 392 | 743 | 329 | 216 | 394 |
| discarded and resource-created | 416 | 506 | 436 | 240 | 767 |
| discarded and submitted | 442 | 228 | 287 | 95 | 184 |
| discarded and uncovered | 90 | 85 | 101 | 64 | 98 |
| discarded and whole-upload | 119 | 189 | 105 | 99 | 141 |
| first-use and first-use | 17305 | 42726 | 24837 | 8379 | 31201 |
| first-use and maintenance | 144278 | 219464 | 79023 | 31972 | 217175 |
| first-use and pinned | 1540 | 2822 | 1552 | 771 | 1494 |
| first-use and released | 13894 | 32501 | 17052 | 8054 | 27783 |
| first-use and resource-created | 20018 | 32935 | 27713 | 9836 | 59695 |
| first-use and submitted | 63864 | 45911 | 49947 | 11050 | 40765 |
| first-use and uncovered | 2038 | 3257 | 2901 | 725 | 3222 |
| first-use and unpinned | 1018 | 1873 | 1435 | 605 | 2104 |
| first-use and whole-upload | 11097 | 29870 | 14728 | 5420 | 20587 |
| maintenance and pinned | 6287 | 7463 | 2528 | 1480 | 8004 |
| maintenance and released | 20844 | 32873 | 9156 | 5284 | 30049 |
| maintenance and resource-created | 62691 | 80724 | 44530 | 20833 | 123279 |
| maintenance and submitted | 173298 | 161471 | 88915 | 32446 | 161527 |
| maintenance and uncovered | 18094 | 23901 | 14540 | 6232 | 27540 |
| maintenance and unpinned | 4245 | 5180 | 3572 | 1668 | 6713 |
| maintenance and whole-upload | 49896 | 83132 | 26829 | 13498 | 83045 |
| pinned and submitted | 3555 | 1445 | 2359 | 405 | 2076 |
| pinned and whole-upload | 402 | 916 | 391 | 259 | 361 |
| released and submitted | 25179 | 22047 | 20075 | 7167 | 18959 |
| released and whole-upload | 4190 | 11083 | 4525 | 2570 | 10092 |
| resource-created and submitted | 39606 | 18223 | 27445 | 6030 | 34117 |
| resource-created and whole-upload | 4340 | 7318 | 4574 | 2161 | 13328 |
| submitted and submitted | 14273 | 5485 | 10517 | 1250 | 7791 |
| submitted and uncovered | 7706 | 3625 | 5775 | 1056 | 5384 |
| submitted and unpinned | 3533 | 1546 | 1996 | 525 | 2439 |
| submitted and whole-upload | 14595 | 8795 | 10413 | 1367 | 8364 |
| uncovered and whole-upload | 68 | 212 | 104 | 44 | 225 |
| unpinned and whole-upload | 30 | 45 | 21 | 15 | 40 |
| whole-upload and whole-upload | 216 | 761 | 238 | 84 | 364 |

</details>
