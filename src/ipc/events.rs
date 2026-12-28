//! The events behind `jff msg watch` (see the doc header of `ipc.rs` for the wire format).
//!
//! Nothing here knows about Smithay. `JffState::take_snapshot` copies what a panel cares about
//! into a `Snapshot` of plain values. `diff` compares two of them and returns the `Event`s that
//! turn the old one into the new one. Comparing instead of calling an `emit` from every place
//! that changes something means a change can't be forgotten, and a burst (a drag) costs one
//! event per loop iteration.

use std::collections::{HashMap, HashSet};

use crate::primitives::color::ImageDescription;
use crate::primitives::color_names::{gamut_class, primaries_name, transfer_name, white_name};
use crate::primitives::json::{json_opt, json_str};

// ---- groups -----------------------------------------------------------------------------------

/// A kind of event a client can ask for: `watch windows workspaces` only sends those.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Windows appearing, going away, or changing title, app id, size, position, state.
    Windows,
    /// The window the user works in changed.
    Focus,
    /// The shown workspace, or the workspace count, changed.
    Workspaces,
    /// Monitors added, removed, or changed.
    Outputs,
    /// Overview, screenshot selection and the session lock opening or closing.
    Modes,
    /// Menus and popovers appearing or going away.
    Popups,
    /// Panels, bars, launchers and wallpapers (layer-shell surfaces) appearing or going away.
    Layers,
    /// Mouse button presses, with what was under the pointer.
    Clicks,
    /// DBus objects apps tied to a window or to themselves (xdg-dbus-annotation).
    DbusAnnotation,
    /// The keyboard layouts and the one in use.
    Keyboard,
}

impl Group {
    /// Group names as typed on the command line, for error messages.
    pub const NAMES: &'static str =
        "windows, focus, workspaces, outputs, modes, popups, layers, clicks, dbus-annotation, keyboard";

    pub fn parse(word: &str) -> Option<Group> {
        match word {
            "windows" => Some(Group::Windows),
            "focus" => Some(Group::Focus),
            "workspaces" => Some(Group::Workspaces),
            "outputs" => Some(Group::Outputs),
            "modes" => Some(Group::Modes),
            "popups" => Some(Group::Popups),
            "layers" => Some(Group::Layers),
            "clicks" => Some(Group::Clicks),
            "dbus-annotation" => Some(Group::DbusAnnotation),
            "keyboard" => Some(Group::Keyboard),
            _ => None,
        }
    }

    fn bit(self) -> u16 {
        1 << (self as u8)
    }
}

/// The groups one watcher asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupSet(u16);

impl GroupSet {
    pub const ALL: GroupSet = GroupSet(0b11_1111_1111);

    /// No groups named means all of them.
    pub fn from_groups(groups: &[Group]) -> GroupSet {
        if groups.is_empty() {
            return GroupSet::ALL;
        }
        GroupSet(groups.iter().fold(0, |bits, group| bits | group.bit()))
    }

    pub fn contains(self, group: Group) -> bool {
        self.0 & group.bit() != 0
    }
}

// ---- the state a panel can see ----------------------------------------------------------------

/// One window, as `window_json` shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u64,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
    /// The window is minimized: out of sight until `unminimize`, a taskbar or an activation
    /// request brings it back. A window in the scratchpad is not minimized.
    pub minimized: bool,
    pub fullscreen: bool,
    /// Whether the window has the keyboard. `diff` ignores it, `Snapshot::focused` is what
    /// produces `focus` events.
    pub focused: bool,
    /// The window asked for attention and hasn't had the keyboard since.
    pub urgent: bool,
    /// The window stays above the ones that are not (`always-on-top`).
    pub always_on_top: bool,
    /// The window is shown on every workspace of its monitor (`sticky`), `workspace` then follows the shown one.
    pub sticky: bool,
    /// The window belongs to the scratchpad, shown or away (`move-to-scratchpad`).
    pub scratchpad: bool,
    /// The window is out of sight on purpose: minimized, or away in the scratchpad.
    pub hidden: bool,
    /// The app behind the window is frozen (`toggle-freeze`): it runs no code, so the window
    /// does not redraw or answer, and gets no pointer input. Every window of a frozen app is.
    pub frozen: bool,
    pub output: Option<String>,
    /// The workspace the window lives on, counting from 1.
    pub workspace: usize,
    /// Process id of the client that owns the window, from the Wayland socket's peer
    /// credentials. Null when jff can't tell. Windows of one client share it, and for an
    /// X11 window it is xwayland-satellite's pid, not the X11 app's.
    pub pid: Option<u32>,
    /// The tiling container the window is a member of, `None` for a window in none.
    pub container: Option<ContainerRef>,
    /// The tag of the window that rules see: the one the user gave it (a rule or the `tag`
    /// command), else the one the app set with xdg-toplevel-tag. `None` when it has neither.
    pub tag: Option<String>,
    /// The icon the app gave the window itself (xdg-toplevel-icon), `None` when it gave none.
    pub icon: Option<IconRef>,
    /// The window holds the pointer in place and is told how the mouse moves (a game that turns
    /// its camera with it).
    pub pointer_locked: bool,
    /// The seat of a player it is on (`run-on-seat`), `None` for the PC's own.
    pub seat: Option<String>,
}

/// The icon an app set for its window: by theme name, and as a file a script can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconRef {
    /// The theme name the app set, `None` when it set pictures only.
    pub name: Option<String>,
    /// An image file of the icon: the theme's file when `name` can be found, else a PNG that jff
    /// wrote of the largest picture the app set. `None` when there is no such file.
    pub path: Option<String>,
}

impl IconRef {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"name\":{},\"path\":{}}}",
            json_opt(self.name.as_deref()),
            json_opt(self.path.as_deref())
        )
    }
}

/// The tiling container a window is a member of: what a window says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerRef {
    pub id: u64,
    pub name: Option<String>,
}

