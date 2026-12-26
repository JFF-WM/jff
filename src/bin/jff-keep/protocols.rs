//! The globals jff-keep offers: only what it knows how to put back.

use wayland_client::backend::protocol::Interface;
use wayland_client::protocol::{
    wl_callback, wl_compositor, wl_data_device_manager, wl_display, wl_output, wl_registry,
    wl_seat, wl_shm, wl_subcompositor,
};
use wayland_client::Proxy;
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1;
use wayland_protocols::wp::{
    cursor_shape::v1::client::wp_cursor_shape_manager_v1,
    fractional_scale::v1::client::wp_fractional_scale_manager_v1,
    linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1,
    linux_drm_syncobj::v1::client::wp_linux_drm_syncobj_manager_v1,
    pointer_constraints::zv1::client::zwp_pointer_constraints_v1,
    primary_selection::zv1::client::zwp_primary_selection_device_manager_v1,
    relative_pointer::zv1::client::zwp_relative_pointer_manager_v1,
    single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1,
    text_input::zv3::client::zwp_text_input_manager_v3, viewporter::client::wp_viewporter,
};
use wayland_protocols::xdg::{
    activation::v1::client::xdg_activation_v1, decoration::zv1::client::zxdg_decoration_manager_v1,
    shell::client::xdg_wm_base, toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1,
    xdg_output::zv1::client::zxdg_output_manager_v1,
};

/// Protocols that are not in wayland-protocols, from `protocols/`.
macro_rules! interfaces {
    ($name:ident, $file:literal) => {
        #[allow(clippy::all, non_upper_case_globals, dead_code, unused_imports)]
        mod $name {
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::__interfaces::*;
            use wayland_protocols::xdg::shell::client::__interfaces::*;
            wayland_scanner::generate_interfaces!($file);
        }
    };
}
interfaces!(kde_appmenu, "protocols/kde-appmenu.xml");
interfaces!(dbus_annotation, "protocols/xdg-dbus-annotation-v1.xml");
interfaces!(gtk_shell, "protocols/gtk-shell.xml");
interfaces!(pip, "protocols/xx-pip-v1.xml");

pub fn display() -> &'static Interface {
    wl_display::WlDisplay::interface()
}

pub fn registry() -> &'static Interface {
    wl_registry::WlRegistry::interface()
}

pub fn callback() -> &'static Interface {
    wl_callback::WlCallback::interface()
}

pub fn global(name: &[u8]) -> Option<&'static Interface> {
    let all = [
        wl_compositor::WlCompositor::interface(),
        wl_subcompositor::WlSubcompositor::interface(),
        wl_shm::WlShm::interface(),
        wl_seat::WlSeat::interface(),
        wl_output::WlOutput::interface(),
        wl_data_device_manager::WlDataDeviceManager::interface(),
        xdg_wm_base::XdgWmBase::interface(),
        xdg_activation_v1::XdgActivationV1::interface(),
        xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1::interface(),
        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1::interface(),
        zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1::interface(),
        wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1::interface(),
        zwp_pointer_constraints_v1::ZwpPointerConstraintsV1::interface(),
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1::interface(),
        zxdg_output_manager_v1::ZxdgOutputManagerV1::interface(),
        zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1::interface(),
        zwp_text_input_manager_v3::ZwpTextInputManagerV3::interface(),
        wp_viewporter::WpViewporter::interface(),
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1::interface(),
        wp_cursor_shape_manager_v1::WpCursorShapeManagerV1::interface(),
        wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1::interface(),
        ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1::interface(),
        // Where the menu of a window is on DBus.
        &kde_appmenu::ORG_KDE_KWIN_APPMENU_MANAGER_INTERFACE,
        &dbus_annotation::XDG_DBUS_ANNOTATION_MANAGER_V1_INTERFACE,
        &gtk_shell::GTK_SHELL1_INTERFACE,
        &pip::XX_PIP_SHELL_V1_INTERFACE,
    ];
    all.into_iter().find(|iface| iface.name.as_bytes() == name)
}
