//! The titlebar a client draws itself (the `csd-height` line of a `window-rule`).

/// Where the blur behind a client's own titlebar goes: a strip as wide as the window, `height`
/// logical pixels tall, just above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CsdLook {
    pub height: i32,
    /// `csd-opacity`: how opaque the bar is drawn, 0 to 1, the window's `opacity` when `None`.
    pub opacity: Option<f32>,
    /// `csd-blur`: blur the strip.
    pub blur: bool,
}

type Slot = std::sync::Mutex<Option<CsdLook>>;

/// Remember on `surface` how its window's titlebar is drawn, for the overview.
pub fn store(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    look: Option<CsdLook>,
) {
    smithay::wayland::compositor::with_states(surface, |states| {
        *states
            .data_map
            .get_or_insert_threadsafe(Slot::default)
            .lock()
            .unwrap() = look;
    });
}

/// What [`store`] left on `surface`.
pub fn of(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
) -> Option<CsdLook> {
    smithay::wayland::compositor::with_states(surface, |states| {
        *states
            .data_map
            .get_or_insert_threadsafe(Slot::default)
            .lock()
            .unwrap()
    })
}
