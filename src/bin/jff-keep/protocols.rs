//! The globals jff-keep offers: only what it knows how to put back.

use wayland_client::backend::protocol::Interface;
use wayland_client::protocol::{
    wl_callback, wl_compositor, wl_data_device_manager, wl_display, wl_fixes, wl_output,
    wl_registry, wl_seat, wl_shm, wl_subcompositor,
};
use wayland_client::Proxy;
use wayland_protocols::ext::{
    background_effect::v1::client::ext_background_effect_manager_v1,
    idle_notify::v1::client::ext_idle_notifier_v1,
};
use wayland_protocols::wp::{
    alpha_modifier::v1::client::wp_alpha_modifier_v1,
    color_management::v1::client::wp_color_manager_v1,
    color_representation::v1::client::wp_color_representation_manager_v1,
    commit_timing::v1::client::wp_commit_timing_manager_v1,
    content_type::v1::client::wp_content_type_manager_v1,
    cursor_shape::v1::client::wp_cursor_shape_manager_v1, fifo::v1::client::wp_fifo_manager_v1,
    fractional_scale::v1::client::wp_fractional_scale_manager_v1,
    idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1,
    input_timestamps::zv1::client::zwp_input_timestamps_manager_v1,
    keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1,
    linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1,
    linux_drm_syncobj::v1::client::wp_linux_drm_syncobj_manager_v1,
    pointer_constraints::zv1::client::zwp_pointer_constraints_v1,
    pointer_gestures::zv1::client::zwp_pointer_gestures_v1,
    pointer_warp::v1::client::wp_pointer_warp_v1, presentation_time::client::wp_presentation,
    primary_selection::zv1::client::zwp_primary_selection_device_manager_v1,
    relative_pointer::zv1::client::zwp_relative_pointer_manager_v1,
    single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1,
    tablet::zv2::client::zwp_tablet_manager_v2,
    tearing_control::v1::client::wp_tearing_control_manager_v1,
    text_input::zv3::client::zwp_text_input_manager_v3, viewporter::client::wp_viewporter,
};
use wayland_protocols::xdg::{
    activation::v1::client::xdg_activation_v1,
    decoration::zv1::client::zxdg_decoration_manager_v1,
    dialog::v1::client::xdg_wm_dialog_v1,
    foreign::zv2::client::{zxdg_exporter_v2, zxdg_importer_v2},
    shell::client::xdg_wm_base,
    system_bell::v1::client::xdg_system_bell_v1,
    toplevel_drag::v1::client::xdg_toplevel_drag_manager_v1,
    toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1,
    toplevel_tag::v1::client::xdg_toplevel_tag_manager_v1,
    xdg_output::zv1::client::zxdg_output_manager_v1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1;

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
interfaces!(frame_rate, "protocols/content-frame-rate-v1.xml");
interfaces!(session, "protocols/xdg-session-management-v1.xml");
interfaces!(xx_session, "protocols/xx-session-management-v1.xml");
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
        wl_fixes::WlFixes::interface(),
        wp_presentation::WpPresentation::interface(),
        wp_fifo_manager_v1::WpFifoManagerV1::interface(),
        wp_commit_timing_manager_v1::WpCommitTimingManagerV1::interface(),
        wp_tearing_control_manager_v1::WpTearingControlManagerV1::interface(),
        wp_content_type_manager_v1::WpContentTypeManagerV1::interface(),
        &frame_rate::WP_CONTENT_FRAME_RATE_MANAGER_V1_INTERFACE,
        wp_alpha_modifier_v1::WpAlphaModifierV1::interface(),
        wp_color_manager_v1::WpColorManagerV1::interface(),
        wp_color_representation_manager_v1::WpColorRepresentationManagerV1::interface(),
        zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1::interface(),
        ext_idle_notifier_v1::ExtIdleNotifierV1::interface(),
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1::interface(
        ),
        zwp_input_timestamps_manager_v1::ZwpInputTimestampsManagerV1::interface(),
        zwp_pointer_gestures_v1::ZwpPointerGesturesV1::interface(),
        wp_pointer_warp_v1::WpPointerWarpV1::interface(),
        zwp_tablet_manager_v2::ZwpTabletManagerV2::interface(),
        xdg_wm_dialog_v1::XdgWmDialogV1::interface(),
        xdg_system_bell_v1::XdgSystemBellV1::interface(),
        xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1::interface(),
        xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1::interface(),
        zxdg_exporter_v2::ZxdgExporterV2::interface(),
        zxdg_importer_v2::ZxdgImporterV2::interface(),
        &session::XDG_SESSION_MANAGER_V1_INTERFACE,
        &xx_session::XX_SESSION_MANAGER_V1_INTERFACE,
        zwlr_layer_shell_v1::ZwlrLayerShellV1::interface(),
    ];
    all.into_iter().find(|iface| iface.name.as_bytes() == name)
}
