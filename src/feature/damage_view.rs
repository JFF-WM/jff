//! `toggle-damage-view`: points out the parts of each monitor that are drawn again.
//!
//! A damage tracker of its own looks at the scene before the marks go in, so a mark never counts
//! as damage itself. Each part is marked for [`HOLD`], one frame would be too short to see.
//! Off by default, and then only a bool is looked at.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Physical, Rectangle, Size};

use crate::render::elements::JffElement;
use crate::state::JffState;

/// How long a part stays marked after it was last drawn.
pub const HOLD: Duration = Duration::from_millis(150);
/// Marks on one monitor at most, the oldest go first.
const MOST: usize = 48;

const TINT: [f32; 4] = [0.15, 0.0, 0.0, 0.15];
const EDGE: [f32; 4] = [1.0, 0.1, 0.1, 1.0];

type Part = Rectangle<i32, Physical>;

struct Mark {
    part: Part,
    until: Instant,
    /// The tint and the four edges.
    ids: [Id; 5],
}

/// What is marked on one monitor.
#[derive(Default)]
pub struct Marks(Vec<Mark>);

impl Marks {
    /// `parts` were drawn at `now`. A part takes the place of the ones inside it.
    pub fn note(&mut self, parts: &[Part], now: Instant) {
        self.expire(now);
        for part in parts.iter().filter(|part| !part.is_empty()) {
            let until = now + HOLD;
            if let Some(mark) = self.0.iter_mut().find(|mark| mark.part == *part) {
                mark.until = until;
                continue;
            }
            self.0.retain(|mark| !part.contains_rect(mark.part));
            if self.0.len() >= MOST {
                self.0.remove(0);
            }
            self.0.push(Mark {
                part: *part,
                until,
                ids: std::array::from_fn(|_| Id::new()),
            });
        }
    }

    pub fn expire(&mut self, now: Instant) {
        self.0.retain(|mark| mark.until > now);
    }

    pub fn parts(&self) -> Vec<Part> {
        self.0.iter().map(|mark| mark.part).collect()
    }

    /// When the first mark has to go.
    pub fn due(&self) -> Option<Instant> {
        self.0.iter().map(|mark| mark.until).min()
    }

    fn elements(&self, width: i32) -> Vec<JffElement> {
        let mut out = Vec::with_capacity(self.0.len() * 5);
        for mark in self.0.iter().rev() {
            let Rectangle { loc, size } = mark.part;
            let mut push = |id: &Id, part: Part, color: [f32; 4]| {
                out.push(JffElement::Solid(SolidColorRenderElement::new(
                    id.clone(),
                    part,
                    CommitCounter::default(),
                    color,
                    Kind::Unspecified,
                )));
            };
            let [tint, edges @ ..] = &mark.ids;
            if size.w > 2 * width && size.h > 2 * width {
                let flat = Size::from((size.w, width));
                let tall = Size::from((width, size.h));
                let parts = [
                    Rectangle::new(loc, flat),
                    Rectangle::new((loc.x, loc.y + size.h - width).into(), flat),
                    Rectangle::new(loc, tall),
                    Rectangle::new((loc.x + size.w - width, loc.y).into(), tall),
                ];
                for (id, part) in edges.iter().zip(parts) {
                    push(id, part, EDGE);
                }
                push(tint, mark.part, TINT);
            } else {
                push(tint, mark.part, EDGE);
            }
        }
        out
    }
}

struct Monitor {
    tracker: OutputDamageTracker,
    marks: Marks,
    /// The cursor was drawn into the last frame and is not on a plane, so it damages it.
    cursor_drawn: bool,
}

#[derive(Default)]
pub struct DamageView {
    on: bool,
    monitors: HashMap<String, Monitor>,
    timer_armed: bool,
}

impl DamageView {
    pub fn on(&self) -> bool {
        self.on
    }

    /// Look at what the next frame of `output` draws again, and return the marks to draw over
    /// it. The first `cursor_len` of `elements` are the cursor.
    pub fn look(
        &mut self,
        output: &Output,
        elements: &[JffElement],
        cursor_len: usize,
    ) -> Vec<JffElement> {
        if !self.on {
            return Vec::new();
        }
        let monitor = self
            .monitors
            .entry(output.name())
            .or_insert_with(|| Monitor {
                tracker: OutputDamageTracker::from_output(output),
                marks: Marks::default(),
                cursor_drawn: false,
            });
        let from = if monitor.cursor_drawn { 0 } else { cursor_len };
        match monitor.tracker.damage_output(1, &elements[from..]) {
            Ok((damage, _)) => {
                let parts = damage.map_or(&[][..], |parts| parts.as_slice());
                monitor.marks.note(parts, Instant::now());
            }
            Err(err) => tracing::warn!("cannot tell the damage of {}: {err}", output.name()),
        }
        self.marks_of(output)
    }

    /// The marks on `output` now, also for a recording of it.
    pub fn marks_of(&self, output: &Output) -> Vec<JffElement> {
        let Some(monitor) = self.monitors.get(&output.name()) else {
            return Vec::new();
        };
        let width = (2.0 * output.current_scale().fractional_scale()).round() as i32;
        monitor.marks.elements(width.max(1))
    }

    pub fn cursor_drawn(&mut self, output: &Output, drawn: bool) {
        if let Some(monitor) = self.monitors.get_mut(&output.name()) {
            monitor.cursor_drawn = drawn;
        }
    }
}

impl JffState {
    /// The `toggle-damage-view` action.
    pub fn toggle_damage_view(&mut self) {
        let on = !self.damage_view.on;
        self.damage_view.on = on;
        self.damage_view.monitors.clear();
        tracing::info!("damage view {}", if on { "shown" } else { "hidden" });
        self.queue_redraw_all();
    }

    /// Have the marks taken off a screen that draws nothing more by itself.
    pub fn arm_damage_view_timer(&mut self) {
        let view = &mut self.damage_view;
        if !view.on || view.timer_armed {
            return;
        }
        let Some(due) = view.monitors.values().filter_map(|m| m.marks.due()).min() else {
            return;
        };
        let armed = self
            .loop_handle
            .insert_source(Timer::from_deadline(due), |_, _, state| {
                state.damage_view.timer_armed = false;
                // Dropped here, not by the next frame: a locked or sleeping monitor has none.
                let now = Instant::now();
                let monitors = &mut state.damage_view.monitors;
                let done: Vec<Output> = state
                    .outputs
                    .iter()
                    .filter(|output| {
                        monitors
                            .get(&output.name())
                            .and_then(|monitor| monitor.marks.due())
                            .is_some_and(|due| due <= now)
                    })
                    .cloned()
                    .collect();
                for monitor in monitors.values_mut() {
                    monitor.marks.expire(now);
                }
                if done.is_empty() {
                    state.arm_damage_view_timer();
                } else {
                    crate::zone!("why: damage view");
                    state.queue_redraw_on(&done);
                }
                TimeoutAction::Drop
            });
        self.damage_view.timer_armed = armed.is_ok();
    }
}
