//! hwga, "here we go again": how often the [`zone!`](crate::zone) places run and how long they
//! take, in the build that is in use. Off until `jff msg hwga on` (or `JFF_HWGA=1` from the
//! start), a zone costs one atomic load then. The times are those of the CPU: work handed to
//! the GPU is not in them, waiting for it is. `hwga_frames.rs` and `render/hwga_gpu.rs` add what
//! no zone can tell.

use std::cell::{Cell, RefCell};
use std::ptr;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::{
    self, EventIterator, EventSource, Poll, PostAction, Readiness, Token, TokenFactory,
};

use crate::primitives::hwga_frames;
use crate::primitives::json::json_str;
use crate::primitives::json_read::Json;

/// Buckets for every doubling of the time, so a percentile is at most a quarter too high.
const STEPS: usize = 4;
/// Up to about a minute, longer times land in the last one.
const BUCKETS: usize = 36 * STEPS;

static ON: AtomicBool = AtomicBool::new(false);
static HEAD: AtomicPtr<Probe> = AtomicPtr::new(ptr::null_mut());
static BUDGET_NS: AtomicU64 = AtomicU64::new(16_666_667);
static SINCE: Mutex<Option<Instant>> = Mutex::new(None);

thread_local! {
    /// Time spent in the zones inside the one that is open on this thread.
    static INNER_NS: Cell<u64> = const { Cell::new(0) };
    /// How many zones are open on this thread.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// What ran on this thread since the last [`end_pass`].
    static PASS: RefCell<Pass> = const { RefCell::new(Pass::new()) };
}

/// Slow passes that are remembered, the slowest ones.
const KEPT: usize = 5;
/// Shares of a slow pass that are told.
const TOLD: usize = 4;

static SLOWEST: Mutex<Vec<SlowPass>> = Mutex::new(Vec::new());

/// The zones of one pass of the main loop.
struct Pass {
    /// When the loop woke up, see [`PassStart`].
    since: Option<Instant>,
    /// The time spent in zones.
    total_ns: u64,
    /// The time of each zone itself.
    zones: Vec<(&'static str, u64)>,
}

impl Pass {
    const fn new() -> Self {
        Self {
            since: None,
            total_ns: 0,
            zones: Vec::new(),
        }
    }

    fn add(&mut self, name: &'static str, self_ns: u64) {
        match self.zones.iter_mut().find(|zone| zone.0 == name) {
            Some(zone) => zone.1 += self_ns,
            None => self.zones.push((name, self_ns)),
        }
    }
}

/// A pass of the main loop that took half a frame or more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlowPass {
    /// Local time of its end.
    pub at: String,
    pub total: Duration,
    /// Where the time went, the zones that took the most themselves.
    pub zones: Vec<(&'static str, Duration)>,
}

impl std::fmt::Display for SlowPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        write!(f, "{:.1} ms:", ms(self.total))?;
        for (index, (name, time)) in self.zones.iter().enumerate() {
            let comma = if index == 0 { "" } else { "," };
            write!(f, "{comma} {name} {:.1}", ms(*time))?;
        }
        Ok(())
    }
}

/// The counters of one zone.
pub struct Probe {
    name: &'static str,
    calls: AtomicU64,
    total_ns: AtomicU64,
    self_ns: AtomicU64,
    max_ns: AtomicU64,
    slow: AtomicU64,
    times: [AtomicU64; BUCKETS],
    listed: AtomicBool,
    next: AtomicPtr<Probe>,
}

/// What a zone did since the counting started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    pub name: &'static str,
    pub calls: u64,
    pub total: Duration,
    /// Without the zones inside it.
    pub own: Duration,
    pub p50: Duration,
    pub p95: Duration,
    pub max: Duration,
    /// Calls that took longer than a frame of the fastest monitor.
    pub slow: u64,
}

