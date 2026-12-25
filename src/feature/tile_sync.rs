//! The windows of a container change together while a divider is dragged.
//!
//! Each client draws its new size in its own time. Shown as they come, the windows would be in
//! their new places at their old sizes for a frame or two: the wallpaper flashes at the edges.
//! So every step of a drag asks all of them for the new size, holds their commits until the last
//! one is here and drawn by the GPU, and lets go of them all as they move to their places. The
//! divider may have gone on meanwhile, the next step catches up with it.

use std::time::Duration;

use smithay::desktop::Window;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::Serial;
use smithay::wayland::compositor::{
    add_blocker, with_states, Barrier, BufferAssignment, CompositorHandler, SurfaceAttributes,
};
use smithay::wayland::shell::xdg::{ToplevelCachedState, XdgToplevelSurfaceData};

use crate::desk::{ContainerId, Pos, WindowId};
use crate::state::JffState;

/// The longest a step waits. A window that takes longer is not waited for again until it draws.
const PATIENCE: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct TileSync {
    /// The container whose divider is dragged, until its last step is done.
    dragged: Option<ContainerId>,
    /// The button is still down.
    held: bool,
    step: Option<Step>,
    /// The layout changed again while the step was waiting.
    again: bool,
    /// Windows that kept a step waiting for too long, and have not drawn since.
    slow: Vec<WlSurface>,
    steps: u64,
}

struct Step {
    number: u64,
    container: ContainerId,
    places: Vec<(WindowId, Pos)>,
    members: Vec<Member>,
    barrier: Barrier,
}

struct Member {
    surface: WlSurface,
    /// The configure with its new size.
    serial: Serial,
    /// The client of a commit that is held.
    client: Option<Client>,
    ready: bool,
}

impl TileSync {
    /// Whether the windows of `container` follow a drag right now.
    pub fn follows(&self, container: Option<ContainerId>) -> bool {
        container.is_some() && self.dragged == container
    }
}

/// The configure `window` has not answered with a commit yet.
fn unanswered(window: &Window) -> Option<(WlSurface, Serial)> {
    let surface = window.toplevel()?.wl_surface().clone();
    let serial = with_states(&surface, |states| {
        let role = states
            .data_map
            .get::<XdgToplevelSurfaceData>()?
            .lock()
            .ok()?;
        if let Some(sent) = role.pending_configures().last() {
            return Some(sent.serial);
        }
        let acked = role.last_acked.as_ref()?.serial;
        let mut cached = states.cached_state.get::<ToplevelCachedState>();
        let committed = cached.current().last_acked.as_ref().map(|c| c.serial);
        (committed != Some(acked)).then_some(acked)
    })?;
    Some((surface, serial))
}

impl JffState {
    pub(crate) fn start_tile_drag(&mut self, id: ContainerId) {
        self.tile_sync.dragged = Some(id);
        self.tile_sync.held = true;
        self.tile_sync.slow.clear();
    }

    /// The divider was let go: the windows get the size the tree gave them.
    pub(crate) fn end_tile_drag(&mut self, id: ContainerId) {
        self.tile_sync.held = false;
        self.retile_together(id);
    }

    /// Lay container `id` out again where it is, all its windows in one frame.
    pub(crate) fn retile_together(&mut self, id: ContainerId) {
        if let Some(step) = &self.tile_sync.step {
            if step.container == id {
                self.tile_sync.again = true;
                return;
            }
            self.finish_tile_step(step.number);
        }
        self.tile_sync.again = false;
        let rects = self.configure_tiles(id);
        let members: Vec<Member> = rects
            .iter()
            .filter_map(|(member, _)| unanswered(&self.desk.find_by_id(*member)?.window))
            .filter(|(surface, _)| !self.tile_sync.slow.contains(surface))
            .map(|(surface, serial)| Member {
                surface,
                serial,
                client: None,
                ready: false,
            })
            .collect();
        self.tile_sync.steps += 1;
        let number = self.tile_sync.steps;
        let waits = !members.is_empty();
        self.tile_sync.step = Some(Step {
            number,
            container: id,
            places: rects
                .into_iter()
                .map(|(member, rect)| (member, (rect.0, rect.1)))
                .collect(),
            members,
            barrier: Barrier::new(false),
        });
        let timer = Timer::from_duration(PATIENCE);
        let timed = waits
            && self
                .loop_handle
                .insert_source(timer, move |_, _, state| {
                    state.finish_tile_step(number);
                    TimeoutAction::Drop
                })
                .is_ok();
        if !timed {
            self.finish_tile_step(number);
        }
    }

