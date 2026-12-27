//! wp-color-management-v1: clients describe the colors of a surface, and ask what the output
//! (and so their surface) prefers.
//!
//! This module keeps the books: a surface's image description and rendering intent are
//! double-buffered like the rest of its state. Requests change the pending state, a
//! `wl_surface.commit` makes it current, and [`surface_color`] reads the current one. Only
//! parametric descriptions exist, an ICC profile a client sends (`create_icc_creator`) is reduced
//! to one when it is read (`feature::icc::client_description`). Mastering display metadata is
//! kept: its primaries are the target volume that the gamut mapping fits to the output (see
//! `primitives/gamut.rs`, `target_reach`), its luminance and `max_cll` tell an HDR monitor how
//! bright the content of a PQ surface gets, so the monitor's tone mapping can be fitted to it (see
//! `primitives/hdr_output.rs`, `ImageDescription::content_light`). A target volume that reaches
//! beyond the primary one (`extended_target_volume`) is offered: nothing above assumes it lies
//! inside (`ImageDescription::extends_target_volume` tells which descriptions use it).
//! Windows-scRGB (`create_windows_scrgb`, what Mesa's Vulkan WSI and Wine/Proton use for fp16
//! HDR swapchains) is offered: sRGB primaries, an extended linear curve, 1.0 at 80 cd/m². The rules for building a description, and
//! what is offered, are in `primitives/color.rs`.
//!
//! The renderer reads the books through [`surface_color_in`] and draws a surface whose
//! description is not its monitor's through the color conversion of `primitives/gamut.rs` (see
//! `render/effects/gamut.rs`). [`output_color`] says what a monitor is converted to, or that it
//! is not managed (`color-management` in the config). On an SDR monitor a surface with no
//! description, or plain sRGB, is not touched unless `convert-srgb` is set.
//!
//! A monitor in HDR mode (`hdr` in its `output`, see [`hdr_color`]) is different: every surface
//! is converted into a linear working space ([`WorkingSpace`], BT.2020 with 1.0 at the monitor's
//! `sdr-white`), and the final pass of `render/effects/hdr.rs` maps it to the monitor's peak and
//! codes it as PQ. Nothing is left as the client drew it, so `fullscreen-passthrough` does not
//! apply there. The one exception is a fullscreen window that is PQ in BT.2020 in the swapchain's
//! 10-bit format with nothing drawn over it: its buffer goes straight to the primary plane (see
//! `primitives/hdr_scanout.rs`). The final pass is fitted to the largest content peak
//! (`max_cll`, else the mastering luminance) among the PQ surfaces that are visible on the monitor
//! (`hdr-content-metadata` in the config turns that off).
//!
//! The global is version 3 of the protocol, and a client that bound less sees what it knew:
//! descriptions are announced with `ready` and a 32 bit identity to a version 1 client, and with
//! `ready2` and a 64 bit one (never recycled) from version 2 on, `preferred_changed` and
//! `preferred_changed2` likewise. The wayland-protocols that Smithay re-exports is at version 1
//! only, so the bindings are generated here (`color_management_bindings.rs`). From version 2
//! `compound_power_2_4` names the piecewise sRGB curve and the deprecated `srgb` is neither
//! announced nor accepted, light levels are not held to a range, and a
//! `wp_image_description_reference_v1` can be turned back into a description (jff makes none yet,
//! see [`init_reference`]). Version 3 adds `create_windows_bt2100`. The rules are in
//! `primitives/color.rs`.
//!
//! An output is described as sRGB, unless the config gives a monitor an ICC profile: then it is
//! described as that profile says (its primaries, tone curve and white, see
//! `feature::icc::description`), and [`sync_output_color`] keeps it up to date. Each monitor has
//! its own description, and what a client is told is the one of the monitor it asks about: the
//! `wl_output` of `get_output`, or the monitor a surface is shown on for its feedback. A monitor in
//! HDR mode is described as what it is (PQ in BT.2020, its peak, which is the EDID's or
//! `hdr-peak`, and its SDR white). What the renderer converts to is the description of the monitor
//! itself, so a monitor with no profile is still shown as sRGB. When the description of a monitor
//! changes, `image_description_changed` goes to the objects of that output, and
//! `preferred_changed` to the feedback objects of the surfaces on it. A surface that moves to a
//! monitor that is described differently is told the same way ([`refresh_feedbacks`]), which is why
//! those objects are kept in [`ColorManagement`].

use std::collections::HashMap;
use std::collections::HashSet;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::color_management_bindings::server::wp_color_management_output_v1::{
    self, WpColorManagementOutputV1,
};
use super::color_management_bindings::server::wp_color_management_surface_feedback_v1::{
    self, WpColorManagementSurfaceFeedbackV1,
};
use super::color_management_bindings::server::wp_color_management_surface_v1::{
    self, WpColorManagementSurfaceV1,
};
use super::color_management_bindings::server::wp_color_manager_v1::{self, WpColorManagerV1};
use super::color_management_bindings::server::wp_image_description_creator_icc_v1::{
    self, WpImageDescriptionCreatorIccV1,
};
use super::color_management_bindings::server::wp_image_description_creator_params_v1::{
    self, WpImageDescriptionCreatorParamsV1,
};
use super::color_management_bindings::server::wp_image_description_info_v1::WpImageDescriptionInfoV1;
use super::color_management_bindings::server::wp_image_description_reference_v1::{
    self, WpImageDescriptionReferenceV1,
};
use super::color_management_bindings::server::wp_image_description_v1::{
    self, WpImageDescriptionV1,
};
use smithay::desktop::utils::surface_primary_scanout_output;
use smithay::output::Output;
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::wayland::compositor::{get_parent, with_states, Cacheable, SurfaceData};

