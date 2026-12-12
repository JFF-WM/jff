//! Bindings for `wp_content_frame_rate_v1` (staging, wayland-protocols MR 518), generated from
//! `protocols/content-frame-rate-v1.xml`. Smithay and the published wayland-protocols do not
//! carry it yet.

#![allow(clippy::all, non_camel_case_types, dead_code, unused_imports)]

pub mod server {
    use smithay::reexports::wayland_server;
    use wayland_server::backend as wayland_backend;
    pub(crate) use wayland_server::protocol::*;

    pub mod __interfaces {
        use smithay::reexports::wayland_server::backend as wayland_backend;
        pub use smithay::reexports::wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/content-frame-rate-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("protocols/content-frame-rate-v1.xml");
}
