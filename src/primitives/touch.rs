//! Fingers on a touchscreen: which ones are down, which one stands in for the mouse, which
//! monitor a touchscreen covers, and the three-finger swipe jff keeps for itself.
//!
//! No Wayland in here (`S` is the device's slot id, `T` whatever a finger's events go to), so
//! the rules can be tested on their own. `input/touch.rs` is the user.

/// One finger on the glass.
#[derive(Debug, Clone, PartialEq)]
pub struct Finger<S, T> {
    pub slot: S,
    /// Where the finger's events go (a client's surface), if a client is getting them.
    pub target: Option<T>,
    /// The seat got `touch.down` for this finger, so it is owed a `touch.up` (or a cancel).
    pub forwarded: bool,
    /// The press went to the pointer side (click-to-focus, window grabs, the overview), so the
    /// release is owed there.
    pub pressed: bool,
    /// The client under the finger never bound `wl_touch`, so the finger is passed on as
    /// `wl_pointer` events instead (pointer emulation). Never set together with `forwarded`.
    pub emulated: bool,
    /// Where the finger last was, in shared space.
    pub at: (f64, f64),
}

/// The fingers down right now.
///
/// The *primary* finger is the one that drives the compositor's own pointer: it is the first
/// to touch down, and when it lifts the next finger to touch down takes over. The rest are
/// only passed on to clients (pinch, two-finger scroll).
#[derive(Debug, Clone, PartialEq)]
pub struct Fingers<S, T> {
    list: Vec<Finger<S, T>>,
    primary: Option<S>,
}

impl<S, T> Default for Fingers<S, T> {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            primary: None,
        }
    }
}

impl<S: Copy + PartialEq, T> Fingers<S, T> {
    /// A finger touched down. True when it is the primary one.
    pub fn down(&mut self, slot: S) -> bool {
        // A slot still listed lost its release somewhere: it starts over.
        self.up(slot);
        let primary = self.primary.is_none();
        if primary {
            self.primary = Some(slot);
        }
        self.list.push(Finger {
            slot,
            target: None,
            forwarded: false,
            pressed: false,
            emulated: false,
            at: (0.0, 0.0),
        });
        primary
    }

    /// A finger lifted: it is gone from the list, and handed back to say what it was owed.
    pub fn up(&mut self, slot: S) -> Option<Finger<S, T>> {
        let at = self.list.iter().position(|f| f.slot == slot)?;
        if self.primary == Some(slot) {
            self.primary = None;
        }
        Some(self.list.remove(at))
    }

    pub fn get(&self, slot: S) -> Option<&Finger<S, T>> {
        self.list.iter().find(|f| f.slot == slot)
    }

    pub fn get_mut(&mut self, slot: S) -> Option<&mut Finger<S, T>> {
        self.list.iter_mut().find(|f| f.slot == slot)
    }

    pub fn is_primary(&self, slot: S) -> bool {
        self.primary == Some(slot)
    }

    /// Everything is off: the device cancelled the touch (a palm, a suspend). Hands back the
    /// fingers that were down, to settle what each was owed.
    pub fn clear(&mut self) -> Vec<Finger<S, T>> {
        self.primary = None;
        std::mem::take(&mut self.list)
    }

    /// Clients were told the touch is cancelled (a compositor grab took it): no finger is
    /// forwarded any more, the fingers themselves are still down.
    pub fn detach_all(&mut self) {
        for finger in &mut self.list {
            finger.forwarded = false;
            finger.target = None;
        }
    }

    /// Every finger down, with where it last was.
    pub fn positions(&self) -> Vec<(S, (f64, f64))> {
        self.list.iter().map(|f| (f.slot, f.at)).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }
}

impl<S: Copy + PartialEq, T: Clone> Fingers<S, T> {
    /// The compositor takes every finger for itself (a gesture): what each one was owed is
    /// handed back to be settled, and no finger owes anything afterwards. The fingers
    /// themselves are still down.
    pub fn settle_all(&mut self) -> Vec<Finger<S, T>> {
        let owed = self.list.clone();
        for finger in &mut self.list {
            finger.forwarded = false;
            finger.pressed = false;
            finger.emulated = false;
            finger.target = None;
        }
        owed
    }
}