use crate::config::Config;
use crate::primitives::color::{
    short_identity, split_identity, supported_features, supported_intents, CreateError,
    ImageDescription, InfoEvent, LongIdentities, NamedTf, ParamsBuilder, RenderIntent,
    SUPPORTED_PRIMARIES, SUPPORTED_TFS,
};
use crate::state::JffState;

/// An image description and the number that identifies it. Clients compare the numbers to
/// tell whether two descriptions are the same.
#[derive(Debug)]
pub struct Described {
    pub description: ImageDescription,
    /// 64 bits, never recycled (`ready2`). A version 1 client is sent [`short_identity`] of it.
    pub identity: u64,
}

/// What a surface set as of its last commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceColor {
    pub description: ImageDescription,
    pub intent: RenderIntent,
}

/// What drawing the surfaces of one monitor needs to know about color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputColor {
    /// The colors the monitor shows: what tagged surfaces are converted to.
    pub target: ImageDescription,
    /// A fullscreen window is shown as its client drew it, so it stays eligible for direct
    /// scanout (`color-management { fullscreen-passthrough }`).
    pub fullscreen_passthrough: bool,
    /// Surfaces with no description (plain sRGB) are converted too
    /// (`color-management { convert-srgb }`).
    pub convert_srgb: bool,
    /// The monitor is shown as HDR: every surface is drawn into a linear working space instead, see [`WorkingSpace`].
    pub hdr: Option<WorkingSpace>,
}

/// The linear space an HDR monitor's frame is composited in: BT.2020 primaries, 1.0 is SDR white, and a final pass turns it into the signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkingSpace {
    /// Luminance of 1.0, in cd/m².
    pub sdr_white: u32,
    /// How surfaces in sRGB are decoded.
    pub sdr_transfer: crate::primitives::hdr_output::SdrTransfer,
}

impl WorkingSpace {
    /// `description` as this space reads it, see [`crate::primitives::hdr_output::SdrTransfer::read`].
    pub fn source(self, description: ImageDescription) -> ImageDescription {
        self.sdr_transfer.read(description)
    }
}

/// What clients are told about a monitor drawn in HDR with `pass`: PQ (or HLG) in BT.2020 up to its peak, with SDR white at its configured level.
pub fn hdr_output_description(
    pass: &crate::primitives::hdr_output::FinalPass,
    space: WorkingSpace,
) -> ImageDescription {
    use crate::primitives::color::{Luminance, NamedPrimaries, TransferFunction};
    use crate::primitives::hdr::OutputEotf;
    let (tf, luminance) = match pass.eotf {
        OutputEotf::Pq => (
            NamedTf::St2084Pq,
            Luminance {
                min: Luminance::PQ.min,
                max: pass.peak as u32,
                reference: space.sdr_white,
            },
        ),
        OutputEotf::Hlg => (
            NamedTf::Hlg,
            Luminance {
                reference: space.sdr_white,
                ..Luminance::HLG
            },
        ),
    };
    ImageDescription {
        primaries: NamedPrimaries::Bt2020.chromaticities(),
        tf: TransferFunction::Named(tf),
        luminance,
        max_cll: None,
        max_fall: None,
        mastering_luminance: None,
        mastering_primaries: None,
    }
}

/// What to convert the surfaces of the monitor `output` to, `None` when it is not managed: the
/// config has `color-management { off }`, or `color-management "off"` for that monitor. Cheap
/// enough to ask every frame, so a change of the config applies at once.
pub fn output_color(config: &Config, color: &ColorManagement, output: &str) -> Option<OutputColor> {
    let settings = config.color_management();
    if settings.off
        || config
            .output(output)
            .is_some_and(|c| c.color_management_off)
    {
        return None;
    }
    Some(OutputColor {
        target: color.monitor_description(output),
        fullscreen_passthrough: settings.fullscreen_passthrough,
        convert_srgb: settings.convert_srgb,
        hdr: None,
    })
}

/// What an HDR monitor's frame is drawn as: `base`, or plain sRGB when the monitor is not color managed, with every surface going to the working space of `space`.
pub fn hdr_color(base: Option<OutputColor>, space: WorkingSpace) -> OutputColor {
    let base = base.unwrap_or(OutputColor {
        target: ImageDescription::srgb(),
        fullscreen_passthrough: false,
        convert_srgb: false,
        hdr: None,
    });
    OutputColor {
        // a fullscreen window is not shown as its client drew it: it is encoded for the signal like the rest
        fullscreen_passthrough: false,
        hdr: Some(space),
        ..base
    }
}

/// What to convert to for a picture that is saved to a file (a screenshot): sRGB, which is what
/// image files are taken to be. `None` when color management is off.
pub fn capture_color(config: &Config) -> Option<OutputColor> {
    (!config.color_management().off).then(|| OutputColor {
        target: ImageDescription::srgb(),
        fullscreen_passthrough: false,
        // The target is sRGB: plain sRGB surfaces are already what the picture should hold.
        convert_srgb: false,
        hdr: None,
    })
}

/// The `wp_color_manager_v1` global and the numbering of descriptions.
pub struct ColorManagement {
    /// `None` when the config turns the protocol off.
    global: Option<GlobalId>,
    identities: LongIdentities,
    /// What a monitor with no ICC profile is described as: sRGB.
    plain: Arc<Described>,
    /// The monitors that have an ICC profile, by connector name, with their colors and what
    /// clients are told about them. A monitor that is not in it is described as `plain`.
    profiled: HashMap<String, Arc<Described>>,
    /// What clients are told about each monitor in HDR mode, by connector name.
    hdr: HashMap<String, Arc<Described>>,
    /// Information objects waiting for their events. `done` is a destructor event: sent while
    /// the `get_information` request that made the object is still being dispatched, it
    /// destroys the object before the backend has attached its data to it (a use-after-free).
    /// So the events go out after the dispatch, from [`flush_pending_info`].
    pending_info: Vec<(WpImageDescriptionInfoV1, ImageDescription)>,
    /// Clients' `wp_color_management_output_v1` objects, told when the output's description
    /// changes.
    outputs: Vec<WpColorManagementOutputV1>,
    /// Clients' `wp_color_management_surface_feedback_v1` objects, told when the preferred
    /// description changes.
    feedbacks: Vec<WpColorManagementSurfaceFeedbackV1>,
}

