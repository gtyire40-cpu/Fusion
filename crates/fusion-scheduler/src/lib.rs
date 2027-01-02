//! Placement of compilation units (Phase 4c, design sections 3.4 and 3.5).
//!
//! Pure algorithm: no network, no clock. The caller passes the current time
//! (`now`, seconds from any origin) and reports what really happened; the
//! scheduler only decides and learns.
//!
//! # Units of measure
//!
//! Nothing about the hardware is assumed. Every node compiles the same
//! calibration unit; its time there is that node's **speed factor**
//! `f(n)` (seconds per reference unit). The **cost** of a unit is in
//! reference units: the calibration unit costs exactly 1. So a unit costing
//! `c` is expected to take `c × f(n)` seconds of compiling on node `n`.
//!
//! # Placement: earliest estimated finish
//!
//! Each node has slots (how many units it compiles at once) and one queue
//! shared by them, as a Worker's pool: any slot that frees takes the first
//! waiting unit. A unit takes `transfer(n) + cost × f(n)` seconds on node
//! `n` (no transfer on the node that runs the build).
//!
//! - **Queues are longest first** (LPT): an expensive unit that arrives late
//!   does not wait behind cheap ones and become the last of the build.
//! - **The unit goes to the node where the latest finish among the units
//!   it touches is earliest**: itself and the shorter units it overtakes,
//!   which it delays (units already compiling are not affected). With
//!   nothing to overtake that is the classic "earliest finish time". The
//!   unit may have to wait for a slot: waiting for a fast node often beats
//!   starting now on a slow one.
//! - **Exploration:** a node with a free slot and few measurements is judged
//!   as if it could be faster than believed (2×, then 1.5×, 1.33×… with
//!   each unit measured), so a calibration that came out too slow gets
//!   corrected instead of leaving the node idle forever.
//!
//! # Second builds: placing ahead
//!
//! `make` asks for units in its own order, so an expensive unit asked for
//! last finishes last. But from the second build on, the units and their
//! costs are known: [`Scheduler::speculate`] places them all at the start,
//! longest first, and when the build asks for one, [`Scheduler::assign`]
//! adopts it instead of compiling it again (one that already finished is a
//! cache hit and is not even asked for). Safe by construction: the caller
//! compiles what the build would (same fingerprint), and what the build
//! never asks for is cancelled ([`Scheduler::unadopted`]).
//!
//! In simulations with `make -j`, first builds stay 0.6–68 % above the
//! lower bound no algorithm can beat (an expensive unit asked for last
//! cannot be helped), and second builds within 0.5 % of it.
//!
//! # Cost
//!
//! Each node keeps its queue played over its slots (when each slot frees
//! and when each waiting unit starts): adding at the end, the usual case,
//! is one step, and the position in the queue is a binary search. Placing
//! ahead and adopting 20 000 units takes about 0.2 s.
//!
//! # Learning
//!
//! Each finished unit is a measurement:
//!
//! - **The node's speed factor**, multiplicatively, with each measurement
//!   counted as at most 2× (or ½) the expected time: weight [`EWMA_WEIGHT`]
//!   if the unit's cost was known, [`UNKNOWN_COST_WEIGHT`] if it was only
//!   estimated. The error of an estimate is the same on every node, so
//!   comparing nodes stays fair, and a calibration taken in a bad moment
//!   (a laptop on battery takes seconds to speed up) is corrected during the
//!   first build. One badly guessed unit barely moves it. A node whose owner
//!   starts using it gets slower factors on its own.
//! - **The unit's cost**, remembered per unit key, because size lies: a file
//!   five times larger may take 190 times longer.
//! - **The cost per byte** of this project, for units never seen.
//! - **The node's transfer time**, measured as the total time minus waiting
//!   and compiling, and split into latency and time per byte by a least
//!   squares fit over recent sends.

//! # Tail of the build
//!
//! When a slot is free and nothing is waiting anywhere, the running unit
//! that will finish last gets a copy on the free slot if the copy would
//! finish earlier by [`DUPLICATE_MARGIN`]. The first result wins; the
//! other is cancelled. Safe because compiling the same unit gives the same
//! object. At most one copy per unit.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
};

/// Weight of the newest measurement in every running average.
pub const EWMA_WEIGHT: f64 = 0.3;
/// Weight of a unit whose cost was only estimated, when it updates the
/// speed factor of its node.
pub const UNKNOWN_COST_WEIGHT: f64 = 0.2;
/// A copy must finish this many times sooner than the original.
pub const DUPLICATE_MARGIN: f64 = 1.2;
/// A unit is late after `STRAGGLER_FACTOR × estimate + STRAGGLER_GRACE` s.
pub const STRAGGLER_FACTOR: f64 = 3.0;
pub const STRAGGLER_GRACE: f64 = 10.0;
/// The grace when the estimate comes from an earlier build of the unit
/// (C14): in 2585 measured units the latest was 0.19 s over 3 × its cost,
/// so a stuck normal one waits 1.3 s instead of 10.3 s.
pub const STRAGGLER_GRACE_KNOWN: f64 = 1.0;
/// A learned speed factor stays within this many times the node's
/// calibration. Speeds and unit costs are learned together and only their
/// product is seen: without an anchor their scale drifts with every build,
/// and a node that stopped getting units (its speed no longer learned)
/// ends up looking hundreds of times slower and never gets one again
/// (seen on the X280: 500 times in a few days).
pub const ANCHOR_SPAN: f64 = 4.0;

/// Identifies one placed unit (or one copy of it).
pub type Ticket = u64;

fn ewma(old: Option<f64>, new: f64) -> f64 {
    match old {
        Some(old) => old * (1.0 - EWMA_WEIGHT) + new * EWMA_WEIGHT,
        None => new,
    }
}

/// What the scheduler needs to know about a unit.
#[derive(Clone, Debug)]
pub struct Unit {
    /// Stable name of the unit across builds (for example, a hash of the
    /// source path and options), to remember what it cost last time.
    pub key: String,
    /// Size of the preprocessed source, to estimate a unit never seen.
    pub source_bytes: u64,
    /// Bytes that travel to a remote node and back (compressed unit plus
    /// the expected object).
    pub transfer_bytes: u64,
}

/// What really happened to a finished unit.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    /// Seconds the compiler ran on the node.
    pub run_secs: f64,
    /// Seconds from the decision to the result, all included. The part
    /// that is not compiling or waiting for a slot is the transfer.
    pub total_secs: f64,
}

/// A unit of a node that disconnected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost {
    pub ticket: Ticket,
    /// Its copy on another node, which goes on and takes over.
    pub copy: Option<Ticket>,
}

/// A unit that failed on its node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub node: String,
    /// Its copy on another node, which goes on and takes over.
    pub copy: Option<Ticket>,
}

/// The decision for one unit.
#[derive(Clone, Debug, PartialEq)]
pub struct Assignment {
    pub ticket: Ticket,
    pub node: String,
    /// When it is expected to start (now, or when a slot frees).
    pub start: f64,
    /// When it is expected to finish.
    pub finish: f64,
    /// Estimated cost in reference units.
    pub cost: f64,
    /// Why this node: every candidate's estimated finish, best first.
    pub candidates: Vec<(String, f64)>,
    /// The unit was already placed ahead of time ([`Scheduler::speculate`])
    /// and this request takes it over: no new compilation; wait for the
    /// result of `ticket`.
    pub adopted: bool,
}

impl Assignment {
    /// One line that explains the choice, for logs.
    pub fn explain(&self, now: f64, unit: &str) -> String {
        let mut text = format!(
            "{unit} → {}: {:.1} s estimated",
            self.node,
            self.finish - now
        );
        let others: Vec<String> = self
            .candidates
            .iter()
            .filter(|(node, _)| *node != self.node)
            .map(|(node, finish)| format!("{:.1} s on {node}", finish - now))
            .collect();
        if !others.is_empty() {
            text.push_str(&format!(" (vs {})", others.join(", ")));
        }
        text
    }
}

/// Measured transfer behaviour of a node: `overhead = latency + bytes ×
/// seconds per byte`, fitted by least squares over the sends seen, with
/// more weight for recent ones (each new send multiplies the weight of the
/// old ones by [`LINK_MEMORY`]). Unlike "small sends measure latency, large
/// ones bandwidth", it separates both from any mix of sizes, whatever the
/// first send was.
#[derive(Clone, Copy, Debug, Default)]
struct Link {
    /// Weighted sums: weight, bytes, overhead, bytes², bytes × overhead.
    w: f64,
    x: f64,
    y: f64,
    xx: f64,
    xy: f64,
}

/// Weight kept by the old sends at each new one.
const LINK_MEMORY: f64 = 0.9;