/// Whether `name` (a connector name such as `eDP-1`) is a laptop's own panel.
pub fn is_internal_panel(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["edp", "lvds", "dsi"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// The monitor a touchscreen covers, as an index into `names`: a built-in panel if there is
/// one (that is where a laptop's or tablet's touchscreen is), else the first monitor.
pub fn touch_output<N: AsRef<str>>(names: &[N]) -> Option<usize> {
    if names.is_empty() {
        return None;
    }
    names
        .iter()
        .position(|name| is_internal_panel(name.as_ref()))
        .or(Some(0))
}

/// What a monitor says about itself.
#[derive(Debug, Clone, Default)]
pub struct Screen {
    /// The connector (`HDMI-A-1`).
    pub name: String,
    pub model: String,
    /// Width and height of the panel in mm, 0 when it does not say.
    pub mm: (i32, i32),
}

/// The monitor a touchscreen covers, as an index into `screens`: the one called `wanted` (the
/// config's `map-to-output`) if it is connected, else the one it is built into, by the model in
/// its name or by its size, else what [`touch_output`] picks. A mapping to a monitor that is
/// unplugged does not leave the touchscreen dead.
pub fn touch_output_mapped(
    screens: &[Screen],
    wanted: Option<&str>,
    device: &str,
    mm: Option<(f64, f64)>,
) -> Option<usize> {
    let only = |fits: &dyn Fn(&Screen) -> bool| {
        let mut found = (0..screens.len()).filter(|i| fits(&screens[*i]));
        found.next().filter(|_| found.next().is_none())
    };
    screens
        .iter()
        .position(|screen| Some(screen.name.as_str()) == wanted)
        .or_else(|| only(&|screen| names_model(device, &screen.model)))
        .or_else(|| only(&|screen| mm.is_some_and(|mm| same_size(mm, screen.mm))))
        .or_else(|| {
            let names: Vec<&str> = screens.iter().map(|screen| screen.name.as_str()).collect();
            touch_output(&names)
        })
}

/// Whether `device` ("Elo Touch ET1502L") has the model number of `model` ("ELO ET1502L").
fn names_model(device: &str, model: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| word.len() >= 4 && word.contains(|c: char| c.is_ascii_digit()))
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let model = words(model);
    words(device).iter().any(|word| model.contains(word))
}

/// Monitors round their size to a centimetre, and a touch layer can be a bit bigger.
fn same_size(touch: (f64, f64), screen: (i32, i32)) -> bool {
    let close = |a: f64, b: i32| b > 0 && (a - f64::from(b)).abs() <= f64::from(b) * 0.05 + 5.0;
    close(touch.0, screen.0) && close(touch.1, screen.1)
}

/// Fingers of the compositor's own touchscreen swipe.
pub const GESTURE_FINGERS: usize = super::swipe::FINGERS as usize;

/// A multi-finger swipe on a touchscreen. It starts when exactly [`GESTURE_FINGERS`] fingers
/// are down, follows the middle of the fingers, and owns every finger until all have lifted.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchGesture<S> {
    active: bool,
    swipe: super::swipe::SwipeTracker,
    points: Vec<(S, (f64, f64))>,
    centroid: (f64, f64),
    /// How far the last move took the middle.
    delta: (f64, f64),
}

impl<S> Default for TouchGesture<S> {
    fn default() -> Self {
        Self {
            active: false,
            swipe: Default::default(),
            points: Vec::new(),
            centroid: (0.0, 0.0),
            delta: (0.0, 0.0),
        }
    }
}

fn centroid_of<S>(points: &[(S, (f64, f64))]) -> (f64, f64) {
    if points.is_empty() {
        return (0.0, 0.0);
    }
    let n = points.len() as f64;
    let (x, y) = points
        .iter()
        .fold((0.0, 0.0), |(x, y), (_, p)| (x + p.0, y + p.1));
    (x / n, y / n)
}