impl ColorManagement {
    /// `enabled` is false for `color-management { off }`: the global is then not created, and
    /// clients never see the protocol.
    pub fn new(display: &DisplayHandle, enabled: bool) -> Self {
        let mut identities = LongIdentities::new();
        let plain = Arc::new(Described {
            description: ImageDescription::srgb(),
            identity: identities.next().unwrap_or(1),
        });
        Self {
            global: enabled.then(|| display.create_global::<JffState, WpColorManagerV1, ()>(3, ())),
            identities,
            plain,
            profiled: HashMap::new(),
            hdr: HashMap::new(),
            pending_info: Vec::new(),
            outputs: Vec::new(),
            feedbacks: Vec::new(),
        }
    }

    /// Whether the `wp_color_manager_v1` global exists, so clients can see the protocol at all.
    /// It follows `color-management { off }`, also after a config reload.
    pub fn offered(&self) -> bool {
        self.global.is_some()
    }

    /// Create or remove the global to follow `color-management { off }` after a config reload.
    /// Removing it only hides the protocol from clients that connect or look at the registry
    /// afterwards: objects a client already holds stay valid, and stop converting because
    /// [`output_color`] and [`capture_color`] return `None` while the config says `off`.
    pub fn set_enabled(&mut self, display: &DisplayHandle, enabled: bool) {
        match (enabled, self.global.is_some()) {
            (true, false) => {
                self.global = Some(display.create_global::<JffState, WpColorManagerV1, ()>(3, ()));
            }
            (false, true) => {
                if let Some(global) = self.global.take() {
                    display.remove_global::<JffState>(global);
                }
            }
            _ => {}
        }
    }

    /// The description of the output `name`, which is also the preferred one of the surfaces on it.
    pub fn output_description(&self, name: &str) -> Arc<Described> {
        self.hdr
            .get(name)
            .or_else(|| self.profiled.get(name))
            .unwrap_or(&self.plain)
            .clone()
    }

    /// The colors of the monitor `name`: what its ICC profile says, sRGB without one.
    pub fn monitor_description(&self, name: &str) -> ImageDescription {
        self.profiled
            .get(name)
            .map_or_else(ImageDescription::srgb, |told| told.description)
    }

    /// Whether the monitor `name` has an ICC profile that was read, so that
    /// [`monitor_description`](Self::monitor_description) is what the profile says and not the
    /// sRGB it falls back to.
    pub fn monitor_has_profile(&self, name: &str) -> bool {
        self.profiled.contains_key(name)
    }

    /// The preferred description of a capture (`xx-image-capture-color-management-v1`) of the
    /// monitor `output`, `None` for a window: what the picture holds, see
    /// `primitives/capture_color.rs`. It is the monitor's own description (and identity) while it
    /// is in HDR mode, plain sRGB otherwise.
    pub fn capture_preferred(&self, output: Option<&str>) -> Arc<Described> {
        output
            .and_then(|name| self.hdr.get(name))
            .filter(|told| {
                crate::primitives::capture_color::preferred(Some(told.description))
                    == told.description
            })
            .unwrap_or(&self.plain)
            .clone()
    }

    /// A client's description with a number of its own. `None` when the numbers ran out.
    fn describe(&mut self, description: ImageDescription) -> Option<Arc<Described>> {
        let identity = self.identities.next()?;
        Some(Arc::new(Described {
            description,
            identity,
        }))
    }
}

/// The state Smithay double-buffers for the surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurfaceColorState {
    color: Option<SurfaceColor>,
}

impl Cacheable for SurfaceColorState {
    /// What was set stays set until a request changes it: the pending state carries on.
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// What `surface` set as of its last commit, `None` for a surface with no description (which is
/// taken to be sRGB).
pub fn surface_color(surface: &WlSurface) -> Option<SurfaceColor> {
    with_states(surface, surface_color_in)
}

/// [`surface_color`] for code that already has the surface's data (a surface tree walk).
pub fn surface_color_in(states: &SurfaceData) -> Option<SurfaceColor> {
    if !states.cached_state.has::<SurfaceColorState>() {
        return None;
    }
    let mut cached = states.cached_state.get::<SurfaceColorState>();
    cached.current().color
}

/// Whether a surface has its extension object already, kept in its data map.
#[derive(Default)]
struct HasColorObject(AtomicBool);

fn set_pending(surface: &WlSurface, color: Option<SurfaceColor>) {
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceColorState>();
        cached.pending().color = color;
    });
}

// ---- user data -------------------------------------------------------------------------------

/// The surface behind one `wp_color_management_surface_v1`.
pub struct ColorSurface {
    surface: WlSurface,
    /// False for the extra object of a surface that already had one (a protocol error): it
    /// mustn't touch what the first one set.
    owner: bool,
}

/// The surface behind one `wp_color_management_surface_feedback_v1`.
pub struct ColorFeedback {
    surface: WlSurface,
    /// The identity of the preferred description the client was last given or told about, to see
    /// when the surface has a new one ([`refresh_feedbacks`]).
    told: AtomicU64,
}

/// What a client creating an ICC image description has sent so far.
#[derive(Default)]
pub struct IccCreator {
    profile: Mutex<IccFile>,
}

/// The ICC file of an [`IccCreator`].
#[derive(Default)]
enum IccFile {
    /// `set_icc_file` was not called.
    #[default]
    Unset,
    /// The profile, read when it was set.
    Data(Vec<u8>),
    /// The profile could not be read for a reason that is no fault of the client: the description
    /// fails with `operating_system`.
    Unreadable,
}