impl Link {
    /// (latency, seconds per byte). Nothing measured yet counts as zero:
    /// the first units measure it.
    fn fit(&self) -> (f64, f64) {
        if self.w <= 0.0 {
            return (0.0, 0.0);
        }
        let mean_x = self.x / self.w;
        let mean_y = self.y / self.w;
        let var = self.xx / self.w - mean_x * mean_x;
        // Sizes too alike to tell latency from bandwidth: all of it is
        // treated as latency, which is right for sends of that size.
        if var <= (mean_x * 1e-3).powi(2) {
            return (mean_y.max(0.0), 0.0);
        }
        let per_byte = ((self.xy / self.w - mean_x * mean_y) / var).max(0.0);
        let latency = (mean_y - per_byte * mean_x).max(0.0);
        (latency, per_byte)
    }

    fn estimate(&self, bytes: u64) -> f64 {
        let (latency, per_byte) = self.fit();
        latency + per_byte * bytes as f64
    }

    fn learn(&mut self, bytes: u64, overhead: f64) {
        if !overhead.is_finite() {
            return;
        }
        let (x, y) = (bytes as f64, overhead.max(0.0));
        self.w = self.w * LINK_MEMORY + 1.0;
        self.x = self.x * LINK_MEMORY + x;
        self.y = self.y * LINK_MEMORY + y;
        self.xx = self.xx * LINK_MEMORY + x * x;
        self.xy = self.xy * LINK_MEMORY + x * y;
    }
}

#[derive(Clone, Debug)]
struct Job {
    key: String,
    node: String,
    cost: f64,
    /// Estimated seconds on its node, transfer included.
    duration: f64,
    transfer_bytes: u64,
    source_bytes: u64,
    /// When it really started (`None` while waiting for its slot).
    started: Option<f64>,
    /// When it was placed.
    placed: f64,
    /// The other copy of the same unit, if any.
    twin: Option<Ticket>,
    /// Whether the cost came from this unit's history.
    cost_known: bool,
    /// Started ahead of the build asking for it ([`Scheduler::speculate`]);
    /// cleared when the build asks ([`Scheduler::assign`] adopts it).
    speculative: bool,
}

/// Where a unit would go in a node's queue (see `Scheduler::insertion`).
#[derive(Clone, Copy, Debug)]
struct Insertion {
    position: usize,
    start: f64,
    /// The latest finish among the units this one touches: itself and the
    /// waiting units behind it, which it delays. Units already compiling
    /// or ahead of it in the queue are not affected and do not count.
    reach: f64,
}

#[derive(Clone, Debug)]
struct Node {
    local: bool,
    /// Seconds per reference unit; `None` until calibrated.
    speed: Option<f64>,
    /// Its calibration, which `speed` stays near ([`ANCHOR_SPAN`]).
    anchor: Option<f64>,
    /// Units measured on it since its calibration.
    samples: u32,
    link: Link,
    /// How many units it compiles at once.
    slots: usize,
    /// Units compiling now (at most `slots`).
    running: Vec<Ticket>,
    /// Units waiting for a slot, longest first: any slot that frees takes
    /// the first one, as a Worker's pool does.
    waiting: Vec<Ticket>,
    /// The queue played over the slots at a given `now`: when each slot
    /// frees after the whole queue, and when each waiting unit starts.
    /// Adding a unit at the end of the queue (the usual case, and always
    /// when placing a build ahead) then costs one step instead of replaying
    /// the queue. Cleared whenever the queue changes otherwise.
    tail: RefCell<Option<Tail>>,
}

#[derive(Clone, Debug)]
struct Tail {
    now: f64,
    free: Vec<f64>,
    /// Start of each waiting unit, in queue order.
    starts: Vec<f64>,
}

impl Node {
    fn changed(&mut self) {
        *self.tail.get_mut() = None;
    }
}

fn anchored(speed: f64, anchor: Option<f64>) -> f64 {
    anchor.map_or(speed, |anchor| {
        speed.clamp(anchor / ANCHOR_SPAN, anchor * ANCHOR_SPAN)
    })
}

/// Takes the slot that frees first for `duration`; returns when it starts.
fn take(free: &mut [f64], duration: f64) -> f64 {
    let (slot, at) = free
        .iter()
        .copied()
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("at least one slot");
    free[slot] = at + duration;
    at
}

/// What a scheduler learned, kept across restarts of whoever runs it:
/// the cost of each unit key, the cost per byte of units never seen and
/// the speed factor of each node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Learned {
    pub costs: Vec<(String, f64)>,
    pub cost_per_byte: f64,
    pub speeds: Vec<(String, f64)>,
    /// The calibration of each node ([`Scheduler::set_anchor`]).
    pub anchors: Vec<(String, f64)>,
}

/// Most unit costs kept by [`Scheduler::remember`].
pub const MAX_REMEMBERED_COSTS: usize = 200_000;

/// The scheduler's whole state.
#[derive(Clone, Debug)]
pub struct Scheduler {
    nodes: BTreeMap<String, Node>,
    jobs: HashMap<Ticket, Job>,
    /// Cost of each unit key last time it compiled, in reference units.
    costs: HashMap<String, f64>,
    /// Reference units per preprocessed byte, for units never seen.
    cost_per_byte: f64,
    next: Ticket,
    /// Tickets placed per unit key (copies included).
    placed: HashMap<String, Vec<Ticket>>,
    /// The speculative ticket of each unit key not yet adopted.
    ahead: HashMap<String, Ticket>,
}

impl Scheduler {
    /// `reference_bytes` is the preprocessed size of the calibration unit
    /// (cost 1): the first guess for units never seen, until real units
    /// teach the cost per byte of this project.
    pub fn new(reference_bytes: u64) -> Self {
        Self {
            nodes: BTreeMap::new(),
            jobs: HashMap::new(),
            costs: HashMap::new(),
            cost_per_byte: 1.0 / reference_bytes.max(1) as f64,
            next: 1,
            placed: HashMap::new(),
            ahead: HashMap::new(),
        }
    }

    /// Adds (or updates the slots of) a node. The local node is the one
    /// that runs the build: no transfer.
    pub fn add_node(&mut self, id: &str, slots: usize, local: bool) {
        let slots = slots.max(1);
        let node = self.nodes.entry(id.to_owned()).or_insert_with(|| Node {
            local,
            speed: None,
            anchor: None,
            samples: 0,
            link: Link::default(),
            slots,
            running: Vec::new(),
            waiting: Vec::new(),
            tail: RefCell::new(None),
        });
        node.local = local;
        // Fewer slots: running units go on; new ones wait until it fits.
        node.slots = slots;
        node.changed();
    }

    /// Records the calibration of a node: seconds it took to compile the
    /// reference unit. A node without it never receives units.
    pub fn set_speed(&mut self, id: &str, seconds: f64) {
        if let Some(node) = self.nodes.get_mut(id) {
            if seconds.is_finite() && seconds > 0.0 {
                node.speed = Some(seconds);
                node.samples = 0;
            }
        }
    }

    /// The calibration of a node, measured with the reference unit: its
    /// speed factor, learned or remembered, stays within [`ANCHOR_SPAN`]
    /// times of it.
    pub fn set_anchor(&mut self, id: &str, seconds: f64) {
        if let Some(node) = self.nodes.get_mut(id) {
            if seconds.is_finite() && seconds > 0.0 {
                node.anchor = Some(seconds);
                let speed = node.speed.map(|speed| anchored(speed, Some(seconds)));
                if speed != node.speed {
                    node.speed = speed;
                    node.changed();
                }
            }
        }
    }

    /// The nodes it knows.
    pub fn node_ids(&self) -> Vec<String> {
        self.nodes.keys().cloned().collect()
    }

    /// How many units the node runs at once.
    pub fn slots(&self, id: &str) -> Option<usize> {
        self.nodes.get(id).map(|node| node.slots)
    }

    /// The node's current speed factor.
    pub fn speed(&self, id: &str) -> Option<f64> {
        self.nodes.get(id).and_then(|node| node.speed)
    }

    /// What it learned so far (see [`Learned`]).
    pub fn learned(&self) -> Learned {
        let mut costs: Vec<(String, f64)> = self
            .costs
            .iter()
            .map(|(key, cost)| (key.clone(), *cost))
            .collect();
        costs.sort_by(|a, b| a.0.cmp(&b.0));
        Learned {
            costs,
            cost_per_byte: self.cost_per_byte,
            speeds: self
                .nodes
                .iter()
                .filter_map(|(id, node)| Some((id.clone(), node.speed?)))
                .collect(),
            anchors: self
                .nodes
                .iter()
                .filter_map(|(id, node)| Some((id.clone(), node.anchor?)))
                .collect(),
        }
    }