impl ContainerRef {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"id\":{},\"name\":{}}}",
            self.id,
            json_opt(self.name.as_deref())
        )
    }
}

/// The JSON of a window's container: the object, or null.
fn json_container(container: Option<&ContainerRef>) -> String {
    container.map_or_else(|| "null".to_string(), ContainerRef::to_json)
}

/// One tiling container, as the `containers` command lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerInfo {
    pub id: u64,
    pub name: Option<String>,
    /// The workspace it sits on, counting from 1.
    pub workspace: usize,
    pub output: Option<String>,
    /// The rectangle its windows are laid out in, `None` until it has been laid out.
    pub area: Option<(i32, i32, i32, i32)>,
    /// The window ids of its windows, in tree order.
    pub windows: Vec<u64>,
    /// The window that has the focus inside it.
    pub focused: Option<u64>,
    /// The window that is maximized inside it, if one is.
    pub maximized: Option<u64>,
}

impl ContainerInfo {
    pub fn to_json(&self) -> String {
        let (x, y, width, height) = match self.area {
            Some((x, y, w, h)) => (x.to_string(), y.to_string(), w.to_string(), h.to_string()),
            None => (
                "null".to_string(),
                "null".to_string(),
                "null".to_string(),
                "null".to_string(),
            ),
        };
        let windows: Vec<String> = self.windows.iter().map(u64::to_string).collect();
        format!(
            "{{\"id\":{},\"name\":{},\"workspace\":{},\"output\":{},\"x\":{x},\"y\":{y},\
             \"width\":{width},\"height\":{height},\"windows\":[{}],\"focused\":{},\"maximized\":{}}}",
            self.id,
            json_opt(self.name.as_deref()),
            self.workspace,
            json_opt(self.output.as_deref()),
            windows.join(","),
            json_id(self.focused),
            json_id(self.maximized),
        )
    }
}

impl WindowInfo {
    /// The JSON object members, without braces (events splice them in flat).
    fn members(&self) -> String {
        format!(
            "\"id\":{},\"app_id\":{},\"title\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\
             \"maximized\":{},\"minimized\":{},\"fullscreen\":{},\"focused\":{},\"urgent\":{},\"always_on_top\":{},\"sticky\":{},\"scratchpad\":{},\"hidden\":{},\"frozen\":{},\"output\":{},\"workspace\":{},\"pid\":{},\"container\":{},\"tag\":{},\"icon\":{},\"pointer_locked\":{},\"seat\":{}",
            self.id,
            json_opt(self.app_id.as_deref()),
            json_opt(self.title.as_deref()),
            self.x,
            self.y,
            self.width,
            self.height,
            self.maximized,
            self.minimized,
            self.fullscreen,
            self.focused,
            self.urgent,
            self.always_on_top,
            self.sticky,
            self.scratchpad,
            self.hidden,
            self.frozen,
            json_opt(self.output.as_deref()),
            self.workspace,
            self.pid.map_or_else(|| "null".to_string(), |pid| pid.to_string()),
            json_container(self.container.as_ref()),
            json_opt(self.tag.as_deref()),
            self.icon
                .as_ref()
                .map_or_else(|| "null".to_string(), IconRef::to_json),
            self.pointer_locked,
            self.seat
                .as_deref()
                .map_or_else(|| "null".to_string(), json_str),
        )
    }

    pub fn to_json(&self) -> String {
        format!("{{{}}}", self.members())
    }
}

/// One monitor, and the area it covers in the shared space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// The workspace this monitor shows, counting from 1. With `workspaces { per-output }` every
    /// monitor has its own, otherwise they all show the shared one.
    pub workspace: usize,
    /// The monitor's primary plane is showing a client's buffer directly (direct scanout), not
    /// a frame jff composited. Always false on winit.
    pub scanout: bool,
    /// The monitor is running with variable refresh rate (`adaptive-sync`) right now. With
    /// `fullscreen` it follows a fullscreen window on top, always false on winit.
    pub adaptive_sync: bool,
    /// The monitor is switched on. False while `dpms off`, `dpms-timeout` or a power-management
    /// client has it off. Always true on winit.
    pub powered: bool,
    /// An idle inhibitor or the focused fullscreen window keeps the monitor from being switched
    /// off by `dpms-timeout` right now.
    pub idle_held: bool,
    /// How jff takes the monitor's colors to be.
    pub color: OutputColor,
    /// HDR: what is asked for, what the monitor really does, and how.
    pub hdr: OutputHdr,
}

impl OutputInfo {
    fn members(&self) -> String {
        format!(
            "\"name\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"workspace\":{},\"scanout\":{},\"adaptive_sync\":{},\"powered\":{},\"idle_held\":{},\"color\":{},\"hdr\":{}",
            json_str(&self.name),
            self.x,
            self.y,
            self.width,
            self.height,
            self.workspace,
            self.scanout,
            self.adaptive_sync,
            self.powered,
            self.idle_held,
            self.color.to_json(),
            self.hdr.to_json(),
        )
    }

    pub fn to_json(&self) -> String {
        format!("{{{}}}", self.members())
    }

    /// [`Self::to_json`] with `focused` added, for the `outputs` request: whether this is the monitor the user is working on.
    pub fn to_json_focused(&self, focused: bool) -> String {
        format!("{{{},\"focused\":{}}}", self.members(), focused)
    }
}

/// The colors of a monitor, as jff takes them to be and tells clients (`wp_color_management_v1`).
///
/// `primaries`, `transfer` and `white` are those of the monitor's ICC profile, or of sRGB when
/// there is none (or it can't be read): that is what a client is told the monitor looks like.
/// `gamut` says how much of that is known. Without a readable profile jff knows nothing about
/// the panel, so it is `unknown` whatever the numbers say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputColor {
    /// The `icc-profile` of the monitor's config, if it has one, readable or not.
    pub profile: Option<String>,
    /// `srgb`, `display-p3`, `bt2020`, `adobe-rgb`, `dci-p3`, `pal` or `ntsc`, or `None` when
    /// the primaries are not one of those.
    pub primaries: Option<String>,
    /// `srgb`, `gamma22`, `gamma28`, or `power:EXPONENT`.
    pub transfer: String,
    /// `d65`, `d50`, `dci`, or `xy:X,Y`.
    pub white: String,
    /// `srgb`, `wide`, or `unknown`.
    pub gamut: String,
    /// The profile was found and is a profile jff can read. False without one, too: tell the
    /// two apart with `profile`.
    pub icc_readable: bool,
}

