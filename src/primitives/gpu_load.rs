//! How busy the GPU is, for the stats overlay.
//!
//! Pure code. The kernel tells two things. Every open DRM file has an `fdinfo` with the engine
//! time and the memory of that client (the drm-usage-stats format, amdgpu and i915 and xe write
//! it), and amdgpu also has `gpu_busy_percent` for the whole GPU. [`parse_fdinfo`] reads the
//! first, [`group`] puts the clients of one GPU together, and a [`Sampler`] turns two readings
//! into the share of the time each engine of the GPU was kept busy by jff.
//!
//! The engine time is a counter that only grows, in nanoseconds, so a share is the difference of
//! two readings over the time between them. Mesa draws through a file of its own, not the one jff
//! opened the card with, which is why every file of the process is looked at and not just one.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

/// How far back the oldest reading a share is worked out against may be.
pub const SPAN: Duration = Duration::from_secs(2);

/// What one DRM file says about its client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Client {
    /// `drm-client-id`. A file that was duplicated has the same one, so it is counted once.
    pub id: u64,
    pub driver: String,
    /// The PCI address of the GPU, empty for a driver that has none.
    pub pdev: String,
    /// `drm-engine-<name>`, in nanoseconds. A name that is listed more than once adds up.
    pub engines: BTreeMap<String, u64>,
    /// `drm-resident-<region>`, or the older `drm-memory-<region>` amdgpu writes, in KiB.
    pub memory: BTreeMap<String, u64>,
}

/// The number at the start of a value such as `1234 ns` or `512 KiB`, and what follows it.
fn number(value: &str) -> Option<(u64, &str)> {
    let mut parts = value.split_whitespace();
    let n = parts.next()?.parse().ok()?;
    Some((n, parts.next().unwrap_or("")))
}

/// A memory figure in KiB: a bare number is bytes.
fn kib(value: &str) -> Option<u64> {
    let (n, unit) = number(value)?;
    match unit {
        "KiB" => Some(n),
        "MiB" => n.checked_mul(1024),
        "GiB" => n.checked_mul(1024 * 1024),
        "" => Some(n / 1024),
        _ => None,
    }
}

/// The client in the text of an `fdinfo`. `None` for a file that is not a DRM client.
pub fn parse_fdinfo(text: &str) -> Option<Client> {
    let mut id = None;
    let mut driver = None;
    let mut pdev = String::new();
    let mut engines: BTreeMap<String, u64> = BTreeMap::new();
    let mut resident = BTreeMap::new();
    let mut legacy = BTreeMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "drm-driver" => driver = Some(value.to_owned()),
            "drm-pdev" => pdev = value.to_owned(),
            "drm-client-id" => id = value.parse().ok(),
            _ => {
                if let Some(name) = key.strip_prefix("drm-engine-") {
                    // `drm-engine-capacity-<name>` is how many units the engine has, not time
                    if name.starts_with("capacity-") {
                        continue;
                    }
                    if let Some((ns, "ns")) = number(value) {
                        *engines.entry(name.to_owned()).or_default() += ns;
                    }
                } else if let Some(region) = key.strip_prefix("drm-resident-") {
                    if let Some(size) = kib(value) {
                        resident.insert(region.to_owned(), size);
                    }
                } else if let Some(region) = key.strip_prefix("drm-memory-") {
                    if let Some(size) = kib(value) {
                        legacy.insert(region.to_owned(), size);
                    }
                }
            }
        }
    }
    // the legacy key is the same figure under the old name: only used where there is no other
    for (region, size) in legacy {
        resident.entry(region).or_insert(size);
    }
    Some(Client {
        id: id?,
        driver: driver?,
        pdev,
        engines,
        memory: resident,
    })
}

/// What the clients of one GPU have used together, at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub pdev: String,
    pub driver: String,
    /// Engine time of all its clients so far, in nanoseconds.
    pub engines: BTreeMap<String, u64>,
    /// Memory they hold now, in KiB.
    pub memory: BTreeMap<String, u64>,
    /// `gpu_busy_percent` of the whole GPU, when the driver has it.
    pub busy: Option<u8>,
}

/// The clients of the process, grouped by the GPU they are on. `busy` is the whole-GPU figure
/// of each PCI address. A client seen through two files counts once.
pub fn group(clients: Vec<Client>, busy: &BTreeMap<String, u8>) -> Vec<Device> {
    let mut seen = Vec::new();
    let mut devices: BTreeMap<(String, String), Device> = BTreeMap::new();
    for client in clients {
        if seen.contains(&(client.pdev.clone(), client.id)) {
            continue;
        }
        seen.push((client.pdev.clone(), client.id));
        let device = devices
            .entry((client.pdev.clone(), client.driver.clone()))
            .or_insert_with(|| Device {
                pdev: client.pdev.clone(),
                driver: client.driver.clone(),
                engines: BTreeMap::new(),
                memory: BTreeMap::new(),
                busy: busy.get(&client.pdev).copied(),
            });
        for (name, ns) in client.engines {
            *device.engines.entry(name).or_default() += ns;
        }
        for (region, size) in client.memory {
            *device.memory.entry(region).or_default() += size;
        }
    }
    devices.into_values().collect()
}

/// What the overlay shows of one GPU.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuLoad {
    pub pdev: String,
    pub driver: String,
    /// The whole GPU, in percent.
    pub busy: Option<u8>,
    /// The share of the time jff kept each engine busy, 1.0 being all of it. `None` until there
    /// are two readings to tell it by.
    pub engines: Option<Vec<(String, f64)>>,
    /// What jff holds, per memory region, in KiB.
    pub memory: Vec<(String, u64)>,
}

/// The readings of the last [`SPAN`], newest last.
#[derive(Default)]
pub struct Sampler {
    readings: VecDeque<(Duration, Vec<Device>)>,
}

impl Sampler {
    pub fn clear(&mut self) {
        self.readings.clear();
    }

    /// A reading `devices` taken at `at` (CLOCK_MONOTONIC), and what it says now. The shares are
    /// against the oldest reading that is not older than [`SPAN`], or the one just before it.
    pub fn push(&mut self, at: Duration, devices: Vec<Device>) -> Vec<GpuLoad> {
        // a clock that went back means these readings are not comparable
        if self.readings.back().is_some_and(|(last, _)| *last > at) {
            self.readings.clear();
        }
        self.readings.push_back((at, devices));
        let from = at.saturating_sub(SPAN);
        while self.readings.len() > 2 && self.readings[1].0 <= from {
            self.readings.pop_front();
        }
        let (then, before) = &self.readings[0];
        let elapsed = at.saturating_sub(*then).as_nanos() as f64;
        let (_, now) = &self.readings[self.readings.len() - 1];
        now.iter()
            .map(|device| {
                let engines = (elapsed > 0.0).then(|| {
                    let earlier = before.iter().find(|d| d.pdev == device.pdev);
                    device
                        .engines
                        .iter()
                        .map(|(name, ns)| {
                            let was = earlier
                                .and_then(|d| d.engines.get(name))
                                .copied()
                                .unwrap_or(0);
                            (name.clone(), ns.saturating_sub(was) as f64 / elapsed)
                        })
                        .collect()
                });
                GpuLoad {
                    pdev: device.pdev.clone(),
                    driver: device.driver.clone(),
                    busy: device.busy,
                    engines,
                    memory: device.memory.iter().map(|(r, s)| (r.clone(), *s)).collect(),
                }
            })
            .collect()
    }
}