/// The output behind one `wp_color_management_output_v1`, `None` if the `wl_output` was not
/// one of ours.
pub struct ColorOutput {
    output: Option<Output>,
}

/// One `wp_image_description_v1`. Without a description it failed, and can only be destroyed.
pub struct ImageDescriptionData {
    described: Option<Arc<Described>>,
    /// `get_information` is allowed only on what the compositor made (an output's or a
    /// surface's preferred description), not on what a client created.
    allows_info: bool,
}

impl ImageDescriptionData {
    fn ready(described: Arc<Described>, allows_info: bool) -> Self {
        Self {
            described: Some(described),
            allows_info,
        }
    }

    fn failed() -> Self {
        Self {
            described: None,
            allows_info: false,
        }
    }
}

/// The description behind a `wp_image_description_v1`, `None` when it failed (or is not one of
/// ours): what another protocol can use it for.
pub(crate) fn ready_description(object: &WpImageDescriptionV1) -> Option<Arc<Described>> {
    object.data::<ImageDescriptionData>()?.described.clone()
}

/// One `wp_image_description_reference_v1` (version 2): a handle on an image description that
/// another protocol hands out, which `wp_color_manager_v1.get_image_description` turns back into
/// an image description object. jff gives none out yet, [`init_reference`] is how a protocol that
/// does (an image capture source, say) makes one.
pub struct ReferenceData {
    described: Arc<Described>,
    /// Whether `get_information` is allowed on what it gives back, as the request that made the
    /// reference says.
    allows_info: bool,
}

/// Give the new `id` a reference to `described`.
pub fn init_reference(
    data_init: &mut DataInit<'_, JffState>,
    id: New<WpImageDescriptionReferenceV1>,
    described: Arc<Described>,
    allows_info: bool,
) -> WpImageDescriptionReferenceV1 {
    data_init.init(
        id,
        ReferenceData {
            described,
            allows_info,
        },
    )
}

/// The parameters one `wp_image_description_creator_params_v1` has so far.
pub struct ParamsCreator {
    builder: Mutex<ParamsBuilder>,
}

impl ParamsCreator {
    /// For a client that bound `version` of the protocol, whose rules differ from version 2 on.
    fn new(version: u32) -> Self {
        Self {
            builder: Mutex::new(ParamsBuilder::for_version(version)),
        }
    }
}

/// A new image description that failed: `failed` says why, and the object only waits to be
/// destroyed.
fn init_failed(
    data_init: &mut DataInit<'_, JffState>,
    id: New<WpImageDescriptionV1>,
    cause: wp_image_description_v1::Cause,
    message: &str,
) {
    let object = data_init.init(id, ImageDescriptionData::failed());
    object.failed(cause, message.to_string());
}

/// A new image description for a client that is disconnected right after (a protocol error):
/// the id still has to be given an object.
fn init_dead(data_init: &mut DataInit<'_, JffState>, id: New<WpImageDescriptionV1>) {
    data_init.init(id, ImageDescriptionData::failed());
}

/// A new image description that is ready, and says so: `ready2` with the 64-bit identity for a
/// client of version 2 or later, `ready` with the 32-bit one for version 1 (the deprecated event
/// is not sent from version 2 on). `version` is the one of the object the request was made on,
/// which a new object shares. A version 1 client cannot be told an identity that does not fit 32
/// bits, so it is told the description failed.
fn init_ready(
    data_init: &mut DataInit<'_, JffState>,
    id: New<WpImageDescriptionV1>,
    described: Arc<Described>,
    allows_info: bool,
    version: u32,
) {
    let identity = described.identity;
    if version < 2 && short_identity(identity).is_none() {
        init_failed(
            data_init,
            id,
            wp_image_description_v1::Cause::OperatingSystem,
            "out of image description numbers",
        );
        return;
    }
    let object = data_init.init(id, ImageDescriptionData::ready(described, allows_info));
    send_ready(&object, identity);
}

/// The `ready` event that fits the version of `object`.
fn send_ready(object: &WpImageDescriptionV1, identity: u64) {
    if object.version() >= 2 {
        let (hi, lo) = split_identity(identity);
        object.ready2(hi, lo);
    } else if let Some(short) = short_identity(identity) {
        object.ready(short);
    }
}

// ---- the global ------------------------------------------------------------------------------

impl GlobalDispatch<WpColorManagerV1, ()> for JffState {
    fn bind(
        _state: &mut JffState,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpColorManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, JffState>,
    ) {
        let manager = data_init.init(resource, ());
        let version = manager.version();
        for intent in supported_intents(version) {
            if let Ok(intent) = wp_color_manager_v1::RenderIntent::try_from(intent.raw()) {
                manager.supported_intent(intent);
            }
        }
        // What is offered depends on the version the client bound: a feature that came with a
        // later one is not announced, and a deprecated name is not announced from version 2 on.
        for feature in supported_features(version) {
            if let Ok(feature) = wp_color_manager_v1::Feature::try_from(feature.raw()) {
                manager.supported_feature(feature);
            }
        }
        for tf in SUPPORTED_TFS {
            if let Ok(tf) = wp_color_manager_v1::TransferFunction::try_from(tf.wire_raw(version)) {
                manager.supported_tf_named(tf);
            }
        }
        for primaries in SUPPORTED_PRIMARIES {
            if let Ok(primaries) = wp_color_manager_v1::Primaries::try_from(primaries.raw()) {
                manager.supported_primaries_named(primaries);
            }
        }
        manager.done();
    }
}

