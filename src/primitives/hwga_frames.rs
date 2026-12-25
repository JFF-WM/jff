//! What `jff msg hwga` tells besides the zones: frames that reached the screen late, the time
//! from input to the screen, what each app costs, and the last seconds. Everything here runs on
//! the main thread and only while hwga is on, the callers look first.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::primitives::hwga::{is_on, Probe};
use crate::primitives::json::json_str;
use crate::primitives::json_read::Json;

/// How far back `jff msg hwga last` goes, and how many moments it holds at most.
const LAST: Duration = Duration::from_secs(10);
const MOST: usize = 4096;
/// A pass of the main loop this long is worth remembering.
pub const NOTED: Duration = Duration::from_millis(1);
/// Late frames that are told one by one.
const TOLD: usize = 8;
/// Input that no frame followed within this time changed nothing on screen.
const FOLLOWS: Duration = Duration::from_millis(100);

static INPUT_TO_JFF: Probe = Probe::new("delay: input to jff");
static INPUT_TO_SCREEN: Probe = Probe::new("delay: input to the next frame shown");

thread_local! {
    static WATCH: RefCell<Watch> = const { RefCell::new(Watch::new()) };
}

/// The zones that took the most time, with that time.
pub type Shares = Vec<(&'static str, Duration)>;

#[derive(Default)]
struct Monitor {
    name: String,
    refresh: Duration,
    frames: u64,
    late: u64,
    /// Refreshes that went by without the frame that was meant for them.
    missed: u64,
    worst: Duration,
    waiting: Option<Waiting>,
    /// When its last frame went to the display.
    queued: Option<Instant>,
    /// Frames without anything new of the window in use, right after ones that had it.
    repeated: u64,
    /// Frames of that window that a newer one replaced before they were shown.
    replaced: u64,
}

/// A frame on its way to the screen. Times are on the monotonic clock.
struct Waiting {
    queued: Instant,
    due: Duration,
    input: Option<Duration>,
}

struct App {
    name: String,
    commits: u64,
    time: Duration,
    /// Bytes of pictures in shared memory, which have to be copied to the GPU.
    copied: u64,
}

struct Moment {
    at: Instant,
    what: What,
}

enum What {
    Pass(Duration, Shares),
    Repeat(String),
    Late {
        monitor: String,
        by: Duration,
        why: String,
    },
}

struct Watch {
    monitors: Vec<Monitor>,
    apps: Vec<App>,
    last: VecDeque<Moment>,
    late: VecDeque<(String, String)>,
    /// The first input no frame has followed yet.
    input: Option<Duration>,
    /// New pictures of the window in use since the last frame, and when the newest one came.
    pictures: u64,
    picture_at: Option<Instant>,
    /// The reasons a frame was asked for since the last one.
    reasons: Vec<&'static str>,
}

impl Watch {
    const fn new() -> Self {
        Self {
            monitors: Vec::new(),
            apps: Vec::new(),
            last: VecDeque::new(),
            late: VecDeque::new(),
            input: None,
            pictures: 0,
            picture_at: None,
            reasons: Vec::new(),
        }
    }

    fn note(&mut self, at: Instant, what: What) {
        while self.last.len() >= MOST
            || self
                .last
                .front()
                .is_some_and(|moment| at.saturating_duration_since(moment.at) > LAST)
        {
            self.last.pop_front();
        }
        self.last.push_back(Moment { at, what });
    }

    fn monitor(&mut self, name: &str) -> &mut Monitor {
        let at = match self.monitors.iter().position(|m| m.name == name) {
            Some(at) => at,
            None => {
                self.monitors.push(Monitor {
                    name: name.to_owned(),
                    ..Monitor::default()
                });
                self.monitors.len() - 1
            }
        };
        &mut self.monitors[at]
    }

    /// A frame of the monitor with the window in use goes out: say so when it holds nothing new
    /// of a window that keeps drawing, because it takes the place of the window's next frame.
    fn count_pictures(&mut self, monitor: &str) {
        let pictures = std::mem::take(&mut self.pictures);
        let reasons = std::mem::take(&mut self.reasons);
        self.monitor(monitor).replaced += pictures.saturating_sub(1);
        let draws = self
            .picture_at
            .is_some_and(|at| at.elapsed() < Duration::from_millis(50));
        if pictures > 0 || !draws {
            return;
        }
        self.monitor(monitor).repeated += 1;
        let what = format!(
            "{monitor} frame without a new one of the window: {}",
            reasons.join(", ")
        );
        self.tell(what.clone());
        self.note(Instant::now(), What::Repeat(what));
    }

    fn tell(&mut self, what: String) {
        if self.late.len() >= TOLD {
            self.late.pop_front();
        }
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        self.late.push_back((at, what));
    }

    /// The longest pass since `since`, when it can be what held a frame up.
    fn blame(&self, since: Instant, refresh: Duration) -> String {
        let longest = self
            .last
            .iter()
            .filter(|moment| moment.at >= since)
            .filter_map(|moment| match &moment.what {
                What::Pass(total, zones) => Some((total, zones)),
                What::Late { .. } | What::Repeat(_) => None,
            })
            .max_by_key(|(total, _)| **total);
        match longest {
            Some((total, zones)) if *total * 3 >= refresh => {
                format!("a pass of {}: {}", ms(*total), shares(zones))
            }
            _ => "jff was quick: the GPU, the driver or the start of the frame".to_string(),
        }
    }
}

/// Forget everything.
pub fn reset() {
    WATCH.with_borrow_mut(|watch| *watch = Watch::new());
}

/// The window in use has a new picture.
pub fn picture() {
    WATCH.with_borrow_mut(|watch| {
        watch.pictures += 1;
        watch.picture_at = Some(Instant::now());
    });
}

/// A zone that says why a frame was asked for ran.
pub fn reason(name: &'static str) {
    WATCH.with_borrow_mut(|watch| {
        if !watch.reasons.contains(&name) {
            watch.reasons.push(name);
        }
    });
}

/// A pass of the main loop ended.
pub fn pass(total: Duration, zones: Shares) {
    WATCH.with_borrow_mut(|watch| watch.note(Instant::now(), What::Pass(total, zones)));
}

/// An input event of `event` (monotonic) arrived at `now`.
pub fn input(event: Duration, now: Duration) {
    let took = now.saturating_sub(event);
    INPUT_TO_JFF.record(nanos(took), 0);
    WATCH.with_borrow_mut(|watch| {
        if watch
            .input
            .is_none_or(|first| now.saturating_sub(first) > FOLLOWS)
        {
            watch.input = Some(event);
        }
    });
}

/// A frame for `monitor` went to the display at `now` and is due on screen at `due`.
/// `shows_input` when the pointer or the keyboard is on that monitor.
pub fn frame_queued(
    monitor: &str,
    now: Duration,
    due: Duration,
    refresh: Duration,
    shows_input: bool,
) {
    WATCH.with_borrow_mut(|watch| {
        let input = if shows_input {
            watch
                .input
                .take()
                .filter(|first| now.saturating_sub(*first) <= FOLLOWS)
        } else {
            None
        };
        if shows_input {
            watch.count_pictures(monitor);
        }
        let monitor = watch.monitor(monitor);
        monitor.refresh = refresh;
        let queued = Instant::now();
        monitor.queued = Some(queued);
        monitor.waiting = Some(Waiting { queued, due, input });
    });
}

/// The frame of `monitor` reached the screen at `shown`.
pub fn frame_shown(monitor: &str, shown: Duration) {
    WATCH.with_borrow_mut(|watch| {
        let on = watch.monitor(monitor);
        let Some(frame) = on.waiting.take() else {
            return;
        };
        let refresh = on.refresh;
        on.frames += 1;
        if let Some(input) = frame.input {
            INPUT_TO_SCREEN.record(nanos(shown.saturating_sub(input)), 0);
        }
        let by = shown.saturating_sub(frame.due);
        if refresh.is_zero() || by <= refresh / 2 {
            return;
        }
        on.late += 1;
        on.missed += (by.as_secs_f64() / refresh.as_secs_f64()).round().max(1.0) as u64;
        on.worst = on.worst.max(by);
        let since = frame.queued.checked_sub(refresh).unwrap_or(frame.queued);
        let mut why = watch.blame(since, refresh);
        // The driver may do one monitor after the other.
        for other in watch.monitors.iter().filter(|other| other.name != monitor) {
            if other.queued.is_some_and(|at| at >= since) {
                why.push_str(&format!(", {} got a frame at that time", other.name));
            }
        }
        watch.tell(format!("{monitor} {} late, {why}", ms(by)));
        let late = What::Late {
            monitor: monitor.to_owned(),
            by,
            why,
        };
        watch.note(Instant::now(), late);
    });
}

/// `app` had new content taken in, which took `time`.
pub fn app(name: &str, time: Duration, copied: u64) {
    WATCH.with_borrow_mut(|watch| {
        let at = match watch.apps.iter().position(|app| app.name == name) {
            Some(at) => at,
            None => {
                watch.apps.push(App {
                    name: name.to_owned(),
                    commits: 0,
                    time: Duration::ZERO,
                    copied: 0,
                });
                watch.apps.len() - 1
            }
        };
        let app = &mut watch.apps[at];
        app.commits += 1;
        app.time += time;
        app.copied += copied;
    });
}

fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

fn ms(time: Duration) -> String {
    format!("{:.1} ms", time.as_secs_f64() * 1000.0)
}

fn shares(zones: &Shares) -> String {
    let all: Vec<String> = zones
        .iter()
        .map(|(name, time)| format!("{name} {:.1}", time.as_secs_f64() * 1000.0))
        .collect();
    all.join(", ")
}

/// The fields this adds to the reply of `jff msg hwga`.
pub fn json_fields() -> String {
    let us = |time: Duration| format!("{:.1}", time.as_nanos() as f64 / 1000.0);
    WATCH.with_borrow_mut(|watch| {
        watch
            .apps
            .sort_by_key(|app| std::cmp::Reverse((app.time, app.commits)));
        let monitors: Vec<String> = watch
            .monitors
            .iter()
            .map(|m| {
                format!(
                    "{{\"name\":{},\"refresh_us\":{},\"frames\":{},\"late\":{},\"missed\":{},\"worst_us\":{},\"repeated\":{},\"replaced\":{}}}",
                    json_str(&m.name), us(m.refresh), m.frames, m.late, m.missed, us(m.worst), m.repeated, m.replaced,
                )
            })
            .collect();
        let apps: Vec<String> = watch
            .apps
            .iter()
            .map(|app| {
                format!(
                    "{{\"name\":{},\"commits\":{},\"total_us\":{},\"copied_bytes\":{}}}",
                    json_str(&app.name), app.commits, us(app.time), app.copied,
                )
            })
            .collect();
        let late: Vec<String> = watch
            .late
            .iter()
            .map(|(at, what)| format!("{{\"at\":{},\"what\":{}}}", json_str(at), json_str(what)))
            .collect();
        format!(
            "\"monitors\":[{}],\"late\":[{}],\"apps\":[{}]",
            monitors.join(","),
            late.join(","),
            apps.join(",")
        )
    })
}

/// The reply of `jff msg hwga last`: what stood out in the last seconds, oldest first.
pub fn last_json() -> String {
    let now = Instant::now();
    let moments: Vec<String> = WATCH.with_borrow(|watch| {
        watch
            .last
            .iter()
            .filter(|moment| now.saturating_duration_since(moment.at) <= LAST)
            .map(|moment| {
                let what = match &moment.what {
                    What::Pass(total, zones) => format!("pass {}: {}", ms(*total), shares(zones)),
                    What::Repeat(what) => what.clone(),
                    What::Late { monitor, by, why } => {
                        format!("LATE FRAME on {monitor}, {}: {why}", ms(*by))
                    }
                };
                format!(
                    "{{\"ago_ms\":{:.1},\"what\":{}}}",
                    now.saturating_duration_since(moment.at).as_secs_f64() * 1000.0,
                    json_str(&what)
                )
            })
            .collect()
    });
    format!(
        "{{\"ok\":true,\"on\":{},\"last\":[{}]}}\n",
        is_on(),
        moments.join(",")
    )
}

/// The part of the table for [`json_fields`].
pub fn table(reply: &Json) -> String {
    let list = |key: &str| reply.get(key).and_then(Json::as_array).unwrap_or(&[]);
    let number = |from: &Json, key: &str| match from.get(key) {
        Some(Json::Num(n)) => *n,
        _ => 0.0,
    };
    let text = |from: &Json, key: &str| -> String {
        let text = from.get(key).and_then(Json::as_str);
        text.unwrap_or_default().to_owned()
    };
    let mut out = String::new();
    if !list("monitors").is_empty() {
        out.push_str(&format!(
            "\n{:>9} {:>9} {:>9} {:>9} {:>9} {:>9}  monitor\n",
            "frames", "late", "missed", "worst", "repeated", "replaced"
        ));
    }
    for m in list("monitors") {
        out.push_str(&format!(
            "{:>9} {:>9} {:>9} {:>6.1} ms {:>9} {:>9}  {}\n",
            number(m, "frames"),
            number(m, "late"),
            number(m, "missed"),
            number(m, "worst_us") / 1000.0,
            number(m, "repeated"),
            number(m, "replaced"),
            text(m, "name"),
        ));
    }
    if !list("late").is_empty() {
        out.push_str("\nLast late and repeated frames:\n");
    }
    for late in list("late") {
        out.push_str(&format!("{}  {}\n", text(late, "at"), text(late, "what")));
    }
    if !list("apps").is_empty() {
        out.push_str(&format!(
            "\n{:>9} {:>9} {:>9}  app\n",
            "commits", "time", "copied"
        ));
    }
    for app in list("apps") {
        out.push_str(&format!(
            "{:>9} {:>6.1} ms {:>6.0} MB  {}\n",
            number(app, "commits"),
            number(app, "total_us") / 1000.0,
            number(app, "copied_bytes") / 1_048_576.0,
            text(app, "name"),
        ));
    }
    out
}

/// [`last_json`] for a terminal.
pub fn last_table(reply: &str) -> Option<String> {
    let reply = crate::primitives::json_read::parse(reply.trim())?;
    let last = reply.get("last")?.as_array()?;
    if last.is_empty() {
        return Some(if reply.get("on") == Some(&Json::Bool(true)) {
            "nothing stood out in the last 10 seconds\n".to_string()
        } else {
            "hwga is off, `jff msg hwga on` starts it\n".to_string()
        });
    }
    let mut out = String::new();
    for moment in last {
        let Some(Json::Num(ago)) = moment.get("ago_ms") else {
            return None;
        };
        out.push_str(&format!(
            "{:>8.3} s ago  {}\n",
            ago / 1000.0,
            moment.get("what")?.as_str()?
        ));
    }
    Some(out)
}