    /// Takes back the unit costs and cost per byte learned before (values
    /// that are not positive and finite are skipped). Node speeds are the
    /// caller's to apply with [`Self::set_speed`] when it adds each node.
    pub fn remember(&mut self, learned: &Learned) {
        let usable = |value: f64| value.is_finite() && value > 0.0;
        for (key, cost) in learned.costs.iter().take(MAX_REMEMBERED_COSTS) {
            if usable(*cost) {
                self.costs.insert(key.clone(), *cost);
            }
        }
        if usable(learned.cost_per_byte) {
            self.cost_per_byte = learned.cost_per_byte;
        }
    }

    /// Removes a node (disconnected). Returns its units: the caller places
    /// again those without a copy elsewhere ([`Lost::copy`] `None`) and,
    /// for the others, waits for the copy, which takes over.
    pub fn remove_node(&mut self, id: &str) -> Vec<Lost> {
        let Some(node) = self.nodes.remove(id) else {
            return Vec::new();
        };
        let tickets: Vec<Ticket> = node.running.into_iter().chain(node.waiting).collect();
        tickets
            .into_iter()
            .filter_map(|ticket| {
                self.forget(ticket).map(|job| Lost {
                    ticket,
                    copy: job.twin,
                })
            })
            .collect()
    }

    /// Estimated cost of `unit` and whether it came from its own history.
    fn cost(&self, unit: &Unit) -> (f64, bool) {
        match self.costs.get(&unit.key) {
            Some(cost) => (*cost, true),
            None => (unit.source_bytes as f64 * self.cost_per_byte, false),
        }
    }

    /// Where a unit of `cost` (taking `duration` here) goes in `node`'s
    /// queue, when it would start, and the latest finish among the units it
    /// touches (itself and the ones it delays).
    ///
    /// The queue is kept longest first (LPT): an expensive unit that
    /// arrives late does not wait behind cheap ones and end up last of the
    /// build. Equal costs keep their arrival order. Times come from playing
    /// the queue over the node's slots.
    fn insertion(&self, node: &Node, cost: f64, duration: f64, now: f64) -> Insertion {
        // The queue is sorted by cost, longest first.
        let position = node
            .waiting
            .partition_point(|ticket| self.jobs[ticket].cost >= cost);
        if position == node.waiting.len() {
            let mut free = self.tail(node, now);
            let start = take(&mut free, duration);
            return Insertion {
                position,
                start,
                reach: start + duration,
            };
        }
        let mut free = self.running_free(node, now);
        let mut start = now;
        let mut reach = now;
        for (index, ticket) in node.waiting.iter().enumerate() {
            if index == position {
                start = take(&mut free, duration);
                reach = reach.max(start + duration);
            }
            let job_duration = self.jobs[ticket].duration;
            let job_start = take(&mut free, job_duration);
            if index >= position {
                reach = reach.max(job_start + job_duration);
            }
        }
        Insertion {
            position,
            start,
            reach,
        }
    }

    /// When each slot of `node` frees from the units compiling now (a late
    /// one is assumed to finish now; stragglers handle the rest).
    fn running_free(&self, node: &Node, now: f64) -> Vec<f64> {
        let mut free: Vec<f64> = node
            .running
            .iter()
            .map(|ticket| {
                let job = &self.jobs[ticket];
                job.started
                    .map_or(now, |started| (started + job.duration).max(now))
            })
            .collect();
        while free.len() < node.slots {
            free.push(now);
        }
        free
    }

    /// When each slot of `node` frees after its whole queue (cached).
    fn tail(&self, node: &Node, now: f64) -> Vec<f64> {
        self.played(node, now).free
    }

    /// The queue of `node` played over its slots at `now` (cached).
    fn played(&self, node: &Node, now: f64) -> Tail {
        if let Some(tail) = node.tail.borrow().as_ref() {
            if tail.now == now {
                return tail.clone();
            }
        }
        let mut free = self.running_free(node, now);
        let starts = node
            .waiting
            .iter()
            .map(|ticket| take(&mut free, self.jobs[ticket].duration))
            .collect();
        let tail = Tail { now, free, starts };
        *node.tail.borrow_mut() = Some(tail.clone());
        tail
    }

    fn duration_on(node: &Node, cost: f64, transfer_bytes: u64) -> Option<f64> {
        let compile = cost * node.speed?;
        let transfer = if node.local {
            0.0
        } else {
            node.link.estimate(transfer_bytes)
        };
        Some(compile + transfer)
    }

    /// Places `unit` on the node with the earliest estimated finish,
    /// skipping `exclude` (nodes that already failed it). `None` if no
    /// node can take it (the caller compiles locally on its own).
    ///
    /// If the chosen slot was free the unit counts as started
    /// ([`Scheduler::is_running`]) and the caller starts it at once;
    /// otherwise [`Scheduler::ready`] hands it out when its turn comes.
    pub fn assign(&mut self, unit: &Unit, now: f64, exclude: &[&str]) -> Option<Assignment> {
        if let Some(adopted) = self.adopt(unit, now, exclude) {
            return Some(adopted);
        }
        self.place(unit, now, exclude, false)
    }

    /// Places `unit` ahead of the build asking for it: the build's units
    /// known from last time, started at once from the most expensive, so
    /// that an expensive unit the build would ask for last does not finish
    /// last. When the build asks, [`Scheduler::assign`] adopts it. Safe:
    /// the caller compiles exactly what the build would (same fingerprint),
    /// and what the build never asks for is cancelled at the end
    /// ([`Scheduler::unadopted`]). `None` if it is already placed or no
    /// node can take it.
    pub fn speculate(&mut self, unit: &Unit, now: f64) -> Option<Assignment> {
        if self.placed.get(&unit.key).is_some_and(|t| !t.is_empty()) {
            return None;
        }
        self.place(unit, now, &[], true)
    }

    /// Units placed ahead that the build has not asked for (yet).
    pub fn unadopted(&self) -> Vec<Ticket> {
        let mut out: Vec<Ticket> = self.ahead.values().copied().collect();
        out.sort_unstable();
        out
    }

    /// The speculative placement of `unit`, now asked for by the build.
    fn adopt(&mut self, unit: &Unit, now: f64, exclude: &[&str]) -> Option<Assignment> {
        let ticket = *self.ahead.get(&unit.key)?;
        if exclude.contains(&self.jobs[&ticket].node.as_str()) {
            return None;
        }
        self.ahead.remove(&unit.key);
        let job = self.jobs.get_mut(&ticket).expect("speculative job");
        job.speculative = false;
        let job = job.clone();
        let start = match job.started {
            Some(started) => started,
            None => self.queued_start(&job.node, ticket, now),
        };
        Some(Assignment {
            ticket,
            node: job.node.clone(),
            start,
            finish: (start + job.duration).max(now),
            cost: job.cost,
            candidates: vec![(job.node, (start + job.duration).max(now))],
            adopted: true,
        })
    }

    /// When a waiting `ticket` of `node` is expected to start.
    fn queued_start(&self, node_id: &str, ticket: Ticket, now: f64) -> f64 {
        let Some(node) = self.nodes.get(node_id) else {
            return now;
        };
        let cost = self.jobs[&ticket].cost;
        // The queue is sorted by cost: look only among equal costs.
        let first = node
            .waiting
            .partition_point(|other| self.jobs[other].cost > cost);
        let Some(offset) = node.waiting[first..]
            .iter()
            .position(|other| *other == ticket)
        else {
            return now;
        };
        let cached = node
            .tail
            .borrow()
            .as_ref()
            .filter(|tail| tail.now == now)
            .and_then(|tail| tail.starts.get(first + offset).copied());
        cached.unwrap_or_else(|| {
            self.played(node, now)
                .starts
                .get(first + offset)
                .copied()
                .unwrap_or(now)
        })
    }

