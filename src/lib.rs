//! jff-wm: a Wayland compositor. This file only declares the module tree.

pub mod app;
pub mod config;
pub mod desk;
pub mod feature;
pub mod focus;
pub mod input;
pub mod ipc;
pub mod logging;
pub mod primitives;
pub mod profiling;
pub mod protocol;
pub mod render;
pub mod state;
pub(crate) mod sys;
