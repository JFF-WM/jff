//! Tracy profiler hooks, compiled in only with `--features profile`.
//!
//! Without the feature [`init`] and [`frame_mark`] do nothing, and [`zone!`] is only a probe of
//! `primitives/hwga.rs`, which is one atomic load while hwga is off.
//!
//! With the feature, [`init`] starts the Tracy client once, in on-demand mode: nothing is
//! recorded until the Tracy GUI connects, and the listener only accepts local connections.
//! A frame boundary is marked on each vblank, and the zones show where the event-loop tick and
//! the frame path spend their time.
//!
//! Build and use: `cargo build --release --features profile`, run jff, open the Tracy GUI
//! (the version that matches the `tracy-client` crate) and connect to `localhost`.

#[cfg(feature = "profile")]
static CLIENT: std::sync::OnceLock<tracy_client::Client> = std::sync::OnceLock::new();

/// Start the profiler. Call once, after the subcommands that don't start the compositor
/// (`jff msg` must not open the listener of a running instance's port).
pub fn init() {
    #[cfg(feature = "profile")]
    {
        let _ = CLIENT.set(tracy_client::Client::start());
        tracing::info!("tracy profiler enabled (on demand, localhost only)");
    }
}

/// Mark the end of a frame: the display showed one.
#[inline]
pub fn frame_mark() {
    #[cfg(feature = "profile")]
    if let Some(client) = CLIENT.get() {
        client.frame_mark();
    }
}

/// `zone!("name")`: measures to the end of the enclosing block, for `jff msg hwga` and, with
/// `--features profile`, for Tracy. The name is used once.
#[macro_export]
macro_rules! zone {
    ($name:literal) => {
        let _hwga = $crate::hwga_zone!($name);
        #[cfg(feature = "profile")]
        let _zone = ::tracy_client::span!($name);
    };
}

/// A zone for `jff msg hwga` that lasts until the guard it gives is dropped, for a step in the
/// middle of a function.
#[macro_export]
macro_rules! hwga_zone {
    ($name:literal) => {{
        static PROBE: $crate::primitives::hwga::Probe = $crate::primitives::hwga::Probe::new($name);
        PROBE.enter()
    }};
}