impl Probe {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            calls: AtomicU64::new(0),
            total_ns: AtomicU64::new(0),
            self_ns: AtomicU64::new(0),
            max_ns: AtomicU64::new(0),
            slow: AtomicU64::new(0),
            times: [const { AtomicU64::new(0) }; BUCKETS],
            listed: AtomicBool::new(false),
            next: AtomicPtr::new(ptr::null_mut()),
        }
    }

    /// Measure until the guard is dropped. `None` while hwga is off.
    #[inline]
    pub fn enter(&'static self) -> Option<Guard> {
        if ON.load(Relaxed) {
            Some(Guard::new(self))
        } else {
            None
        }
    }

    /// Count a call that took `total_ns`, `self_ns` of it outside the zones in it.
    pub fn record(&'static self, total_ns: u64, self_ns: u64) {
        if !self.listed.load(Relaxed) {
            self.list();
        }
        self.calls.fetch_add(1, Relaxed);
        self.total_ns.fetch_add(total_ns, Relaxed);
        self.self_ns.fetch_add(self_ns, Relaxed);
        self.max_ns.fetch_max(total_ns, Relaxed);
        self.times[bucket(total_ns)].fetch_add(1, Relaxed);
        if total_ns > BUDGET_NS.load(Relaxed) {
            self.slow.fetch_add(1, Relaxed);
        }
    }

    pub fn stats(&self) -> Stats {
        self.stats_with(&[])
    }

    /// Its numbers together with those of `others`, zones of the same name in other places.
    fn stats_with(&self, others: &[&Probe]) -> Stats {
        let all = || std::iter::once(self).chain(others.iter().copied());
        let sum = |counter: fn(&Probe) -> &AtomicU64| -> u64 {
            all().map(|probe| counter(probe).load(Relaxed)).sum()
        };
        let times: Vec<u64> = (0..BUCKETS)
            .map(|i| all().map(|probe| probe.times[i].load(Relaxed)).sum())
            .collect();
        let max = all()
            .map(|probe| probe.max_ns.load(Relaxed))
            .max()
            .unwrap_or(0);
        let at = |share| Duration::from_nanos(percentile(&times, share).min(max));
        Stats {
            name: self.name,
            calls: sum(|probe| &probe.calls),
            total: Duration::from_nanos(sum(|probe| &probe.total_ns)),
            own: Duration::from_nanos(sum(|probe| &probe.self_ns)),
            p50: at(0.5),
            p95: at(0.95),
            max: Duration::from_nanos(max),
            slow: sum(|probe| &probe.slow),
        }
    }

    /// Add it to the list of zones that ran.
    #[cold]
    fn list(&'static self) {
        if self.listed.swap(true, AcqRel) {
            return;
        }
        let me = ptr::from_ref(self).cast_mut();
        let mut head = HEAD.load(Acquire);
        loop {
            self.next.store(head, Relaxed);
            match HEAD.compare_exchange_weak(head, me, Release, Acquire) {
                Ok(_) => return,
                Err(other) => head = other,
            }
        }
    }

    fn reset(&self) {
        for counter in [
            &self.calls,
            &self.total_ns,
            &self.self_ns,
            &self.max_ns,
            &self.slow,
        ] {
            counter.store(0, Relaxed);
        }
        for count in &self.times {
            count.store(0, Relaxed);
        }
    }
}

/// Counts its zone when it is dropped.
pub struct Guard {
    probe: &'static Probe,
    outer_inner_ns: u64,
    start: Instant,
    // The time of the zones inside is kept per thread.
    _same_thread: std::marker::PhantomData<*const ()>,
}

impl Guard {
    fn new(probe: &'static Probe) -> Self {
        Self {
            probe,
            outer_inner_ns: {
                DEPTH.set(DEPTH.get() + 1);
                INNER_NS.replace(0)
            },
            start: Instant::now(),
            _same_thread: std::marker::PhantomData,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let total = u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let inner = INNER_NS.replace(self.outer_inner_ns.saturating_add(total));
        let own = total.saturating_sub(inner);
        self.probe.record(total, own);
        if self.probe.name.starts_with("why: ") {
            hwga_frames::reason(self.probe.name);
        }
        DEPTH.set(DEPTH.get().saturating_sub(1));
        PASS.with_borrow_mut(|pass| {
            pass.add(self.probe.name, own);
            if DEPTH.get() == 0 {
                pass.total_ns += total;
            }
        });
    }
}

fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// The main loop went round once. Gives the pass back when it took half a frame or more.
pub fn end_pass() -> Option<SlowPass> {
    if !ON.load(Relaxed) {
        return None;
    }
    static WHOLE: Probe = Probe::new("whole loop pass");
    static OUTSIDE: Probe = Probe::new("outside any zone");
    let (total_ns, mut zones) = PASS.with_borrow_mut(|pass| {
        let in_zones = std::mem::take(&mut pass.total_ns);
        let total_ns = match pass.since.take() {
            Some(since) => {
                let total = u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX);
                let outside = total.saturating_sub(in_zones);
                WHOLE.record(total, 0);
                OUTSIDE.record(outside, outside);
                pass.add(OUTSIDE.name, outside);
                total
            }
            None => in_zones,
        };
        if total_ns < nanos(hwga_frames::NOTED) {
            // Kept empty instead of dropped: the next pass has about the same zones.
            pass.zones.clear();
            return (0, Vec::new());
        }
        (total_ns, std::mem::take(&mut pass.zones))
    });
    if total_ns == 0 {
        return None;
    }
    zones.sort_by_key(|zone| std::cmp::Reverse(zone.1));
    let total = Duration::from_nanos(total_ns);
    let zones: Vec<_> = zones
        .into_iter()
        .take(TOLD)
        .map(|(name, ns)| (name, Duration::from_nanos(ns)))
        .collect();
    hwga_frames::pass(total, zones.clone());
    if total_ns < BUDGET_NS.load(Relaxed) / 2 {
        return None;
    }
    let slow = SlowPass {
        at: chrono::Local::now().format("%H:%M:%S").to_string(),
        total,
        zones,
    };
    let mut slowest = SLOWEST.lock().unwrap_or_else(|e| e.into_inner());
    slowest.push(slow.clone());
    slowest.sort_by_key(|slow| std::cmp::Reverse(slow.total));
    slowest.truncate(KEPT);
    Some(slow)
}

