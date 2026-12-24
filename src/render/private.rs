//! What a picture for someone else leaves out (`hide-from-capture`), for code deep in the call
//! tree. Entered by whatever draws such a picture. Outside of it nothing is hidden: the screen
//! and jff's own screenshots show everything.

use std::cell::RefCell;
use std::collections::HashSet;

use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::desktop::Window;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Rectangle, Scale};

use crate::desk::ContainerId;
use crate::render::elements::JffElement;

/// What is private now.
#[derive(Default)]
pub struct Private {
    /// Windows and layer surfaces, by their root surface.
    pub surfaces: HashSet<WlSurface>,
    /// Containers with such a window: the titles on their tabs.
    pub containers: HashSet<ContainerId>,
}

thread_local! {
    static NOW: RefCell<Private> = RefCell::new(Private::default());
}

/// Puts back what was private before when dropped.
pub struct Scope(Private);

impl Drop for Scope {
    fn drop(&mut self) {
        NOW.with(|now| now.replace(std::mem::take(&mut self.0)));
    }
}

/// Leave `private` out until the scope is dropped.
pub fn enter(private: Private) -> Scope {
    Scope(NOW.with(|now| now.replace(private)))
}

pub fn hides(surface: &WlSurface) -> bool {
    NOW.with(|now| now.borrow().surfaces.contains(surface))
}

pub fn hides_window(window: &Window) -> bool {
    window
        .toplevel()
        .is_some_and(|toplevel| hides(toplevel.wl_surface()))
}

pub fn hides_tabs_of(container: ContainerId) -> bool {
    NOW.with(|now| now.borrow().containers.contains(&container))
}

/// Whether the tabs of any container are private, for a picture that has only their strips.
pub fn hides_some_tabs() -> bool {
    NOW.with(|now| !now.borrow().containers.is_empty())
}

/// Which picture of a window a box stands for: one frame can have several, each needs its own id.
#[derive(Clone, Copy)]
pub enum Place {
    Desk = 0x6a01,
    Thumbnail,
}

/// What is drawn instead of `window`, in `rect`.
pub fn black_box(
    window: &Window,
    rect: Rectangle<i32, Logical>,
    place: Place,
) -> Option<JffElement> {
    let surface = window.toplevel()?.wl_surface();
    let scale = Scale::from(crate::render::effects::frame_scale::get());
    let rect: Rectangle<i32, Physical> = rect.to_physical_precise_round(scale);
    Some(JffElement::Solid(SolidColorRenderElement::new(
        Id::from_wayland_resource(surface).namespaced(place as usize),
        rect,
        CommitCounter::default(),
        [0.0, 0.0, 0.0, 1.0],
        Kind::Unspecified,
    )))
}
