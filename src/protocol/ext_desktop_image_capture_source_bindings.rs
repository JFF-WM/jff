//! Bindings for `ext_desktop_image_capture_source_manager_v1`, generated from
//! `protocols/ext-desktop-image-capture-source-v1.xml` (wayland-protocols,
//! `staging/ext-image-capture-source/`, not in a published wayland-protocols yet).
//!
//! The one request names the capture source object of ext-image-capture-source-v1, which is
//! Smithay's (the crate's), so it is re-exported here the way
//! `xx_image_capture_color_management_bindings.rs` does.

#![allow(clippy::all, non_camel_case_types, dead_code, unused_imports)]

pub mod server {
    use smithay::reexports::wayland_server;
    use wayland_server::backend as wayland_backend;
    pub(crate) use wayland_server::protocol::*;

    pub mod __interfaces {
        pub use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::__interfaces::*;
        use smithay::reexports::wayland_server::backend as wayland_backend;
        pub use smithay::reexports::wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/ext-desktop-image-capture-source-v1.xml");
    }
    use self::__interfaces::*;
    // The XML names the capture source object of the protocol above.
    pub(crate) use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::*;

    wayland_scanner::generate_server_code!("protocols/ext-desktop-image-capture-source-v1.xml");
}