    fn place(
        &mut self,
        unit: &Unit,
        now: f64,
        exclude: &[&str],
        speculative: bool,
    ) -> Option<Assignment> {
        let (cost, cost_known) = self.cost(unit);
        // (node, insertion, finish of this unit, duration)
        let mut candidates: Vec<(String, Insertion, f64, f64)> = Vec::new();
        for (id, node) in &self.nodes {
            if exclude.contains(&id.as_str()) {
                continue;
            }
            let Some(duration) = Self::duration_on(node, cost, unit.transfer_bytes) else {
                continue;
            };
            let mut insertion = self.insertion(node, cost, duration, now);
            let finish = insertion.start + duration;
            // Exploration: a node with a free slot and few measurements is
            // judged as if it could be faster than believed (by 2×, then
            // 1.5×, 1.33×… with each unit measured). Otherwise a node whose
            // calibration came out too slow would never get a unit, and
            // never be corrected. The price is bounded: at worst a unit
            // goes to a node somewhat slower than the best.
            if node.running.len() < node.slots && node.waiting.is_empty() {
                let optimism = 1.0 + 1.0 / (1.0 + f64::from(node.samples));
                insertion.reach = insertion.start + duration / optimism;
            }
            candidates.push((id.clone(), insertion, finish, duration));
        }
        // The node where the latest finish among the units this one
        // touches is earliest: with nothing to overtake that is this unit's
        // own finish (classic earliest finish time); when it overtakes
        // shorter units (longest first), their delay counts too. Then this
        // unit's finish; then the local node (no transfer, no risk); then
        // by name, so the choice is repeatable.
        candidates.sort_by(|a, b| {
            a.1.reach
                .total_cmp(&b.1.reach)
                .then_with(|| a.2.total_cmp(&b.2))
                .then_with(|| self.nodes[&b.0].local.cmp(&self.nodes[&a.0].local))
                .then_with(|| a.0.cmp(&b.0))
        });
        let (node_id, insertion, finish, duration) = candidates.first()?.clone();
        let Insertion {
            position, start, ..
        } = insertion;
        let ticket = self.next;
        self.next += 1;
        let node = self.nodes.get_mut(&node_id).expect("candidate node");
        let runs_now = position == 0 && node.running.len() < node.slots;
        // Appending keeps the cached tail valid, one step further.
        let appended = position == node.waiting.len();
        match node.tail.get_mut() {
            Some(tail) if appended && tail.now == now => {
                let start = take(&mut tail.free, duration);
                if !runs_now {
                    tail.starts.push(start);
                }
            }
            _ => node.changed(),
        }
        if runs_now {
            node.running.push(ticket);
        } else {
            node.waiting.insert(position, ticket);
        }
        self.placed
            .entry(unit.key.clone())
            .or_default()
            .push(ticket);
        if speculative {
            self.ahead.insert(unit.key.clone(), ticket);
        }
        self.jobs.insert(
            ticket,
            Job {
                key: unit.key.clone(),
                node: node_id.clone(),
                cost,
                duration,
                transfer_bytes: unit.transfer_bytes,
                source_bytes: unit.source_bytes,
                started: runs_now.then_some(now),
                placed: now,
                twin: None,
                cost_known,
                speculative,
            },
        );
        Some(Assignment {
            ticket,
            node: node_id,
            start,
            finish,
            cost,
            candidates: candidates
                .into_iter()
                .map(|(id, _, finish, _)| (id, finish))
                .collect(),
            adopted: false,
        })
    }

    /// Tickets that may start now (a slot freed). The caller starts them;
    /// they count as started from `now`.
    pub fn ready(&mut self, now: f64) -> Vec<(Ticket, String)> {
        let mut out = Vec::new();
        for (id, node) in &mut self.nodes {
            while node.running.len() < node.slots && !node.waiting.is_empty() {
                let ticket = node.waiting.remove(0);
                node.running.push(ticket);
                out.push((ticket, id.clone()));
                node.changed();
            }
        }
        for (ticket, _) in &out {
            if let Some(job) = self.jobs.get_mut(ticket) {
                job.started = Some(now);
            }
        }
        out
    }

    /// Whether `ticket` is placed and has started.
    pub fn is_running(&self, ticket: Ticket) -> bool {
        self.jobs
            .get(&ticket)
            .is_some_and(|job| job.started.is_some())
    }

    /// The node `ticket` is placed on.
    pub fn node_of(&self, ticket: Ticket) -> Option<&str> {
        self.jobs.get(&ticket).map(|job| job.node.as_str())
    }

    /// Removes a ticket from its slot and from the table.
    fn forget(&mut self, ticket: Ticket) -> Option<Job> {
        let job = self.jobs.remove(&ticket)?;
        if let Some(node) = self.nodes.get_mut(&job.node) {
            node.running.retain(|other| *other != ticket);
            node.waiting.retain(|other| *other != ticket);
            node.changed();
        }
        if let Some(tickets) = self.placed.get_mut(&job.key) {
            tickets.retain(|other| *other != ticket);
            if tickets.is_empty() {
                self.placed.remove(&job.key);
            }
        }
        if self.ahead.get(&job.key) == Some(&ticket) {
            self.ahead.remove(&job.key);
        }
        if let Some(twin) = job.twin.and_then(|twin| self.jobs.get_mut(&twin)) {
            twin.twin = None;
        }
        Some(job)
    }

    /// `ticket` finished well. Learns from it and returns the other copy
    /// of the same unit, if any, which the caller must cancel.
    pub fn finished(&mut self, ticket: Ticket, now: f64, seen: Observation) -> Option<Ticket> {
        let job = self.forget(ticket)?;
        let twin = job.twin;
        if let Some(twin) = twin {
            self.forget(twin);
        }
        self.learn(&job, now, seen);
        twin
    }

    fn learn(&mut self, job: &Job, now: f64, seen: Observation) {
        let run = seen.run_secs;
        if !run.is_finite() || run <= 0.0 {
            return;
        }
        let Some(node) = self.nodes.get_mut(&job.node) else {
            return;
        };
        let Some(speed) = node.speed else {
            return;
        };
        // Units whose cost is only estimated (from their size) also move
        // the factor, with less weight: the error of that estimate is the
        // same whatever the node, so comparing nodes stays fair, and a
        // calibration taken in a bad moment (a laptop on battery that
        // takes seconds to speed up) is corrected during the first build.
        //
        // The update is multiplicative and each measurement counts as at
        // most twice (or half) the expected time, so one unit whose cost
        // was badly guessed (size lies) barely moves the factor, while a
        // steady difference still wins in a few units.
        let weight = if job.cost_known {
            EWMA_WEIGHT
        } else {
            UNKNOWN_COST_WEIGHT
        };
        let ratio = (run / (job.cost * speed)).clamp(0.5, 2.0);
        node.speed = Some(anchored(speed * ratio.powf(weight), node.anchor));
        node.samples = node.samples.saturating_add(1);
        if !node.local {
            // Time not spent compiling nor waiting for the slot.
            let waited = job.started.map_or(0.0, |started| started - job.placed);
            let overhead = (seen.total_secs.min(now - job.placed) - waited - run).max(0.0);
            node.link.learn(job.transfer_bytes, overhead);
        }
        // The unit's cost, with the speed the node had before this unit:
        // for a unit never seen, its time says more about its cost than
        // about the node.
        let cost = run / speed;
        let previous = self.costs.get(&job.key).copied();
        self.costs.insert(job.key.clone(), ewma(previous, cost));
        if job.source_bytes > 0 {
            let per_byte = cost / job.source_bytes as f64;
            self.cost_per_byte = ewma(Some(self.cost_per_byte), per_byte);
        }
    }

    /// `ticket` failed for a reason that is not the code (the node broke
    /// or disconnected). If it had a copy running elsewhere, the copy takes
    /// over and nothing is placed again; otherwise the caller places the
    /// unit again excluding [`Failure::node`], once, and then compiles
    /// locally.
    pub fn failed(&mut self, ticket: Ticket) -> Option<Failure> {
        self.forget(ticket).map(|job| Failure {
            node: job.node,
            copy: job.twin,
        })
    }

    /// Cancels a unit without learning (nobody wants it any more), with
    /// its copy if it has one: returned so the caller stops it too.
    pub fn cancel(&mut self, ticket: Ticket) -> Option<Ticket> {
        let twin = self.forget(ticket)?.twin;
        if let Some(twin) = twin {
            self.forget(twin);
        }
        twin
    }

    /// Whether any placed unit is still waiting for a slot.
    pub fn anything_waiting(&self) -> bool {
        self.nodes.values().any(|node| !node.waiting.is_empty())
    }