    /// Called before a commit of `surface` is applied: hold it when it is the answer to a step.
    /// Then [`JffState::tile_commit_ready`] has to follow once the GPU has drawn it.
    pub(crate) fn hold_tile_commit(&mut self, surface: &WlSurface) -> bool {
        self.tile_sync.slow.retain(|slow| slow != surface);
        let Some(step) = self.tile_sync.step.as_mut() else {
            return false;
        };
        let Some(member) = step
            .members
            .iter_mut()
            .find(|m| m.surface == *surface && m.client.is_none())
        else {
            return false;
        };
        let answers = with_states(surface, |states| {
            let acked = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|role| role.lock().ok()?.last_acked.as_ref().map(|c| c.serial));
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            acked.is_some_and(|acked| acked >= member.serial)
                && matches!(
                    attributes.pending().buffer,
                    Some(BufferAssignment::NewBuffer(_))
                )
        });
        if !answers {
            return false;
        }
        member.client = surface.client();
        add_blocker(surface, step.barrier.clone());
        true
    }

    /// The held commit of `surface` could be shown now.
    pub(crate) fn tile_commit_ready(&mut self, surface: &WlSurface) {
        let Some(step) = self.tile_sync.step.as_mut() else {
            return;
        };
        if let Some(member) = step.members.iter_mut().find(|m| m.surface == *surface) {
            member.ready = true;
        }
        if step.members.iter().all(|member| member.ready) {
            let number = step.number;
            // This may still be before the commit: let it get in the queue first.
            self.loop_handle
                .insert_idle(move |state| state.finish_tile_step(number));
        }
    }

    /// Let go of a step of container `id`: something else lays it out now.
    pub(crate) fn drop_tile_step(&mut self, id: ContainerId) {
        if self
            .tile_sync
            .step
            .as_ref()
            .is_some_and(|s| s.container == id)
        {
            self.tile_sync.again = false;
            let step = self.tile_sync.step.take();
            self.loop_handle.insert_idle(move |state| {
                if let Some(step) = step {
                    state.release_tiles(step);
                }
            });
        }
    }

    /// Step `number` is complete or has waited for too long: every window goes to its place, and
    /// what was held is shown.
    fn finish_tile_step(&mut self, number: u64) {
        crate::zone!("finish_tile_step");
        let Some(step) = self.tile_sync.step.take_if(|step| step.number == number) else {
            return;
        };
        let id = step.container;
        self.desk.place_members(id, &step.places);
        let late = step.members.iter().filter(|member| !member.ready);
        self.tile_sync
            .slow
            .extend(late.map(|member| member.surface.clone()));
        self.release_tiles(step);
        self.queue_redraw_all();
        if self.tile_sync.again {
            self.retile_together(id);
        } else if !self.tile_sync.held {
            self.tile_sync.dragged = None;
            self.tile_sync.slow.clear();
        }
    }

    fn release_tiles(&mut self, step: Step) {
        crate::zone!("release_tiles");
        step.barrier.signal();
        let display = self.display_handle.clone();
        for client in step.members.iter().filter_map(|m| m.client.as_ref()) {
            // A disconnected client has no compositor state left to advance.
            if display
                .backend_handle()
                .get_client_data(client.id())
                .is_ok()
            {
                self.client_compositor_state(client)
                    .blocker_cleared(self, &display);
            }
        }
    }
}
