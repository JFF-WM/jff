//! A monitor that goes and comes back: a DisplayPort one does when it sleeps, or for a moment
//! when the signal is lost.
//!
//! It gets its place among the others back, also without a `position` in the config, and a
//! monitor that moves over for it takes its windows along. The windows that had to leave go
//! home, each to the spot it had. One that was moved, resized or closed meanwhile is left alone,
//! and so is a virtual monitor, which never comes back.

use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use crate::desk::{ContainerId, Entry, WindowMode};
use crate::primitives::geom::{Pos, Size};
use crate::primitives::layout::{self, Rect};
use crate::state::{is_window_for, JffState};

#[derive(Default)]
pub struct MonitorReturn {
    /// Every monitor there was, in the order they came.
    order: Vec<String>,
    /// Where the monitors were when they were laid out last.
    placed: Vec<(Output, Rect)>,
    /// What had to leave a monitor that is gone.
    away: Vec<Away>,
}

#[derive(Clone, PartialEq)]
enum Subject {
    Window(WlSurface),
    Container(ContainerId),
}

struct Away {
    subject: Subject,
    /// The monitor it belongs on, and how large that was.
    home: String,
    home_size: Size,
    /// From the corner of its monitor, as is `restore`.
    pos: Pos,
    restore: Option<Pos>,
    mode: WindowMode,
    workspace: usize,
    /// The monitor it went to and where on it. `None` while there is no monitor at all.
    landed: Option<(String, Pos)>,
}

/// Where the things on the desk are: the monitor by name, the offset from its corner.
type Place = (String, Pos);

fn offset(pos: Pos, from: Rect) -> Pos {
    (pos.0 - from.0, pos.1 - from.1)
}

fn onto(pos: Pos, to: Rect) -> Pos {
    (pos.0 + to.0, pos.1 + to.1)
}

/// The index `name` goes in at, among `present`, both in the order of `order`.
pub fn slot(order: &[String], present: &[String], name: &str) -> usize {
    let rank = |name: &str| order.iter().position(|known| known == name);
    let Some(own) = rank(name) else {
        return present.len();
    };
    present
        .iter()
        .position(|other| rank(other).is_some_and(|other| other > own))
        .unwrap_or(present.len())
}

impl JffState {
    /// The index a new monitor `name` gets in `outputs`.
    pub(crate) fn monitor_slot(&mut self, name: &str) -> usize {
        let present: Vec<String> = self.outputs.iter().map(|o| o.name()).collect();
        let order = &mut self.monitor_return.order;
        if !order.iter().any(|known| known == name) {
            order.push(name.to_owned());
        }
        slot(order, &present, name)
    }

    /// `name` was a virtual monitor, it does not come back.
    pub(crate) fn forget_monitor(&mut self, name: &str) {
        self.monitor_return.order.retain(|known| known != name);
        self.monitor_return.away.retain(|away| away.home != name);
    }

    fn monitor_places(&self) -> Vec<(String, Rect)> {
        let rects = self.output_rects();
        self.outputs.iter().map(|o| o.name()).zip(rects).collect()
    }

    fn place_in(monitors: &[(String, Rect)], pos: Pos, size: Size) -> Option<Place> {
        let rects: Vec<Rect> = monitors.iter().map(|(_, rect)| *rect).collect();
        let (name, rect) = monitors.get(layout::nearest(layout::center(pos, size), &rects)?)?;
        Some((name.clone(), offset(pos, *rect)))
    }

    /// Where `subject` is. `None` when it is gone, or a window that is in a container now.
    fn place_of(&self, subject: &Subject, monitors: &[(String, Rect)]) -> Option<Place> {
        match subject {
            Subject::Window(surface) => {
                let entry = self.desk.find_by(|w| is_window_for(w, surface))?;
                if entry.container.is_some() {
                    return None;
                }
                let size = entry.window.geometry().size;
                Self::place_in(monitors, entry.pos, (size.w, size.h))
            }
            Subject::Container(id) => {
                let area = self.desk.container(*id)?.area()?;
                Self::place_in(monitors, (area.0, area.1), (area.2, area.3))
            }
        }
    }