/// Notes when the main loop wakes up, so a pass also counts what runs in no zone. It is a
/// source of the loop only while hwga is on.
pub struct PassStart;

impl EventSource for PassStart {
    type Event = ();
    type Metadata = ();
    type Ret = ();
    type Error = std::convert::Infallible;

    const NEEDS_EXTRA_LIFECYCLE_EVENTS: bool = true;

    fn before_handle_events(&mut self, _: EventIterator<'_>) {
        PASS.with_borrow_mut(|pass| pass.since = Some(Instant::now()));
    }

    fn process_events<F>(&mut self, _: Readiness, _: Token, _: F) -> Result<PostAction, Self::Error>
    where
        F: FnMut((), &mut ()),
    {
        Ok(PostAction::Continue)
    }

    fn register(&mut self, _: &mut Poll, _: &mut TokenFactory) -> calloop::Result<()> {
        Ok(())
    }

    fn reregister(&mut self, _: &mut Poll, _: &mut TokenFactory) -> calloop::Result<()> {
        Ok(())
    }

    fn unregister(&mut self, _: &mut Poll) -> calloop::Result<()> {
        Ok(())
    }
}

/// The slowest passes of the main loop since the counting started.
pub fn slowest() -> Vec<SlowPass> {
    SLOWEST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn bucket(ns: u64) -> usize {
    let ns = ns.max(STEPS as u64);
    let doubling = ns.ilog2() as usize;
    let step = (ns >> (doubling - STEPS.ilog2() as usize)) as usize - STEPS;
    ((doubling - STEPS.ilog2() as usize) * STEPS + step).min(BUCKETS - 1)
}

/// The longest time that lands in `bucket`.
fn bucket_end(bucket: usize) -> u64 {
    ((STEPS + bucket % STEPS + 1) as u64) << (bucket / STEPS)
}

fn percentile(times: &[u64], share: f64) -> u64 {
    let calls: u64 = times.iter().sum();
    let wanted = (calls as f64 * share).ceil().max(1.0) as u64;
    let mut seen = 0;
    for (index, count) in times.iter().enumerate() {
        seen += count;
        if seen >= wanted {
            // The last bucket has no end, the caller keeps it under the longest call.
            return if index == BUCKETS - 1 {
                u64::MAX
            } else {
                bucket_end(index)
            };
        }
    }
    0
}

fn probes() -> impl Iterator<Item = &'static Probe> {
    let mut at = HEAD.load(Acquire);
    std::iter::from_fn(move || {
        // SAFETY: only `&'static` probes are put in the list, and none is ever taken out.
        let probe: &'static Probe = unsafe { at.as_ref() }?;
        at = probe.next.load(Acquire);
        Some(probe)
    })
}

pub fn is_on() -> bool {
    ON.load(Relaxed)
}

/// Start counting from zero, or stop and keep what was counted.
pub fn set_on(on: bool) {
    if on {
        reset();
    }
    ON.store(on, Relaxed);
}