impl OutputColor {
    /// The colors of a monitor whose `description` jff got from `profile`. `description` is
    /// sRGB for a monitor without a readable profile.
    pub fn new(
        profile: Option<String>,
        description: &ImageDescription,
        icc_readable: bool,
    ) -> Self {
        let gamut = if icc_readable {
            gamut_class(&description.primaries)
        } else {
            "unknown"
        };
        Self {
            profile,
            primaries: primaries_name(&description.primaries).map(str::to_string),
            transfer: transfer_name(description.tf),
            white: white_name(description.primaries.white),
            gamut: gamut.to_string(),
            icc_readable,
        }
    }

    pub fn to_json(&self) -> String {
        format!(
            "{{\"profile\":{},\"primaries\":{},\"transfer\":{},\"white\":{},\"gamut\":{},\"icc_readable\":{}}}",
            json_opt(self.profile.as_deref()),
            json_opt(self.primaries.as_deref()),
            json_str(&self.transfer),
            json_str(&self.white),
            json_str(&self.gamut),
            self.icc_readable,
        )
    }
}

/// A monitor with no profile: sRGB, of which nothing is known.
impl Default for OutputColor {
    fn default() -> Self {
        Self::new(None, &ImageDescription::srgb(), false)
    }
}

/// HDR on a monitor, as `outputs` and `watch` report it.
///
/// `requested` is the config's `hdr` (or `jff msg hdr on`), `active` is whether the monitor is
/// really drawn and signalled as HDR. The members that describe the signal (`eotf`, `peak`,
/// `peak_source`, `bits`) are `None` while it is not active, `sdr_white` is always the level
/// that is configured, so a bar can show it before HDR turns on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputHdr {
    pub requested: bool,
    pub active: bool,
    /// Why a requested HDR is not active. `None` when it is, or when it is not requested.
    pub reason: Option<String>,
    /// `PQ` or `HLG`.
    pub eotf: Option<String>,
    /// Peak luminance the frame is mapped to and the monitor is told, in cd/m².
    pub peak: Option<u32>,
    /// `edid`, `hdr-peak`, or `assumed` when neither gave a peak.
    pub peak_source: Option<String>,
    /// SDR white in cd/m² (`sdr-white`, 203 by default).
    pub sdr_white: u32,
    /// Bits per color the picture is carried and dithered at.
    pub bits: Option<u32>,
    /// A night light tint is applied to the picture.
    pub night_light: bool,
    /// `max_cll` of the window on the primary plane, `None` when there is none or it says none.
    pub max_cll: Option<u32>,
    /// `max_fall` of the window on the primary plane, `None` when there is none or it says none.
    pub max_fall: Option<u32>,
    /// The primary plane shows a client's buffer directly (the same as `scanout` of the monitor).
    pub scanout: bool,
    /// Why an HDR monitor is not scanning out directly. `None` while it does, and on a monitor
    /// that is not active.
    pub scanout_reason: Option<String>,
}

impl OutputHdr {
    /// A virtual monitor made with `hdr`.
    pub fn virtual_monitor(peak: u32) -> Self {
        Self {
            requested: true,
            active: true,
            eotf: Some("PQ".to_string()),
            peak: Some(peak),
            peak_source: Some("hdr-peak".to_string()),
            bits: Some(10),
            ..Self::default()
        }
    }
}

/// An SDR monitor with nothing asked for.
impl Default for OutputHdr {
    fn default() -> Self {
        Self {
            requested: false,
            active: false,
            reason: None,
            eotf: None,
            peak: None,
            peak_source: None,
            sdr_white: crate::primitives::hdr_output::DEFAULT_SDR_WHITE,
            bits: None,
            night_light: false,
            max_cll: None,
            max_fall: None,
            scanout: false,
            scanout_reason: None,
        }
    }
}

impl OutputHdr {
    pub fn to_json(&self) -> String {
        let number = |n: Option<u32>| n.map_or_else(|| "null".to_string(), |n| n.to_string());
        let content = if self.max_cll.is_none() && self.max_fall.is_none() {
            "null".to_string()
        } else {
            format!(
                "{{\"max_cll\":{},\"max_fall\":{}}}",
                number(self.max_cll),
                number(self.max_fall)
            )
        };
        format!(
            "{{\"requested\":{},\"active\":{},\"reason\":{},\"eotf\":{},\"peak\":{},\"peak_source\":{},\"sdr_white\":{},\"bits\":{},\"night_light\":{},\"content_light\":{},\"scanout\":{{\"active\":{},\"reason\":{}}}}}",
            self.requested,
            self.active,
            json_opt(self.reason.as_deref()),
            json_opt(self.eotf.as_deref()),
            number(self.peak),
            json_opt(self.peak_source.as_deref()),
            self.sdr_white,
            number(self.bits),
            self.night_light,
            content,
            self.scanout,
            json_opt(self.scanout_reason.as_deref()),
        )
    }
}

