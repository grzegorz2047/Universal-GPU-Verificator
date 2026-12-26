//! Which orders are tried, and in which sequence.
//!
//! First the order without interference, then level by level: all orders with one switch or one
//! moved fence, then with two, and so on. That is *iterative context bounding* (Musuvathi and
//! Qadeer, "Iterative Context Bounding for Systematic Testing of Multithreaded Programs", 2007):
//! a switch is counted where a thread could have gone on, and choosing the next thread after one
//! has ended or waits costs nothing, but all choices are tried.
//!
//! The levels get up to half of the budget. If they need more, the rest goes to random orders,
//! by *probabilistic concurrency testing* (Burckhardt, Kothari, Musuvathi and Nagarakatte, "A
//! Randomized Scheduler with Probabilistic Guarantees of Finding Bugs", 2010): each thread gets a
//! random priority, the one with the highest goes on, and at a few random places the one that
//! goes on falls to the lowest. The paper has as many of these places as the mistake needs. Here,
//! their number grows with the workload, as each frame is another chance for a mistake.

use super::trial::{Log, Orders, Tried, What};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use ugv_core::explore::{Choice, Chooser, Cost, Pick, Plan};
use ugv_judge::{Rule, Status, Verdict};

/// So many orders are given to the processors at once. It is the same on every computer, so
/// that the first finding is the same, too.
const BATCH: usize = 64;

/// The recorded order runs at least so many times more, to notice code that does something else each
/// time.
const SAME: usize = 4;

/// A level with more orders than this is not begun, however large the budget is. It would need
/// too much memory.
const MOST: usize = 4_000_000;

/// How much may be tried.
pub(crate) struct Budget<'a> {
    /// So many orders.
    pub runs: u64,
    /// Which part of the time is over, from 0 to 1, if the time is limited.
    pub time: Option<&'a dyn Fn() -> f64>,
}

/// One order that is still to be tried: like the one before until a place, and there another
/// option.
struct Node {
    before: Arc<[u16]>,
    until: u32,
    option: u16,
    /// A checksum of all places until there, and of what could be decided at them.
    places: u64,
}

/// All orders with the same cost.
pub(crate) struct Level {
    pub cost: Cost,
    pub orders: u64,
    /// All of them were tried.
    pub complete: bool,
    /// In which frames there was something unusual in one of these orders. In random orders, it can
    /// be in several, and they are not here.
    pub windows: BTreeSet<usize>,
}

/// Counts of some orders that were tried.
#[derive(Default)]
pub(crate) struct Counts {
    pub orders: u64,
    /// At least two calls were open at once.
    pub overlapped: u64,
    /// How often which kinds of inputs were open at the same time.
    pub pairs: BTreeMap<(&'static str, &'static str), u64>,
    /// The checksums of what the code did.
    pub digests: BTreeSet<u64>,
}

impl Counts {
    /// Adds the counts of other orders.
    pub fn add(&mut self, other: Counts) {
        self.orders += other.orders;
        self.overlapped += other.overlapped;
        for (pair, times) in other.pairs {
            *self.pairs.entry(pair).or_default() += times;
        }
        self.digests.extend(other.digests);
    }