    /// For a free slot on `node`, with nothing waiting anywhere: the
    /// running unit to copy there, if the copy would finish sooner by
    /// [`DUPLICATE_MARGIN`]. Returns the original ticket and the copy.
    pub fn duplicate_for(&mut self, node_id: &str, now: f64) -> Option<(Ticket, Assignment)> {
        if self.anything_waiting() {
            return None;
        }
        let node = self.nodes.get(node_id)?;
        if node.running.len() >= node.slots {
            return None;
        }
        let mut best: Option<(Ticket, f64, f64)> = None;
        for (ticket, job) in &self.jobs {
            if job.node == node_id || job.twin.is_some() {
                continue;
            }
            let Some(started) = job.started else { continue };
            let Some(copy) = Self::duration_on(node, job.cost, job.transfer_bytes) else {
                continue;
            };
            let original_finish = (started + job.duration).max(now);
            let copy_finish = now + copy;
            let remaining = original_finish - now;
            if copy * DUPLICATE_MARGIN < remaining
                && best.is_none_or(|(_, finish, _)| original_finish > finish)
            {
                best = Some((*ticket, original_finish, copy_finish));
            }
        }
        let (original, _, finish) = best?;
        let copy = self.next;
        self.next += 1;
        let source = self.jobs[&original].clone();
        let duration = finish - now;
        self.jobs.get_mut(&original).expect("original").twin = Some(copy);
        self.jobs.insert(
            copy,
            Job {
                node: node_id.to_owned(),
                duration,
                started: Some(now),
                placed: now,
                twin: Some(original),
                speculative: false,
                ..source.clone()
            },
        );
        let node = self.nodes.get_mut(node_id).expect("node");
        node.running.push(copy);
        node.changed();
        self.placed
            .entry(source.key.clone())
            .or_default()
            .push(copy);
        Some((
            original,
            Assignment {
                ticket: copy,
                node: node_id.to_owned(),
                start: now,
                finish,
                cost: source.cost,
                candidates: vec![(node_id.to_owned(), finish)],
                adopted: false,
            },
        ))
    }

    /// Running units that are far later than estimated: the caller starts
    /// a local copy of each (once).
    pub fn stragglers(&self, now: f64) -> Vec<Ticket> {
        let mut late: Vec<Ticket> = self
            .jobs
            .iter()
            .filter(|(_, job)| job.twin.is_none() && !self.nodes[&job.node].local)
            .filter(|(_, job)| {
                let grace = if job.cost_known {
                    STRAGGLER_GRACE_KNOWN
                } else {
                    STRAGGLER_GRACE
                };
                job.started
                    .is_some_and(|started| now - started > STRAGGLER_FACTOR * job.duration + grace)
            })
            .map(|(ticket, _)| *ticket)
            .collect();
        late.sort_unstable();
        late
    }