/// A menu or popover that is showing. `x`, `y` is its top-left in the shared space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopupInfo {
    pub id: u64,
    /// The window it belongs to, if it belongs to a window.
    pub window: Option<u64>,
    /// The layer surface it belongs to, if it belongs to a panel.
    pub layer: Option<u64>,
    /// Namespace of that layer surface (the same `namespace` `layers` shows), if any.
    pub layer_namespace: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PopupInfo {
    fn members(&self) -> String {
        let mut out = format!(
            "\"id\":{},\"window\":{},\"layer\":{}",
            self.id,
            json_id(self.window),
            json_id(self.layer),
        );
        if let Some(namespace) = &self.layer_namespace {
            out.push_str(&format!(",\"layer_namespace\":{}", json_str(namespace)));
        }
        out.push_str(&format!(
            ",\"x\":{},\"y\":{},\"width\":{},\"height\":{}",
            self.x, self.y, self.width, self.height
        ));
        out
    }

    pub fn to_json(&self) -> String {
        format!("{{{}}}", self.members())
    }
}

/// What a mouse button press landed on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClickTarget {
    /// A window (`id` is the window id).
    Window {
        id: Option<u64>,
        app_id: Option<String>,
        title: Option<String>,
    },
    /// A panel, bar, launcher or wallpaper, or a menu of one (`popup`).
    Layer {
        id: u64,
        namespace: String,
        layer: String,
        output: Option<String>,
        popup: bool,
    },
    /// Nothing: empty desktop.
    None,
}

/// A button press, with the pointer position in the shared space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClickInfo {
    pub button: u32,
    pub x: i32,
    pub y: i32,
    pub target: ClickTarget,
}

impl ClickInfo {
    fn members(&self) -> String {
        let head = format!(
            "\"button\":{},\"x\":{},\"y\":{}",
            self.button, self.x, self.y
        );
        match &self.target {
            ClickTarget::Window { id, app_id, title } => format!(
                "{head},\"target\":\"window\",\"id\":{},\"app_id\":{},\"title\":{}",
                json_id(*id),
                json_opt(app_id.as_deref()),
                json_opt(title.as_deref())
            ),
            ClickTarget::Layer {
                id,
                namespace,
                layer,
                output,
                popup,
            } => format!(
                "{head},\"target\":\"layer\",\"id\":{id},\"namespace\":{},\"layer\":{},\"output\":{},\"popup\":{popup}",
                json_str(namespace),
                json_str(layer),
                json_opt(output.as_deref())
            ),
            ClickTarget::None => format!("{head},\"target\":null"),
        }
    }
}

/// A panel, bar, launcher or wallpaper (a layer-shell surface).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerInfo {
    pub id: u64,
    pub namespace: String,
    /// `background`, `bottom`, `top` or `overlay`.
    pub layer: String,
    pub output: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// `layer-all hide` put it aside: it is not drawn and holds no room, `x`, `y`, `width` and
    /// `height` are where it was.
    pub hidden: bool,
}

impl LayerInfo {
    fn members(&self) -> String {
        format!(
            "\"id\":{},\"namespace\":{},\"layer\":{},\"output\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"hidden\":{}",
            self.id,
            json_str(&self.namespace),
            json_str(&self.layer),
            json_str(&self.output),
            self.x,
            self.y,
            self.width,
            self.height,
            self.hidden
        )
    }

    pub fn to_json(&self) -> String {
        format!("{{{}}}", self.members())
    }
}

/// A DBus object an app tied to one of its windows, or to itself (xdg-dbus-annotation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbusAnnotationInfo {
    pub id: u64,
    /// The window it belongs to, `None` for an annotation of the app itself.
    pub window: Option<u64>,
    /// Process id of the app, from the Wayland socket's peer credentials, `None` when jff
    /// can't tell.
    pub pid: Option<u32>,
    /// The interface the object is expected to implement.
    pub interface: String,
    /// Bus name of the service, `None` until the app has set an address.
    pub service_name: Option<String>,
    /// Object path on that service, `None` until the app has set an address.
    pub object_path: Option<String>,
}

impl DbusAnnotationInfo {
    fn members(&self) -> String {
        format!(
            "\"id\":{},\"window\":{},\"pid\":{},\"interface\":{},\"service_name\":{},\"object_path\":{}",
            self.id,
            json_id(self.window),
            self.pid.map_or_else(|| "null".to_string(), |pid| pid.to_string()),
            json_str(&self.interface),
            json_opt(self.service_name.as_deref()),
            json_opt(self.object_path.as_deref()),
        )
    }

    pub fn to_json(&self) -> String {
        format!("{{{}}}", self.members())
    }
}

/// One layout of the keymap, as `keyboard-layouts` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardLayout {
    /// Position in the keymap, counting from 1.
    pub index: usize,
    /// The name xkb gives the layout, as the keymap spells it (`English (US)`).
    pub name: String,
    /// The `layout` entry of the config the layout was built from (`us`), `None` when jff can't
    /// tell which one it is.
    pub code: Option<String>,
    /// The `variant` entry that goes with `code`, `None` for the default variant.
    pub variant: Option<String>,
}

impl KeyboardLayout {
    fn members(&self) -> String {
        format!(
            "\"index\":{},\"name\":{},\"code\":{},\"variant\":{}",
            self.index,
            json_str(&self.name),
            json_opt(self.code.as_deref()),
            json_opt(self.variant.as_deref()),
        )
    }

    pub fn to_json(&self) -> String {
        format!("{{{}}}", self.members())
    }
}

/// The layouts of the keymap on the seat and the one in use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyboardInfo {
    /// The `index` of the layout in use, `None` when the seat has no keyboard.
    pub active: Option<usize>,
    /// Every layout of the keymap, in keymap order.
    pub layouts: Vec<KeyboardLayout>,
}