impl<S: Copy + PartialEq> TouchGesture<S> {
    /// The gesture is going on: no finger belongs to a client or the pointer.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// `points` are all the fingers down now. Starts the gesture when there are exactly
    /// [`GESTURE_FINGERS`] of them and `allowed` (false while something else owns the input:
    /// the lock screen, a screenshot selection). Returns whether it started.
    pub fn begin(&mut self, points: Vec<(S, (f64, f64))>, allowed: bool) -> bool {
        if self.active || !allowed || points.len() != GESTURE_FINGERS {
            return false;
        }
        self.swipe.begin(super::swipe::FINGERS, true);
        self.centroid = centroid_of(&points);
        self.points = points;
        self.active = true;
        true
    }

    /// Another finger touched down during the gesture: it counts, and nothing jumps.
    pub fn add(&mut self, slot: S, at: (f64, f64)) {
        if !self.active {
            return;
        }
        self.points.retain(|(s, _)| *s != slot);
        self.points.push((slot, at));
        self.centroid = centroid_of(&self.points);
    }

    /// A finger moved. Gives the direction once the middle of the fingers went far enough
    /// (once per gesture).
    pub fn moved(&mut self, slot: S, at: (f64, f64)) -> Option<super::swipe::Swipe> {
        self.delta = (0.0, 0.0);
        if !self.active {
            return None;
        }
        self.points.iter_mut().find(|(s, _)| *s == slot)?.1 = at;
        let now = centroid_of(&self.points);
        let (dx, dy) = (now.0 - self.centroid.0, now.1 - self.centroid.1);
        self.centroid = now;
        self.delta = (dx, dy);
        self.swipe.update(dx, dy)
    }

    /// How far the last [`TouchGesture::moved`] took the middle of the fingers.
    pub fn delta(&self) -> (f64, f64) {
        self.delta
    }

    /// A finger lifted: the middle moves to the fingers left, which is not a swipe.
    pub fn lift(&mut self, slot: S) {
        self.points.retain(|(s, _)| *s != slot);
        self.centroid = centroid_of(&self.points);
    }

    /// Every finger is up, or the touch was cancelled.
    pub fn end(&mut self) {
        *self = Self::default();
    }
}

/// How far (px) a finger that started in the touch hot corner has to travel for the swipe to
/// count.
pub const CORNER_TRAVEL: f64 = 32.0;

/// The swipe out of the top-left corner of a monitor that opens the overview, the touchscreen's
/// hot corner. It starts with a finger down inside the corner and counts once the finger has
/// travelled [`CORNER_TRAVEL`] px diagonally, away from the corner. A tap in the corner, and a
/// drag that runs along an edge (a scroll, a window drag), are not it: the app keeps those.
#[derive(Debug, Clone, PartialEq)]
pub struct CornerSwipe<S> {
    tracked: Option<(S, (f64, f64))>,
}

impl<S> Default for CornerSwipe<S> {
    fn default() -> Self {
        Self { tracked: None }
    }
}

impl<S: Copy + PartialEq> CornerSwipe<S> {
    /// The finger `slot` touched down at `at`. `inside` says whether that is in the corner.
    pub fn begin(&mut self, slot: S, at: (f64, f64), inside: bool) {
        self.tracked = inside.then_some((slot, at));
    }

    /// The finger moved. True once, when the swipe counts, and it stops being followed. A
    /// finger that went far enough in another direction stops being followed too.
    pub fn moved(&mut self, slot: S, at: (f64, f64)) -> bool {
        let Some((tracked, from)) = self.tracked else {
            return false;
        };
        if tracked != slot {
            return false;
        }
        let (dx, dy) = (at.0 - from.0, at.1 - from.1);
        let distance = dx.hypot(dy);
        if distance < CORNER_TRAVEL {
            return false;
        }
        self.tracked = None;
        dx >= 0.4 * distance && dy >= 0.4 * distance
    }

    /// Stop following: a finger lifted or another one joined.
    pub fn cancel(&mut self) {
        self.tracked = None;
    }
}