impl Dispatch<WpColorManagerV1, ()> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &WpColorManagerV1,
        request: wp_color_manager_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        use wp_color_manager_v1::{Error, Request};

        match request {
            Request::Destroy => {}
            Request::GetOutput { id, output } => {
                let object = data_init.init(
                    id,
                    ColorOutput {
                        output: Output::from_resource(&output),
                    },
                );
                state.color_management.outputs.retain(|o| o.is_alive());
                state.color_management.outputs.push(object);
            }
            Request::GetSurface { id, surface } => {
                let taken = with_states(&surface, |states| {
                    states
                        .data_map
                        .get_or_insert_threadsafe(HasColorObject::default)
                        .0
                        .swap(true, Ordering::SeqCst)
                });
                // The new id has to be initialised even when the request is an error.
                data_init.init(
                    id,
                    ColorSurface {
                        surface,
                        owner: !taken,
                    },
                );
                if taken {
                    resource.post_error(
                        Error::SurfaceExists,
                        "the surface already has a color management object",
                    );
                }
            }
            Request::GetSurfaceFeedback { id, surface } => {
                let name = feedback_output_name(
                    &state.outputs,
                    &state.windows_on_transient_outputs(),
                    &surface,
                );
                let told = state.color_management.output_description(&name).identity;
                let object = data_init.init(
                    id,
                    ColorFeedback {
                        surface,
                        told: AtomicU64::new(told),
                    },
                );
                state.color_management.feedbacks.retain(|f| f.is_alive());
                state.color_management.feedbacks.push(object);
            }
            Request::CreateIccCreator { obj } => {
                data_init.init(obj, IccCreator::default());
            }
            Request::CreateParametricCreator { obj } => {
                data_init.init(obj, ParamsCreator::new(resource.version()));
            }
            Request::CreateWindowsScrgb { image_description } => {
                // A pre-defined description, always ready. `get_information` is allowed on it
                // (what `info` says about it is exact), which can only spare a client an error.
                match state
                    .color_management
                    .describe(ImageDescription::windows_scrgb())
                {
                    Some(described) => init_ready(
                        data_init,
                        image_description,
                        described,
                        true,
                        resource.version(),
                    ),
                    None => init_failed(
                        data_init,
                        image_description,
                        wp_image_description_v1::Cause::OperatingSystem,
                        "out of image description numbers",
                    ),
                }
            }
            // Version 3. The protocol says this one does not allow `get_information`.
            Request::CreateWindowsBt2100 { image_description } => {
                match state
                    .color_management
                    .describe(ImageDescription::windows_bt2100())
                {
                    Some(described) => init_ready(
                        data_init,
                        image_description,
                        described,
                        false,
                        resource.version(),
                    ),
                    None => init_failed(
                        data_init,
                        image_description,
                        wp_image_description_v1::Cause::OperatingSystem,
                        "out of image description numbers",
                    ),
                }
            }
            // Version 2: the image description behind a reference from another protocol.
            Request::GetImageDescription {
                image_description,
                reference,
            } => match reference.data::<ReferenceData>() {
                Some(data) => init_ready(
                    data_init,
                    image_description,
                    data.described.clone(),
                    data.allows_info,
                    resource.version(),
                ),
                None => init_failed(
                    data_init,
                    image_description,
                    wp_image_description_v1::Cause::OperatingSystem,
                    "not a reference this compositor made",
                ),
            },
        }
    }
}

// ---- outputs and feedback ----------------------------------------------------------------------

impl Dispatch<WpColorManagementOutputV1, ColorOutput> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &WpColorManagementOutputV1,
        request: wp_color_management_output_v1::Request,
        data: &ColorOutput,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        if let wp_color_management_output_v1::Request::GetImageDescription { image_description } =
            request
        {
            let present = data
                .output
                .as_ref()
                .is_some_and(|output| state.outputs.contains(output));
            if !present {
                init_failed(
                    data_init,
                    image_description,
                    wp_image_description_v1::Cause::NoOutput,
                    "the output is gone",
                );
                return;
            }
            let name = data.output.as_ref().map(|o| o.name()).unwrap_or_default();
            let described = state.color_management.output_description(&name);
            init_ready(
                data_init,
                image_description,
                described,
                true,
                resource.version(),
            );
        }
    }
}

impl Dispatch<WpColorManagementSurfaceFeedbackV1, ColorFeedback> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &WpColorManagementSurfaceFeedbackV1,
        request: wp_color_management_surface_feedback_v1::Request,
        data: &ColorFeedback,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        use wp_color_management_surface_feedback_v1::{Error, Request};

        // Every description jff has is parametric, so both requests answer the same.
        let (Request::GetPreferred { image_description }
        | Request::GetPreferredParametric { image_description }) = request
        else {
            return;
        };
        if !data.surface.is_alive() {
            init_dead(data_init, image_description);
            resource.post_error(Error::Inert, "the wl_surface is gone");
            return;
        }
        let name = feedback_output_name(
            &state.outputs,
            &state.windows_on_transient_outputs(),
            &data.surface,
        );
        let described = state.color_management.output_description(&name);
        data.told.store(described.identity, Ordering::SeqCst);
        init_ready(
            data_init,
            image_description,
            described,
            true,
            resource.version(),
        );
    }
}

// ---- the surface -------------------------------------------------------------------------------

impl Dispatch<WpColorManagementSurfaceV1, ColorSurface> for JffState {
    fn request(
        _state: &mut JffState,
        _client: &Client,
        resource: &WpColorManagementSurfaceV1,
        request: wp_color_management_surface_v1::Request,
        data: &ColorSurface,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        use wp_color_management_surface_v1::{Error, Request};

        if matches!(request, Request::Destroy) || !data.owner {
            return; // `destroyed` unsets what was set
        }
        if !data.surface.is_alive() {
            resource.post_error(Error::Inert, "the wl_surface is gone");
            return;
        }
        match request {
            Request::SetImageDescription {
                image_description,
                render_intent,
            } => {
                let described = image_description
                    .data::<ImageDescriptionData>()
                    .and_then(|data| data.described.as_ref());
                let Some(described) = described else {
                    resource.post_error(
                        Error::ImageDescription,
                        "the image description is not ready",
                    );
                    return;
                };
                let intent = RenderIntent::from_raw(u32::from(render_intent))
                    .filter(|intent| intent.since() <= resource.version());
                let Some(intent) = intent else {
                    resource
                        .post_error(Error::RenderIntent, "the rendering intent is not supported");
                    return;
                };
                set_pending(
                    &data.surface,
                    Some(SurfaceColor {
                        description: described.description,
                        intent,
                    }),
                );
            }
            Request::UnsetImageDescription => set_pending(&data.surface, None),
            _ => {}
        }
    }

