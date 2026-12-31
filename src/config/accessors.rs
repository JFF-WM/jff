//! Read-only getters over a parsed [`Config`]: the one place the rest of jff asks
//! what a setting is, so a setting can move without its callers knowing.

use super::*;

impl Config {
    /// What [`Config::parse_lenient`] left out of the file, one line each.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Corner radius in pixels of windows that aren't fullscreen (0 by default: square).
    pub fn radius(&self) -> i32 {
        self.radius
    }

    /// The border block (`width` 0 when there is none).
    pub fn border(&self) -> Border {
        self.border
    }

    /// The colours of the wallpaper, for a border that takes its focus colours from it.
    pub fn set_accent(&mut self, [first, second]: [[f32; 4]; 2]) {
        if self.border.accent {
            self.border.focus_color = first;
            if !self.border.accent_keeps_second {
                self.border.focus_color_2 = Some(second);
            }
        }
    }

    /// Pixels kept free on each side of a maximized window: `gaps`, but at least the border
    /// width, which is drawn outside the window and would otherwise be cut off by the screen.
    pub fn maximize_inset(&self) -> i32 {
        self.gaps.max(self.border.width)
    }

    /// Whether a maximized window fills the area panels leave free edge to edge (`maximize-fill`,
    /// on by default): no gap around it, no border, square corners. Snapped windows and
    /// containers keep their gaps.
    pub fn maximize_fill(&self) -> bool {
        self.maximize_fill
    }

    /// Pixels kept free on each side of a maximized window: none with `maximize-fill`,
    /// otherwise [`Config::maximize_inset`].
    pub fn maximized_inset(&self) -> i32 {
        if self.maximize_fill {
            0
        } else {
            self.maximize_inset()
        }
    }

    /// Pixels between two snapped windows: `gaps`, but at least twice the border width, since
    /// each window's border is drawn outside it and the two rings must not touch.
    pub fn snap_gap(&self) -> i32 {
        self.gaps.max(2 * self.border.width)
    }

    /// Corner radius in pixels the blur behind popups (menus, popovers) is shaped with: the
    /// `popup-radius` setting, `radius` when it isn't set. GTK popovers are rounded by the
    /// client, which the compositor can't see, so this says how much.
    pub fn popup_radius(&self) -> i32 {
        self.popup_radius.unwrap_or(self.radius)
    }

    /// The `gaps` setting in pixels (0 by default): kept around snapped windows and containers,
    /// and around maximized ones when `maximize-fill` is off. Fullscreen windows ignore it.
    pub fn gaps(&self) -> i32 {
        self.gaps
    }

    /// `autostart` + `sh-autostart`, in file order. Only [`Action::Spawn`] and
    /// [`Action::SpawnShell`] appear here.
    pub fn autostart(&self) -> &[Action] {
        &self.autostart
    }

    /// The blur block.
    pub fn blur(&self) -> Blur {
        self.blur
    }

    /// The layer-surface filter of the blur block (namespaces as in `layers` of `jff msg`):
    /// `ignore-layer` never gets blur, neither its own nor behind its menus, whatever it asks
    /// for and whatever `all-layers` says. `only-layer` gets whole-surface blur on any layer.
    pub fn blur_layers(&self) -> &BlurLayers {
        &self.blur_layers
    }

    /// The window filter of the blur block.
    pub fn blur_windows(&self) -> &BlurWindows {
        &self.blur_windows
    }

    /// `blur` for the window with this app id: `None` when the window's blur (and its popups') is filtered out.
    pub fn blur_for_window(&self, blur: Option<Blur>, app_id: &str) -> Option<Blur> {
        self.blur_windows.apply(blur, app_id)
    }

    pub fn bell(&self) -> &BellConfig {
        &self.bell
    }

    pub fn osd(&self) -> &OsdConfig {
        &self.osd
    }

    pub fn close_kill(&self) -> &CloseKillConfig {
        &self.close_kill
    }

    pub fn clipboard(&self) -> &ClipboardConfig {
        &self.clipboard
    }

    pub fn switcher(&self) -> &SwitcherConfig {
        &self.switcher
    }