    fn count(&mut self, tried: &Tried, plan: &Plan) {
        self.orders += 1;
        self.overlapped += u64::from(!tried.ran.overlaps.is_empty());
        self.digests.insert(tried.digest);
        let tasks = plan.tasks();
        let pairs: BTreeSet<_> = tried.ran.overlaps.iter().collect();
        for (a, b) in pairs {
            let (a, b) = (tasks[*a].input.what.name(), tasks[*b].input.what.name());
            *self.pairs.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
}

/// What came out.
pub(crate) struct Searched {
    pub levels: Vec<Level>,
    /// Random orders. Those that were known are not counted.
    pub random: u64,
    /// In all orders together, how often a call could not begin because the code says that it
    /// would only wait for a lock.
    pub left_out: u64,
    pub counts: Counts,
    /// The same of the orders in which rules 1 and 2 had something to check. In all others, no
    /// memory was used again.
    pub reused: Counts,
    /// The frames that got a turn if there were too many of them, without the random orders.
    pub windows: Option<Vec<usize>>,
    /// With those of the scope, checksums of the orders that are counted.
    pub known: Option<BTreeSet<u64>>,
    /// More orders would have been tried if there had been more time.
    pub time_was_short: bool,
    /// Which rules were checked in at least one order.
    pub checked: Verdict,
    pub found: Option<Tried>,
}

impl Searched {
    /// Adds what came out of a second search that did not count what was known. The levels stay
    /// those of the first one.
    pub fn and_then(&mut self, more: Searched) {
        self.random += more.random;
        self.time_was_short |= more.time_was_short;
        self.left_out += more.left_out;
        self.counts.add(more.counts);
        self.reused.add(more.reused);
        self.found = self.found.take().or(more.found);
        merge(&mut self.checked, &more.checked);
    }
}

/// Notes which rules were checked.
fn merge(checked: &mut Verdict, more: &Verdict) {
    if checked.rules.is_empty() {
        checked.rules.clone_from(&more.rules);
    }
    for (all, new) in checked.rules.iter_mut().zip(&more.rules) {
        if let Status::Skipped { .. } = all.1 {
            all.1 = new.1.clone();
        }
    }
}

/// Which orders to try. The default is all, until the first finding.
#[derive(Default)]
pub(crate) struct Scope {
    /// Only orders with less than this many switches and moved fences.
    pub below: Option<u32>,
    /// Only this counts as a finding.
    pub what: Option<What>,
    /// A thread that could go on is held up only during these inputs.
    pub at: Option<BTreeSet<(Option<u16>, Option<u64>)>>,
    /// What is unusual in an order can be in several frames, also without random orders. For small
    /// workloads.
    pub anywhere: bool,
    /// Go on after a finding.
    pub all: bool,
    /// Try random orders with this seed when no further level fits.
    pub random: Option<u64>,
    /// These were counted before. They are run again if others follow from them, but every order is
    /// counted only once.
    pub known: Option<BTreeSet<u64>>,
}

/// Follows an order until a place, takes another option there, and does nothing unusual after
/// that.
struct Follow {
    before: Arc<[u16]>,
    until: usize,
    option: u16,
    at: usize,
}

impl Chooser for Follow {
    fn choose(&mut self, _: &Choice) -> usize {
        let at = self.at;
        self.at += 1;
        usize::from(match at.cmp(&self.until) {
            std::cmp::Ordering::Less => self.before[at],
            std::cmp::Ordering::Equal => self.option,
            std::cmp::Ordering::Greater => 0,
        })
    }
}

/// A small generator of random numbers, SplitMix64.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        (z % n.max(1) as u64) as usize
    }
}

/// Random priorities that change at some places.
struct Priorities {
    random: Random,
    /// By thread. The highest one goes on.
    priority: Vec<i64>,
    /// At one of so many places, the thread that goes on falls below all others.
    changes: usize,
    /// One of so many questions to the GPU finds more than usual. 0 if none does.
    fences: usize,
    lowest: i64,
}

impl Priorities {
    fn new(seed: u64, threads: usize) -> Self {
        let mut random = Random(seed);
        let mut priority: Vec<i64> = (1..=threads as i64).collect();
        for i in (1..threads).rev() {
            priority.swap(i, random.below(i + 1));
        }
        let changes = [16, 64, 256][random.below(3)];
        let fences = [0, 4, 16][random.below(3)];
        Self {
            random,
            priority,
            changes,
            fences,
            lowest: 0,
        }
    }
}

impl Chooser for Priorities {
    fn choose(&mut self, choice: &Choice) -> usize {
        if choice.options.iter().any(|o| matches!(o, Pick::Fences(_))) {
            if self.fences > 0 && self.random.below(self.fences) == 0 {
                return self.random.below(choice.options.len());
            }
            return 0;
        }
        if let Some(thread) = choice.spot.thread.filter(|t| choice.again.contains(t)) {
            // It could only fail once more.
            self.priority[thread] = self.lowest;
            self.lowest -= 1;
        }
        let best = |priority: &[i64]| {
            let threads = choice.options.iter().enumerate();
            let threads = threads.filter_map(|(i, o)| match o {
                Pick::Go(thread) => Some((priority[*thread], i, *thread)),
                _ => None,
            });
            threads.max()
        };
        if self.random.below(self.changes) == 0
            && let Some((_, _, thread)) = best(&self.priority)
        {
            self.priority[thread] = self.lowest;
            self.lowest -= 1;
            // Now and then nobody goes on, and the next frame begins.
            let time = choice.options.iter().position(|o| *o == Pick::Time);
            if let Some(time) = time.filter(|_| self.random.below(2) == 0) {
                return time;
            }
        }
        best(&self.priority).map_or(0, |(_, i, _)| i)
    }
}