impl KeyboardInfo {
    /// Describe a keymap that has the layouts `names` (in keymap order) with `active` (counting
    /// from 0) in use. `layout` and `variant` are the comma separated lists the keymap was built
    /// from, they only give `code` and `variant` to the layouts when they list as many entries
    /// as the keymap has layouts, else (a keymap a client set, rules that add layouts) jff can't
    /// tell which entry is which and both stay `None`.
    pub fn new(names: Vec<String>, active: usize, layout: &str, variant: &str) -> KeyboardInfo {
        let entries = |list: &str| -> Vec<Option<String>> {
            list.split(',')
                .map(|entry| Some(entry.trim().to_string()).filter(|entry| !entry.is_empty()))
                .collect()
        };
        let codes = entries(layout);
        let variants = entries(variant);
        let named = codes.len() == names.len();
        let layouts: Vec<KeyboardLayout> = names
            .into_iter()
            .enumerate()
            .map(|(position, name)| KeyboardLayout {
                index: position + 1,
                name,
                code: named.then(|| codes[position].clone()).flatten(),
                variant: named
                    .then(|| variants.get(position).cloned().flatten())
                    .flatten(),
            })
            .collect();
        let active = (active < layouts.len()).then_some(active + 1);
        KeyboardInfo { active, layouts }
    }

    /// The members `keyboard-layouts`, the `keyboard-layout` event and the snapshot's `keyboard`
    /// share: `"active":2,"layouts":[...]`.
    pub fn members(&self) -> String {
        let layouts: Vec<String> = self.layouts.iter().map(KeyboardLayout::to_json).collect();
        format!(
            "\"active\":{},\"layouts\":[{}]",
            json_id(self.active.map(|index| index as u64)),
            layouts.join(",")
        )
    }
}

/// Everything `watch` reports, at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Top-to-bottom stacking order, like the `windows` command.
    pub windows: Vec<WindowInfo>,
    /// The shown workspace, counting from 1.
    pub workspace: usize,
    pub count: usize,
    /// The window that has the keyboard. Always one of `windows`.
    pub focused: Option<u64>,
    pub outputs: Vec<OutputInfo>,
    pub overview: bool,
    /// The monitor the open overview is on, `None` while it is closed.
    pub overview_output: Option<String>,
    pub screenshot: bool,
    pub locked: bool,
    /// Mapped menus, oldest first.
    pub popups: Vec<PopupInfo>,
    /// Mapped layer-shell surfaces.
    pub layers: Vec<LayerInfo>,
    /// DBus objects apps tied to a window or to themselves.
    pub dbus_annotations: Vec<DbusAnnotationInfo>,
    /// The keyboard layouts and the one in use.
    pub keyboard: KeyboardInfo,
    /// The window the user is moving with the pointer right now (a titlebar drag, or a thumbnail
    /// carried in the overview). `diff` turns
    /// changes of it into `drag` events, the snapshot itself doesn't carry it.
    pub dragging: Option<u64>,
}

impl Snapshot {
    /// The `snapshot` event, with only the members of `groups`.
    pub fn to_json(&self, groups: GroupSet) -> String {
        let mut out = String::from("{\"event\":\"snapshot\"");
        if groups.contains(Group::Windows) {
            let windows: Vec<String> = self.windows.iter().map(WindowInfo::to_json).collect();
            out.push_str(&format!(",\"windows\":[{}]", windows.join(",")));
        }
        if groups.contains(Group::Workspaces) {
            out.push_str(&format!(
                ",\"workspace\":{},\"count\":{}",
                self.workspace, self.count
            ));
        }
        if groups.contains(Group::Focus) {
            out.push_str(&format!(",\"focused\":{}", json_id(self.focused)));
        }
        if groups.contains(Group::Outputs) {
            let outputs: Vec<String> = self.outputs.iter().map(OutputInfo::to_json).collect();
            out.push_str(&format!(",\"outputs\":[{}]", outputs.join(",")));
        }
        if groups.contains(Group::Modes) {
            out.push_str(&format!(
                ",\"overview\":{},\"overview_output\":{},\"screenshot\":{},\"locked\":{}",
                self.overview,
                self.overview_output
                    .as_deref()
                    .map_or("null".to_owned(), json_str),
                self.screenshot,
                self.locked
            ));
        }
        if groups.contains(Group::Popups) {
            let popups: Vec<String> = self.popups.iter().map(PopupInfo::to_json).collect();
            out.push_str(&format!(",\"popups\":[{}]", popups.join(",")));
        }
        if groups.contains(Group::Layers) {
            let layers: Vec<String> = self.layers.iter().map(LayerInfo::to_json).collect();
            out.push_str(&format!(",\"layers\":[{}]", layers.join(",")));
        }
        if groups.contains(Group::DbusAnnotation) {
            let annotations: Vec<String> = self
                .dbus_annotations
                .iter()
                .map(DbusAnnotationInfo::to_json)
                .collect();
            out.push_str(&format!(
                ",\"dbus_annotations\":[{}]",
                annotations.join(",")
            ));
        }
        if groups.contains(Group::Keyboard) {
            out.push_str(&format!(",\"keyboard\":{{{}}}", self.keyboard.members()));
        }
        out.push('}');
        out
    }
}