    pub fn overview(&self) -> &OverviewConfig {
        &self.overview
    }

    /// The workspace wall of the overview's drag, `None` when it is off (the default).
    pub fn workspace_wall(&self) -> Option<WorkspaceWallConfig> {
        self.workspace_wall
    }

    /// The hot corner, `None` when it is off (no block, `hot-corner 0`, or `size 0`).
    pub fn hot_corner(&self) -> Option<HotCorner> {
        self.hot_corner.clone()
    }

    /// The `tabs { … }` settings of a tabbed container's strip.
    pub fn tabs(&self) -> TabsConfig {
        self.tabs
    }

    /// The `zoom { … }` settings of the screen magnifier.
    pub fn zoom(&self) -> ZoomConfig {
        self.zoom
    }

    /// Whether `color-representation { yuv }` is on.
    pub fn color_representation_yuv(&self) -> bool {
        self.color_representation_yuv
    }

    /// The `color-management { … }` block (everything off or unset by default).
    pub fn color_management(&self) -> ColorManagementConfig {
        self.color_management
    }

    /// The monitors that are signalled as HDR (`hdr` on a monitor that is not `off`).
    pub fn hdr_output_names(&self) -> Vec<&str> {
        self.outputs
            .iter()
            .filter(|output| output.hdr && !output.off)
            .map(|output| output.name.as_str())
            .collect()
    }

    /// What to tell the user when `color-management { off }` stops jff from offering wp-color-management while a monitor has `hdr`: the monitor is signalled as HDR, but no client can see that, so a game finds nothing to ask for HDR with.
    pub fn hdr_hidden_warning(&self) -> Option<String> {
        let names = self.hdr_output_names();
        (self.color_management.off && !names.is_empty()).then(|| {
            format!(
                "HDR is on for {}, but color management is off, so apps can't use it",
                names.join(", ")
            )
        })
    }

    /// The `window-rule` blocks, in file order.
    pub fn window_rules(&self) -> &[WindowRule] {
        &self.window_rules
    }

    /// The rule a window gets: the first one whose `match` lines all hold. A rule that only
    /// gives a `tag` is passed over, see [`Config::user_tag_for`].
    pub fn window_rule_for(&self, window: &WindowFacts<'_>) -> Option<&WindowRule> {
        self.window_rules
            .iter()
            .find(|rule| !rule.only_tags() && rule.matches(window))
    }

    /// Whether a rule asks for `keep-alive` for the apps of `process`.
    pub fn keep_alive_for(&self, process: &str) -> bool {
        let facts = WindowFacts {
            process: Some(process),
            ..WindowFacts::default()
        };
        self.window_rules
            .iter()
            .any(|rule| rule.keep_alive && rule.matches(&facts))
    }

    /// Whether any `window-rule` matches the app id or the title, which a client can change
    /// after its window showed. When none does, a rename cannot change what the rules say.
    pub fn rules_read_names(&self) -> bool {
        self.window_rules.iter().any(WindowRule::reads_names)
    }