/// The options that were taken.
fn taken(tried: &Tried) -> Arc<[u16]> {
    let trail = tried.ran.trail.iter();
    trail.map(|c| c.taken as u16).collect()
}

/// Adds a place, and what could be decided there, to a checksum.
fn add_place(before: u64, choice: &Choice) -> u64 {
    let mut hasher = DefaultHasher::new();
    (before, &choice.spot, &choice.options, choice.current).hash(&mut hasher);
    hasher.finish()
}

fn sum(cost: Cost) -> u32 {
    cost.switches + cost.fences
}

/// The frames in which something unusual is decided.
pub(crate) fn windows(tried: &Tried) -> impl Iterator<Item = usize> {
    let unusual = tried.ran.trail.iter().filter(|c| c.taken != 0);
    unusual.map(|c| c.window)
}

struct Search<'a, 'b> {
    orders: &'a Orders<'b>,
    budget: &'a Budget<'a>,
    scope: &'a Scope,
    levels: BTreeMap<Cost, VecDeque<Node>>,
    /// When the measurement of the speed began, and how many runs that are not counted belong to
    /// it.
    measured: (f64, u64),
    /// All runs that belong to an order, also if it was known.
    runs: u64,
    out: Searched,
}

impl Search<'_, '_> {
    /// Returns false if the order was known.
    fn count(&mut self, tried: &Tried) -> bool {
        let plan = self.orders.runner.plan();
        self.runs += 1;
        if let Some(known) = &mut self.out.known {
            let mut hasher = DefaultHasher::new();
            taken(tried).hash(&mut hasher);
            if !known.insert(hasher.finish()) {
                return false;
            }
        }
        self.out.left_out += tried.ran.left_out;
        self.out.counts.count(tried, plan);
        let rules = &tried.verdict.rules;
        let says_something = |rule: Rule| {
            let mut all = rules.iter().filter(|(r, _)| *r == rule);
            all.any(|(_, status)| !matches!(status, Status::Skipped { .. }))
        };
        if says_something(Rule::ReuseAfterFence) && says_something(Rule::CleanBeforeRead) {
            self.out.reused.count(tried, plan);
        }
        merge(&mut self.out.checked, &tried.verdict);
        true
    }

    /// Notes the orders that differ from this one first at a place after `from`.
    ///
    /// Unless the scope says otherwise, everything unusual in one order belongs to one frame. What
    /// it may differ in is everything that is decided while a call of that frame is open.
    fn branch(&mut self, tried: &Tried, from: usize) {
        let trail = &tried.ran.trail;
        let before = taken(tried);
        let window = windows(tried).next().filter(|_| !self.scope.anywhere);
        let cost = tried.cost();
        let mut places = 0;
        for (i, choice) in trail.iter().enumerate() {
            places = add_place(places, choice);
            if i < from {
                continue;
            }
            if window.is_some_and(|w| w != choice.window) {
                continue;
            }
            let windows = self.out.windows.as_ref();
            if windows.is_some_and(|some| !some.contains(&choice.window)) {
                continue;
            }
            let numbers = self.orders.runner.plan().numbers();
            let spot = (choice.spot.thread.map(|t| numbers[t]), choice.spot.seq);
            let here = self.scope.at.as_ref().is_none_or(|at| at.contains(&spot));
            for option in 1..choice.options.len() {
                let more = choice.cost(option);
                if !here && more != Cost::default() {
                    continue;
                }
                let level = cost + more;
                if self.scope.below.is_some_and(|below| sum(level) >= below) {
                    continue;
                }
                let nodes = self.levels.entry(level).or_default();
                if nodes.len() <= MOST {
                    nodes.push_back(Node {
                        before: before.clone(),
                        until: i as u32,
                        option: option as u16,
                        places,
                    });
                }
            }
        }
    }

    /// How many orders still fit into this part of the budget, whatever the time is.
    fn rest_of_runs(&self, part: f64) -> u64 {
        ((self.budget.runs as f64 * part) as u64).saturating_sub(self.runs)
    }