    /// The object is gone, by `destroy` or because its client left: the surface can have a new
    /// one, and what this one set is unset on the next commit.
    fn destroyed(
        _state: &mut JffState,
        _client: ClientId,
        _resource: &WpColorManagementSurfaceV1,
        data: &ColorSurface,
    ) {
        if !data.owner || !data.surface.is_alive() {
            return;
        }
        with_states(&data.surface, |states| {
            if let Some(has) = states.data_map.get::<HasColorObject>() {
                has.0.store(false, Ordering::SeqCst);
            }
            if states.cached_state.has::<SurfaceColorState>() {
                let mut cached = states.cached_state.get::<SurfaceColorState>();
                cached.pending().color = None;
            }
        });
    }
}

// ---- image descriptions ------------------------------------------------------------------------

impl Dispatch<WpImageDescriptionV1, ImageDescriptionData> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &WpImageDescriptionV1,
        request: wp_image_description_v1::Request,
        data: &ImageDescriptionData,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        use wp_image_description_v1::{Error, Request};

        if let Request::GetInformation { information } = request {
            // The new id has to be initialised even when the request is an error.
            let info = data_init.init(information, ());
            let Some(described) = data.described.as_ref() else {
                resource.post_error(Error::NotReady, "the image description is not ready");
                return;
            };
            if !data.allows_info {
                resource.post_error(
                    Error::NoInformation,
                    "this image description does not give information",
                );
                return;
            }
            // Not `send_info` here: its `done` destroys `info` while this request is still
            // being dispatched. See `flush_pending_info`.
            state
                .color_management
                .pending_info
                .push((info, described.description));
        }
    }
}

/// The name of the monitor a surface is shown on: its primary scanout output, the first monitor
/// before it has been drawn. Empty when there is none.
///
/// `virtual_ones` are the windows on virtual monitors, which show no frame to tell by.
fn feedback_output_name(
    outputs: &[Output],
    virtual_ones: &[(WlSurface, String)],
    surface: &WlSurface,
) -> String {
    if !virtual_ones.is_empty() {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if let Some((_, name)) = virtual_ones.iter().find(|(window, _)| *window == root) {
            return name.clone();
        }
    }
    with_states(surface, |states| {
        surface_primary_scanout_output(surface, states)
    })
    .or_else(|| outputs.first().cloned())
    .map(|output| output.name())
    .unwrap_or_default()
}

/// Bring what clients are told in line with the config and the monitors: the ICC profile of each
/// monitor as its own description, and the HDR descriptions. Runs at startup, on reload and when
/// monitors come and go. Only the clients of a monitor whose description changed are told.
pub fn sync_output_color(state: &mut JffState) {
    crate::zone!("sync_output_color");
    let names: Vec<String> = state.outputs.iter().map(|output| output.name()).collect();
    let before = told_identities(&state.color_management, &names);

    let mut read = Vec::new();
    for name in &names {
        let Some(path) = state
            .config
            .output(name)
            .and_then(|config| config.icc_profile.as_deref())
        else {
            continue;
        };
        match crate::feature::icc::load_description(path) {
            Ok(description) => {
                tracing::debug!("monitor {name}: color description from {}", path.display());
                read.push((name.clone(), description));
            }
            Err(err) => tracing::warn!(
                "monitor {name}: cannot describe {}: {err:#}",
                path.display()
            ),
        }
    }
    let manager = &mut state.color_management;
    let mut profiled = HashMap::new();
    for (name, description) in read {
        // A profile that did not change keeps its identity, so clients see no change.
        let kept = manager
            .profiled
            .get(&name)
            .filter(|told| told.description == description)
            .cloned();
        let Some(described) = kept.or_else(|| manager.describe(description)) else {
            continue;
        };
        profiled.insert(name, described);
    }
    manager.profiled = profiled;
    sync_hdr_descriptions(state);

    let after = told_identities(&state.color_management, &names);
    let changed: HashSet<String> = names
        .into_iter()
        .filter(|name| before.get(name) != after.get(name))
        .collect();
    if !changed.is_empty() {
        tracing::info!("the color description of {changed:?} changed");
        notify_changed(state, &changed);
    }
}

/// The identity of what clients are told about each of `names`.
fn told_identities(manager: &ColorManagement, names: &[String]) -> HashMap<String, u64> {
    names
        .iter()
        .map(|name| (name.clone(), manager.output_description(name).identity))
        .collect()
}

/// Take the HDR descriptions from the backend and say whether what clients are told about them changed.
fn sync_hdr_descriptions(state: &mut JffState) -> bool {
    let mut wanted = match &state.backend {
        crate::app::Backend::Tty(tty) => tty.hdr_descriptions(),
        crate::app::Backend::Winit(_) => state.winit_hdr_descriptions(),
    };
    wanted.extend(state.transient_outputs.hdr_descriptions());
    let manager = &mut state.color_management;
    let same = wanted.len() == manager.hdr.len()
        && wanted.iter().all(|(name, description)| {
            manager
                .hdr
                .get(name)
                .is_some_and(|told| told.description == *description)
        });
    if same {
        return false;
    }
    let mut hdr = HashMap::new();
    for (name, description) in wanted {
        let kept = manager
            .hdr
            .get(&name)
            .filter(|told| told.description == description)
            .cloned();
        let Some(described) = kept.or_else(|| manager.describe(description)) else {
            continue;
        };
        hdr.insert(name, described);
    }
    manager.hdr = hdr;
    true
}