/// Count from zero.
pub fn reset() {
    probes().for_each(Probe::reset);
    SLOWEST.lock().unwrap_or_else(|e| e.into_inner()).clear();
    PASS.with_borrow_mut(|pass| *pass = Pass::new());
    hwga_frames::reset();
    *SINCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

/// Calls longer than this are counted as slow: the time between two frames.
pub fn set_budget(frame: Duration) {
    BUDGET_NS.store(frame.as_nanos().max(1) as u64, Relaxed);
}

/// How often the zone `name` ran since the counting started.
pub fn calls(name: &str) -> u64 {
    probes()
        .filter(|probe| probe.name == name)
        .map(|probe| probe.calls.load(Relaxed))
        .sum()
}

/// Every zone that ran, those that took the most time themselves first.
pub fn snapshot() -> Vec<Stats> {
    let mut named: Vec<Vec<&Probe>> = Vec::new();
    for probe in probes().filter(|probe| probe.calls.load(Relaxed) > 0) {
        match named.iter_mut().find(|same| same[0].name == probe.name) {
            Some(same) => same.push(probe),
            None => named.push(vec![probe]),
        }
    }
    let mut all: Vec<Stats> = named
        .iter()
        .map(|same| same[0].stats_with(&same[1..]))
        .collect();
    all.sort_by(|a, b| b.own.cmp(&a.own).then(a.name.cmp(b.name)));
    all
}

/// The reply of `jff msg hwga`.
pub fn to_json(zones: &[Stats], slowest: &[SlowPass]) -> String {
    let us = |time: Duration| format!("{:.1}", time.as_nanos() as f64 / 1000.0);
    let since = *SINCE.lock().unwrap_or_else(|e| e.into_inner());
    let zones: Vec<String> = zones
        .iter()
        .map(|zone| {
            format!(
                "{{\"name\":{},\"calls\":{},\"total_us\":{},\"self_us\":{},\"p50_us\":{},\"p95_us\":{},\"max_us\":{},\"slow\":{}}}",
                json_str(zone.name),
                zone.calls,
                us(zone.total),
                us(zone.own),
                us(zone.p50),
                us(zone.p95),
                us(zone.max),
                zone.slow,
            )
        })
        .collect();
    let slowest: Vec<String> = slowest
        .iter()
        .map(|slow| {
            let zones: Vec<String> = slow
                .zones
                .iter()
                .map(|(name, time)| {
                    format!("{{\"name\":{},\"self_us\":{}}}", json_str(name), us(*time))
                })
                .collect();
            format!(
                "{{\"at\":{},\"total_us\":{},\"zones\":[{}]}}",
                json_str(&slow.at),
                us(slow.total),
                zones.join(",")
            )
        })
        .collect();
    format!(
        "{{\"ok\":true,\"on\":{},\"seconds\":{},\"frame_us\":{},\"zones\":[{}],\"slowest\":[{}],{}}}\n",
        is_on(),
        since.map_or(0, |since| since.elapsed().as_secs()),
        us(Duration::from_nanos(BUDGET_NS.load(Relaxed))),
        zones.join(","),
        slowest.join(","),
        hwga_frames::json_fields()
    )
}

/// [`to_json`] as a table for a terminal. `None` when `reply` is something else, an error.
pub fn table(reply: &str) -> Option<String> {
    let reply = crate::primitives::json_read::parse(reply.trim())?;
    let zones = reply.get("zones")?.as_array()?;
    let number = |from: &Json, key: &str| match from.get(key) {
        Some(Json::Num(n)) => *n,
        _ => 0.0,
    };
    let on = reply.get("on") == Some(&Json::Bool(true));
    if zones.is_empty() {
        return Some(if on {
            "hwga is on, nothing ran yet\n".to_string()
        } else {
            "hwga is off, `jff msg hwga on` starts it\n".to_string()
        });
    }
    let mut out = format!(
        "hwga is {}, {} s since it started. Slow: longer than a frame ({}).\n\n{:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6}  zone\n",
        if on { "on" } else { "off" },
        number(&reply, "seconds"),
        short(number(&reply, "frame_us")),
        "calls", "self", "total", "p50", "p95", "max", "slow"
    );
    // Times that are not the CPU's come after the zones, without a share of their own.
    let mut apart = Vec::new();
    for zone in zones {
        let name = zone.get("name")?.as_str()?;
        let other = name.starts_with("gpu: ") || name.starts_with("delay: ");
        let own = if other {
            "-".to_string()
        } else {
            short(number(zone, "self_us"))
        };
        let row = format!(
            "{:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6}  {}\n",
            number(zone, "calls"),
            own,
            short(number(zone, "total_us")),
            short(number(zone, "p50_us")),
            short(number(zone, "p95_us")),
            short(number(zone, "max_us")),
            number(zone, "slow"),
            name,
        );
        if other {
            apart.push(row);
        } else {
            out.push_str(&row);
        }
    }
    if !apart.is_empty() {
        out.push('\n');
        out.extend(apart);
    }
    let slowest = reply.get("slowest").and_then(Json::as_array).unwrap_or(&[]);
    if !slowest.is_empty() {
        out.push_str("\nSlowest passes of the main loop:\n");
    }
    for slow in slowest {
        let zones: Vec<String> = slow
            .get("zones")?
            .as_array()?
            .iter()
            .filter_map(|zone| {
                let name = zone.get("name")?.as_str()?;
                Some(format!("{name} {}", short(number(zone, "self_us"))))
            })
            .collect();
        out.push_str(&format!(
            "{}  {:>9}  {}\n",
            slow.get("at")?.as_str()?,
            short(number(slow, "total_us")),
            zones.join(", ")
        ));
    }
    out.push_str(&hwga_frames::table(&reply));
    Some(out)
}

/// Microseconds in the unit that fits.
fn short(us: f64) -> String {
    if us < 1000.0 {
        format!("{us:.1} µs")
    } else if us < 1_000_000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{:.2} s", us / 1_000_000.0)
    }
}