    /// How many orders still fit into this part of the budget.
    fn rest(&self, part: f64) -> u64 {
        let runs = self.rest_of_runs(part);
        let Some(time) = self.budget.time else {
            return runs;
        };
        let over = time();
        if over >= part {
            return 0;
        }
        // The first order ended when the measurement began.
        let (began, more) = self.measured;
        let measured = (self.runs - 1 + more) as f64;
        runs.min((measured * (part - over) / (over - began).max(1e-9)) as u64)
    }

    /// The levels get this part of the budget.
    fn part_for_levels(&self) -> f64 {
        if self.scope.random.is_some() {
            0.5
        } else {
            1.0
        }
    }

    fn rest_for_levels(&self) -> u64 {
        self.rest(self.part_for_levels())
    }

    /// Whether so many orders of a level still fit.
    fn have_room(&mut self, orders: usize) -> bool {
        let fit = orders as u64 <= self.rest_for_levels();
        let runs = self.rest_of_runs(self.part_for_levels());
        self.out.time_was_short |= !fit && orders as u64 <= runs;
        fit
    }

    /// If the workload is long, not all of its frames can be tried. Then these are.
    fn choose_windows(&self, first: &Tried) -> Option<Vec<usize>> {
        let mut orders: BTreeMap<usize, u64> = BTreeMap::new();
        for choice in &first.ran.trail {
            *orders.entry(choice.window).or_default() += choice.options.len() as u64 - 1;
        }
        let most = self.rest_for_levels();
        if self.scope.anywhere || orders.len() < 2 || orders.values().sum::<u64>() <= most {
            return None;
        }
        // Spread over the workload.
        let frames: Vec<(usize, u64)> = orders.into_iter().collect();
        let mut chosen = Vec::new();
        for parts in 1..frames.len() {
            let nth = |i| frames[(2 * i + 1) * frames.len() / (2 * parts)];
            let some: Vec<_> = (0..parts).map(nth).collect();
            if parts > 1 && some.iter().map(|(_, n)| n).sum::<u64>() > most {
                break;
            }
            chosen = some.iter().map(|(frame, _)| *frame).collect();
        }
        Some(chosen)
    }

    /// The recorded order belongs to the first level, and was tried already.
    fn recorded(cost: Cost) -> u64 {
        u64::from(cost == Cost::default())
    }

    /// Tries a level. Returns false if the search is over.
    fn level(&mut self, cost: Cost) -> Result<bool, String> {
        let mut orders = Self::recorded(cost);
        let mut complete = true;
        let mut found = false;
        let mut windows = BTreeSet::new();
        while let Some(nodes) = self.levels.get_mut(&cost).filter(|nodes| !nodes.is_empty()) {
            let batch: Vec<Node> = nodes.drain(..nodes.len().min(BATCH)).collect();
            if !self.have_room(batch.len()) {
                complete = false;
                break;
            }
            let results = crate::run::parallel(batch.len(), |i| {
                let node = &batch[i];
                let chooser = Follow {
                    before: node.before.clone(),
                    until: node.until as usize,
                    option: node.option,
                    at: 0,
                };
                self.orders.run(Box::new(chooser), Log::Nothing)
            });
            for (node, tried) in batch.iter().zip(results) {
                // What goes wrong after a finding is no reason to lose it.
                let tried = match tried {
                    Err(_) if found => continue,
                    tried => tried?,
                };
                let until = node.until as usize;
                let trail = &tried.ran.trail;
                let same = trail.len() > until
                    && taken(&tried)[..until] == node.before[..until]
                    && trail[until].taken == usize::from(node.option)
                    && trail[..=until].iter().fold(0, add_place) == node.places
                    && tried.cost() == cost;
                if !same && found {
                    continue;
                }
                if !same {
                    return Err(not_repeatable());
                }
                orders += 1;
                windows.extend(self::windows(&tried));
                self.count(&tried);
                if found {
                    continue;
                }
                if tried.finding(self.scope.what.as_ref()).is_some() && !self.scope.all {
                    found = true;
                    self.out.found = Some(tried);
                    continue;
                }
                self.branch(&tried, until + 1);
            }
            if found {
                complete = false;
                break;
            }
        }
        self.levels.remove(&cost);
        // Its orders come from the levels before it.
        let part = |l: &Level| {
            !l.complete
                && l.cost.switches <= cost.switches
                && l.cost.fences <= cost.fences
                && l.cost.held <= cost.held
        };
        complete &= !self.out.levels.iter().any(part);
        self.out.levels.push(Level {
            cost,
            orders,
            complete,
            windows,
        });
        Ok(!found)
    }