    /// Marks `copy` as the twin of `original` (a straggler's local copy
    /// placed by the caller with [`Scheduler::assign`]).
    pub fn pair(&mut self, original: Ticket, copy: Ticket) {
        if self.jobs.contains_key(&original) && self.jobs.contains_key(&copy) {
            self.jobs.get_mut(&original).expect("original").twin = Some(copy);
            self.jobs.get_mut(&copy).expect("copy").twin = Some(original);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(key: &str, bytes: u64) -> Unit {
        Unit {
            key: key.to_owned(),
            source_bytes: bytes,
            transfer_bytes: bytes / 5,
        }
    }

    fn seen(run: f64) -> Observation {
        Observation {
            run_secs: run,
            total_secs: run,
        }
    }

    /// One fast node (1 s per reference unit) and one ten times slower.
    fn two_nodes() -> Scheduler {
        let mut s = Scheduler::new(1000);
        s.add_node("fast", 1, true);
        s.add_node("slow", 1, false);
        s.set_speed("fast", 1.0);
        s.set_speed("slow", 10.0);
        s
    }

    #[test]
    fn learned_speeds_stay_near_the_calibration() {
        let mut s = two_nodes();
        s.set_speed("fast", 0.002);
        s.set_anchor("fast", 1.0);
        assert_eq!(
            s.speed("fast"),
            Some(1.0 / ANCHOR_SPAN),
            "a remembered drift is undone"
        );
        // Units that keep running far faster than expected.
        for i in 0..200 {
            let a = s
                .assign(&unit(&format!("u{i}"), 1000), 0.0, &["slow"])
                .expect("unit");
            s.ready(0.0);
            s.finished(a.ticket, 0.01, seen(0.001));
        }
        assert!(s.speed("fast").expect("speed") >= 1.0 / ANCHOR_SPAN);
    }

    #[test]
    fn an_uncalibrated_node_gets_nothing() {
        let mut s = Scheduler::new(1000);
        s.add_node("new", 4, false);
        assert!(s.assign(&unit("a", 1000), 0.0, &[]).is_none());
        s.set_speed("new", 2.0);
        assert_eq!(s.assign(&unit("a", 1000), 0.0, &[]).expect("a").node, "new");
        // Nonsense calibrations are ignored.
        s.set_speed("new", f64::NAN);
        s.set_speed("new", 0.0);
        assert_eq!(s.speed("new"), Some(2.0));
    }

    #[test]
    fn waiting_for_a_fast_node_beats_starting_on_a_slow_one() {
        let mut s = two_nodes();
        let first = s.assign(&unit("a", 1000), 0.0, &[]).expect("a");
        assert_eq!(first.node, "fast");
        assert_eq!(first.finish, 1.0);
        // The fast node is busy until 1 s; the slow one is free but needs
        // 10 s: the second unit waits for the fast one.
        let second = s.assign(&unit("b", 1000), 0.0, &[]).expect("b");
        assert_eq!(second.node, "fast");
        assert_eq!(second.start, 1.0);
        assert_eq!(second.finish, 2.0);
        assert!(second.explain(0.0, "b.c").contains("vs 10.0 s on slow"));
        // With enough queued on the fast node, the slow one becomes worth it.
        let mut nodes = vec![first.node, second.node];
        for i in 0..12 {
            nodes.push(
                s.assign(&unit(&format!("u{i}"), 1000), 0.0, &[])
                    .expect("u")
                    .node,
            );
        }
        assert!(nodes.contains(&"slow".to_owned()), "{nodes:?}");
        // And only once: the queue on the fast node is 1 s per unit.
        assert_eq!(
            nodes.iter().filter(|n| *n == "slow").count(),
            1,
            "{nodes:?}"
        );
    }

    #[test]
    fn the_cost_of_each_unit_is_remembered_because_size_lies() {
        let mut s = two_nodes();
        // A small file that turns out to be very expensive (bcm.c-like).
        let big = unit("bcm.c", 2000);
        let a = s.assign(&big, 0.0, &[]).expect("bcm");
        assert_eq!(a.cost, 2.0);
        s.ready(0.0);
        assert_eq!(s.finished(a.ticket, 150.0, seen(150.0)), None);
        // One badly guessed unit barely moves the node's factor.
        let speed = s.speed("fast").expect("speed");
        assert!(speed < 1.2, "{speed}");
        // Next build: it is known to cost 150, not 2.
        let again = s.assign(&big, 200.0, &[]).expect("bcm again");
        assert!((again.cost - 150.0).abs() < 1e-9, "{}", again.cost);
    }

    #[test]
    fn speed_factors_follow_reality() {
        let mut s = two_nodes();
        let u = unit("a", 1000);
        // First run teaches the cost (1 reference unit), not the speed.
        let a = s.assign(&u, 0.0, &[]).expect("a");
        s.finished(a.ticket, 1.0, seen(1.0));
        assert_eq!(s.speed("fast"), Some(1.0));
        // The owner starts using the fast node: the same unit takes 3 s.
        for t in 0..10 {
            let a = s.assign(&u, f64::from(t) * 10.0, &[]).expect("a");
            assert_eq!(a.node, "fast");
            s.finished(a.ticket, f64::from(t) * 10.0 + 3.0, seen(3.0));
        }
        // With one node, a slower node and a costlier unit look the same
        // (calibration separates them); what matters is that the estimate
        // now matches the 3 s, and that the node is seen as slower.
        let speed = s.speed("fast").expect("speed");
        assert!(speed > 1.5, "{speed}");
        let next = s.assign(&u, 200.0, &[]).expect("next");
        let estimate = next.finish - next.start;
        assert!((estimate - 3.0).abs() < 0.2, "{estimate}");
    }

    /// A node with long units compiling but a free slot is not "busy" for
    /// a new unit: the new one delays nobody there.
    #[test]
    fn long_running_units_do_not_hide_a_free_slot() {
        let mut s = Scheduler::new(1000);
        s.add_node("big", 4, true);
        s.add_node("other", 4, false);
        s.set_speed("big", 1.0);
        s.set_speed("other", 2.0);
        // Measured enough that exploration does not decide this.
        for node in ["big", "other"] {
            s.nodes.get_mut(node).expect("node").samples = 100;
        }
        for i in 0..3 {
            let a = s
                .assign(&unit(&format!("long{i}"), 50_000), 0.0, &[])
                .expect("long");
            assert_eq!(a.node, "big");
            s.ready(0.0);
        }
        // "other" got nothing: the three long ones fit on big, with a slot
        // left. A short unit takes 1 s there and 2 s on "other".
        let short = s.assign(&unit("short", 1000), 0.0, &[]).expect("short");
        assert_eq!(short.node, "big", "{}", short.explain(0.0, "short.c"));
        assert_eq!(short.finish, 1.0);
    }

    #[test]
    fn exploration_fades_once_a_node_is_measured() {
        let mut s = Scheduler::new(1000);
        s.add_node("fast", 1, true);
        s.add_node("slower", 1, false);
        s.set_speed("fast", 1.0);
        s.set_speed("slower", 1.8);
        let speed = |node: &str| if node == "fast" { 1.0 } else { 1.8 };
        // One unit at a time, both nodes idle each time.
        let mut on_slower = 0;
        for i in 0..20 {
            let now = f64::from(i) * 10.0;
            let a = s
                .assign(&unit(&format!("u{i}"), 1000), now, &[])
                .expect("a");
            if a.node == "slower" {
                on_slower += 1;
            }
            let run = speed(&a.node);
            s.finished(a.ticket, now + run, seen(run));
        }
        // Tried (it had never been measured), then left alone.
        assert!((1..=2).contains(&on_slower), "{on_slower}");
    }

    #[test]
    fn transfer_time_is_measured_and_counted() {
        let mut s = Scheduler::new(1000);
        s.add_node("local", 1, true);
        s.add_node("remote", 1, false);
        s.set_speed("local", 1.0);
        s.set_speed("remote", 0.5);
        // Unknown link: the faster remote node wins and gets measured.
        let u = unit("a", 1000);
        let a = s.assign(&u, 0.0, &[]).expect("a");
        assert_eq!(a.node, "remote");
        s.ready(0.0);
        // It compiled in 0.5 s but the result took 3 s: 2.5 s of network.
        s.finished(
            a.ticket,
            3.0,
            Observation {
                run_secs: 0.5,
                total_secs: 3.0,
            },
        );
        // Now the local node is the better choice for the same unit.
        assert_eq!(s.assign(&u, 10.0, &[]).expect("again").node, "local");
    }

    #[test]
    fn latency_and_bandwidth_are_told_apart_whatever_comes_first() {
        // 5 ms of latency and 10 MB/s, the first send being a large one.
        let truth = |bytes: u64| 0.005 + bytes as f64 / 10e6;
        let mut link = Link::default();
        assert_eq!(link.estimate(1 << 20), 0.0);
        for bytes in [4 << 20, 2 << 10, 1 << 20, 8 << 10, 512 << 10, 3 << 20] {
            link.learn(bytes, truth(bytes));
        }
        let (latency, per_byte) = link.fit();
        assert!((latency - 0.005).abs() < 1e-6, "{latency}");
        assert!((per_byte - 1e-7).abs() < 1e-12, "{per_byte}");
        // Sends all of one size: no way to split, all counts as latency,
        // which predicts that size right.
        let mut same = Link::default();
        for _ in 0..5 {
            same.learn(1000, 0.02);
        }
        assert!((same.estimate(1000) - 0.02).abs() < 1e-9);
        // Noise never makes it negative.
        let mut noisy = Link::default();
        noisy.learn(1000, 0.5);
        noisy.learn(1 << 20, 0.0);
        assert!(noisy.estimate(10) >= 0.0 && noisy.estimate(1 << 22) >= 0.0);
    }

    #[test]
    fn failures_exclude_the_node_and_disconnections_return_units() {
        let mut s = two_nodes();
        let a = s.assign(&unit("a", 1000), 0.0, &[]).expect("a");
        assert_eq!(
            s.failed(a.ticket),
            Some(Failure {
                node: "fast".to_owned(),
                copy: None
            })
        );
        let retry = s.assign(&unit("a", 1000), 0.0, &["fast"]).expect("retry");
        assert_eq!(retry.node, "slow");
        let lost = s.remove_node("slow");
        assert_eq!(
            lost,
            vec![Lost {
                ticket: retry.ticket,
                copy: None
            }]
        );
        assert!(s.assign(&unit("a", 1000), 0.0, &["fast"]).is_none());
        // Its slot is not left occupied.
        assert_eq!(s.assign(&unit("b", 1000), 0.0, &[]).expect("b").start, 0.0);
    }

    #[test]
    fn the_last_unit_is_copied_to_a_free_faster_node() {
        let mut s = Scheduler::new(1000);
        s.add_node("fast", 1, true);
        s.add_node("slow", 1, false);
        s.set_speed("fast", 1.0);
        s.set_speed("slow", 10.0);
        // Fill the fast node so that "x" lands on the slow one.
        // (9.5 s busy + 1 s = 10.5 s on fast, against 10 s on slow.)
        let busy = s.assign(&unit("busy", 9500), 0.0, &[]).expect("busy");
        let x = s.assign(&unit("x", 1000), 0.0, &[]).expect("x");
        assert_eq!(x.node, "slow");
        s.ready(0.0);
        // Nothing waits, the fast node is busy: no copy yet.
        assert!(s.duplicate_for("fast", 1.0).is_none());
        s.finished(busy.ticket, 9.5, seen(9.5));
        // At 9.5 s the slow node needs 0.5 s more; a copy needs 1 s. No copy.
        assert!(s.duplicate_for("fast", 9.5).is_none());
        // Same, but the fast node frees at 2 s: the copy wins clearly.
        let mut s = Scheduler::new(1000);
        s.add_node("fast", 1, true);
        s.add_node("slow", 1, false);
        s.set_speed("fast", 1.0);
        s.set_speed("slow", 10.0);
        let busy = s.assign(&unit("busy", 2000), 0.0, &[]).expect("busy");
        let x = s.assign(&unit("x", 1000), 0.0, &[]).expect("x");
        assert_eq!(x.node, "fast", "waiting for fast beats 10 s on slow");
        // Force it onto the slow node, as if fast had failed it.
        s.cancel(x.ticket);
        let x = s.assign(&unit("x", 1000), 0.0, &["fast"]).expect("x");
        s.ready(0.0);
        s.finished(busy.ticket, 2.0, seen(2.0));
        let (original, copy) = s.duplicate_for("fast", 2.0).expect("copy");
        assert_eq!(original, x.ticket);
        assert_eq!(copy.node, "fast");
        assert_eq!(copy.finish, 3.0);
        // Only one copy per unit.
        assert!(s.duplicate_for("fast", 2.0).is_none());
        // If the original's node fails, the copy takes over: nothing to
        // place again.
        let mut failing = s.clone();
        assert_eq!(
            failing.failed(x.ticket).expect("failure").copy,
            Some(copy.ticket)
        );
        assert!(failing.is_running(copy.ticket));
        let mut disconnecting = s.clone();
        assert_eq!(
            disconnecting.remove_node("slow"),
            vec![Lost {
                ticket: x.ticket,
                copy: Some(copy.ticket)
            }]
        );
        // The copy wins: the original must be cancelled.
        assert_eq!(s.finished(copy.ticket, 3.0, seen(1.0)), Some(x.ticket));
        assert!(!s.is_running(x.ticket));
    }

    #[test]
    fn no_copies_while_units_are_waiting() {
        let mut s = two_nodes();
        let a = s.assign(&unit("a", 5000), 0.0, &[]).expect("a");
        // The idle slow node, never measured, gets one to measure it.
        let b = s.assign(&unit("b", 1000), 0.0, &[]).expect("b");
        assert_eq!(b.node, "slow");
        // Both busy: the next one waits for the fast node.
        let c = s.assign(&unit("c", 1000), 0.0, &[]).expect("c");
        assert_eq!(c.node, "fast");
        s.ready(0.0);
        assert!(s.anything_waiting());
        assert!(s.duplicate_for("slow", 0.0).is_none());
        s.finished(a.ticket, 5.0, seen(5.0));
        s.ready(5.0);
        assert!(!s.anything_waiting());
    }

    #[test]
    fn late_remote_units_are_reported_once() {
        let mut s = Scheduler::new(1000);
        s.add_node("remote", 1, false);
        s.add_node("local", 1, true);
        s.set_speed("remote", 1.0);
        s.set_speed("local", 5.0);
        let a = s.assign(&unit("a", 1000), 0.0, &[]).expect("a");
        assert_eq!(a.node, "remote");
        s.ready(0.0);
        // Estimate 1 s: late after 3 × 1 + 10 = 13 s.
        assert!(s.stragglers(12.0).is_empty());
        assert_eq!(s.stragglers(14.0), vec![a.ticket]);
        let copy = s.assign(&unit("a", 1000), 14.0, &["remote"]).expect("copy");
        assert_eq!(copy.node, "local");
        s.pair(a.ticket, copy.ticket);
        assert!(s.stragglers(30.0).is_empty());
    }

    #[test]
    fn a_unit_built_before_is_late_sooner() {
        let mut s = Scheduler::new(1000);
        s.add_node("remote", 1, false);
        s.add_node("local", 1, true);
        s.set_speed("remote", 1.0);
        s.set_speed("local", 5.0);
        let first = s.assign(&unit("a", 1000), 0.0, &[]).expect("a");
        s.ready(0.0);
        s.finished(first.ticket, 1.0, seen(1.0));
        let again = s.assign(&unit("a", 1000), 10.0, &[]).expect("again");
        assert_eq!(again.node, "remote");
        s.ready(10.0);
        // Its cost is known: late after 3 × 1 + 1 = 4 s, not 13.
        assert!(s.stragglers(13.9).is_empty());
        assert_eq!(s.stragglers(14.1), vec![again.ticket]);
    }

    /// Simulation: a build of many units on nodes of very different speed.
    /// The placement must beat using only the fastest node and never be
    /// worse than it, whatever the speeds.
    #[test]
    fn simulated_builds_beat_the_fastest_node_alone() {
        for (speeds, slots) in [
            (vec![1.0, 10.0], vec![16, 2]),
            (vec![1.0, 1.0], vec![4, 4]),
            (vec![1.0, 2.0, 4.0], vec![2, 2, 2]),
            (vec![3.0, 1.0], vec![1, 8]),
        ] {
            let units: Vec<Unit> = (0..300)
                .map(|i| unit(&format!("u{i}"), 500 + (i * 7919 % 3000)))
                .chain([unit("giant", 60_000)])
                .collect();
            let fastest_alone = simulate(&units, &speeds[..1], &slots[..1]);
            let together = simulate(&units, &speeds, &slots);
            eprintln!(
                "{speeds:?} {slots:?}: {together:.1} s together, {fastest_alone:.1} s on the fastest alone"
            );
            assert!(
                together <= fastest_alone * 1.001,
                "{speeds:?}/{slots:?}: {together} vs {fastest_alone}"
            );
            // And close to what no algorithm can beat.
            let bound = lower_bound(&units, &speeds, &slots);
            eprintln!("  lower bound {bound:.1} s");
            assert!(together <= bound * 1.12, "{together} vs bound {bound}");
        }
        // Where the other nodes add real capacity, they must be used: two
        // equal nodes come close to half the time.
        let units: Vec<Unit> = (0..200).map(|i| unit(&format!("u{i}"), 1000)).collect();
        let alone = simulate(&units, &[1.0], &[4]);
        let together = simulate(&units, &[1.0, 1.0], &[4, 4]);
        eprintln!("uniform, two equal nodes: {together:.1} s vs {alone:.1} s");
        assert!(together < alone * 0.55, "{together} vs {alone}");
        // A faster remote node takes most of the work.
        let together = simulate(&units, &[3.0, 1.0], &[4, 4]);
        let alone = simulate(&units, &[3.0], &[4]);
        eprintln!("uniform, remote 3x faster: {together:.1} s vs {alone:.1} s");
        assert!(together < alone * 0.3, "{together} vs {alone}");
    }

    /// The local node was calibrated in a bad moment (a laptop on battery
    /// measured 3 times slower than it really is). During the first build,
    /// where no unit has a history, the real times correct it.
    #[test]
    fn a_wrong_calibration_is_corrected_during_the_first_build() {
        let units: Vec<Unit> = (0..400)
            .map(|i| unit(&format!("u{i}"), 800 + (i * 7919 % 400)))
            .collect();
        let right = simulate_build(&units, &[1.0, 1.0], &[1.0, 1.0], &[4, 4], 8);
        let wrong = simulate_build(&units, &[1.0, 1.0], &[3.0, 1.0], &[4, 4], 8);
        let bound = lower_bound(&units, &[1.0, 1.0], &[4, 4]);
        eprintln!(
            "calibration right: {right:.1} s, local 3x wrong: {wrong:.1} s, bound {bound:.1} s"
        );
        assert!(right <= bound * 1.05, "{right} vs {bound}");
        assert!(wrong <= bound * 1.15, "{wrong} vs {bound}");
    }

    /// The same mixes, arriving like `make -j` (as many in flight as there
    /// are slots): placement cannot look ahead, but must still beat the
    /// fastest node alone.
    #[test]
    fn builds_arriving_like_make_j_beat_the_fastest_node_alone() {
        for (speeds, slots) in [
            (vec![1.0, 10.0], vec![16, 2]),
            (vec![1.0, 1.0], vec![4, 4]),
            (vec![1.0, 2.0, 4.0], vec![2, 2, 2]),
            (vec![3.0, 1.0], vec![1, 8]),
        ] {
            let units: Vec<Unit> = (0..300)
                .map(|i| unit(&format!("u{i}"), 500 + (i * 7919 % 3000)))
                .chain([unit("giant", 60_000)])
                .collect();
            let jobs: usize = slots.iter().sum();
            let alone = simulate_build(&units, &speeds[..1], &speeds[..1], &slots[..1], slots[0]);
            let together = simulate_build(&units, &speeds, &speeds, &slots, jobs);
            let bound = lower_bound(&units, &speeds, &slots);
            eprintln!(
                "make -j{jobs} {speeds:?} {slots:?}: {together:.1} s together, \
                 {alone:.1} s alone, bound {bound:.1} s"
            );
            assert!(together <= alone * 1.001, "{together} vs {alone}");
        }
    }

    /// Second build: the units and their costs are known from the first
    /// one, so they start ahead from the most expensive and the build
    /// adopts them. The giant that make asks for last no longer finishes
    /// last.
    #[test]
    fn a_second_build_starts_known_units_ahead() {
        for (speeds, slots) in [
            (vec![1.0, 10.0], vec![16, 2]),
            (vec![1.0, 1.0], vec![4, 4]),
            (vec![1.0, 2.0, 4.0], vec![2, 2, 2]),
            (vec![3.0, 1.0], vec![1, 8]),
        ] {
            let units: Vec<Unit> = (0..300)
                .map(|i| unit(&format!("u{i}"), 500 + (i * 7919 % 3000)))
                .chain([unit("giant", 60_000)])
                .collect();
            let jobs: usize = slots.iter().sum();
            let first = simulate_full(&units, &speeds, &speeds, &slots, jobs, false);
            let second = simulate_full(&units, &speeds, &speeds, &slots, jobs, true);
            let bound = lower_bound(&units, &speeds, &slots);
            eprintln!(
                "make -j{jobs} {speeds:?} {slots:?}: first build {first:.1} s, \
                 second {second:.1} s, bound {bound:.1} s"
            );
            assert!(second <= bound * 1.02, "{second} vs bound {bound}");
            assert!(second <= first);
        }
    }

    #[test]
    fn speculative_units_are_adopted_or_cancelled() {
        let mut s = two_nodes();
        let giant = s.speculate(&unit("giant", 9000), 0.0).expect("ahead");
        assert!(!giant.adopted);
        // Already placed: not twice.
        assert!(s.speculate(&unit("giant", 9000), 0.0).is_none());
        let other = s.speculate(&unit("other", 1000), 0.0).expect("ahead");
        assert_eq!(s.unadopted(), vec![giant.ticket, other.ticket]);
        // The build asks for the giant: same ticket, no new compilation.
        let asked = s.assign(&unit("giant", 9000), 1.0, &[]).expect("asked");
        assert!(asked.adopted);
        assert_eq!(asked.ticket, giant.ticket);
        assert_eq!(asked.node, giant.node);
        assert_eq!(s.unadopted(), vec![other.ticket]);
        // Asking again is a new placement (e.g. compiled twice by the build).
        assert!(
            !s.assign(&unit("giant", 9000), 1.0, &[])
                .expect("again")
                .adopted
        );
        // At the end, what the build never asked for is cancelled.
        assert_eq!(s.cancel(other.ticket), None);
        assert!(s.unadopted().is_empty());
    }

    /// The cached end of each queue always equals replaying the queue,
    /// whatever happens in between.
    #[test]
    fn the_cached_queue_end_matches_a_full_replay() {
        let mut s = Scheduler::new(1000);
        for (i, (speed, slots)) in [(1.0, 3usize), (2.5, 2), (7.0, 1)].iter().enumerate() {
            s.add_node(&format!("n{i}"), *slots, i == 0);
            s.set_speed(&format!("n{i}"), *speed);
        }
        let mut state: u64 = 12345;
        let mut next = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let mut now = 0.0;
        let mut live: Vec<Ticket> = Vec::new();
        for step in 0..3000 {
            let size = 200 + next(5000);
            let key = format!("u{}", next(400));
            match next(8) {
                0 | 1 => live.extend(s.assign(&unit(&key, size), now, &[]).map(|a| a.ticket)),
                2 => live.extend(s.speculate(&unit(&key, size), now).map(|a| a.ticket)),
                3 => {
                    live.extend(s.ready(now).into_iter().map(|(t, _)| t));
                }
                4 | 5 if !live.is_empty() => {
                    let ticket = live.swap_remove(next(live.len() as u64) as usize);
                    if s.is_running(ticket) {
                        s.finished(ticket, now, seen(1.0));
                    }
                }
                6 if !live.is_empty() => {
                    let ticket = live.swap_remove(next(live.len() as u64) as usize);
                    s.cancel(ticket);
                }
                _ => {
                    for i in 0..3 {
                        live.extend(
                            s.duplicate_for(&format!("n{i}"), now)
                                .map(|(_, a)| a.ticket),
                        );
                    }
                }
            }
            if next(3) == 0 {
                now += next(100) as f64 / 10.0;
            }
            for (id, node) in &s.nodes {
                let cached = node.tail.borrow().clone();
                if let Some(Tail {
                    now: at,
                    mut free,
                    starts,
                }) = cached
                {
                    let mut replay = s.running_free(node, at);
                    let replay_starts: Vec<f64> = node
                        .waiting
                        .iter()
                        .map(|ticket| take(&mut replay, s.jobs[ticket].duration))
                        .collect();
                    assert_eq!(starts, replay_starts, "step {step}, node {id}");
                    // Slots are interchangeable: the same set of times.
                    free.sort_by(f64::total_cmp);
                    replay.sort_by(f64::total_cmp);
                    assert_eq!(free, replay, "step {step}, node {id}");
                }
                // The queue stays sorted, longest first.
                assert!(
                    node.waiting
                        .windows(2)
                        .all(|w| s.jobs[&w[0]].cost >= s.jobs[&w[1]].cost),
                    "step {step}"
                );
            }
            // The key indexes agree with the units.
            let indexed: usize = s.placed.values().map(Vec::len).sum();
            assert_eq!(indexed, s.jobs.len(), "step {step}");
            for (key, ticket) in &s.ahead {
                assert_eq!(&s.jobs[ticket].key, key);
            }
        }
    }

    /// No placement can finish before the most expensive unit on the
    /// fastest node, nor before all the work spread over all capacity.
    fn lower_bound(units: &[Unit], speeds: &[f64], slots: &[usize]) -> f64 {
        let cost = |u: &Unit| u.source_bytes as f64 / 1000.0;
        let fastest = speeds.iter().copied().fold(f64::INFINITY, f64::min);
        let biggest = units.iter().map(cost).fold(0.0, f64::max) * fastest;
        let capacity: f64 = speeds.iter().zip(slots).map(|(f, n)| *n as f64 / f).sum();
        let total: f64 = units.iter().map(cost).sum();
        biggest.max(total / capacity)
    }

    /// Event-driven simulation with all units arriving at once.
    fn simulate(units: &[Unit], speeds: &[f64], slots: &[usize]) -> f64 {
        simulate_build(units, speeds, speeds, slots, usize::MAX)
    }

    fn simulate_build(
        units: &[Unit],
        speeds: &[f64],
        calibrated: &[f64],
        slots: &[usize],
        jobs: usize,
    ) -> f64 {
        simulate_full(units, speeds, calibrated, slots, jobs, false)
    }

    /// Event-driven simulation of a build. The nodes really run at
    /// `speeds` (seconds per reference unit) while the scheduler starts
    /// from `calibrated`; a unit's real cost is its size / 1000 (the
    /// scheduler's first guess, which is right for these units). Like
    /// `make -j N`, at most `jobs` units are in flight: a new one arrives
    /// when one finishes. Returns when the last unit finishes.
    ///
    /// With `ahead`, it is a second build: the costs are known from the
    /// first one and every unit is placed ahead at the start
    /// ([`Scheduler::speculate`]); a unit that already finished is a cache
    /// hit when the build asks, and one in flight is adopted.
    fn simulate_full(
        units: &[Unit],
        speeds: &[f64],
        calibrated: &[f64],
        slots: &[usize],
        jobs: usize,
        ahead: bool,
    ) -> f64 {
        let mut s = Scheduler::new(1000);
        for (i, (speed, slots)) in calibrated.iter().zip(slots).enumerate() {
            s.add_node(&format!("n{i}"), *slots, i == 0);
            s.set_speed(&format!("n{i}"), *speed);
        }
        let speed_of = |node: &str| speeds[node[1..].parse::<usize>().expect("node")];
        let real_cost = |unit: &Unit| unit.source_bytes as f64 / 1000.0;
        // ticket → unit index; (finish, ticket) of what is compiling.
        let mut unit_of: HashMap<Ticket, usize> = HashMap::new();
        let mut running: Vec<(f64, Ticket)> = Vec::new();
        // Units the build is waiting for, and units already compiled.
        let mut awaited: std::collections::HashSet<usize> = Default::default();
        let mut done: std::collections::HashSet<usize> = Default::default();
        let mut arrived = 0;
        let mut now = 0.0;
        let mut end: f64 = 0.0;
        if ahead {
            for unit in units {
                s.costs.insert(unit.key.clone(), real_cost(unit));
            }
            let mut order: Vec<usize> = (0..units.len()).collect();
            order.sort_by(|a, b| real_cost(&units[*b]).total_cmp(&real_cost(&units[*a])));
            for index in order {
                let a = s.speculate(&units[index], now).expect("speculate");
                unit_of.insert(a.ticket, index);
                if s.is_running(a.ticket) {
                    let run = real_cost(&units[index]) * speed_of(&a.node);
                    running.push((now + run, a.ticket));
                }
            }
        }
        loop {
            while awaited.len() < jobs && arrived < units.len() {
                let index = arrived;
                arrived += 1;
                if done.contains(&index) {
                    continue; // a cache hit: no wait
                }
                awaited.insert(index);
                let a = s.assign(&units[index], now, &[]).expect("assign");
                if a.adopted {
                    continue; // already placed; its result will come
                }
                unit_of.insert(a.ticket, index);
                if s.is_running(a.ticket) {
                    let run = real_cost(&units[index]) * speed_of(&a.node);
                    running.push((now + run, a.ticket));
                }
            }
            for (ticket, node) in s.ready(now) {
                let run = real_cost(&units[unit_of[&ticket]]) * speed_of(&node);
                running.push((now + run, ticket));
            }
            for i in 0..speeds.len() {
                while let Some((original, copy)) = s.duplicate_for(&format!("n{i}"), now) {
                    let index = unit_of[&original];
                    unit_of.insert(copy.ticket, index);
                    let run = real_cost(&units[index]) * speed_of(&copy.node);
                    running.push((now + run, copy.ticket));
                }
            }
            running.sort_by(|a, b| b.0.total_cmp(&a.0));
            let Some((at, ticket)) = running.pop() else {
                break;
            };
            now = at;
            end = end.max(at);
            let index = unit_of[&ticket];
            let run = real_cost(&units[index]) * speed_of(s.node_of(ticket).expect("placed"));
            if let Some(twin) = s.finished(ticket, now, seen(run)) {
                running.retain(|(_, t)| *t != twin);
            }
            done.insert(index);
            awaited.remove(&index);
        }
        assert_eq!(arrived, units.len());
        assert_eq!(done.len(), units.len(), "every unit compiled once");
        assert!(s.jobs.is_empty(), "every unit finished");
        assert!(end > 0.0);
        end
    }

    #[test]
    fn what_was_learned_survives_a_restart() {
        let mut first = Scheduler::new(1000);
        first.add_node("here", 1, true);
        first.set_speed("here", 1.0);
        let unit = Unit {
            key: "big.c".to_owned(),
            source_bytes: 1000,
            transfer_bytes: 0,
        };
        let placed = first.assign(&unit, 0.0, &[]).expect("placed");
        // It took 5 s: five times the guess from its size.
        first.finished(
            placed.ticket,
            5.0,
            Observation {
                run_secs: 5.0,
                total_secs: 5.0,
            },
        );
        let learned = first.learned();
        assert_eq!(learned.costs, vec![("big.c".to_owned(), 5.0)]);
        assert_eq!(learned.speeds.len(), 1);

        let mut second = Scheduler::new(1000);
        second.remember(&learned);
        second.add_node("here", 1, true);
        second.set_speed("here", learned.speeds[0].1);
        let again = second.assign(&unit, 0.0, &[]).expect("placed again");
        assert!((again.cost - 5.0).abs() < 1e-9, "{}", again.cost);
        assert_eq!(second.learned().cost_per_byte, learned.cost_per_byte);
        // Nonsense from a damaged file is skipped.
        let mut third = Scheduler::new(1000);
        third.remember(&Learned {
            costs: vec![("x".to_owned(), f64::NAN), ("y".to_owned(), -1.0)],
            cost_per_byte: 0.0,
            speeds: Vec::new(),
            anchors: Vec::new(),
        });
        assert!(third.learned().costs.is_empty());
        assert_eq!(third.learned().cost_per_byte, 1.0 / 1000.0);
    }
}