/// Tell the clients of the monitors in `changed` that their description may have changed: the
/// output objects of those monitors, and the feedback objects of the surfaces on them. They ask
/// again.
fn notify_changed(state: &mut JffState, changed: &HashSet<String>) {
    let manager = &mut state.color_management;
    manager.outputs.retain(|o| o.is_alive());
    for output in &manager.outputs {
        let name = output
            .data::<ColorOutput>()
            .and_then(|data| data.output.as_ref())
            .map(|output| output.name());
        if name.is_some_and(|name| changed.contains(&name)) {
            output.image_description_changed();
        }
    }
    refresh_feedbacks(state);
}

/// Tell every surface feedback object whose surface has a preferred description other than the one
/// its client last got: because the description of its monitor changed, or because the surface is
/// now shown on another monitor. Call it after the clients' requests were dispatched, and when
/// surfaces may have moved.
pub fn refresh_feedbacks(state: &mut JffState) {
    state.color_management.feedbacks.retain(|f| f.is_alive());
    if state.color_management.feedbacks.is_empty() {
        return;
    }
    let virtual_ones = state.windows_on_transient_outputs();
    for feedback in &state.color_management.feedbacks {
        let Some(data) = feedback.data::<ColorFeedback>() else {
            continue;
        };
        if !data.surface.is_alive() {
            continue;
        }
        let name = feedback_output_name(&state.outputs, &virtual_ones, &data.surface);
        let identity = state.color_management.output_description(&name).identity;
        if data.told.swap(identity, Ordering::SeqCst) == identity {
            continue;
        }
        // `preferred_changed` is deprecated: from version 2 on `preferred_changed2` is sent
        // instead, with the 64-bit identity.
        if feedback.version() >= 2 {
            let (hi, lo) = split_identity(identity);
            feedback.preferred_changed2(hi, lo);
        } else if let Some(short) = short_identity(identity) {
            feedback.preferred_changed(short);
        }
    }
}

/// Send the events of the information objects queued by `get_information`. Call it right after
/// the clients' requests were dispatched, when no object is half-created any more.
pub fn flush_pending_info(state: &mut JffState) {
    for (info, description) in std::mem::take(&mut state.color_management.pending_info) {
        if info.is_alive() {
            send_info(&info, &description);
        }
    }
}

/// Tell an information object everything about a description, then `done`.
fn send_info(info: &WpImageDescriptionInfoV1, description: &ImageDescription) {
    for event in description.info() {
        match event {
            InfoEvent::Primaries([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]) => {
                info.primaries(r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y);
            }
            InfoEvent::PrimariesNamed(raw) => {
                if let Ok(named) = wp_color_manager_v1::Primaries::try_from(raw) {
                    info.primaries_named(named);
                }
            }
            InfoEvent::TfPower(exponent) => info.tf_power(exponent),
            InfoEvent::TfNamed(raw) => {
                // From version 2 the piecewise sRGB curve is `compound_power_2_4`: `srgb` is deprecated.
                let raw = match NamedTf::from_raw(raw) {
                    Some(tf) => tf.wire_raw(info.version()),
                    None => raw,
                };
                if let Ok(tf) = wp_color_manager_v1::TransferFunction::try_from(raw) {
                    info.tf_named(tf);
                }
            }
            InfoEvent::Luminances {
                min,
                max,
                reference,
            } => info.luminances(min, max, reference),
            InfoEvent::TargetPrimaries([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]) => {
                info.target_primaries(r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y);
            }
            InfoEvent::TargetLuminance { min, max } => info.target_luminance(min, max),
            InfoEvent::TargetMaxCll(cll) => info.target_max_cll(cll),
            InfoEvent::TargetMaxFall(fall) => info.target_max_fall(fall),
        }
    }
    info.done();
}

/// An information object has no requests: it only receives events.
impl Dispatch<WpImageDescriptionInfoV1, ()> for JffState {
    fn request(
        _state: &mut JffState,
        _client: &Client,
        _resource: &WpImageDescriptionInfoV1,
        _request: <WpImageDescriptionInfoV1 as Resource>::Request,
        _data: &(),
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
    }
}

/// A reference has one request, `destroy`, and the generated code takes care of it.
impl Dispatch<WpImageDescriptionReferenceV1, ReferenceData> for JffState {
    fn request(
        _state: &mut JffState,
        _client: &Client,
        _resource: &WpImageDescriptionReferenceV1,
        _request: wp_image_description_reference_v1::Request,
        _data: &ReferenceData,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
    }
}

/// The most an ICC profile may be, as the protocol says: 32 MiB.
const MAX_ICC_SIZE: u32 = 32 * 1024 * 1024;

/// Why a profile could not be read from the fd of `set_icc_file`.
enum IccReadError {
    /// The client broke a rule of the protocol.
    Protocol(wp_image_description_creator_icc_v1::Error, &'static str),
    /// The system failed, whatever the client sent.
    System(std::io::Error),
}

/// Read `length` bytes at `offset` of `fd`, checking what the protocol asks of the request: not
/// empty and no more than 32 MiB, seekable and readable, and within the file.
fn read_icc_file(fd: OwnedFd, offset: u32, length: u32) -> Result<Vec<u8>, IccReadError> {
    use std::io::Seek;
    use std::os::unix::fs::FileExt;
    use wp_image_description_creator_icc_v1::Error;

    /// What reading a file that was not opened for reading gives (Linux's EBADF).
    const EBADF: i32 = 9;

    if length == 0 || length > MAX_ICC_SIZE {
        return Err(IccReadError::Protocol(
            Error::BadSize,
            "the ICC profile is empty or bigger than 32 MiB",
        ));
    }
    let mut file = std::fs::File::from(fd);
    if file.stream_position().is_err() {
        return Err(IccReadError::Protocol(
            Error::BadFd,
            "the ICC file is not seekable",
        ));
    }
    let size = file.metadata().map_err(IccReadError::System)?.len();
    if u64::from(offset) + u64::from(length) > size {
        return Err(IccReadError::Protocol(
            Error::OutOfFile,
            "the ICC profile reaches beyond the end of the file",
        ));
    }
    let mut data = vec![0u8; length as usize];
    match file.read_exact_at(&mut data, u64::from(offset)) {
        Ok(()) => Ok(data),
        Err(err)
            if err.raw_os_error() == Some(EBADF)
                || err.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            Err(IccReadError::Protocol(
                Error::BadFd,
                "the ICC file is not readable",
            ))
        }
        Err(err) => Err(IccReadError::System(err)),
    }
}