// ---- events -----------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    WindowOpened(WindowInfo),
    WindowClosed {
        id: u64,
    },
    Focus {
        id: Option<u64>,
        previous: Option<u64>,
    },
    Title {
        id: u64,
        title: Option<String>,
    },
    AppId {
        id: u64,
        app_id: Option<String>,
    },
    /// The tag of the window changed: the app set one, or the user gave or took one away.
    Tag {
        id: u64,
        tag: Option<String>,
    },
    /// The app set another icon for the window, or took it away.
    Icon {
        id: u64,
        icon: Option<IconRef>,
    },
    Geometry {
        id: u64,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    /// The user started (`on`) or stopped dragging a window with the pointer.
    Drag {
        id: u64,
        on: bool,
    },
    Maximized {
        id: u64,
        on: bool,
    },
    Minimized {
        id: u64,
        on: bool,
    },
    Fullscreen {
        id: u64,
        on: bool,
    },
    /// The window asked for attention (`on`), or got the keyboard and the request ended.
    Urgent {
        id: u64,
        on: bool,
    },
    /// The window became always on top (`on`), or an ordinary one again.
    AlwaysOnTop {
        id: u64,
        on: bool,
    },
    /// The window became sticky (`on`), or an ordinary window of one workspace again.
    Sticky {
        id: u64,
        on: bool,
    },
    /// The window joined the scratchpad (`on`), or is an ordinary window again.
    Scratchpad {
        id: u64,
        on: bool,
    },
    /// The window went out of sight on purpose (`on`: minimized, or away in the scratchpad), or
    /// came back.
    Hidden {
        id: u64,
        on: bool,
    },
    /// The app behind the window was frozen (`on`) with `toggle-freeze`, or runs again.
    Frozen {
        id: u64,
        on: bool,
    },
    WindowWorkspace {
        id: u64,
        workspace: usize,
    },
    /// The window joined a container, left it, or its container was renamed.
    WindowContainer {
        id: u64,
        container: Option<ContainerRef>,
    },
    Workspace {
        workspace: usize,
        count: usize,
    },
    OutputAdded(OutputInfo),
    OutputRemoved {
        name: String,
    },
    OutputChanged(OutputInfo),
    /// The config was loaded again: `error` is why it was not, `None` when it was.
    ConfigReload {
        error: Option<String>,
    },
    Overview {
        open: bool,
        /// The monitor the overview opened on, or closed on.
        output: Option<String>,
    },
    Screenshot {
        open: bool,
    },
    Lock {
        on: bool,
    },
    PopupOpened(PopupInfo),
    PopupClosed {
        id: u64,
    },
    LayerOpened(LayerInfo),
    LayerClosed {
        id: u64,
    },
    /// An app tied a DBus object to a window or to itself, or changed the address of one.
    DbusAnnotation(DbusAnnotationInfo),
    /// The app took a DBus annotation away, or its window or the app went away.
    DbusAnnotationRemoved {
        id: u64,
    },
    /// A mouse button was pressed (not part of the snapshot diff, queued by the input code).
    Click(ClickInfo),
    /// The accent or emoji popup opened, changed, closed, or put text in a field. Queued by
    /// the key engine, not diffed: the steps of a popup can all happen within one iteration.
    KeyPopup(crate::primitives::key_types::ShellEvent),
    /// The layout in use changed, or the keymap got other layouts.
    KeyboardLayout(KeyboardInfo),
}

fn json_id(id: Option<u64>) -> String {
    id.map_or_else(|| "null".to_string(), |id| id.to_string())
}

impl Event {
    /// The group a client has to ask for to get this event.
    pub fn group(&self) -> Group {
        match self {
            Event::WindowOpened(_)
            | Event::WindowClosed { .. }
            | Event::Title { .. }
            | Event::AppId { .. }
            | Event::Tag { .. }
            | Event::Icon { .. }
            | Event::Geometry { .. }
            | Event::Drag { .. }
            | Event::Maximized { .. }
            | Event::Minimized { .. }
            | Event::Fullscreen { .. }
            | Event::Urgent { .. }
            | Event::AlwaysOnTop { .. }
            | Event::Sticky { .. }
            | Event::Scratchpad { .. }
            | Event::Hidden { .. }
            | Event::Frozen { .. }
            | Event::WindowWorkspace { .. }
            | Event::WindowContainer { .. } => Group::Windows,
            Event::Focus { .. } => Group::Focus,
            Event::Workspace { .. } => Group::Workspaces,
            Event::OutputAdded(_) | Event::OutputRemoved { .. } | Event::OutputChanged(_) => {
                Group::Outputs
            }
            Event::Overview { .. }
            | Event::Screenshot { .. }
            | Event::Lock { .. }
            | Event::ConfigReload { .. } => Group::Modes,
            Event::PopupOpened(_) | Event::PopupClosed { .. } => Group::Popups,
            Event::LayerOpened(_) | Event::LayerClosed { .. } => Group::Layers,
            Event::Click(_) => Group::Clicks,
            Event::DbusAnnotation(_) | Event::DbusAnnotationRemoved { .. } => Group::DbusAnnotation,
            Event::KeyboardLayout(_) | Event::KeyPopup(_) => Group::Keyboard,
        }
    }

