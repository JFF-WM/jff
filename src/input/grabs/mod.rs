//! Pointer grabs jff runs itself (the compositor's own interactive moves).

use smithay::desktop::Window;
use smithay::utils::{Logical, Point};

use crate::primitives::output_view::ViewMap;
use crate::state::JffState;

pub mod r#move;
pub mod resize;
pub mod tile_move;
pub mod tile_resize;

/// The space a grab works in: the shared space, or the output of the view its window is on.
/// It is fixed when the grab starts, so a drag goes on in the output's space when the pointer
/// leaves the view, and a scaled view moves the window by what the user sees.
#[derive(Clone, Copy, Debug, Default)]
pub struct GrabSpace(Option<ViewMap>);

impl GrabSpace {
    /// The space of a view's output (`Some`), or the shared space (`None`).
    pub fn new(map: Option<ViewMap>) -> Self {
        Self(map)
    }

    /// How the view the window is on is laid on its monitor, `None` in the shared space.
    pub fn map(&self) -> Option<ViewMap> {
        self.0
    }

    pub fn of(state: &JffState, window: &Window) -> Self {
        Self(state.view_map_of(window))
    }

    /// The pointer position `host` (in the shared space) in the grab's space.
    pub fn point(&self, host: Point<f64, Logical>) -> Point<f64, Logical> {
        match self.0 {
            Some(map) => map.to_view((host.x, host.y)).into(),
            None => host,
        }
    }
}
