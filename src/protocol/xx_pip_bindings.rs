//! Bindings for xx-pip-v1, generated from `protocols/xx-pip-v1.xml`. The experimental form of the
//! picture-in-picture protocol that browsers speak. No published wayland-protocols crate has it.
//! Once one does, this file and the XML can go and `xdg_pip.rs` can import from there.

#![allow(clippy::all, non_camel_case_types, dead_code, unused_imports)]

pub mod server {
    use smithay::reexports::wayland_server;
    use wayland_server::backend as wayland_backend;
    pub(crate) use wayland_server::protocol::*;

    pub mod __interfaces {
        pub use smithay::reexports::wayland_protocols::xdg::shell::server::__interfaces::*;
        use smithay::reexports::wayland_server::backend as wayland_backend;
        pub use smithay::reexports::wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/xx-pip-v1.xml");
    }
    use self::__interfaces::*;
    // The XML names xdg_surface, which lives in xdg-shell.
    pub(crate) use smithay::reexports::wayland_protocols::xdg::shell::server::*;

    wayland_scanner::generate_server_code!("protocols/xx-pip-v1.xml");
}