    /// The event as one line of JSON, no trailing newline.
    pub fn to_json(&self) -> String {
        match self {
            Event::WindowOpened(window) => {
                format!("{{\"event\":\"window-opened\",{}}}", window.members())
            }
            Event::WindowClosed { id } => format!("{{\"event\":\"window-closed\",\"id\":{id}}}"),
            Event::Focus { id, previous } => format!(
                "{{\"event\":\"focus\",\"id\":{},\"previous\":{}}}",
                json_id(*id),
                json_id(*previous)
            ),
            Event::Title { id, title } => format!(
                "{{\"event\":\"title\",\"id\":{id},\"title\":{}}}",
                json_opt(title.as_deref())
            ),
            Event::AppId { id, app_id } => format!(
                "{{\"event\":\"app-id\",\"id\":{id},\"app_id\":{}}}",
                json_opt(app_id.as_deref())
            ),
            Event::Geometry {
                id,
                x,
                y,
                width,
                height,
            } => format!(
                "{{\"event\":\"geometry\",\"id\":{id},\"x\":{x},\"y\":{y},\"width\":{width},\
                 \"height\":{height}}}"
            ),
            Event::Tag { id, tag } => format!(
                "{{\"event\":\"tag\",\"id\":{id},\"tag\":{}}}",
                json_opt(tag.as_deref())
            ),
            Event::Icon { id, icon } => format!(
                "{{\"event\":\"icon\",\"id\":{id},\"icon\":{}}}",
                icon.as_ref()
                    .map_or_else(|| "null".to_string(), IconRef::to_json)
            ),
            Event::Drag { id, on } => {
                format!("{{\"event\":\"drag\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Maximized { id, on } => {
                format!("{{\"event\":\"maximized\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Minimized { id, on } => {
                format!("{{\"event\":\"minimized\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Fullscreen { id, on } => {
                format!("{{\"event\":\"fullscreen\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Urgent { id, on } => {
                format!("{{\"event\":\"urgent\",\"id\":{id},\"on\":{on}}}")
            }
            Event::AlwaysOnTop { id, on } => {
                format!("{{\"event\":\"always-on-top\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Sticky { id, on } => {
                format!("{{\"event\":\"sticky\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Scratchpad { id, on } => {
                format!("{{\"event\":\"scratchpad\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Hidden { id, on } => {
                format!("{{\"event\":\"hidden\",\"id\":{id},\"on\":{on}}}")
            }
            Event::Frozen { id, on } => {
                format!("{{\"event\":\"frozen\",\"id\":{id},\"on\":{on}}}")
            }
            Event::WindowWorkspace { id, workspace } => {
                format!("{{\"event\":\"window-workspace\",\"id\":{id},\"workspace\":{workspace}}}")
            }
            Event::WindowContainer { id, container } => {
                format!(
                    "{{\"event\":\"window-container\",\"id\":{id},\"container\":{}}}",
                    json_container(container.as_ref())
                )
            }
            Event::Workspace { workspace, count } => {
                format!("{{\"event\":\"workspace\",\"workspace\":{workspace},\"count\":{count}}}")
            }
            Event::OutputAdded(output) => {
                format!("{{\"event\":\"output-added\",{}}}", output.members())
            }
            Event::OutputRemoved { name } => {
                format!(
                    "{{\"event\":\"output-removed\",\"name\":{}}}",
                    json_str(name)
                )
            }
            Event::OutputChanged(output) => {
                format!("{{\"event\":\"output-changed\",{}}}", output.members())
            }
            Event::ConfigReload { error } => format!(
                "{{\"event\":\"config-reload\",\"ok\":{},\"error\":{}}}",
                error.is_none(),
                json_opt(error.as_deref())
            ),
            Event::Overview { open, output } => format!(
                "{{\"event\":\"overview\",\"open\":{open},\"output\":{}}}",
                output.as_deref().map_or("null".to_owned(), json_str)
            ),
            Event::Screenshot { open } => format!("{{\"event\":\"screenshot\",\"open\":{open}}}"),
            Event::Lock { on } => format!("{{\"event\":\"lock\",\"on\":{on}}}"),
            Event::PopupOpened(popup) => {
                format!("{{\"event\":\"popup-opened\",{}}}", popup.members())
            }
            Event::PopupClosed { id } => format!("{{\"event\":\"popup-closed\",\"id\":{id}}}"),
            Event::DbusAnnotation(annotation) => {
                format!("{{\"event\":\"dbus-annotation\",{}}}", annotation.members())
            }
            Event::DbusAnnotationRemoved { id } => {
                format!("{{\"event\":\"dbus-annotation-removed\",\"id\":{id}}}")
            }
            Event::LayerOpened(layer) => {
                format!("{{\"event\":\"layer-opened\",{}}}", layer.members())
            }
            Event::LayerClosed { id } => format!("{{\"event\":\"layer-closed\",\"id\":{id}}}"),
            Event::KeyPopup(popup) => popup.to_json(),
            Event::Click(click) => format!("{{\"event\":\"click\",{}}}", click.members()),
            Event::KeyboardLayout(keyboard) => {
                format!("{{\"event\":\"keyboard-layout\",{}}}", keyboard.members())
            }
        }
    }
}

/// The events that turn `old` into `new`, in the order a client should see them. Monitors are
/// added or changed first, then panels open, then windows open (ascending id), then menus open,
/// then changes on windows already there (ascending id, and per window: title, app id,
/// drag start, geometry, maximized, minimized, fullscreen, urgent, always on top, sticky, scratchpad, hidden, frozen, workspace, container, drag end), then the shown workspace, then focus, then
/// menus close, windows close (ascending id, after the focus event that moved away from them),
/// panels close, then monitors removed, overview, screenshot, lock, keyboard layout. A menu always opens after
/// and closes before what it belongs to.
///
/// Nothing changed means no events. A window's geometry is one event however many of x, y,
/// width, height changed, which is also what coalesces a drag into one event per iteration.
pub fn diff(old: &Snapshot, new: &Snapshot) -> Vec<Event> {
    let mut events = Vec::new();

    for output in &new.outputs {
        match old.outputs.iter().find(|o| o.name == output.name) {
            None => events.push(Event::OutputAdded(output.clone())),
            Some(before) if before != output => events.push(Event::OutputChanged(output.clone())),
            Some(_) => {}
        }
    }

    let old_layers: HashSet<u64> = old.layers.iter().map(|l| l.id).collect();
    let new_layers: HashSet<u64> = new.layers.iter().map(|l| l.id).collect();
    let mut layers_opened: Vec<&LayerInfo> = new
        .layers
        .iter()
        .filter(|l| !old_layers.contains(&l.id))
        .collect();
    layers_opened.sort_by_key(|l| l.id);
    events.extend(
        layers_opened
            .into_iter()
            .map(|l| Event::LayerOpened(l.clone())),
    );

    let old_windows: HashMap<u64, &WindowInfo> = old.windows.iter().map(|v| (v.id, v)).collect();
    let new_windows: HashMap<u64, &WindowInfo> = new.windows.iter().map(|v| (v.id, v)).collect();

    let mut opened: Vec<&WindowInfo> = new
        .windows
        .iter()
        .filter(|v| !old_windows.contains_key(&v.id))
        .collect();
    opened.sort_by_key(|v| v.id);
    events.extend(opened.into_iter().map(|v| Event::WindowOpened(v.clone())));

    let mut kept: Vec<(&WindowInfo, &WindowInfo)> = new
        .windows
        .iter()
        .filter_map(|after| old_windows.get(&after.id).map(|before| (*before, after)))
        .collect();
    kept.sort_by_key(|(_, after)| after.id);
    let old_popups: HashSet<u64> = old.popups.iter().map(|p| p.id).collect();
    let new_popups: HashSet<u64> = new.popups.iter().map(|p| p.id).collect();
    let mut popups_opened: Vec<&PopupInfo> = new
        .popups
        .iter()
        .filter(|p| !old_popups.contains(&p.id))
        .collect();
    popups_opened.sort_by_key(|p| p.id);
    events.extend(
        popups_opened
            .into_iter()
            .map(|p| Event::PopupOpened(p.clone())),
    );
    let old_annotations: HashMap<u64, &DbusAnnotationInfo> =
        old.dbus_annotations.iter().map(|a| (a.id, a)).collect();
    let new_annotation_ids: HashSet<u64> = new.dbus_annotations.iter().map(|a| a.id).collect();
    let mut annotations_changed: Vec<&DbusAnnotationInfo> = new
        .dbus_annotations
        .iter()
        .filter(|a| old_annotations.get(&a.id).copied() != Some(*a))
        .collect();
    annotations_changed.sort_by_key(|a| a.id);
    events.extend(
        annotations_changed
            .into_iter()
            .map(|a| Event::DbusAnnotation(a.clone())),
    );
    for (before, after) in kept {
        let id = after.id;
        if before.title != after.title {
            events.push(Event::Title {
                id,
                title: after.title.clone(),
            });
        }
        if before.app_id != after.app_id {
            events.push(Event::AppId {
                id,
                app_id: after.app_id.clone(),
            });
        }
        if before.tag != after.tag {
            events.push(Event::Tag {
                id,
                tag: after.tag.clone(),
            });
        }
        if before.icon != after.icon {
            events.push(Event::Icon {
                id,
                icon: after.icon.clone(),
            });
        }
        if new.dragging == Some(id) && old.dragging != Some(id) {
            events.push(Event::Drag { id, on: true });
        }
        if (before.x, before.y, before.width, before.height)
            != (after.x, after.y, after.width, after.height)
        {
            events.push(Event::Geometry {
                id,
                x: after.x,
                y: after.y,
                width: after.width,
                height: after.height,
            });
        }
        if before.maximized != after.maximized {
            events.push(Event::Maximized {
                id,
                on: after.maximized,
            });
        }
        if before.minimized != after.minimized {
            events.push(Event::Minimized {
                id,
                on: after.minimized,
            });
        }
        if before.fullscreen != after.fullscreen {
            events.push(Event::Fullscreen {
                id,
                on: after.fullscreen,
            });
        }
        if before.urgent != after.urgent {
            events.push(Event::Urgent {
                id,
                on: after.urgent,
            });
        }
        if before.always_on_top != after.always_on_top {
            events.push(Event::AlwaysOnTop {
                id,
                on: after.always_on_top,
            });
        }
        if before.sticky != after.sticky {
            events.push(Event::Sticky {
                id,
                on: after.sticky,
            });
        }
        if before.scratchpad != after.scratchpad {
            events.push(Event::Scratchpad {
                id,
                on: after.scratchpad,
            });
        }
        if before.hidden != after.hidden {
            events.push(Event::Hidden {
                id,
                on: after.hidden,
            });
        }
        if before.frozen != after.frozen {
            events.push(Event::Frozen {
                id,
                on: after.frozen,
            });
        }
        if before.workspace != after.workspace {
            events.push(Event::WindowWorkspace {
                id,
                workspace: after.workspace,
            });
        }
        if before.container != after.container {
            events.push(Event::WindowContainer {
                id,
                container: after.container.clone(),
            });
        }
        if old.dragging == Some(id) && new.dragging != Some(id) {
            events.push(Event::Drag { id, on: false });
        }
    }

    if (old.workspace, old.count) != (new.workspace, new.count) {
        events.push(Event::Workspace {
            workspace: new.workspace,
            count: new.count,
        });
    }

    if old.focused != new.focused {
        events.push(Event::Focus {
            id: new.focused,
            previous: old.focused,
        });
    }

    let mut popups_closed: Vec<u64> = old
        .popups
        .iter()
        .map(|p| p.id)
        .filter(|id| !new_popups.contains(id))
        .collect();
    popups_closed.sort_unstable();
    events.extend(
        popups_closed
            .into_iter()
            .map(|id| Event::PopupClosed { id }),
    );

    let mut closed: Vec<u64> = old
        .windows
        .iter()
        .map(|v| v.id)
        .filter(|id| !new_windows.contains_key(id))
        .collect();
    closed.sort_unstable();
    events.extend(closed.into_iter().map(|id| Event::WindowClosed { id }));

    let mut annotations_removed: Vec<u64> = old
        .dbus_annotations
        .iter()
        .map(|a| a.id)
        .filter(|id| !new_annotation_ids.contains(id))
        .collect();
    annotations_removed.sort_unstable();
    events.extend(
        annotations_removed
            .into_iter()
            .map(|id| Event::DbusAnnotationRemoved { id }),
    );

    let mut layers_closed: Vec<u64> = old
        .layers
        .iter()
        .map(|l| l.id)
        .filter(|id| !new_layers.contains(id))
        .collect();
    layers_closed.sort_unstable();
    events.extend(
        layers_closed
            .into_iter()
            .map(|id| Event::LayerClosed { id }),
    );

    for output in &old.outputs {
        if !new.outputs.iter().any(|o| o.name == output.name) {
            events.push(Event::OutputRemoved {
                name: output.name.clone(),
            });
        }
    }

    if old.overview != new.overview || old.overview_output != new.overview_output {
        events.push(Event::Overview {
            open: new.overview,
            output: if new.overview {
                new.overview_output.clone()
            } else {
                old.overview_output.clone()
            },
        });
    }
    if old.screenshot != new.screenshot {
        events.push(Event::Screenshot {
            open: new.screenshot,
        });
    }
    if old.locked != new.locked {
        events.push(Event::Lock { on: new.locked });
    }
    if old.keyboard != new.keyboard {
        events.push(Event::KeyboardLayout(new.keyboard.clone()));
    }

    events
}
