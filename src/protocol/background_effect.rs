//! `ext_background_effect_v1`: a client declares which part of its surface should have a
//! blurred background drawn behind it.
//!
//! The blur region is double-buffered like the rest of a surface's state: `set_blur_region`
//! and `unset_blur_region` apply on the next `wl_surface.commit`. Smithay keeps that state,
//! this module turns the current `wl_region` into renderer-friendly rectangles, but only when
//! it changed:
//!
//! ```text
//!  first request      -->  (post-commit hook) looks at every commit from then on
//!  commit             -->  another region than before: stale, blur damaged
//!  next frame         -->  get_cached_blur_region() sees stale and recomputes the rectangles
//! ```
//!
//! The hook compares regions and does not go by the requests: commits can wait (for the GPU, or
//! a time the client set) and be applied long after the request, several of them at once.
//!
//! Recomputing at render time costs one conversion however often a client changes its region
//! between frames, and none for a surface that is never drawn.

use std::sync::{Arc, Mutex};

use smithay::reexports::wayland_protocols::ext::background_effect::v1::server::ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::background_effect::{
    self, BackgroundEffectSurfaceCachedState, ExtBackgroundEffectHandler,
};
use smithay::wayland::compositor::{
    add_post_commit_hook, with_states, RectangleKind::Add, RegionAttributes, SurfaceData,
};

use crate::primitives::region::region_to_non_overlapping_rects;
use crate::render::effects::background_effect::damage_surface;
use crate::state::JffState;

/// Blur region of a surface as rectangles, kept in its user data.
#[derive(Default)]
struct BlurRegionCache(Mutex<BlurRegionState>);

#[derive(Default)]
struct BlurRegionState {
    /// What the last commit made current.
    region: Option<RegionAttributes>,
    /// A commit applied a change, so `rects` is out of date.
    stale: bool,
    /// Commit hook is installed (once per surface).
    hook_installed: bool,
    /// Non-overlapping rectangles in surface-local coordinates. `None`: no blur region.
    /// `Some(empty)`: the client set an empty region, meaning "no blur". The `Arc` lets the
    /// renderer keep the rectangles for a frame while a commit replaces them.
    rects: Option<Arc<Vec<Rectangle<i32, Logical>>>>,
}

/// Blur region of the surface owning `states`: `None` if the client has none, otherwise its
/// rectangles (possibly empty, meaning "no blur"). Recomputed first if it changed.
pub fn get_cached_blur_region(states: &SurfaceData) -> Option<Arc<Vec<Rectangle<i32, Logical>>>> {
    let cache = states
        .data_map
        .get_or_insert_threadsafe(BlurRegionCache::default);
    let mut state = cache.0.lock().unwrap();

    if state.stale {
        state.stale = false;
        state.rects = state.region.as_ref().map(|region| {
            let mut rects = Vec::new();
            region_to_non_overlapping_rects(region, &mut rects);
            Arc::new(rects)
        });
    }
    state.rects.clone()
}

/// The region the last commit made current.
fn current_region(states: &SurfaceData) -> Option<RegionAttributes> {
    // A surface that never used the protocol has no such state, don't create it.
    if !states
        .cached_state
        .has::<BackgroundEffectSurfaceCachedState>()
    {
        return None;
    }
    let mut cached = states
        .cached_state
        .get::<BackgroundEffectSurfaceCachedState>();
    cached.current().blur_region.clone()
}

fn same_region(a: Option<&RegionAttributes>, b: Option<&RegionAttributes>) -> bool {
    let (a, b) = match (a, b) {
        (None, None) => return true,
        (Some(a), Some(b)) => (&a.rects, &b.rects),
        _ => return false,
    };
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| matches!(a.0, Add) == matches!(b.0, Add) && a.1 == b.1)
}

/// The client uses the protocol on `surface`: watch its commits for another region.
fn watch_region(surface: &WlSurface) {
    let install_hook = with_states(surface, |states| {
        let cache = states
            .data_map
            .get_or_insert_threadsafe(BlurRegionCache::default);
        let mut state = cache.0.lock().unwrap();
        !std::mem::replace(&mut state.hook_installed, true)
    });
    if !install_hook {
        return;
    }

    // Once per surface. Smithay has already applied the commit by the time this runs, which
    // is why the request handlers can't do it: they only see the pending state.
    add_post_commit_hook::<JffState, _>(surface, |_state, _display, surface| {
        with_states(surface, |states| {
            let Some(cache) = states.data_map.get::<BlurRegionCache>() else {
                return;
            };
            let region = current_region(states);
            {
                let mut state = cache.0.lock().unwrap();
                if same_region(state.region.as_ref(), region.as_ref()) {
                    return;
                }
                state.region = region;
                state.stale = true;
            }
            damage_surface(states);
        });
    });
}

impl JffState {
    /// Tell the clients that ask for blur whether they get it, when the config turned it on or
    /// off: one that draws see-through for it can go back to a solid background.
    pub(crate) fn send_blur_capability(&self) {
        let handle = self.display_handle.backend_handle();
        // The backend is locked while it lists: collect first, then send.
        let mut objects = Vec::new();
        for client in crate::state::connected_clients() {
            let _ = handle.with_all_objects_for(client, |object| {
                if object.interface().name == ExtBackgroundEffectManagerV1::interface().name {
                    objects.push(object);
                }
            });
        }
        for object in objects {
            if let Ok(manager) = ExtBackgroundEffectManagerV1::from_id(&self.display_handle, object)
            {
                manager.capabilities(self.capabilities());
            }
        }
    }
}

impl ExtBackgroundEffectHandler for JffState {
    fn capabilities(&self) -> background_effect::Capability {
        if self.config.blur().off {
            background_effect::Capability::empty()
        } else {
            background_effect::Capability::Blur
        }
    }

    fn set_blur_region(&mut self, surface: WlSurface, _region: RegionAttributes) {
        // The region is read from surface state after the commit.
        watch_region(&surface);
    }

    fn unset_blur_region(&mut self, surface: WlSurface) {
        watch_region(&surface);
    }
}
