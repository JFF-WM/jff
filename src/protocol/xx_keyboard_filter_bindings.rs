//! Bindings for xx-keyboard-filter-v1, generated from `protocols/xx-keyboard-filter-v1.xml`.
//!
//! The XML names `xx_input_method_v1`, which is the crate's (`wayland-protocols-experimental`)
//! object, the one `protocol/xx_input_method.rs` serves.

#![allow(clippy::all, non_camel_case_types, dead_code, unused_imports)]

pub mod server {
    use smithay::reexports::wayland_server;
    use wayland_server::backend as wayland_backend;
    pub(crate) use wayland_server::protocol::*;

    pub mod __interfaces {
        use smithay::reexports::wayland_server::backend as wayland_backend;
        pub use smithay::reexports::wayland_server::protocol::__interfaces::*;
        pub use wayland_protocols_experimental::input_method::v1::server::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/xx-keyboard-filter-v1.xml");
    }
    use self::__interfaces::*;
    // The XML names xx_input_method_v1.
    pub(crate) use wayland_protocols_experimental::input_method::v1::server::*;

    wayland_scanner::generate_server_code!("protocols/xx-keyboard-filter-v1.xml");
}
