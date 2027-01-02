//! Backends: winit (nested window, for development) and tty (directly on the GPU).

use std::time::{Duration, Instant};

use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::Renderer;
use smithay::backend::winit::{WinitEventLoop, WinitGraphicsBackend};
use smithay::output::Output;
use smithay::reexports::calloop::LoopHandle;

use crate::config::Config;
use crate::state::JffState;

pub mod open_files;
pub mod pacing;
pub mod priority;
pub mod run;
pub mod supervise;
pub mod tty;
pub mod watchdog;
pub mod winit;

pub use run::run;
pub use winit::init_winit;

use self::tty::Tty;

pub type WinitBackend = WinitGraphicsBackend<GlesRenderer>;

pub const BACKGROUND: [f32; 4] = [0.08, 0.09, 0.12, 1.0];

pub enum Backend {
    Winit(WinitBackend),
    Tty(Tty),
}

impl Backend {
    pub fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Backend::Winit(winit) => winit.renderer(),
            Backend::Tty(tty) => &mut tty.renderer,
        }
    }

    /// Free what the renderers still hold of buffers and windows that are gone.
    fn free_unused(&mut self) {
        let result = match self {
            Backend::Winit(winit) => winit.renderer().cleanup_texture_cache(),
            Backend::Tty(tty) => tty.free_unused(),
        };
        if let Err(err) = result {
            tracing::warn!("cannot free unused GPU memory: {err}");
        }
    }

    pub fn is_tty(&self) -> bool {
        matches!(self, Backend::Tty(_))
    }
}

/// winit if a Wayland/X11 session is around, tty otherwise. `JFF_BACKEND=winit|tty` overrides.
fn uses_winit() -> bool {
    let nested =
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    match std::env::var("JFF_BACKEND").as_deref() {
        Ok("winit") => true,
        Ok("tty") => false,
        _ => nested,
    }
}

/// Start the backend [`uses_winit`] says.
pub fn init(
    handle: &LoopHandle<'static, JffState>,
    config: &Config,
) -> anyhow::Result<(Backend, Option<WinitEventLoop>, Vec<Output>)> {
    if uses_winit() {
        let (backend, winit_loop, output) = init_winit()?;
        Ok((backend, Some(winit_loop), vec![output]))
    } else {
        let (backend, outputs) = tty::init(handle, config)?;
        Ok((backend, None, outputs))
    }
}

/// How often [`JffState::free_unused_gpu_memory`] looks.
const FREE_UNUSED_EVERY: Duration = Duration::from_secs(2);

impl JffState {
    /// Every frame frees what its renderer has no use for, but with the monitors off there are
    /// none, while apps go on making and dropping buffers. Once per loop turn: only a client that
    /// did something can have left anything, so no timer is needed.
    fn free_unused_gpu_memory(&mut self) {
        let now = Instant::now();
        if now.saturating_duration_since(self.gpu_freed) < FREE_UNUSED_EVERY {
            return;
        }
        self.gpu_freed = now;
        // Pictures of closed windows, which only the next frame would drop.
        let (_, close) = self.config.window_animation_times();
        crate::feature::window_anim::drop_finished(&mut self.closing, close, now);
        self.backend.free_unused();
    }
}
