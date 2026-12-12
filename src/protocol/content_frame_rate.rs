//! wp_content_frame_rate_v1: a client says at which fixed cadence the content of a surface is
//! made (24000/1001 for a 23.976 fps film), so the compositor can pace scanout to it.
//!
//! The hint is one way: nothing is sent back. jff acts on it for the fullscreen window covering a
//! monitor (`JFF_CONTENT_FRAME_RATE=0` turns that off) (see `layer_shell::fullscreen_frame_rate`): `app/tty/render/signalling.rs` then
//! switches the monitor to a mode whose refresh is an integer multiple of the rate
//! (`primitives::frame_rate`), and back when the window leaves fullscreen or drops the hint.
//!
//! The rate is double-buffered surface state: `set_frame_rate`, and destroying the object (back
//! to unknown), take effect with the next `wl_surface.commit`. The rational is kept as sent, no
//! float round trip. A numerator of 0 is "unknown". A zero denominator with a non-zero
//! numerator is the `invalid_denominator` error, `0/0` is accepted as unknown, since the
//! argument text only forbids a zero denominator next to a non-zero numerator.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::wayland::compositor::{with_states, Cacheable};

use super::content_frame_rate_bindings::server::wp_content_frame_rate_manager_v1::{
    self, WpContentFrameRateManagerV1,
};
use super::content_frame_rate_bindings::server::wp_content_frame_rate_v1::{
    self, WpContentFrameRateV1,
};
use crate::primitives::frame_rate::FrameRate;
use crate::state::JffState;

/// The rate, double-buffered with the surface: what was set applies with the next commit and
/// stays until a request changes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameRateCachedState {
    rate: Option<FrameRate>,
}

impl Cacheable for FrameRateCachedState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// What's remembered of a surface, in its user data.
#[derive(Default)]
struct SurfaceFrameRate {
    /// A `wp_content_frame_rate_v1` object exists for the surface.
    has_object: AtomicBool,
}

/// The rate jff measured for a window with `content-frame-rate "auto"`, packed `num << 32 | den`,
/// 0 for none.
#[derive(Default)]
struct AutoRateSlot(AtomicU64);

/// The rate jff measured for `surface`, `None` when nothing is published.
pub fn auto_rate(surface: &WlSurface) -> Option<FrameRate> {
    with_states(surface, |states| {
        let packed = states
            .data_map
            .get::<AutoRateSlot>()?
            .0
            .load(Ordering::Relaxed);
        FrameRate::new((packed >> 32) as u32, packed as u32)
    })
}

/// Publish (or with `None` withdraw) the measured rate of `surface`.
pub fn set_auto_rate(surface: &WlSurface, rate: Option<FrameRate>) {
    if !surface.is_alive() {
        return;
    }
    with_states(surface, |states| {
        states
            .data_map
            .insert_if_missing_threadsafe(AutoRateSlot::default);
        if let Some(slot) = states.data_map.get::<AutoRateSlot>() {
            let packed = rate.map_or(0, |r| (u64::from(r.num) << 32) | u64::from(r.den));
            slot.0.store(packed, Ordering::Relaxed);
        }
    });
}

/// The rate to act on: what the client stated, else the one jff measured.
pub fn effective_frame_rate(surface: &WlSurface) -> Option<FrameRate> {
    frame_rate(surface).or_else(|| auto_rate(surface))
}

/// User data of a `wp_content_frame_rate_v1` object.
pub struct FrameRateObject {
    surface: WlSurface,
    /// False for the extra object of a surface that already had one (a protocol error): it
    /// mustn't touch what the first one set.
    owner: bool,
}

/// The `wp_content_frame_rate_manager_v1` global.
pub struct ContentFrameRateState {
    #[allow(dead_code)]
    global: GlobalId,
}

impl ContentFrameRateState {
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            global: display.create_global::<JffState, WpContentFrameRateManagerV1, ()>(1, ()),
        }
    }
}

/// The content frame rate `surface` stated, as of its last commit. `None` is unknown.
pub fn frame_rate(surface: &WlSurface) -> Option<FrameRate> {
    with_states(surface, |states| {
        if !states.cached_state.has::<FrameRateCachedState>() {
            return None;
        }
        let mut cached = states.cached_state.get::<FrameRateCachedState>();
        cached.current().rate
    })
}

/// Set the rate of the next commit.
fn set_rate(surface: &WlSurface, rate: Option<FrameRate>) {
    if !surface.is_alive() {
        return;
    }
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<FrameRateCachedState>();
        cached.pending().rate = rate;
    });
}

impl GlobalDispatch<WpContentFrameRateManagerV1, ()> for JffState {
    fn bind(
        _state: &mut Self,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpContentFrameRateManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpContentFrameRateManagerV1, ()> for JffState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        manager: &WpContentFrameRateManagerV1,
        request: wp_content_frame_rate_manager_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wp_content_frame_rate_manager_v1::Request::GetSurfaceContentFrameRate {
                id,
                surface,
            } => {
                let already = with_states(&surface, |states| {
                    states
                        .data_map
                        .insert_if_missing_threadsafe(SurfaceFrameRate::default);
                    states
                        .data_map
                        .get::<SurfaceFrameRate>()
                        .map_or(false, |data| data.has_object.swap(true, Ordering::SeqCst))
                });
                // The new id has to be initialised even when the request is an error.
                data_init.init(
                    id,
                    FrameRateObject {
                        surface,
                        owner: !already,
                    },
                );
                if already {
                    manager.post_error(
                        wp_content_frame_rate_manager_v1::Error::AlreadyConstructed,
                        "the surface already has a content frame rate object",
                    );
                }
            }
            // Objects made with the manager live on.
            wp_content_frame_rate_manager_v1::Request::Destroy => {}
        }
    }
}

impl Dispatch<WpContentFrameRateV1, FrameRateObject> for JffState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &WpContentFrameRateV1,
        request: wp_content_frame_rate_v1::Request,
        data: &FrameRateObject,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wp_content_frame_rate_v1::Request::SetFrameRate {
                numerator,
                denominator,
            } => {
                if numerator != 0 && denominator == 0 {
                    resource.post_error(
                        wp_content_frame_rate_v1::Error::InvalidDenominator,
                        "the denominator of a content frame rate must not be zero",
                    );
                    return;
                }
                tracing::debug!(
                    "content-frame-rate: set_frame_rate {numerator}/{denominator}{}",
                    if data.owner {
                        ""
                    } else {
                        " (ignored, not the surface's object)"
                    }
                );
                if data.owner {
                    set_rate(&data.surface, FrameRate::new(numerator, denominator));
                }
            }
            // `destroyed` goes back to unknown.
            wp_content_frame_rate_v1::Request::Destroy => {}
        }
    }

    // The object is gone (destroyed, or its client left): the surface goes back to unknown with
    // its next commit and can get a new object.
    fn destroyed(
        _state: &mut Self,
        _client: ClientId,
        _resource: &WpContentFrameRateV1,
        data: &FrameRateObject,
    ) {
        if !data.owner || !data.surface.is_alive() {
            return;
        }
        with_states(&data.surface, |states| {
            if let Some(surface) = states.data_map.get::<SurfaceFrameRate>() {
                surface.has_object.store(false, Ordering::SeqCst);
            }
            states
                .cached_state
                .get::<FrameRateCachedState>()
                .pending()
                .rate = None;
        });
    }
}