/// The ICC creator: the profile is read when it is set, and turned into a description by `create`.
/// A profile that is not what the protocol asks for (version 2 or 4, display or color space class,
/// RGB) or has nothing to draw from makes a description that fails with `unsupported`.
impl Dispatch<WpImageDescriptionCreatorIccV1, IccCreator> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &WpImageDescriptionCreatorIccV1,
        request: wp_image_description_creator_icc_v1::Request,
        data: &IccCreator,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        use wp_image_description_creator_icc_v1::{Error, Request};

        let mut file = data.profile.lock().unwrap_or_else(PoisonError::into_inner);
        match request {
            Request::SetIccFile {
                icc_profile,
                offset,
                length,
            } => {
                if !matches!(*file, IccFile::Unset) {
                    resource.post_error(Error::AlreadySet, "the ICC file is set already");
                    return;
                }
                match read_icc_file(icc_profile, offset, length) {
                    Ok(bytes) => *file = IccFile::Data(bytes),
                    Err(IccReadError::Protocol(error, message)) => {
                        resource.post_error(error, message);
                    }
                    Err(IccReadError::System(err)) => {
                        tracing::warn!("color management: cannot read an ICC profile: {err}");
                        *file = IccFile::Unreadable;
                    }
                }
            }
            Request::Create { image_description } => {
                match std::mem::take(&mut *file) {
                    IccFile::Unset => {
                        init_dead(data_init, image_description);
                        resource.post_error(Error::IncompleteSet, "the ICC file is not set");
                    }
                    IccFile::Unreadable => init_failed(
                        data_init,
                        image_description,
                        wp_image_description_v1::Cause::OperatingSystem,
                        "the ICC profile could not be read",
                    ),
                    IccFile::Data(bytes) => match crate::feature::icc::client_description(&bytes) {
                        Ok(description) => match state.color_management.describe(description) {
                            // The protocol says `get_information` is not allowed on it.
                            Some(described) => init_ready(
                                data_init,
                                image_description,
                                described,
                                false,
                                resource.version(),
                            ),
                            None => init_failed(
                                data_init,
                                image_description,
                                wp_image_description_v1::Cause::OperatingSystem,
                                "out of image description numbers",
                            ),
                        },
                        Err(reason) => {
                            tracing::debug!(
                                "color management: ICC profile not supported: {reason}"
                            );
                            init_failed(
                                data_init,
                                image_description,
                                wp_image_description_v1::Cause::Unsupported,
                                reason,
                            );
                        }
                    },
                }
            }
        }
    }
}

impl Dispatch<WpImageDescriptionCreatorParamsV1, ParamsCreator> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &WpImageDescriptionCreatorParamsV1,
        request: wp_image_description_creator_params_v1::Request,
        data: &ParamsCreator,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        use wp_image_description_creator_params_v1::Request;

        let mut builder = data.builder.lock().unwrap_or_else(PoisonError::into_inner);
        let result = match request {
            Request::SetTfNamed { tf } => builder.set_tf_named(u32::from(tf)),
            Request::SetTfPower { eexp } => builder.set_tf_power(eexp),
            Request::SetPrimariesNamed { primaries } => {
                builder.set_primaries_named(u32::from(primaries))
            }
            Request::SetPrimaries {
                r_x,
                r_y,
                g_x,
                g_y,
                b_x,
                b_y,
                w_x,
                w_y,
            } => builder.set_primaries([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]),
            Request::SetLuminances {
                min_lum,
                max_lum,
                reference_lum,
            } => builder.set_luminances(min_lum, max_lum, reference_lum),
            Request::SetMasteringDisplayPrimaries {
                r_x,
                r_y,
                g_x,
                g_y,
                b_x,
                b_y,
                w_x,
                w_y,
            } => builder.set_mastering_display_primaries([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]),
            Request::SetMasteringLuminance { min_lum, max_lum } => {
                builder.set_mastering_luminance(min_lum, max_lum)
            }
            Request::SetMaxCll { max_cll } => {
                builder.set_max_cll(max_cll);
                Ok(())
            }
            Request::SetMaxFall { max_fall } => {
                builder.set_max_fall(max_fall);
                Ok(())
            }
            Request::Create { image_description } => {
                let built = std::mem::take(&mut *builder).build();
                drop(builder);
                match built {
                    Ok(description) => match state.color_management.describe(description) {
                        Some(described) => init_ready(
                            data_init,
                            image_description,
                            described,
                            false,
                            resource.version(),
                        ),
                        None => init_failed(
                            data_init,
                            image_description,
                            wp_image_description_v1::Cause::OperatingSystem,
                            "out of image description numbers",
                        ),
                    },
                    Err(CreateError::Unsupported(reason)) => {
                        tracing::debug!("color management: description not supported: {reason}");
                        init_failed(
                            data_init,
                            image_description,
                            wp_image_description_v1::Cause::Unsupported,
                            reason,
                        );
                    }
                    Err(CreateError::Protocol(violation)) => {
                        init_dead(data_init, image_description);
                        resource.post_error(violation.error.code(), violation.message);
                    }
                }
                return;
            }
        };
        if let Err(violation) = result {
            resource.post_error(violation.error.code(), violation.message);
        }
    }
}