    /// Whether `away` is still where it was put when its monitor went.
    fn is_guest(&self, away: &Away, monitors: &[(String, Rect)]) -> bool {
        if let Subject::Window(surface) = &away.subject {
            let entry = self.desk.find_by(|w| is_window_for(w, surface));
            if !entry.is_some_and(|e| e.container.is_none() && e.mode == away.mode) {
                return false;
            }
        }
        let Some((landed, at)) = &away.landed else {
            return true;
        };
        let floats = matches!(away.subject, Subject::Window(_)) && away.restore.is_none();
        self.place_of(&away.subject, monitors)
            .is_some_and(|(name, pos)| name == *landed && (!floats || pos == *at))
    }

    /// Remember what is on `output`, which is about to go.
    pub(crate) fn note_monitor_leaves(&mut self, output: &Output) {
        let monitors = self.monitor_places();
        let leaving = output.name();
        let Some(&(_, home)) = monitors.iter().find(|(name, _)| *name == leaving) else {
            return;
        };
        // What is only a guest here belongs where it came from, still.
        let mut away = std::mem::take(&mut self.monitor_return.away);
        away.retain(|known| self.is_guest(known, &monitors));

        let mut add = |subject: Subject, pos: Pos, entry: Option<&Entry<_>>, workspace| {
            if !away.iter().any(|known| known.subject == subject) {
                away.push(Away {
                    subject,
                    home: leaving.clone(),
                    home_size: (home.2, home.3),
                    pos,
                    restore: entry
                        .and_then(|e| e.restore)
                        .map(|(pos, _)| offset(pos, home)),
                    mode: entry.map_or(WindowMode::Floating, |e| e.mode),
                    workspace,
                    landed: None,
                });
            }
        };
        for container in self.desk.containers() {
            let subject = Subject::Container(container.id());
            if let Some((_, pos)) = self
                .place_of(&subject, &monitors)
                .filter(|(name, _)| *name == leaving)
            {
                add(subject, pos, None, container.workspace());
            }
        }
        for entry in self.desk.all_top_down() {
            let Some(toplevel) = entry.window.toplevel() else {
                continue;
            };
            // A zone follows its monitor by itself.
            if self.zones.output_of(&entry.window).is_some() {
                continue;
            }
            let subject = Subject::Window(toplevel.wl_surface().clone());
            if let Some((_, pos)) = self
                .place_of(&subject, &monitors)
                .filter(|(name, _)| *name == leaving)
            {
                add(subject, pos, Some(entry), entry.workspace);
            }
        }
        self.monitor_return.away = away;
    }

    /// A monitor went and the others are laid out: see where everything ended up.
    pub(crate) fn note_monitor_left(&mut self) {
        let monitors = self.monitor_places();
        let mut away = std::mem::take(&mut self.monitor_return.away);
        for known in &mut away {
            known.landed = self.place_of(&known.subject, &monitors);
        }
        self.monitor_return.away = away;
    }

