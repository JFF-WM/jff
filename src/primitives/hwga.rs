//! hwga, "here we go again": how often the [`zone!`](crate::zone) places run and how long they
//! take, in the build that is in use. Off until `jff msg hwga on` (or `JFF_HWGA=1` from the
//! start), a zone costs one atomic load then. The times are those of the CPU: work handed to
//! the GPU is not in them, waiting for it is.

use std::cell::Cell;
use std::ptr;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
        let times: Vec<u64> = self.times.iter().map(|n| n.load(Relaxed)).collect();
        let max = self.max_ns.load(Relaxed);
        let at = |share| Duration::from_nanos(percentile(&times, share).min(max));
        Stats {
            name: self.name,
            calls: self.calls.load(Relaxed),
            total: Duration::from_nanos(self.total_ns.load(Relaxed)),
            own: Duration::from_nanos(self.self_ns.load(Relaxed)),
            p50: at(0.5),
            p95: at(0.95),
            max: Duration::from_nanos(max),
            slow: self.slow.load(Relaxed),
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
            outer_inner_ns: INNER_NS.replace(0),
            start: Instant::now(),
            _same_thread: std::marker::PhantomData,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let total = u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let inner = INNER_NS.replace(self.outer_inner_ns.saturating_add(total));
        self.probe.record(total, total.saturating_sub(inner));
    }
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
    let mut all: Vec<Stats> = probes()
        .map(Probe::stats)
        .filter(|stats| stats.calls > 0)
        .collect();
    all.sort_by(|a, b| b.own.cmp(&a.own).then(a.name.cmp(b.name)));
    all
}

/// The reply of `jff msg hwga`.
pub fn to_json(zones: &[Stats]) -> String {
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
    format!(
        "{{\"ok\":true,\"on\":{},\"seconds\":{},\"frame_us\":{},\"zones\":[{}]}}\n",
        is_on(),
        since.map_or(0, |since| since.elapsed().as_secs()),
        us(Duration::from_nanos(BUDGET_NS.load(Relaxed))),
        zones.join(",")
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
    for zone in zones {
        out.push_str(&format!(
            "{:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6}  {}\n",
            number(zone, "calls"),
            short(number(zone, "self_us")),
            short(number(zone, "total_us")),
            short(number(zone, "p50_us")),
            short(number(zone, "p95_us")),
            short(number(zone, "max_us")),
            number(zone, "slow"),
            zone.get("name")?.as_str()?,
        ));
    }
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