    /// The positions, in file order, of the `window-rule`s whose `match` lines all hold for
    /// `window`. Two windows (or one window at two moments) with the same positions are told
    /// the same by the rules.
    pub fn matching_rule_indices(&self, window: &WindowFacts<'_>) -> Vec<usize> {
        self.window_rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.matches(window))
            .map(|(i, _)| i)
            .collect()
    }

    /// The tag the user's rules give a window: that of the first rule with a `tag` whose `match`
    /// lines all hold (`window` has the tag the app set, if any). It does not depend on which
    /// rule the window gets for its placement, so a rule that places OBS and one that tags its
    /// docks can both apply. `None` when no rule tags it.
    pub fn user_tag_for(&self, window: &WindowFacts<'_>) -> Option<&str> {
        self.window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.tag.as_deref())
    }

    /// The opacity the user's rules give a window, 0 to 1: that of the first rule with an
    /// `opacity` whose `match` lines all hold. Like [`Config::user_tag_for`] it does not depend
    /// on which rule the window gets for its placement. `None` when no rule gives one.
    pub fn opacity_for(&self, window: &WindowFacts<'_>) -> Option<f32> {
        self.window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.opacity)
            .map(|thousandths| f32::from(thousandths) / 1000.0)
    }

    /// The titlebar strip the user's rules give a window: that of the first rule with a
    /// `csd-height` whose `match` lines all hold. `None` when no rule gives one.
    pub fn csd_for(&self, window: &WindowFacts<'_>) -> Option<crate::primitives::csd::CsdLook> {
        let rule = self
            .window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find(|rule| rule.csd_height.is_some())?;
        Some(crate::primitives::csd::CsdLook {
            height: rule.csd_height?,
            opacity: rule.csd_opacity.map(|t| f32::from(t) / 1000.0),
            blur: rule.csd_blur,
        })
    }

    /// How the user's rules say a window's colors are read: that of the first rule with `sdr` or
    /// `sdr-white` whose `match` lines all hold, which does not depend on which rule the window
    /// gets for its placement. `None` when no rule says anything.
    pub fn sdr_for(&self, window: &WindowFacts<'_>) -> Option<WindowSdr> {
        self.window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find(|rule| rule.sets_sdr())
            .map(WindowRule::window_sdr)
    }

    /// What the user's rules say a window shows: that of the first rule with a `content-type`
    /// whose `match` lines all hold, which does not depend on which rule the window gets for
    /// its placement. `None` when no rule says anything, and the client's own word counts.
    pub fn content_type_for(&self, window: &WindowFacts<'_>) -> Option<RuleContentType> {
        self.window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.content_type)
    }

    /// How the user's rules say a window is drawn when it is fullscreen: that of the first rule
    /// with a `scale-resolution` whose `match` lines all hold, which does not depend on which
    /// rule the window gets for its placement. `None` when no rule says anything.
    pub fn view_scale_for(
        &self,
        window: &WindowFacts<'_>,
    ) -> Option<crate::primitives::view_scale::ViewScale> {
        self.window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.view_scale)
    }

    /// The frame rate the user's rules hold a window to: that of the first rule with an
    /// `fps-limit` whose `match` lines all hold, whichever rule the window gets for its
    /// placement. `None` when no rule says anything.
    pub fn fps_limit_for(&self, window: &WindowFacts<'_>) -> Option<u32> {
        self.window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.fps_limit)
    }

    /// Whether the user's rules ask for the content frame rate of a window to be measured: some
    /// rule with `content-frame-rate` whose `match` lines all hold, whichever rule the window gets
    /// for its placement.
    pub fn content_frame_rate_for(&self, window: &WindowFacts<'_>) -> Option<RuleFrameRate> {
        self.window_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.content_frame_rate)
    }

    /// Whether the user's rules keep a window above the others: some rule with `always-on-top` whose `match` lines all hold, whichever rule the window gets for its placement.
    pub fn always_on_top_for(&self, window: &WindowFacts<'_>) -> bool {
        self.window_rules
            .iter()
            .any(|rule| rule.always_on_top && rule.matches(window))
    }

    /// Whether some rule has `live-suggest` at all: the cheap look before any per-key work.
    pub fn any_live_suggest(&self) -> bool {
        self.window_rules.iter().any(|rule| rule.live_suggest)
    }

    /// Whether the user's rules keep a window out of captures: some rule with `hide-from-capture` whose `match` lines all hold, whichever rule the window gets for its placement.
    pub fn hides_window(&self, window: &WindowFacts<'_>) -> bool {
        self.window_rules
            .iter()
            .any(|rule| rule.hide_from_capture && rule.matches(window))
    }

    /// Whether any window could be kept out of captures.
    pub fn hides_windows(&self) -> bool {
        self.window_rules.iter().any(|rule| rule.hide_from_capture)
    }

    /// Whether a `layer-rule` keeps the layer surfaces called `namespace` out of captures.
    pub fn hides_layer(&self, namespace: &str) -> bool {
        self.layer_rules
            .iter()
            .any(|rule| rule.hide_from_capture && rule.namespace == namespace)
    }

    /// Whether any layer surface could be kept out of captures.
    pub fn hides_layers(&self) -> bool {
        self.layer_rules.iter().any(|rule| rule.hide_from_capture)
    }

    /// Whether the user's rules ask for live spell suggestions in a window: some rule with `live-suggest` whose `match` lines all hold, whichever rule the window gets for its placement.
    pub fn live_suggest_for(&self, window: &WindowFacts<'_>) -> bool {
        self.window_rules
            .iter()
            .any(|rule| rule.live_suggest && rule.matches(window))
    }

    /// Whether the user's rules show a window on every workspace: some rule with `sticky` whose `match` lines all hold, whichever rule the window gets for its placement.
    pub fn sticky_for(&self, window: &WindowFacts<'_>) -> bool {
        self.window_rules
            .iter()
            .any(|rule| rule.sticky && rule.matches(window))
    }

    /// Whether windows can be grouped in tiling containers (`tiling-containers`, on by default).
    pub fn tiling_containers(&self) -> bool {
        self.tiling_containers
    }

    /// Whether a container's arrangement is remembered and given back to the same windows
    /// tiled together again (`remember-container-layouts`, off by default).
    pub fn remember_container_layouts(&self) -> bool {
        self.remember_container_layouts
    }

    /// Whether windows behind the focused container are left out of the frame
    /// (`hide-behind-containers`, on by default).
    pub fn hide_behind_containers(&self) -> bool {
        self.hide_behind_containers
    }

    /// The `container-rule` blocks, in file order.
    pub fn container_rules(&self) -> &[ContainerRule] {
        &self.container_rules
    }

    /// The `layout-rule` blocks, in file order.
    pub fn layout_rules(&self) -> &[LayoutRule] {
        &self.layout_rules
    }

    /// How windows that open on workspace `workspace` (from 0) of `output` are laid out: the most
    /// specific `layout-rule` that fits wins (workspace, then output, then every output), the
    /// first of equals. [`ContainerMode::Auto`] when none fits.
    pub fn container_mode(&self, output: &str, workspace: usize) -> ContainerMode {
        self.layout_rules
            .iter()
            .filter(|rule| rule.fits(output, workspace))
            .reduce(|best, rule| {
                if rule.specificity() > best.specificity() {
                    rule
                } else {
                    best
                }
            })
            .map_or(ContainerMode::Auto, |rule| rule.mode)
    }

    /// The `container-template` blocks, in file order.
    pub fn container_templates(&self) -> &[ContainerTemplate] {
        &self.container_templates
    }

    /// The `container-template` called `name`. When two have the same name, the first.
    pub fn container_template(&self, name: &str) -> Option<&ContainerTemplate> {
        self.container_templates.iter().find(|t| t.name == name)
    }

    /// The name a container gets for `window`, the first one it fits: the first rule whose
    /// `match` lines all hold and that has a `name`. `None` when no rule gives one. A rule with
    /// no name does nothing, so it does not hide a later one.
    pub fn container_name_for(&self, window: &WindowFacts<'_>) -> Option<&str> {
        self.container_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.name.as_deref())
    }

    /// The name of the container a new `window` opens into: that of the first `container-rule`
    /// that fits it and has a `mode`.
    pub fn container_auto_for(&self, window: &WindowFacts<'_>) -> Option<&str> {
        self.container_rules
            .iter()
            .filter(|rule| rule.mode.is_some() && rule.matches(window))
            .find_map(|rule| rule.name.as_deref())
    }

    /// How a container called `name` is shown when a rule or template starts it: the `mode` of
    /// the first `container-rule` with that name and a mode.
    pub fn container_mode_named(&self, name: &str) -> Option<ContainerMode> {
        self.container_rules
            .iter()
            .filter(|rule| rule.name.as_deref() == Some(name))
            .find_map(|rule| rule.mode)
    }

    /// The saved layout to apply when `window` joins a container: that of the first rule that fits and has a `layout`.
    pub fn container_layout_for(&self, window: &WindowFacts<'_>) -> Option<&str> {
        self.container_rules
            .iter()
            .filter(|rule| rule.matches(window))
            .find_map(|rule| rule.layout.as_deref())
    }

    /// The screenshot block.
    pub fn log(&self) -> &LogConfig {
        &self.log
    }

    pub fn screenshot(&self) -> &ScreenshotConfig {
        &self.screenshot
    }

    /// Keyboard layout and key repeat.
    pub fn keyboard(&self) -> &KeyboardConfig {
        &self.keyboard
    }

    /// Pointer device settings.
    pub fn input(&self) -> &InputConfig {
        &self.input
    }

    /// Cursor theme, size and hiding.
    pub fn cursor(&self) -> &CursorConfig {
        &self.cursor
    }

    /// Whether a fullscreen window may be shown with tearing when it asks for it.
    pub fn allow_tearing(&self) -> bool {
        self.allow_tearing
    }

    /// Whether every fullscreen window covering a monitor is shown with tearing (given
    /// `allow-tearing`), not only the ones that asked for it.
    pub fn force_tearing(&self) -> bool {
        self.force_tearing
    }

    /// Whether a Wine process is shown only the monitor in use when it connects.
    pub fn wine_single_output(&self) -> bool {
        self.wine_single_output
    }

    /// What the PC's power button does.
    pub fn power_key(&self) -> PowerKey {
        self.power_key
    }

    /// Whether clients may bind their own global hotkeys (xx-hotkey-v1).
    pub fn global_hotkeys(&self) -> bool {
        self.global_hotkeys
    }

    /// The GPU that draws everything (`render-device`), `None` for the primary one. Read when jff starts.
    pub fn render_device(&self) -> Option<&str> {
        self.render_device.as_deref()
    }

    /// Whether the apps of the last session are started again, and the open ones remembered
    /// (`restore-apps`, off by default).
    pub fn restore_apps(&self) -> bool {
        self.restore_apps
    }

    /// The colours of jff and of the programs that belong to it (`theme { … }`).
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// How long without input before the monitors are switched off (`dpms-timeout`), `None` for never.
    pub fn dpms_timeout(&self) -> Option<std::time::Duration> {
        self.dpms_timeout
            .map(|seconds| std::time::Duration::from_secs(u64::from(seconds)))
    }

    /// Whether `dpms-timeout` counts monitor by monitor (`dpms-timeout-per-output`, off by default).
    pub fn dpms_timeout_per_output(&self) -> bool {
        self.dpms_timeout_per_output
    }

    /// Whether new windows start maximized.
    pub fn maximize_new_windows(&self) -> bool {
        self.maximize_new_windows
    }

    /// Whether a new window takes the keyboard (`focus-new-windows`, on by default).
    pub fn focus_new_windows(&self) -> bool {
        self.focus_new_windows
    }

    /// Whether the pointer follows the keyboard focus (`warp-mouse-to-focus`, off by default).
    pub fn warp_mouse_to_focus(&self) -> bool {
        self.warp_mouse_to_focus
    }

    /// Whether frames are drawn just before their vblank (`late-render`, off by default).
    pub fn late_render(&self) -> bool {
        self.late_render
    }

    /// Whether a fullscreen game with VRR is kept a little below the refresh rate
    /// (`vrr-low-latency`, on by default).
    pub fn vrr_low_latency(&self) -> bool {
        self.vrr_low_latency
    }

    /// Whether the session ends when jff itself hangs on a lock (`end-session-on-deadlock`, off
    /// by default).
    pub fn end_session_on_deadlock(&self) -> bool {
        self.end_session_on_deadlock
    }

    /// Whether `toggle-freeze` minimizes a window before freezing it (`minimize-on-freeze`, off
    /// by default).
    pub fn minimize_on_freeze(&self) -> bool {
        self.minimize_on_freeze
    }

    /// Whether `toggle-freeze` may fall back to `SIGSTOP` when the cgroup freezer can't be
    /// used (`freeze-sigstop-fallback`, on by default).
    pub fn freeze_sigstop_fallback(&self) -> bool {
        self.freeze_sigstop_fallback
    }

    /// Whether `toggle-freeze` shows a toast for what it froze or thawed (`freeze-toast`, on by
    /// default). Error toasts are shown either way.
    pub fn freeze_toast(&self) -> bool {
        self.freeze_toast
    }

    /// The program that is the keyboard on a touchscreen (`on-screen-keyboard`, none by default).
    pub fn on_screen_keyboard(&self) -> Option<&[String]> {
        self.on_screen_keyboard.as_deref()
    }

    /// Whether the window under the pointer gets the keyboard (`focus-follows-mouse`, off by
    /// default).
    pub fn focus_follows_mouse(&self) -> bool {
        self.focus_follows_mouse
    }

    /// Whether a pointer pushed against a monitor edge with no monitor in front of it jumps to
    /// the neighbouring monitor at the same relative position (`edge-warp`, off by default).
    pub fn edge_warp(&self) -> bool {
        self.edge_warp
    }

    /// Whether a mouse may move the pointer onto a transient (virtual) output
    /// (`pointer-on-transient-outputs`, off by default).
    pub fn pointer_on_transient_outputs(&self) -> bool {
        self.pointer_on_transient_outputs
    }

    /// Whether windows fade in and out (`window-animations`, on by default).
    pub fn window_animations(&self) -> bool {
        self.window_animations.on
    }

    /// How new windows appear.
    pub fn window_open_style(&self) -> OpenStyle {
        self.window_animations.open
    }

    /// How long the open and close fades take.
    pub fn window_animation_times(&self) -> (Duration, Duration) {
        let a = self.window_animations;
        (
            Duration::from_millis(a.open_ms.into()),
            Duration::from_millis(a.close_ms.into()),
        )
    }

    /// Whether apps are asked to drop their own titlebar and borders.
    pub fn no_client_decorations(&self) -> bool {
        self.no_client_decorations
    }

    /// Whether the drag modifier (Alt by default) is held.
    pub fn drag_modifier_held(&self, mods: &ModifiersState) -> bool {
        match self.drag_modifier {
            DragModifier::Alt => mods.alt,
            DragModifier::Super => mods.logo,
            DragModifier::Ctrl => mods.ctrl,
            DragModifier::Shift => mods.shift,
        }
    }

    /// How many workspaces there are.
    pub fn workspaces(&self) -> usize {
        self.workspaces
    }

    /// Whether every monitor shows its own workspace (`workspaces { per-output }`), instead of
    /// all of them showing the same one. Off by default.
    pub fn workspaces_per_output(&self) -> bool {
        self.workspaces_per_output
    }

    /// Whether a workspace switch shows the number (`workspaces { indicator }`, on by default).
    pub fn workspace_indicator(&self) -> bool {
        self.workspace_indicator
    }

    /// The `split` every monitor with one asks for, by connector name.
    pub fn output_splits(&self) -> HashMap<String, Axis> {
        self.outputs
            .iter()
            .filter_map(|o| o.split.map(|axis| (o.name.clone(), axis)))
            .collect()
    }

    /// What the config says about `name`, if anything.
    pub fn output(&self, name: &str) -> Option<&OutputConfig> {
        self.outputs.iter().find(|o| o.name == name)
    }

    /// Edit (or add) the entry for `name`. Used by `wlr-output-management`,
    /// lasts until `reload-config`.
    pub fn update_output(&mut self, name: &str, change: impl FnOnce(&mut OutputConfig)) {
        let index = match self.outputs.iter().position(|o| o.name == name) {
            Some(index) => index,
            None => {
                self.outputs.push(OutputConfig {
                    name: name.to_string(),
                    ..Default::default()
                });
                self.outputs.len() - 1
            }
        };
        change(&mut self.outputs[index]);
    }

    /// The action bound to `sym` with exactly `mods`, if any.
    pub fn action_for(&self, mods: &ModifiersState, sym: Keysym) -> Option<&Action> {
        let mods = Mods::from_state(mods);
        self.binds
            .iter()
            .find(|b| b.mods == mods && b.trigger == Trigger::Key(sym))
            .map(|b| &b.action)
    }

    /// The action bound to the bindable mouse button with evdev code `code`,
    /// with exactly `mods`, if any.
    pub fn button_action_for(&self, mods: &ModifiersState, code: u32) -> Option<&Action> {
        let button = MouseButton::from_code(code)?;
        let mods = Mods::from_state(mods);
        self.binds
            .iter()
            .find(|b| b.mods == mods && b.trigger == Trigger::Button(button))
            .map(|b| &b.action)
    }
}