    /// The monitor `name` is there and laid out: what had to leave it goes back.
    pub(crate) fn bring_windows_back(&mut self, name: &str) {
        let (back, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.monitor_return.away)
            .into_iter()
            .partition(|away| away.home == name);
        let monitors = self.monitor_places();
        self.monitor_return.away = rest
            .into_iter()
            .map(|mut away| {
                // There was no monitor at all until now.
                if away.landed.is_none() {
                    away.landed = self.place_of(&away.subject, &monitors);
                }
                away
            })
            .collect();
        let Some(&(_, home)) = monitors.iter().find(|(known, _)| known == name) else {
            return;
        };
        let back: Vec<Away> = back
            .into_iter()
            .filter(|away| self.is_guest(away, &monitors))
            .collect();
        if back.is_empty() {
            return;
        }
        tracing::info!("monitor {name} is back, with {} of its windows", back.len());
        for away in back {
            match &away.subject {
                Subject::Container(id) => {
                    let first = self.desk.members(*id).first().map(|e| e.window.clone());
                    self.desk
                        .set_output_where(|w| Some(w) == first.as_ref(), name);
                    if self.desk.per_output() {
                        self.desk.move_container_to_workspace(*id, away.workspace);
                    }
                    self.tile_on_monitor(*id, home);
                }
                Subject::Window(surface) => {
                    self.desk
                        .set_output_where(|w| is_window_for(w, surface), name);
                    let per_output = self.desk.per_output();
                    let Some(entry) = self
                        .desk
                        .iter_mut()
                        .find(|e| is_window_for(&e.window, surface))
                    else {
                        continue;
                    };
                    if per_output {
                        entry.workspace = away.workspace;
                    }
                    let size = entry.window.geometry().size;
                    let size = (size.w, size.h);
                    let pos = onto(away.pos, home);
                    entry.pos = if away.restore.is_some() {
                        // `relayout_outputs` fits it, it only has to be on the right monitor.
                        layout::center_in(size, home)
                    } else if away.home_size == (home.2, home.3) {
                        pos
                    } else {
                        layout::fit_into(pos, size, home)
                    };
                    if let (Some(at), Some(restore)) = (away.restore, entry.restore.as_mut()) {
                        restore.0 = onto(at, home);
                    }
                }
            }
        }
        self.relayout_outputs();
    }

    /// Monitors were given their places: what is on one that moved moves along. Returns where
    /// the pointer goes when its monitor moved.
    pub(crate) fn follow_moved_monitors(&mut self) -> Option<(f64, f64)> {
        let now: Vec<(Output, Rect)> = self
            .outputs
            .iter()
            .cloned()
            .zip(self.output_rects())
            .collect();
        let before = std::mem::replace(&mut self.monitor_return.placed, now);
        let rects: Vec<Rect> = before.iter().map(|(_, rect)| *rect).collect();
        // By how much each moved, and where it is.
        let moved: Vec<Option<(Pos, Rect)>> = before
            .iter()
            .map(|(output, old)| {
                let new = self.monitor_return.placed.iter().find(|(o, _)| o == output);
                let new = new.map(|(_, rect)| *rect)?;
                let by = (new.0 - old.0, new.1 - old.1);
                (by != (0, 0)).then_some((by, new))
            })
            .collect();
        if moved.iter().all(Option::is_none) {
            return None;
        }
        let of = |at: (f64, f64)| moved[layout::nearest(at, &rects)?];

        let containers: Vec<(ContainerId, Rect)> = self
            .desk
            .containers()
            .filter_map(|c| {
                let area = c.area()?;
                let (_, rect) = of(layout::center((area.0, area.1), (area.2, area.3)))?;
                Some((c.id(), rect))
            })
            .collect();
        let zones = &self.zones;
        for entry in self.desk.iter_mut() {
            if entry.container.is_some() || zones.output_of(&entry.window).is_some() {
                continue;
            }
            let size = entry.window.geometry().size;
            let Some((by, _)) = of(layout::center(entry.pos, (size.w, size.h))) else {
                continue;
            };
            entry.pos = (entry.pos.0 + by.0, entry.pos.1 + by.1);
            if let Some((pos, _)) = entry.restore.as_mut() {
                *pos = (pos.0 + by.0, pos.1 + by.1);
            }
        }
        for (id, rect) in containers {
            self.tile_on_monitor(id, rect);
        }
        let at = self.seat.get_pointer()?.current_location();
        let (by, _) = of((at.x, at.y))?;
        Some((at.x + f64::from(by.0), at.y + f64::from(by.1)))
    }
}