    fn random(&mut self, seed: u64) -> Result<(), String> {
        let threads = self.orders.runner.plan().threads().count();
        let mut first = 0;
        loop {
            let batch = self.rest(1.0).min(BATCH as u64);
            if batch == 0 {
                return Ok(());
            }
            let results = crate::run::parallel(batch as usize, |i| {
                let nth = first + i as u64;
                let seed = seed.wrapping_mul(0x1_0000_0001).wrapping_add(nth);
                let chooser = Priorities::new(seed, threads);
                self.orders.run(Box::new(chooser), Log::Nothing)
            });
            first += batch;
            for tried in results {
                let tried = tried?;
                self.out.random += u64::from(self.count(&tried));
                if tried.finding(self.scope.what.as_ref()).is_some() && !self.scope.all {
                    self.out.found = Some(tried);
                    return Ok(());
                }
            }
        }
    }
}

pub(crate) fn not_repeatable() -> String {
    "the same decisions did not lead to the same run. The code under test depends on something \
     that is different each time, for example the order of a hash map, a random number, an \
     address or the time of day. Without it, orders cannot be repeated"
        .to_owned()
}

/// Tries orders until something is found or the budget is used up.
pub(crate) fn search(
    orders: &Orders<'_>,
    budget: &Budget<'_>,
    scope: &Scope,
) -> Result<Searched, String> {
    let mut search = Search {
        orders,
        budget,
        scope,
        levels: BTreeMap::new(),
        measured: (0.0, 0),
        runs: 0,
        out: Searched {
            levels: Vec::new(),
            random: 0,
            left_out: 0,
            counts: Counts::default(),
            reused: Counts::default(),
            windows: None,
            known: scope.known.clone(),
            time_was_short: false,
            checked: Verdict::default(),
            found: None,
        },
    };
    // The order as recorded is the first one with nothing unusual.
    let first = orders.run(Box::new(|_: &Choice| 0), Log::Nothing)?;
    search.count(&first);
    if first.finding(scope.what.as_ref()).is_some() && !scope.all {
        search.out.found = Some(first);
        return Ok(search.out);
    }
    // The same once more, in case the code does something else each time. How long that takes also
    // decides which frames get a turn. What came before this, for example the start of the program,
    // would be a bad measure for it.
    let began = budget.time.map(|time| time());
    let some = std::thread::available_parallelism().map_or(1, usize::from);
    let some = some.max(SAME);
    let again = crate::run::parallel(some, |_| orders.run(Box::new(|_: &Choice| 0), Log::Nothing));
    for tried in again {
        let tried = tried?;
        if tried.digest != first.digest || tried.ran.trail != first.ran.trail {
            return Err(not_repeatable());
        }
    }
    if let Some(began) = began {
        search.measured = (began, some as u64);
    }
    search.out.windows = search.choose_windows(&first);
    search.branch(&first, 0);
    let nothing = Cost::default();
    search.levels.entry(nothing).or_default();
    // Every order comes from one with less cost or the same. So the next level is known as a
    // whole if all with less are complete.
    let mut full = false;
    while !full {
        let total = search.levels.keys().map(|c| sum(*c)).min();
        let Some(total) = total else { break };
        loop {
            let same = search.levels.iter().filter(|(c, _)| sum(**c) == total);
            // A call that is held up into the next frame comes from one that is not.
            let next = same.min_by_key(|(c, nodes)| (c.held, nodes.len()));
            let Some((&cost, nodes)) = next else { break };
            let orders = nodes.len();
            if !search.have_room(orders) || orders > MOST {
                full = true;
                search.levels.remove(&cost);
                let orders = Search::recorded(cost);
                search.out.levels.push(Level {
                    cost,
                    orders,
                    complete: false,
                    windows: BTreeSet::new(),
                });
                continue;
            }
            if !search.level(cost)? {
                return Ok(search.out);
            }
            full |= search.out.levels.last().is_some_and(|l| !l.complete);
        }
    }
    search.levels.clear();
    if let Some(seed) = scope.random {
        search.random(seed)?;
    }
    Ok(search.out)
}
