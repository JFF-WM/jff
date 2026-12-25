//! `border { focus-color "wallpaper" }`: takes the colours of the focused window's border from
//! the wallpaper. The wallpaper is drawn small and read back a moment after it changed, never
//! while nothing uses it.

use std::time::{Duration, Instant};

use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::layer_map_for_output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Physical, Point};
use smithay::wayland::shell::wlr_layer::Layer;

use crate::feature::screenshot::capture::render_to_rgba;
use crate::primitives::accent::pick;
use crate::state::JffState;

/// Width of the picture the colours are taken from.
const WIDTH: i32 = 96;
/// Wait after a commit, for a wallpaper that fades in or commits a few times in a row.
const SETTLE: Duration = Duration::from_millis(400);
/// Least time between two looks at a wallpaper that never stops moving.
const REST: Duration = Duration::from_secs(10);

/// The colours last taken, and when.
#[derive(Default)]
pub struct Accent {
    colors: Option<[[f32; 4]; 2]>,
    looked: Option<Instant>,
    armed: bool,
}

impl JffState {
    /// A layer surface committed: look at the wallpaper soon if it is one.
    pub(crate) fn accent_commit(&mut self, layer: Layer) {
        if layer == Layer::Background {
            self.arm_accent();
        }
    }

    /// After the config was read: give it the colours, or get some first.
    pub(crate) fn apply_accent(&mut self) {
        match self.accent.colors {
            Some(colors) => self.config.set_accent(colors),
            None => self.arm_accent(),
        }
    }

    fn arm_accent(&mut self) {
        if self.accent.armed || !self.config.border().accent {
            return;
        }
        let rest = self
            .accent
            .looked
            .map_or(Duration::ZERO, |at| REST.saturating_sub(at.elapsed()));
        let timer = Timer::from_duration(rest.max(SETTLE));
        let armed = self.loop_handle.insert_source(timer, |_, _, state| {
            state.accent.armed = false;
            state.take_accent();
            TimeoutAction::Drop
        });
        self.accent.armed = armed.is_ok();
    }

    fn take_accent(&mut self) {
        crate::zone!("take_accent");
        if !self.config.border().accent {
            return;
        }
        self.accent.looked = Some(Instant::now());
        let Some((surface, size)) = self.wallpaper_surface() else {
            return;
        };
        let scale = f64::from(WIDTH) / f64::from(size.0.max(1));
        let height = ((f64::from(size.1) * scale).round() as i32).max(1);
        let renderer = self.backend.renderer();
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut *renderer,
                &surface,
                Point::<i32, Physical>::from((0, 0)),
                scale,
                1.0,
                Kind::Unspecified,
            );
        if elements.is_empty() {
            return;
        }
        let picture = match render_to_rgba(renderer, (WIDTH, height), scale, &elements, [0.0; 4]) {
            Ok(picture) => picture,
            Err(err) => {
                tracing::warn!("no colours from the wallpaper: {err}");
                return;
            }
        };
        let colors = pick(&picture.rgba);
        if self.accent.colors != Some(colors) {
            tracing::info!("border colours from the wallpaper: {colors:?}");
            self.accent.colors = Some(colors);
            self.config.set_accent(colors);
            self.queue_redraw_all();
        }
    }

    /// The wallpaper of the first monitor that has one, and its size.
    fn wallpaper_surface(&self) -> Option<(WlSurface, (i32, i32))> {
        self.outputs.iter().find_map(|output| {
            let map = layer_map_for_output(output);
            let layer = map.layers_on(Layer::Background).next()?;
            let size = map.layer_geometry(layer)?.size;
            Some((layer.wl_surface().clone(), (size.w, size.h)))
        })
    }
}
