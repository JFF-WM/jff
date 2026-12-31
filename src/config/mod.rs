//! User configuration, read from a KDL file.
//!
//! Looked up at `$JFF_CONFIG`, then `$XDG_CONFIG_HOME/jff/config.kdl`, then
//! `~/.config/jff/config.kdl`. When none exists, the built-in [`DEFAULT_CONFIG`] is used.
//! `jff --init-config` writes a ready-to-use starter ([`STARTER_CONFIG`]) there, never over a
//! file that exists (`--force` moves it to `config.kdl.bak` first).
//!
//! The file can be split: a top-level `include \"./cfg/binds.kdl\"` is replaced by the nodes of that
//! file, in that place (relative to the file that says it, `~/` and absolute paths work too, includes
//! may include, up to 8 deep, a file included twice is an error). A missing file is an error.
//! `jff check-config` and the file watcher follow the includes, so saving any of them reloads.
//!
//! The format is one KDL document. Top-level nodes: `workspaces` (`workspaces 9`, or `workspaces { count 9, per-output }` for a workspace of its own on every monitor, `indicator #false` in the block: no dots and number at the bottom of the screen while the workspaces slide), `maximize-new-windows`, `maximize-fill` (on by default: a maximized window fills the room panels leave free, with no gap, no border and square corners, off gives it `gaps`, its border and its corners back),
//! `global-hotkeys` (xx-hotkey-v1: clients bind their own hotkeys, off by default), `window-animations { … }` (`open \"fade\"|\"zoom\"|\"slide\"|\"pop\"|\"none\"`, `open-ms`, `close-ms`), `no-client-decorations`, `drag-modifier`, `gaps`, `radius`, `popup-radius`, `border { … }` (`focus-color "wallpaper"` takes the focus colours from the wallpaper), `screenshot { … }`,
//! `log { … }` (`enable`, `path "FILE-OR-FOLDER/"`, `level "info"|"debug"`: write jff's log to a file, off by default),
//! `theme { … }` (`mode`, `dark { … }`, `light { … }`: the colours of jff and its programs, `primitives::theme`), `keyboard { … }`, `blur { … }` (`passes`, `offset`, `all-windows`, `all-layers`, `behind-windows`, `layers-wallpaper-only`: panels and menus blur only the wallpaper, not the windows behind them, `ignore-layer \"NS\"`, `only-layer \"NS\"`: blur only those layer namespaces, whole surface, on any layer, `layer-radius N` / `layer-radius \"NS\" N`: corner radius of the blur behind layer surfaces, all of them or one namespace, `ignore-window \"APP-ID\"`: no blur for that app, `only-window \"APP-ID\"`: blur only those apps, whole window), `bell { … }` (`silent`: no sound, `visual`: show a toast, `sound \"PATH\"`: your own file instead of the built-in one), `osd { … }`, `close-kill { … }` (`enable`, `seconds N`: a window that is still open `N` seconds (5 by default, 1 to 3600, fractions are fine) after it was asked to close, by a bind, the overview, a taskbar or `jff msg close`, has its process killed with SIGKILL and a toast says why, off by default, the process is that of the window's Wayland client, so every window of that process goes with it, X11 windows are never killed, they all share the process of xwayland-satellite), `switcher { … }`, `overview { … }` (`style "plain"|"glass"`: `glass` floats the windows with a shadow, without the cell behind a container's windows, the selected one outlined in the border's `focus-color`, each with a title bar, `selection-color "#RRGGBBAA"`, `selection-width N`: the outline of the selected thumbnail in the overview and the switcher, `selection-width 0` for none, `animation-ms N`: how long the overview takes to open and close, 0 for none, `border N` / `border-color \"#RRGGBBAA\"`: the border around the workspace squares (the stage's frames and the workspace wall's squares), width 0 for none, `backdrop-color \"#RRGGBBAA\"`: a colour over the whole monitor behind the stage's frames, over the wallpaper and its blur, without alpha it is a static colour, `search-background-color \"#RRGGBBAA\"` / `search-font-color \"#RRGGBBAA\"`: the fill and the text colour of the search box and the app grid, `container-background-color "#RRGGBBAA"`: the fill of a tiling container's cell, over the blur when `blur` is on, `#00000000` for the blur alone, `container-border-width N` / `container-border-color "#RRGGBBAA"`: the border of that cell, width 0 for none, `container-font-color \"#RRGGBBAA\"`: the colour of the name written on that cell, `container-radius N`: its corner radius, fill, border and blur, half of `radius` by default), `workspace-wall` (`workspace-wall`, or a block with `height N`, `thumbnails`, `follow-window`: dragging a thumbnail in the overview shows a square per workspace to drop it on, and by default the workspace it was dropped on is shown and the window focused, `follow-window #false` only sends it), `hot-corner { … }` (`size`, `dwell-ms`, `touch-size`: the corner a finger swipes out of to do the same on a touchscreen, 0 for none, `monitor \"NAME\"`, `hot-corner 0` or no block: off, while on, the pointer can't change monitor through the corner's `size` px of edge), `zoom { … }` (the screen magnifier: `step N`: how much one `zoom-in` or `zoom-out` multiplies the zoom by, 1.2 by default, `max N`: the most `zoom-in` zooms, 20 by default, `tracking "proportional"|"centered"|"push"|"disabled"`: how the part shown follows the pointer, `pointer "scale"|"keep"|"hide"`: what the pointer looks like while zoomed, `animation-ms N`: how long a change of the zoom takes, 200 by default, 0 for none, `scroll-modifier "Super"|"Alt"|"Ctrl"|"Shift"|"none"`: scrolling the wheel with it held zooms, Super by default, `mode "full"|"band"`: `band` enlarges only a full-width strip that travels up and down with the pointer and dims the rest, only while zoomed in, `zoom-mode-toggle` switches while running, `band-height N`: the strip's height in percent of the monitor, 5 to 100, 30 by default, `band-dim N`: how dark the rest is in percent, 0 to 100, 40 by default, `band-style "flat"|"glass"`: a plain strip or a glass loupe that bends the picture towards its edges, with a rim, a shine and a shadow, flat by default, `band-radius N`: the glass's corner radius in pixels, 24 by default, `band-inset N`: how far the glass is kept in from the left and right edge of the monitor in pixels, 0 by default, `band-refraction N`: how much the glass bends the picture towards its edges, 0 to 1, 0.5 by default, `band-chroma N`: how far red and blue part there, 0 to 1, 0.3 by default, an HDR monitor zooms the whole screen), `tabs { … }` (the strip of a tabbed container, which `snap-bottom` and `container-tabs` make: `position \"top\"|\"bottom\"|\"left\"|\"right\"`, bottom by default, `height N`: the height of a tab, 34 by default, `width N`: the width of a tab along the top or bottom (the most it gets) and of the strip on the left or right, 220 by default, `radius N`, `background`, `active`, `inactive`, `text`, `inactive-text`, `urgent`, `style "flat"|"glass"`, `glass { … }` (the colours of the glass style: `active`, `inactive`, `active-rim`, `rim`, `text`, `inactive-text`): `\"#RRGGBBAA\"` colours, `urgent` is the dot and tint of the tab of a window that asks for attention), `autostart` / `sh-autostart` lines, `outputs { output "NAME" { … } }`,
//! `window-rule { … }` (any number, `match app-id="…"`, `title="…"` (contains), `tag="…"` (xdg-toplevel-tag), `process="…"` (the name `ps` shows, `xwayland-satellite` for every X11 window), `dialog=#true`, `restored=#true`, all of which have to hold, then `open-on-output "NAME"|"pointer"`, `open-workspace N`, `open-maximized`, `open-size W H`, `open-position X Y` (from the top left of the monitor, kept inside it, floating), `open-centered` (the middle of the monitor, floating, not together with `open-position`), `floating`, `open-in-container "NAME"` (the window joins the container of that name on its workspace and monitor, and starts one with that name, filling the usable area, when there is none, needs `tiling-containers`, a dialog joins too, so use `match dialog=#false` or a tag to keep dialogs out, and a rule that sets it cannot say `floating`), `tag "NAME"` (gives the window a tag of yours that `match tag` and every rule sees, whatever its title, a rule with only a `tag` does not use up the one rule a window gets), `opacity N` (0 to 1, how opaque the window is drawn, its blur stays as strong as it is, set when the window opens, a rule with only an `opacity` does not use up the one rule a window gets either), `csd-height N` (blurs what is behind a strip as wide as the window and N pixels tall, just above it, where a client that draws its own titlebar puts it (kitty: 38), `csd-opacity N` (0 to 1) draws that strip with its own opacity, `csd-blur` blurs it, both need a `csd-height` in the same rule, a rule with only a `csd-height` does not use up the one rule a window gets either), `sdr-white N` (10 to 1000 cd/m², the window's own SDR white on a monitor with `hdr`: its white is shown at N instead of at the monitor's `sdr-white`, and the rest of its light goes up or down with it, so a game or a video player can be brighter or dimmer than the desktop, HDR content included, its subsurfaces follow but its popups do not), `sdr` (the window is read as plain sRGB whatever color description its client set, and what it says about how bright it gets is ignored, with `sdr-white` it is sRGB at that white, a rule with only `sdr` or `sdr-white` does not use up the one rule a window gets either, and both are set when the window opens like `opacity`), `content-type "game"|"video"|"photo"|"none"` (what the window shows, whatever its client says through wp_content_type_v1: with `game`, `video` or `photo`, a fullscreen window covering a monitor with `content-type-hint` makes jff tell the monitor a game, a video or a photo is on screen, which X11 and Proton windows cannot say for themselves, `none` ignores what the client says, set when the window opens like `opacity`, a rule with only a `content-type` does not use up the one rule a window gets either), `always-on-top` (the window stays above the ones that are not, even above a fullscreen one, set when the window opens like `opacity`, a rule with only an `always-on-top` does not use up the one rule a window gets either), `live-suggest` (the window asks for spell suggestions by itself when typing pauses after a finished word, see `keyboard { spell-suggest }`: no toasts, the row's numbers need Alt, password fields are skipped, it works on the window that has the keyboard whatever the other rules say, and does not use up the one rule a window gets either), `keep-alive` (the app runs on when jff stops or dies and its windows come back to the next jff, for up to a minute without one, decided when the app connects, so the rule matches `process` only, `restore-apps` starts such an app only when it is not running any more, as after a reboot, a rule with only a `keep-alive` does not use up the one rule a window gets either), `sticky` (the window is shown on every workspace of its monitor, set when the window opens, a window that joins a container is not sticky, a rule with only a `sticky` does not use up the one rule a window gets either), the first rule that fits a window applies, rules are matched when a window first shows, and when its title or app id changes after that and the set of rules that fit it changes, its `tag`, `opacity`, `sdr`, `sdr-white`, `content-type`, `always-on-top`, `sticky` and `open-in-container` are applied then too, only when some rule matches `app-id` or `title`, a tag is never taken back and nothing else is undone, and a window that is in a container, restored or in a zone is not moved), and
//! `binds { "Combo" { action, } }` (`forward-key "APP-ID"` hands the key to that app's window without focusing it, for its own global hotkeys). Unknown top-level nodes are silently ignored, an
//! unknown key *inside* a known block is an error.
//!
//! A reload applies every setting except these, which are the only ones that work another way, so keep this list and the one at the top of `config.example` in step: `autostart` / `sh-autostart` run once when jff starts (a reload does not run a changed list), `restore-apps` restores the last session's apps only at start (saving follows a reload), `render-device` picks the GPU when jff starts, and `color-representation { yuv }` is told to a client when it connects (programs already running keep what they were told).
//!
//! `binds` has three actions for several monitors, each takes one target: `left`, `right`, `up`, `down` (the monitor that lies that way from the one in use), `next`, `prev` (left to right, then top to bottom, wrapping) or the name of a monitor (`"DP-2"`, see `jff msg outputs`). `focus-monitor "right"` moves the pointer and the keyboard there (to the topmost window, or to the middle of an empty monitor). `move-to-monitor "right"` sends the focused window there, pointer and keyboard follow, and a window of a tiling container takes its container along. `move-workspace-to-monitor "right"` trades what the monitor in use shows with what that monitor shows, and needs `workspaces { per-output }`. A target that does not exist (the edge of the desktop) does nothing, a name that is not connected shows an error toast.
//!
//! `binds` also has `minimize` (the focused window goes out of sight), `unminimize` (the one minimized last comes back), `show-desktop` (every shown window on the monitor in use is minimized, press again for those same windows back), `focus-urgent` (the window that asked for attention last gets the keyboard, on its workspace, and a minimized one comes back, press again for the one before it) and a scratchpad: `move-to-scratchpad` puts the focused window in it, `scratchpad` brings one to the monitor in use, centered, or puts it away again when it has the keyboard (with several it steps through them). A hidden window keeps its workspace and place, a taskbar click or an activation request brings it back, and sending a scratchpad window to a workspace takes it out of the scratchpad.
//!
//! `warp-mouse-to-focus` moves the pointer to the center of a window when it gets the keyboard by something other than the pointer (a binding, the switcher, a new window, a closed one, a taskbar, a workspace switch), also when the pointer is over it already, unless the focus came from a click, a game has locked the pointer, or a window is being dragged. Off by default.
//!
//! `minimize-on-freeze` makes `toggle-freeze` minimize a window before it freezes it, so a frozen app is out of sight and not a window that looks alive and does not answer. The keyboard moves on to another window first, so the app is not sent anything while it is frozen. Unminimizing a frozen window (a taskbar, `unminimize`, `focus`, an activation request) thaws it first, and so does maximizing it. Off by default.
//!
//! `freeze-sigstop-fallback` lets `toggle-freeze` stop an app with `SIGSTOP` (its process tree) when the cgroup freezer can't be used, which is the case for apps that share a cgroup with other things, such as games started by Steam. `SIGSTOP` is weaker: the app can see it, and processes outside its tree keep running. `freeze-sigstop-fallback #false` makes `toggle-freeze` refuse in that case and say why. On by default.
//!
//! `freeze-toast` makes `toggle-freeze` show a toast saying what it froze or thawed. `freeze-toast #false` hides that toast (an error toast, when the freeze fails, is still shown). On by default.
//!
//! `on-screen-keyboard "PROGRAM" "ARG" …`: the keyboard for touchscreens. A tap on a text field starts the program on that monitor, and it is ended when the field is left or a key of a real keyboard is typed. A mouse click never starts it. It needs an app that tells about its text fields (`zwp_text_input_v3`), for the others there is the `toggle-on-screen-keyboard` action. Off by default.
//!
//! `input { … }` sets up pointer devices: `touchpad { … }` and `mouse { … }` for every device of that kind, and `device "NAME" { … }` for the one with that libinput name (jff logs the name of every device it sees, at info level), which wins over the two. Inside: `tap`, `tap-button-map "left-right-middle"|"left-middle-right"`, `drag`, `natural-scroll`, `accel-speed N` (-1 to 1), `accel-profile "flat"|"adaptive"`, `scroll-method "none"|"two-finger"|"edge"|"on-button-down"`, `scroll-button "middle"|CODE`, `disable-while-typing`, `click-method "button-areas"|"clickfinger"`, `middle-emulation`, `left-handed`, `off` and `disable-on-external-mouse`. A setting that is not there stays at the device's own default, except `tap` on a touchpad, which is on. Applied when a device is plugged in and on reload, only on the TTY backend. A setting a device doesn't support is skipped. `touchscreen { map-to-output "DP-1" }` makes every touchscreen cover that monitor (`jff msg outputs` lists the names), `touchscreen "NAME" { map-to-output "DP-1" }` only the touchscreen with that libinput name (jff logs touchscreens at info level too), which wins. Without a mapping, or when the monitor is not connected, a touchscreen covers the monitor it is built into (jff compares the model and the size), else the built-in panel, else the first monitor. Three fingers on a touchscreen are jff's own, like on a touchpad: sideways switches workspace, up opens the overview and down closes it, and the client under the fingers gets a `wl_touch` cancel. A client that never bound `wl_touch` gets a touch with one finger as pointer events (move, left button).
//!
//! `cursor { … }` sets the pointer image: `theme "NAME"` (an XCursor theme, else `$XCURSOR_THEME`, else `default`), `size N` (1 to 512, else `$XCURSOR_SIZE`, else 24), `hide-when-typing` (the cursor hides on a key press and comes back when the pointer moves, off by default) and `hide-after-ms N` (it hides after the pointer rests that long, 0 is off, off by default) and `hide-after-idle N` (like `hide-after-ms`, in seconds, but only while the focused window is fullscreen and nothing of jff's own, like the overview or a window drag, needs the cursor, 0 is off, off by default). The theme and size are exported to the apps jff starts, and apply to a running session on reload.
//!
//! `focus-follows-mouse` gives the keyboard to the window under the pointer as soon as the pointer moves onto it, without a click and without raising it. The keyboard stays where it is while the overview, the screenshot selection or the lock screen is up, a panel or launcher has the keyboard, a menu is open, or a button is held. Off by default.
//!
//! `focus-new-windows` (on by default) makes a newly opened window take the keyboard. With `focus-new-windows #false` focus stealing is prevented strictly: a window that opens while another one has the keyboard (on the monitor in use) leaves the keyboard where it is, opens just below that window in the stack instead of on top of it, is marked urgent, and gets focus only when the user picks it (click, binding, switcher, taskbar) or an activation request carries a real input serial. A window that opens with nothing to take the keyboard from (an empty workspace) still takes it.
//!
//! `tiling-containers` turns on tiling containers (groups of windows that tile among themselves, see `desk::container`), and is on by default, `tiling-containers #false` turns it off. It accepts a bare name or `#true` / `#false`.
//! `hide-behind-containers` (on by default) leaves out of the frame the windows behind the container that has the keyboard, so the gaps between its tiles show the wallpaper and not them. It accepts a bare name or `#true` / `#false`.
//! `remember-container-layouts` (off by default, needs `tiling-containers`) remembers how every container was arranged (its splits and ratios, and which window stood where) by the app ids of its windows, until jff ends. When windows with the same app ids are tiled into a new container together again, for instance after one was dragged to the edge, which takes the container apart, and then another one is dragged to the edge, which tiles them all again, the container gets that arrangement instead of the default split. A `container-rule` `layout` wins over it. It accepts a bare name or `#true` / `#false`.
//! `dpms-timeout SECONDS` (off by default, 0 is off too, up to 86400) switches the monitors off (DPMS, as `jff msg dpms off`) after that many seconds without input from the keyboard, mouse, touch or tablet, and the next such input switches them on. Only real devices count: `jff msg` input, the virtual keyboard and pointer protocols and window streams do not keep the monitors awake or wake them. An app holding an idle inhibitor (zwp_idle_inhibit) on a shown window keeps them on, and the time is counted again from the moment it lets go. The monitor of the focused window keeps lit too while that window is fullscreen (every monitor without `dpms-timeout-per-output`), and the time is counted again from the moment it stops being fullscreen or focused. Window streams keep getting frame callbacks while the monitors are off. A reload applies a changed value.
//! `dpms-timeout-per-output #true` (`#false` by default) counts the time monitor by monitor instead: a monitor is switched off after `dpms-timeout` seconds without input for it, the others stay lit. Input is for the monitor the pointer is on (mouse, touchpad, pen), the one a touchscreen is mapped to, and, for a key, the one the focused window is on (the pointer's when no window has the keyboard). A monitor that went dark this way comes back with the next key, button, scroll, pointer motion or touch for it, input on another monitor does not wake it, and an idle inhibitor keeps only the monitor its window is on lit. Leave it off when a monitor shows an app that never inhibits idle (a dashboard) while you work on another.
//! `restore-apps` starts the applications that were open when the last session ended (one launch per app, found by the app id of its windows in the installed `.desktop` files, see `feature::app_restore`), puts each of their windows on the monitor and the workspace it was on, and keeps that list up to date while you work. It is off by default, and while it is off jff neither reads nor writes the list. It accepts a bare name or `#true` / `#false`. Turning it on in a running session starts saving, and the next start restores. Its monitor and workspace win over those of a `window-rule`, a monitor that is not connected any more leaves the window where it opens by default.
//! `window-rule` also holds a window's frame callbacks to a rate with `fps-limit N` (1 to 1000 frames a second: a client that draws when its callback arrives, as vsynced games do, runs at that rate, one that ignores callbacks is not slowed, `jff msg window-fps` does it at runtime, and a rule with only an `fps-limit` does not use up the one rule a window gets), and draws a fullscreen window at a render size of its own and stretches it to the monitor: `scale-resolution W H` (or `scale-factor 0.67`, a part of the monitor's size, 0.1 to 2, not together), `scale-aspect "fit"|"stretch"|"fill"|"integer"` (`"fit"` by default: bars keep the shape, `"fill"` covers the monitor with the shape kept and cuts off the overflow), `scale-filter "linear"|"nearest"|"fsr1"|"cas"` (`"linear"` by default, `"fsr1"` is AMD FSR 1 and `"cas"` AMD CAS, both a shader pass) and `scale-sharpness 0-100` (how hard `fsr1` and `cas` sharpen). The three that follow a size need a `scale-resolution` or a `scale-factor` in the same rule, and a rule with only those does not use up the one rule a window gets. Only a window that follows the size it is told can be scaled this way: a game that picks its own resolution (Hitman, say) ignores the rule, and `jff msg nested-x WxH [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [fps=1-1000] [client] -- PROG` runs it on an Xwayland of its own whose only mode is WxH (`client` makes the command itself run the game, so it has the caller's environment). Only a `linear` picture that fills the monitor exactly may be scaled by the primary plane, every other one is composited, and a plane that refuses the scaling is logged at info level.
//! `window-rule` also takes `content-frame-rate "24"` (a fixed rate, 23.976, 29.97 and 59.94 are the 1000/1001 ones, the monitor gets a mode that is a whole multiple of it while the window is fullscreen and covering it) or `content-frame-rate "auto"`: a fullscreen window covering a monitor that states no rate through wp_content_frame_rate_v1 gets its rate measured from the timing of its commits that carry a new buffer (subsurfaces included), only when a rule asks for it, and only a steady rate close to 23.976, 24, 25, 29.97, 30, 48 or 50 counts: it must hold for about 2 s before the monitor is switched, a different one for about 3 s to replace it, and the rate is released about 4 s after the window leaves fullscreen or its commits stop being regular. A rate the client states always wins, and a rule with only a `content-frame-rate` does not use up the one rule a window gets. A client that redraws at the monitor's rate leaves nothing to measure. `JFF_CONTENT_FRAME_RATE=0` turns it off.
//! The `fullscreen` bind takes the same words as `jff msg fullscreen`, each in quotes: `Super+Shift+F { fullscreen "1280x720" "fill" "fsr1" "sharp=50", }` (a size or a factor first, no window id). Plain `fullscreen` takes no arguments.
//! `window-rule` also takes `hide-from-capture`: the window is a black box in screen sharing, recordings and screenshot tools, with its menus and dialogs, in the overview and its preview too, and the tab strip of its container is left out. The screen and jff's own screenshots show it. It follows the title as it changes. `layer-rule { match namespace="…", hide-from-capture }` (any number, the name exactly) leaves a panel, launcher or notification out of them.
//! `container-rule { match app-id="…", title="…", tag="…", name "…" }` (any number, the `match` lines all have to hold, the first rule that fits a window gives the container its name): a rule does not create a container, it names the one the user creates, from the first window that fits. `name` and `layout "NAME"` are its actions (`layout` applies the saved container layout NAME, see `save-container-layout`, every time a window that fits the rule joins a container, so tagged windows find their slot as they open), `mode "tabs"|"tiling"` (needs `name`) makes the rule open its windows into the container too: a new window that fits goes to the container called `name` on its workspace and monitor whatever has the keyboard, and starts it, as tabs or tiled, when there is none, like `open-in-container` with a name (a dialog, a restored window and one in a zone stay out, `open-in-container` in a `window-rule` and a `container-template` win over it, and a `layout-rule` `stacked` does not stop it), any other container with that name started by a window-rule or a template is that kind too, and snapping is not touched. `jff check-config` warns about a rule with neither name nor layout, and any other key inside it is an error.
//! `layout-rule { match output="NAME" workspace=N, mode "auto"|"tiling"|"tabs"|"stacked" }` (any number, needs `tiling-containers` except for `stacked`): how windows that open on that output are laid out. `tiling`: a new window joins the tiling container of that workspace, or starts one that fills the usable area, `tabs`: the same with the container shown as tabs, `stacked`: new windows stay plain windows, and do not join a container that has the keyboard either, `auto` (the default, also where no rule fits): as before, a window joins the container that had the keyboard when it opened. Snapping, dragging to an edge and the container binds are not touched by it. A dialog, a restored window, one a `window-rule` keeps `floating` and one in a zone stay out, and `open-in-container` still wins. `match output` is the output's name, left out the rule is for every output. `match workspace` (from 1) is for that workspace of that output only and needs `match output`, because per-output workspaces share their numbers: without it, workspace 1 of every output would fit. The most specific rule that fits wins (output and workspace, then output, then neither), the first of equals. It is read when a window opens, so a reload applies to the next window and containers that exist keep their kind.
//! `binds` has six actions for containers: `focus-container "NAME"` focuses the first container with that name on the current workspace (an error toast when there is none), `container-next` and `container-prev` move the focus to the next or previous window of the focused window's container in tree order, wrapping, and do nothing for a window that is in no container. `maximize` on a window of a container makes it fill the container's rectangle, the others stay under it, and `maximize` again (or the window closing) shows the tree again. A window that closes leaves the tree, and the others take its room. `container-drag` picks up the focused window of a container with the pointer: the next left click puts it down (a right click cancels), over another window of a container the middle swaps the two places and an edge puts it beside that window, at the edge of the monitor or off every container it leaves the container and snaps, maximizes or floats as any dropped window does. Dragging a window of a container by its titlebar or with `drag-modifier` does the same. `container-eject` takes the focused window out of its container and floats it. Both do nothing for a window that is in no container. `container-grab` picks up the whole container of the focused window instead, and the next left click puts it down: over a tabbed container it becomes a tab there that keeps its windows tiled among themselves (a tab of that kind is a group, a window opened while it is shown is tiled in it, and dragging its tab carries all of its windows), over a tiling container its windows join it, anywhere else nothing happens. A tabbed container cannot be picked up. When tabs are turned off again every group goes back into the tiling tree as a subtree, and saved layouts and sessions keep the windows of a group as plain tabs. `save-container-layout "NAME"` saves the shape of the focused window's container (its splits and ratios, one slot per window, the slot of a tagged window keeps the tag, see `window-rule` `tag`) and `apply-container-layout "NAME"` puts the container in that shape again: each window goes to the slot with its tag, the others fill the free slots in their current order, a slot with no window closes up and a window with no slot is split off the last one. Both show an error toast when they cannot. The layouts are kept in `$XDG_STATE_HOME/jff-wm/container-layouts` (see `jff msg layout-list`).
//!
//! `container-template "NAME" { run "prog" "arg" … app-id="ID" }` (any number, needs `tiling-containers`) is a named group of apps, and the bind `spawn-container "NAME"` starts it: every `run` is started and the windows they open tile together in one container called NAME, on the workspace and monitor the bind was pressed on. The name is the container's identity, so a second press while that container exists shows it and focuses it instead of starting the apps again, like a scratchpad. `app-id` is the app id the window opens with and defaults to the file name of the program (`run "kitty"` expects `kitty`), it is how the window is told apart from others, so an app whose id differs from its program (a Flatpak, a wrapper script) needs it. An app that `restore-apps` has put back is taken into the container instead of being started a second time, and one it is starting at this moment is waited for, not started again. `jff check-config` warns about a `spawn-container` with no such template, a name used twice, and templates without `tiling-containers`.
//!
//! `color-management { … }` (`off`: jff does not offer wp-color-management and draws every
//! surface as it always did, `convert-srgb`: surfaces with no color description, which are sRGB,
//! are converted to the monitor's colors too, which is what stops them looking oversaturated on a
//! wide-gamut panel (give it an `icc-profile`), `fullscreen-passthrough`: a fullscreen window is
//! never converted, so it can still be scanned out) and `color-management "off"` inside an
//! `output` (that monitor is not managed): surfaces a client tagged with another gamut or curve
//! than the monitor's are converted to it, and with `convert-srgb` the untagged ones too.
//! `hdr` inside an `output` signals that monitor as HDR10 (PQ, BT.2020) when its EDID and the connector allow it, and is off by default. On a monitor of a secondary GPU the primary draws and codes the frame, which crosses in a 10-bit format, so it also needs a 10-bit format that both GPUs take.
//! `sdr-white` sets the luminance in cd/m² that SDR white is shown at on an HDR monitor (203 by default, 10 to 1000).
//! `hdr-peak` replaces the peak luminance the EDID states (100 to 10000 cd/m²): the frame is mapped to it and it is what the monitor is told and what clients are told.
//! `hdr-contrast` sets the contrast of an HDR monitor around SDR white (0.5 to 2.0, 1.0 by default): above 1.0 darks go down and highlights go up, under 1.0 the picture is flatter. SDR white stays where `sdr-white` puts it, and the roll-off under the peak still applies after it.
//! `sdr-transfer "srgb"|"gamma22"` picks how SDR windows are decoded on an HDR monitor (`"srgb"` by default): `"gamma22"` reads them with a pure 2.2 power, which gives the darker darks most SDR displays show.
//! `hdr-black-level` moves the black level of an HDR monitor, in cd/m² (-5.0 to 5.0, 0 by default): a positive value lifts the shadows with neutral light, a negative one crushes them, and the effect fades out up to SDR white.
//! `hdr-gamut-map "compress"|"clip"` picks what happens to colors the monitor's gamut cannot show (`"compress"` by default): `"compress"` moves them toward the grey of their own luminance, just far enough to fit, and `"clip"` clips each channel, which keeps the colors that fit exactly as they are but shifts the hue at the edge. It needs the monitor's primaries from its EDID, without them nothing is mapped.
//! `hdr-min-luminance` is the monitor's black level in cd/m² (0.0 to 1.0, `hdr-min-luminance 0.05`), used instead of the one its EDID states and sent to the monitor in its metadata. The shadows are raised off it with the BT.2390 black-lift term, faded out up to SDR white (which stays where `sdr-white` puts it), so the darkest steps are not all crushed into the panel's black, exact black stays 0. Without it and without an EDID value (or with 0) the shadows are left as they are, and an EDID value above 1.0 counts as 1.0.
//! `hdr-saturation` scales the color intensity of an HDR monitor without changing brightness (0.0 to 2.0, 1.0 by default, 0 is gray). Colors it pushes out of the monitor's gamut are brought back in.
//! `hdr-white-balance` takes the gain of red, green and blue light (0.5 to 1.5 each, `hdr-white-balance 1.0 0.95 0.9` makes the picture warmer, 1.0 1.0 1.0 is none) and is applied before the contrast and the roll-off.
//! `hdr-tone-map "knee"|"bt2390"` picks how the frame is rolled off under that peak (`"knee"` by default).
//! `hdr-content-metadata` (on by default, `hdr-content-metadata false` turns it off) fits that roll-off to the content: when a visible PQ surface states how bright it gets (`max_cll`, else the mastering luminance a client sent through wp-color-management), content that fits under the peak is shown as it is, and brighter content is BT.2390-mapped with its own peak as the source, whatever `hdr-tone-map` is. Frames with no such surface keep using `hdr-tone-map`.
//! `sdr-white`, `sdr-transfer`, `hdr-peak`, `hdr-contrast`, `hdr-black-level`, `hdr-saturation`, `hdr-white-balance`, `hdr-tone-map`, `hdr-content-metadata`, `hdr-gamut-map` and `hdr-min-luminance` only apply to a monitor with `hdr`, `jff check-config` warns when they stand alone.
//! `hdr` in `output "jff-winit"` simulates HDR when jff runs nested: the frame goes through the same working space and final pass (with `sdr-white`, `hdr-peak` (1000 by default), `sdr-transfer`, `hdr-contrast`, `hdr-black-level`, `hdr-saturation`, `hdr-white-balance`, `hdr-tone-map`, `hdr-content-metadata` and `hdr-min-luminance`, `hdr-gamut-map` does nothing there, no panel gamut is known), clients are told the output is PQ, and `screenshot-fullscreen` saves the 16-bit PNG. The host window is SDR, so it shows the PQ code values themselves, dithered to 8 bits.
//! `screenshot-fullscreen` on a monitor in HDR mode saves a 16-bit PNG in PQ and BT.2020 (a `cICP` chunk says so) with the monitor's tone curve, and leaves the clipboard alone. The area and window screenshots on such a monitor are HDR too (16-bit PNGs, the window one with alpha), and `ext-image-copy-capture` offers its 10-bit formats there.
//!
//! Two things that bite when editing the file by hand:
//! - `adaptive-sync` takes a quoted string (`"off"` / `"fullscreen"` / `"always"`), not a
//!   bare flag.
//! - `split` (in `output`) takes a quoted string (`"auto"` / `"horizontal"` / `"vertical"`): how a
//!   window that joins a tiling container on that monitor is split off, `"vertical"` for a portrait
//!   monitor (one above the other). `"auto"`, the default, cuts the leaf along its longer side.
//! - `maximize-new-windows`, `maximize-fill`, `focus-new-windows`, `warp-mouse-to-focus`, `minimize-on-freeze`, `end-session-on-deadlock`, `late-render`, `vrr-low-latency`, `freeze-toast`, `focus-follows-mouse`, `no-client-decorations`, `numlock`, `include-cursor`,
//!   `pointer-on-transient-outputs`, `copy-to-clipboard` and `enable` (in `log`) accept a bare name (`numlock`), `true` / `false`, `"true"` /
//!   `"false"`, `"yes"` / `"no"`, or `"on"` / `"off"`.
//! - `clipboard { … }` (`off`, `history N`: how many copies are kept, 1 to 500, 1 by default,
//!   `max-size N`: MiB, 1 to 256, 8 by default) is the clipboard that outlives the app that copied
//!   it. On unless `off`.
//!
//! `DEFAULT_CONFIG` is what runs when the user has no file. It has to parse: `Config::default`
//! goes through `parse()` and logs an error if it fails.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context};
use kdl::{KdlDocument, KdlNode, KdlValue};
use smithay::input::keyboard::{xkb, Keysym, ModifiersState, XkbConfig};
use smithay::utils::Transform;

use crate::desk::{Goto, Side};
use crate::primitives::gamut::GamutMap;
use crate::primitives::hdr_output::{
    self, SdrTransfer, ToneMap, WindowSdr, BLACK_LEVEL_RANGE, CONTRAST_RANGE, HDR_PEAK_RANGE,
    MIN_LUMINANCE_RANGE, SATURATION_RANGE, SDR_WHITE_RANGE, WHITE_BALANCE_RANGE,
};
use crate::primitives::input_settings::{button_code, ACCEL_SPEED_RANGE};
pub use crate::primitives::input_settings::{
    AccelProfile, ClickMethod, DeviceKind, DeviceSettings, ScrollMethod, TapButtonMap,
};
use crate::primitives::layout::MonitorTarget;
use crate::primitives::tab_strip::{TabPosition, TabStyle, Tabs};
use crate::primitives::theme::{self, mix, with_alpha, Palette, Theme};
use crate::primitives::tile_tree::Axis;
use crate::primitives::zoom::{self, BandStyle, Mode as ZoomMode, Pan, PointerStyle, Tracking};

mod accessors;
mod parse;
mod watch;

use self::parse::*;
pub use self::parse::{closest, edit_distance, parse_color};
pub use self::watch::{DirWatcher, Drained};

/// Default number of workspaces.
pub const DEFAULT_WORKSPACES: usize = 9;
/// Upper bound for `workspaces`.
pub const MAX_WORKSPACES: usize = 64;

/// Default gap (px) around snapped windows and containers (and maximized ones with `maximize-fill` off): none.
pub const DEFAULT_GAPS: i32 = 0;
/// Upper bound for `gaps`.
pub const MAX_GAPS: i32 = 512;

/// Default corner radius (px) of windows: square corners.
pub const DEFAULT_RADIUS: i32 = 0;
/// Upper bound for `radius`.
pub const MAX_RADIUS: i32 = 256;

/// Border around windows: width used when a `border { }` block gives none, its upper bound,
/// and the focus fade.
pub const DEFAULT_BORDER_WIDTH: i32 = 2;
/// Width of a paper border when the config does not give one: the paper needs some room to be
/// torn in.
pub const DEFAULT_PAPER_BORDER_WIDTH: i32 = 14;
pub const MAX_BORDER_WIDTH: i32 = 64;
pub const DEFAULT_BORDER_FADE_MS: i32 = 150;
pub const MAX_BORDER_FADE_MS: i32 = 5000;
/// Time one turn of an animated border takes, and its upper bound (10 minutes).
pub const DEFAULT_BORDER_PERIOD_MS: i32 = 3000;
pub const MAX_BORDER_PERIOD_MS: i32 = 600_000;

/// Upper bound for the window fade times (ms).
pub const MAX_WINDOW_ANIM_MS: i32 = 10_000;

/// Default key repeat delay (ms) and rate (per second).
pub const DEFAULT_REPEAT_DELAY: i32 = 200;
pub const DEFAULT_REPEAT_RATE: i32 = 25;
/// Upper bounds for the repeat settings.
const MAX_REPEAT_DELAY: i32 = 10_000;
const MAX_REPEAT_RATE: i32 = 1_000;

/// The starter config `jff --init-config` writes (`data/config.starter.kdl`): a short setup that
/// is ready to use, where `config.example` documents every option. Its `@BINDIR@` stands for the
/// directory the jff executable is in, see [`starter_config`].
pub const STARTER_CONFIG: &str = include_str!("../../data/config.starter.kdl");

/// [`STARTER_CONFIG`] for a jff installed in `bindir`. jff-settings and jfshell are installed in
/// the same directory, and that directory is often not on the `PATH` of a compositor session
/// (`~/.local/bin`), so the starter names them by their full path.
pub fn starter_config(bindir: &str) -> String {
    // `bindir` ends up inside KDL strings.
    let bindir = bindir.replace('\\', "\\\\").replace('"', "\\\"");
    STARTER_CONFIG.replace("@BINDIR@", &bindir)
}

/// The config used when the user has no file. See the module doc for the two
/// gotchas.
pub const DEFAULT_CONFIG: &str = r#"keyboard {
    repeat-delay 200
    repeat-rate 25
}
binds {
    Alt+Return { terminal; }
    Alt+M { maximize; }
    Alt+F { fullscreen; }
    Alt+Q { close; }
    Alt+O { overview; }
    Alt+Tab { switch-window; }
    Alt+Shift+Tab { switch-window-back; }
    Alt+Shift+R { reload-config; }
    Ctrl+Alt+BackSpace { quit; }
    Super+Escape { toggle-shortcuts-inhibit; }
    Super+equal { zoom-in; }
    Super+minus { zoom-out; }
    Super+0 { zoom-reset; }
    XF86MonBrightnessUp { brightness-up; }
    XF86MonBrightnessDown { brightness-down; }
    Alt+1 { workspace 1; }
    Alt+2 { workspace 2; }
    Alt+3 { workspace 3; }
    Alt+4 { workspace 4; }
    Alt+5 { workspace 5; }
    Alt+6 { workspace 6; }
    Alt+7 { workspace 7; }
    Alt+8 { workspace 8; }
    Alt+9 { workspace 9; }
    Alt+Shift+1 { move-to-workspace 1; }
    Alt+Shift+2 { move-to-workspace 2; }
    Alt+Shift+3 { move-to-workspace 3; }
    Alt+Shift+4 { move-to-workspace 4; }
    Alt+Shift+5 { move-to-workspace 5; }
    Alt+Shift+6 { move-to-workspace 6; }
    Alt+Shift+7 { move-to-workspace 7; }
    Alt+Shift+8 { move-to-workspace 8; }
    Alt+Shift+9 { move-to-workspace 9; }
    Ctrl+Alt+Right { workspace-next; }
    Ctrl+Alt+Left { workspace-prev; }
    Print { screenshot-area; }
    Ctrl+Print { screenshot-fullscreen; }
    Alt+Print { screenshot-window; }
}
"#;

/// All the top-level settings jff knows. Anything else in the file is silently ignored, and
/// `jff check-config` warns about it.
pub const TOP_LEVEL_NODES: &[&str] = &[
    "workspaces",
    "maximize-new-windows",
    "maximize-fill",
    "focus-new-windows",
    "warp-mouse-to-focus",
    "minimize-on-freeze",
    "end-session-on-deadlock",
    "freeze-sigstop-fallback",
    "freeze-toast",
    "on-screen-keyboard",
    "focus-follows-mouse",
    "edge-warp",
    "pointer-on-transient-outputs",
    "allow-tearing",
    "late-render",
    "vrr-low-latency",
    "force-tearing",
    "wine-single-output",
    "power-key",
    "global-hotkeys",
    "render-device",
    "restore-apps",
    "dpms-timeout",
    "dpms-timeout-per-output",
    "window-animations",
    "no-client-decorations",
    "drag-modifier",
    "gaps",
    "radius",
    "popup-radius",
    "theme",
    "border",
    "screenshot",
    "log",
    "keyboard",
    "input",
    "cursor",
    "blur",
    "bell",
    "osd",
    "close-kill",
    "clipboard",
    "switcher",
    "overview",
    "workspace-wall",
    "hot-corner",
    "zoom",
    "tabs",
    "autostart",
    "sh-autostart",
    "outputs",
    "window-rule",
    "tiling-containers",
    "remember-container-layouts",
    "hide-behind-containers",
    "container-rule",
    "layer-rule",
    "layout-rule",
    "container-template",
    "color-representation",
    "color-management",
    "binds",
];

/// Something a key binding can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Run a program with arguments, without a shell.
    Spawn(Vec<String>),
    /// Run a command line through `sh -c`.
    SpawnShell(String),
    /// Open `$JFF_TERMINAL`, `$TERMINAL`, or alacritty.
    Terminal,
    /// Toggle maximize on the focused window.
    Maximize,
    /// Toggle fullscreen on the focused window.
    Fullscreen,
    /// `fullscreen "1280x720" ...`: toggle fullscreen on the focused window, which draws at the
    /// render size of the view when it goes fullscreen (the view stays with the window, like
    /// `jff msg fullscreen WxH`). Leaving fullscreen does not touch it.
    FullscreenScaled(crate::primitives::view_scale::ViewScale),
    /// Fill one half of the monitor with the focused window.
    Snap(Side),
    /// Ask the focused window to close.
    Close,
    /// Put the focused window out of sight until `unminimize`, a taskbar or an activation
    /// request brings it back.
    Minimize,
    /// Bring back the window that was minimized last, on the workspace it came from.
    Unminimize,
    /// Minimize every window that is shown, to see the desktop. Press again to bring the same
    /// windows back.
    ShowDesktop,
    /// Focus the window that asked for attention last (urgent), on its workspace. A minimized
    /// one comes back. Again goes to the one that asked before it.
    FocusUrgent,
    /// Put the focused window in the scratchpad, out of sight.
    MoveToScratchpad,
    /// A scratchpad window that has the keyboard goes away, otherwise one comes to the monitor
    /// in use, centered and on top. With several it steps through them.
    Scratchpad,
    /// Show every window of the current monitor as a thumbnail.
    Overview,
    /// Window switcher: a row of thumbnails, most recently used first. Pressing the key again
    /// moves on, letting go of the modifier picks the window.
    SwitchWindow { backwards: bool },
    /// Switch to a workspace.
    Workspace(Goto),
    /// Send the focused window to workspace `n` (0-based).
    MoveToWorkspace(usize),
    /// Move the pointer and the keyboard to another monitor: the topmost window there gets the
    /// keyboard and the pointer goes to its center (to the center of the monitor when it has no
    /// window). The monitor is a direction from the one in use, `next`/`prev`, or a name
    /// (`focus-monitor "right"`, `focus-monitor "DP-2"`).
    FocusMonitor(MonitorTarget),
    /// Send the focused window to another monitor, with the pointer and the keyboard following
    /// it. It keeps its place on the monitor (a maximized, snapped or fullscreen window is
    /// fitted to the new one), and lands on the workspace that monitor shows. A window of a
    /// tiling container takes its container along.
    MoveToMonitor(MonitorTarget),
    /// Trade places with another monitor: the windows of the workspace the monitor in use shows
    /// go to that monitor, and its windows come here, each monitor keeps showing the workspace
    /// number it showed. The pointer follows. Needs `workspaces { per-output }`.
    MoveWorkspaceToMonitor(MonitorTarget),
    /// Re-read the config file.
    ReloadConfig,
    /// Screenshot: frozen picture of the monitor under the pointer, drag a rectangle.
    ScreenshotArea,
    /// Screenshot: the whole monitor under the pointer.
    ScreenshotFullscreen,
    /// Screenshot: the window the user works in.
    ScreenshotWindow,
    /// Toggle the keyboard-shortcuts inhibitor of the focused window.
    ToggleShortcutsInhibit,
    /// Zoom the screen in by one step, around the pointer (`zoom { step }`, up to `zoom { max }`).
    ZoomIn,
    /// Zoom the screen out by one step, down to the screen as it is.
    ZoomOut,
    /// Back to the screen as it is.
    ZoomReset,
    /// Switch the zoom between the whole screen and the band that follows the pointer up and
    /// down (`zoom { mode }`, `band-height`).
    ZoomModeToggle,
    /// Move the part of the screen that is zoomed in on one way. Only the `push` and `disabled`
    /// tracking leave it where it was put, the others bring it back to the pointer.
    ZoomPan(Pan),
    /// Show or hide the stats overlay for the focused window: frame rates, vsync, VRR, HDR,
    /// direct scanout and why not. While it is shown the window is composited, so direct
    /// scanout and tearing are off (it says so).
    ToggleStats,
    /// Point out the parts of the screen that are drawn again, or stop it. Fullscreen windows
    /// are composited while it is on.
    ToggleDamageView,
    /// Freeze the process behind the focused window (the whole app, X11 apps too), or let it
    /// run again. A cgroup freeze when the app has a cgroup of its own, else `SIGSTOP` for its
    /// process tree. See `feature/freeze.rs`.
    ToggleFreeze,
    /// Show the on-screen keyboard, or hide it. See `feature/osk.rs`.
    ToggleOnScreenKeyboard,
    /// Let the focused nested-x game go of the pointer, or hold it again. See `nested_hold_area`.
    TogglePointerHold,
    /// Focus the first tiling container with this name on the current workspace, or show an
    /// error toast when there is none (`focus-container "Terminals"`).
    FocusContainer(String),
    /// Start the apps of the `container-template` with this name in one tiling container of that
    /// name, or, when a container with that name exists already, focus it instead
    /// (`spawn-container "dev"`). Works like a scratchpad: the name is the container's identity.
    SpawnContainer(String),
    /// Focus the next (or previous) window of the focused window's tiling container, in tree
    /// order, wrapping. Does nothing for a window that is in no container.
    ContainerStep { backwards: bool },
    /// Pick up the focused window of a tiling container with the pointer: it follows the
    /// pointer, the next left click puts it down, a right click cancels. Over a window of a
    /// container it goes there (the middle swaps places, an edge puts it beside that window), at
    /// the edge of the monitor or off every container it leaves its container and floats, snaps
    /// or maximizes as a dropped window does. Does nothing for a window that is in no container.
    ContainerDrag,
    /// Pick up the whole tiling container of the focused window with the pointer, the next left
    /// click puts it down and a right click cancels. Over a tabbed container it becomes a tab
    /// there, its windows staying tiled among themselves, in the place the pointer marks on the
    /// strip (over the rest of it, after the shown tab). Over a tiling container its windows
    /// join that one. Does nothing for a window that is in no container, and for a tabbed
    /// container: only tiling goes into tabs.
    ContainerGrab,
    /// Take the focused window out of its tiling container: it floats where it was, the others
    /// take its room. Does nothing for a window that is in no container.
    ContainerEject,
    /// Show the focused window's container as tabs, or tile it by its tree again. Does nothing
    /// for a window that is in no container.
    ContainerTabs,
    /// Save the focused window's container layout under this name (`save-container-layout "Dev"`).
    SaveContainerLayout(String),
    /// Lay out the focused window's container as the saved layout of this name says (`apply-container-layout "Dev"`).
    ApplyContainerLayout(String),
    /// Hand the key (press and release) to the window with this app id, wherever it is and
    /// whatever has the keyboard, so an app's own global hotkey works (`forward-key "com.obsproject.Studio"`).
    ForwardKey(String),
    /// Raise the built-in panel's backlight by this many percent of its range.
    BrightnessUp(u32),
    /// Lower the built-in panel's backlight by this many percent of its range, never to zero.
    BrightnessDown(u32),
    /// Suspend the machine (`systemctl suspend`).
    Suspend,
    /// Power the machine off (`systemctl poweroff`).
    PowerOff,
    /// Stop the compositor.
    Quit,
}

impl Action {
    /// Whether this is one of the screen zoom's actions, which also work while the overview or a
    /// screenshot selection is open.
    pub fn is_zoom(&self) -> bool {
        matches!(
            self,
            Action::ZoomIn
                | Action::ZoomOut
                | Action::ZoomReset
                | Action::ZoomModeToggle
                | Action::ZoomPan(_)
        )
    }
}

/// What the PC's power button does (`power-key`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerKey {
    /// Suspend the machine. The default.
    #[default]
    Suspend,
    /// Power the machine off.
    PowerOff,
    /// Nothing.
    Ignore,
    /// Leave it to logind (`HandlePowerKey` in logind.conf).
    System,
}

/// The modifier keys a binding requires, compared exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Mods {
    ctrl: bool,
    alt: bool,
    shift: bool,
    logo: bool,
}

impl Mods {
    fn from_state(mods: &ModifiersState) -> Self {
        Self {
            ctrl: mods.ctrl,
            alt: mods.alt,
            shift: mods.shift,
            logo: mods.logo,
        }
    }
}

/// A mouse button a binding can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Back,
    Forward,
}

impl MouseButton {
    /// Mice send BTN_SIDE / BTN_EXTRA, some devices (and winit) send
    /// BTN_BACK / BTN_FORWARD. Accept both.
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0x113 | 0x116 => Some(Self::Back),    // BTN_SIDE, BTN_BACK
            0x114 | 0x115 => Some(Self::Forward), // BTN_EXTRA, BTN_FORWARD
            _ => None,
        }
    }
}

/// What fires a binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    Key(Keysym),
    Button(MouseButton),
}

/// One key or button combination and the action it triggers.
#[derive(Clone, Debug)]
struct Binding {
    mods: Mods,
    trigger: Trigger,
    action: Action,
}

/// `WIDTHxHEIGHT`, optionally `@REFRESH` in Hz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeRequest {
    pub width: i32,
    pub height: i32,
    pub refresh: Option<i32>,
}

/// When a monitor runs with variable refresh rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vrr {
    Off,
    /// Only while a fullscreen window is on top on that monitor.
    #[default]
    Fullscreen,
    Always,
}

/// The `color-management { … }` block: how surfaces that clients tagged with their colors are
/// shown (wp-color-management).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorManagementConfig {
    /// `off`: the protocol is not offered and no surface is converted. A reload creates or
    /// removes the global: programs that are already running keep the objects they hold (they
    /// are no longer converted), and see the protocol appear or vanish when they next connect.
    pub off: bool,
    /// `fullscreen-passthrough`: a fullscreen window is shown as its client drew it, whatever it
    /// is tagged with. It stays eligible for direct scanout, at the price of wrong colors if
    /// the tag is not the monitor's.
    pub fullscreen_passthrough: bool,
    /// `convert-srgb`: a surface with no color description (plain sRGB) is converted to the
    /// monitor's colors like a tagged one. That is what stops sRGB content looking oversaturated
    /// on a wide-gamut panel (give the monitor an `icc-profile`). Off by default: such a
    /// surface is then drawn as it always was, which keeps it eligible for direct scanout and
    /// costs the GPU nothing.
    pub convert_srgb: bool,
}

/// How a monitor's picture is turned onto its panel, named as `wl_output` names it: `90` is a
/// quarter turn counter-clockwise, `flipped` a mirror image. It is for a panel that is mounted
/// turned (or a monitor stood on its side): windows are laid out upright and the frame is
/// turned on its way to the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputTransform {
    #[default]
    Normal,
    Rotate90,
    Rotate180,
    Rotate270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl OutputTransform {
    /// The names the config takes, in the order of the variants.
    pub const NAMES: [&'static str; 8] = [
        "normal",
        "90",
        "180",
        "270",
        "flipped",
        "flipped-90",
        "flipped-180",
        "flipped-270",
    ];

    const ALL: [OutputTransform; 8] = [
        OutputTransform::Normal,
        OutputTransform::Rotate90,
        OutputTransform::Rotate180,
        OutputTransform::Rotate270,
        OutputTransform::Flipped,
        OutputTransform::Flipped90,
        OutputTransform::Flipped180,
        OutputTransform::Flipped270,
    ];

    /// The transform called `name` in the config.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .position(|n| *n == name)
            .map(|i| Self::ALL[i])
    }

    /// The name this transform has in the config.
    pub fn name(self) -> &'static str {
        Self::NAMES[Self::ALL.iter().position(|t| *t == self).unwrap_or(0)]
    }

    /// The same turn as Smithay's.
    pub fn to_smithay(self) -> Transform {
        match self {
            Self::Normal => Transform::Normal,
            Self::Rotate90 => Transform::_90,
            Self::Rotate180 => Transform::_180,
            Self::Rotate270 => Transform::_270,
            Self::Flipped => Transform::Flipped,
            Self::Flipped90 => Transform::Flipped90,
            Self::Flipped180 => Transform::Flipped180,
            Self::Flipped270 => Transform::Flipped270,
        }
    }

    /// The same turn as `transform`.
    pub fn from_smithay(transform: Transform) -> Self {
        match transform {
            Transform::Normal => Self::Normal,
            Transform::_90 => Self::Rotate90,
            Transform::_180 => Self::Rotate180,
            Transform::_270 => Self::Rotate270,
            Transform::Flipped => Self::Flipped,
            Transform::Flipped90 => Self::Flipped90,
            Transform::Flipped180 => Self::Flipped180,
            Transform::Flipped270 => Self::Flipped270,
        }
    }
}

/// What the user asked for one monitor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputConfig {
    /// Connector name, like `DP-1`.
    pub name: String,
    /// Leave the monitor dark.
    pub off: bool,
    /// Top-left corner in the shared desktop space.
    pub position: Option<(i32, i32)>,
    pub mode: Option<ModeRequest>,
    /// How the picture is turned onto the panel.
    pub transform: OutputTransform,
    /// How a window that joins a tiling container on this monitor is split off: `Horizontal`
    /// side by side, `Vertical` one above the other. `None` (`split "auto"`) cuts the leaf along
    /// its longer side.
    pub split: Option<Axis>,
    /// How many times larger than a logical pixel the monitor's pixels are, in 1/120 (the unit of wp_fractional_scale). 1 when not set.
    pub scale: Option<u32>,
    /// ICC profile whose calibration curves (`vcgt`) are applied to the monitor.
    pub icc_profile: Option<std::path::PathBuf>,
    /// Variable refresh rate.
    pub vrr: Vrr,
    /// Set the connector's `content type` to Photo, Cinema or Game while a fullscreen window says
    /// it shows a photo, video or game.
    pub content_type_hint: bool,
    /// `color-management "off"`: surfaces on this monitor are not converted to its colors.
    pub color_management_off: bool,
    /// Signal the monitor as HDR10 when it and the connector can do it, SDR otherwise.
    pub hdr: bool,
    /// Luminance SDR white is shown at on an HDR monitor, in cd/m². The default is 203.
    pub sdr_white: Option<u32>,
    /// Peak luminance of an HDR monitor in cd/m², used instead of the one its EDID states.
    pub hdr_peak: Option<u32>,
    /// Contrast of an HDR monitor around SDR white, in thousandths (1000 is none), as set by `hdr-contrast`.
    pub hdr_contrast: Option<u32>,
    /// How SDR windows are decoded on an HDR monitor, sRGB when not set.
    pub sdr_transfer: Option<SdrTransfer>,
    /// Black level shift of an HDR monitor in thousandths of cd/m², as set by `hdr-black-level`.
    pub hdr_black_level: Option<i32>,
    /// Saturation of an HDR monitor in thousandths (1000 is none), as set by `hdr-saturation`.
    pub hdr_saturation: Option<u32>,
    /// Gain of red, green and blue of an HDR monitor in thousandths (1000 is none), as set by `hdr-white-balance`.
    pub hdr_white_balance: Option<[u32; 3]>,
    /// How an HDR monitor's frame is rolled off under its peak, the knee when not set.
    pub hdr_tone_map: Option<ToneMap>,
    /// Fit the tone mapping of an HDR monitor to the peak the visible content states (`max_cll` or the mastering luminance). On when not set.
    pub hdr_content_metadata: Option<bool>,
    /// What happens to colors outside the gamut of an HDR monitor, `compress` when not set.
    pub hdr_gamut_map: Option<GamutMap>,
    /// Black level of an HDR monitor in units of 0.0001 cd/m² (what the infoframe uses), as set by `hdr-min-luminance`, used instead of the one its EDID states.
    pub hdr_min_luminance: Option<u32>,
}

impl OutputConfig {
    /// The scale as a factor, 1 when not set.
    pub fn scale(&self) -> f64 {
        self.scale.map_or(1.0, |units| f64::from(units) / 120.0)
    }

    /// Ask for `scale`, rounded to the 1/120 wp_fractional_scale speaks. `false` when it is out of range.
    pub fn set_scale(&mut self, scale: f64) -> bool {
        if !SCALE_RANGE.contains(&scale) {
            return false;
        }
        self.scale = Some((scale * 120.0).round() as u32);
        true
    }

    /// Things in the HDR settings that load fine but do nothing, or leave the panel little room, for `jff check-config`.
    fn hdr_warnings(&self) -> Vec<String> {
        let name = &self.name;
        let mut warnings = Vec::new();
        if !self.hdr {
            let stray: Vec<&str> = [
                ("sdr-white", self.sdr_white.is_some()),
                ("hdr-peak", self.hdr_peak.is_some()),
                ("hdr-contrast", self.hdr_contrast.is_some()),
                ("sdr-transfer", self.sdr_transfer.is_some()),
                ("hdr-black-level", self.hdr_black_level.is_some()),
                ("hdr-saturation", self.hdr_saturation.is_some()),
                ("hdr-white-balance", self.hdr_white_balance.is_some()),
                ("hdr-tone-map", self.hdr_tone_map.is_some()),
                ("hdr-content-metadata", self.hdr_content_metadata.is_some()),
                ("hdr-gamut-map", self.hdr_gamut_map.is_some()),
                ("hdr-min-luminance", self.hdr_min_luminance.is_some()),
            ]
            .into_iter()
            .filter_map(|(key, set)| set.then_some(key))
            .collect();
            if !stray.is_empty() {
                warnings.push(format!(
                    "output {name:?} has {} but no `hdr`, so it does nothing",
                    stray.join(" and ")
                ));
            }
        } else {
            if self.off {
                warnings.push(format!(
                    "output {name:?} is `off`, so its `hdr` does nothing"
                ));
            }
            if let Some(peak) = self.hdr_peak {
                let white = self.sdr_white.unwrap_or(hdr_output::DEFAULT_SDR_WHITE);
                if hdr_output::low_headroom(white as f32, peak as f32) {
                    warnings.push(format!(
                        "output {name:?}: sdr-white {white} under hdr-peak {peak} leaves little room for highlights, lower `sdr-white` for more"
                    ));
                }
            }
        }
        warnings
    }
}

/// Keyboard layout and key repeat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardConfig {
    pub rules: String,
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: Option<String>,
    /// Milliseconds before a held key starts repeating.
    pub repeat_delay: i32,
    /// Repeats per second. 0 = no repeat.
    pub repeat_rate: i32,
    /// Num Lock state at startup and after a keymap change.
    pub numlock: bool,
    /// Press-and-hold accents, the emoji picker, spell suggestions and tap-hold layers. All off by default.
    pub engine: crate::primitives::key_engine::KeyEngineConfig,
}

impl Default for KeyboardConfig {
    fn default() -> Self {
        Self {
            rules: String::new(),
            model: String::new(),
            layout: String::new(),
            variant: String::new(),
            options: None,
            repeat_delay: DEFAULT_REPEAT_DELAY,
            repeat_rate: DEFAULT_REPEAT_RATE,
            numlock: true,
            engine: Default::default(),
        }
    }
}

impl KeyboardConfig {
    /// The keymap settings in the form smithay wants.
    pub fn xkb_config(&self) -> XkbConfig<'_> {
        XkbConfig {
            rules: &self.rules,
            model: &self.model,
            layout: &self.layout,
            variant: &self.variant,
            options: self.options.clone(),
        }
    }

    /// Whether the keymap settings differ. Repeat settings are not part of this.
    pub fn keymap_differs(&self, other: &Self) -> bool {
        (
            &self.rules,
            &self.model,
            &self.layout,
            &self.variant,
            &self.options,
        ) != (
            &other.rules,
            &other.model,
            &other.layout,
            &other.variant,
            &other.options,
        )
    }

    /// The keymap these names build, `None` when xkbcommon rejects them.
    pub fn keymap(&self) -> Option<xkb::Keymap> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(
            &context,
            &self.rules,
            &self.model,
            &self.layout,
            &self.variant,
            self.options.clone(),
            xkb::COMPILE_NO_FLAGS,
        )
    }

    /// Ask xkbcommon to build a keymap. Catches typos in `layout` / `variant` /
    /// `options` before they reach the seat.
    fn validate(&self) -> anyhow::Result<()> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(
            &context,
            &self.rules,
            &self.model,
            &self.layout,
            &self.variant,
            self.options.clone(),
            xkb::COMPILE_NO_FLAGS,
        )
        .map(|_| ())
        .context("xkb cannot build a keymap from these names (check layout, variant, options)")
    }
}

/// What the `screenshot` block of the config says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenshotConfig {
    /// Folder the PNG goes in. `~` is the home directory. `None` is
    /// `$XDG_PICTURES_DIR/Screenshots`, else `~/Pictures/Screenshots`.
    pub path: Option<String>,
    /// Draw the cursor in the picture. TTY backend only.
    pub include_cursor: bool,
    /// Also hand the PNG to `wl-copy`. The file is written either way.
    pub copy_to_clipboard: bool,
}

impl Default for ScreenshotConfig {
    fn default() -> Self {
        Self {
            path: None,
            include_cursor: false,
            copy_to_clipboard: true,
        }
    }
}

/// Where the log file goes when `log { enable }` gives no `path` and there is no state
/// directory (neither `XDG_STATE_HOME` nor `HOME` is set). See [`default_log_path`].
pub const DEFAULT_LOG_PATH: &str = "/tmp/jff.log";

/// Where the log file goes when `log { enable }` gives no `path`:
/// `$XDG_STATE_HOME/jff-wm/jff.log`, which only the user can write to, and [`DEFAULT_LOG_PATH`]
/// when there is no state directory.
pub fn default_log_path() -> PathBuf {
    crate::desk::session_store::state_file("jff.log")
        .unwrap_or_else(|| PathBuf::from(DEFAULT_LOG_PATH))
}

/// How much `log { level }` lets through. `Info` is the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// Every spelling the config takes, for error messages.
    pub const NAMES: &'static [&'static str] = &["error", "warn", "info", "debug", "trace"];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "error" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }
}

impl std::fmt::Display for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the `log` block of the config says.
///
/// The log file is opt-in. Without `enable` jff only logs to stderr, as before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogConfig {
    /// Write the log to a file.
    pub enable: bool,
    /// The file, or a folder (ends with `/`, or already is one) that gets a file per session,
    /// `jff-YYYY-MM-DD_HH-MM-SS.log`. `~/` is the home directory. `None` is [`default_log_path`].
    pub path: Option<String>,
    /// What goes into the file.
    pub level: LogLevel,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            enable: false,
            path: None,
            level: LogLevel::Info,
        }
    }
}

impl LogConfig {
    /// The file the log is written to.
    pub fn resolved_path(&self) -> PathBuf {
        match &self.path {
            Some(path) => expand_home(path),
            None => default_log_path(),
        }
    }
}

/// The `blur { … }` block: background blur for surfaces that ask for it (see
/// `protocol/background_effect.rs`).
///
/// Blur is opt-in: with no `blur` block it is `off`. Writing the block turns it on, and a
/// child `off` turns it back off without deleting the settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blur {
    pub off: bool,
    /// Down/upsample rounds, 1 to 31. Each one doubles the blur radius.
    pub passes: u8,
    /// Stretch of the sample pattern, above 0. Bigger is blurrier, and blockier.
    pub offset: f64,
    /// Also blur behind every window that sent no blur region of its own, over the whole
    /// window. A window that sent an empty region still gets none.
    pub all_windows: bool,
    /// Also blur behind panels and launchers (layer surfaces on the `top` and `overlay`
    /// layers) that sent no blur region, over their whole area. Wallpapers (`background`)
    /// and `bottom` widgets are left alone.
    pub all_layers: bool,
    /// What window blur samples. By default only the wallpaper (the `background` and `bottom`
    /// layers): windows behind a blurred window stay sharp. With this set the blur also
    /// takes in the windows behind, so they are blurred too.
    pub behind_windows: bool,
    /// Panels, launchers and menus blur the wallpaper alone too. By default they blur what is
    /// behind them, windows included. The menus of a window do only without `behind_windows`.
    pub layers_wallpaper_only: bool,
}

impl Blur {
    /// Whether some blur reads the copy of the wallpaper instead of the frame.
    pub fn needs_wallpaper_copy(&self) -> bool {
        !self.behind_windows || self.layers_wallpaper_only
    }
}

impl Default for Blur {
    fn default() -> Self {
        Self {
            off: true,
            passes: 3,
            offset: 3.0,
            all_windows: false,
            all_layers: false,
            behind_windows: false,
            layers_wallpaper_only: false,
        }
    }
}

/// Which windows get blur, by app id: `ignore-window` entries never do, `only-window` entries are the only ones that do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlurWindows {
    pub ignore: Vec<String>,
    pub only: Vec<String>,
}

impl BlurWindows {
    /// Whether a window with this app id may be blurred: not ignored, and on the `only` list when there is one.
    pub fn allows(&self, app_id: &str) -> bool {
        !self.ignore.iter().any(|id| id == app_id)
            && (self.only.is_empty() || self.only.iter().any(|id| id == app_id))
    }

    /// `blur` for this app id: `None` when filtered out, and whole-window for an `only-window` app, which needs no blur region.
    pub fn apply(&self, blur: Option<Blur>, app_id: &str) -> Option<Blur> {
        let blur = blur.filter(|_| self.allows(app_id))?;
        let listed = self.only.iter().any(|id| id == app_id);
        Some(Blur {
            all_windows: blur.all_windows || listed,
            ..blur
        })
    }
}

/// Which layer surfaces get blur, by namespace: `ignore-layer` entries never do, `only-layer`
/// entries are the only ones that do, whole surface, on any layer (also `bottom`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlurLayers {
    pub ignore: Vec<String>,
    pub only: Vec<String>,
    /// `layer-radius N`: corner radius in pixels of the blur behind layer surfaces, for every
    /// namespace without an entry in `radii`. 0 = square.
    pub radius: i32,
    /// `layer-radius "NAMESPACE" N`: a radius for one namespace, over `radius`.
    pub radii: Vec<(String, i32)>,
}

impl BlurLayers {
    /// Corner radius in pixels of the blur behind a layer surface with this namespace: its own
    /// `layer-radius "NAMESPACE" N` entry (the last one wins), else the general `layer-radius N`.
    pub fn radius_for(&self, namespace: &str) -> i32 {
        self.radii
            .iter()
            .rev()
            .find(|(n, _)| n == namespace)
            .map_or(self.radius, |(_, radius)| *radius)
    }

    /// Whether `namespace` is on the `only-layer` list.
    pub fn listed(&self, namespace: &str) -> bool {
        self.only.iter().any(|n| n == namespace)
    }

    /// Whether a layer surface with this namespace may be blurred: not ignored, and on the
    /// `only` list when there is one.
    pub fn allows(&self, namespace: &str) -> bool {
        !self.ignore.iter().any(|n| n == namespace)
            && (self.only.is_empty() || self.listed(namespace))
    }

    /// `blur` for this namespace: `None` when filtered out, and whole-surface for an
    /// `only-layer` namespace, which needs no blur region.
    pub fn apply(&self, blur: Option<Blur>, namespace: &str) -> Option<Blur> {
        let blur = blur.filter(|_| self.allows(namespace))?;
        Some(Blur {
            all_layers: blur.all_layers || self.listed(namespace),
            ..blur
        })
    }
}

/// Smallest and largest `close-kill { seconds }`.
pub const MIN_CLOSE_KILL_SECS: f64 = 1.0;
pub const MAX_CLOSE_KILL_SECS: f64 = 3600.0;
/// `close-kill { seconds }` when it is not set.
pub const DEFAULT_CLOSE_KILL_SECS: u64 = 5;

/// The `close-kill { … }` block: a window that was asked to close and is still there after
/// `seconds` gets its process killed (SIGKILL, by the pid of its Wayland client), and a toast
/// says why. Off unless `enable` is there, since a window that is slow to close may be asking
/// something first (a "save changes?" dialog), and killing a process takes down every window
/// it owns. Applies on reload to the windows asked to close after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseKillConfig {
    pub enable: bool,
    /// How long a window gets to close after the request.
    pub timeout: Duration,
}

impl Default for CloseKillConfig {
    fn default() -> Self {
        Self {
            enable: false,
            timeout: Duration::from_secs(DEFAULT_CLOSE_KILL_SECS),
        }
    }
}

/// The `clipboard { … }` block. Wayland has no clipboard storage: the app that copied serves the
/// data, and when it exits the clipboard is empty. Unless `off`, jff keeps a copy of what was
/// copied and offers it itself once the app is gone (`feature/clipboard.rs`). `history` is how
/// many copies it keeps (the latest one is the clipboard, the others can be brought back with
/// `jff msg clipboard-select`), `max_size` how many bytes one copy may have in all its mime
/// types together, a bigger one is not kept. Read when a copy is made, so a reload applies to
/// the next one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardConfig {
    pub off: bool,
    pub history: usize,
    /// In bytes (the file says MiB).
    pub max_size: usize,
    /// `preview "full" | "mask" | "off"`, `None` when the file does not say (see
    /// [`ClipboardConfig::preview_mode`]).
    pub preview: Option<crate::primitives::clipboard::PreviewMode>,
}

impl ClipboardConfig {
    /// What `clipboard-history` shows of a copy's text: the file's choice, else `off` with a
    /// history of one copy and `mask` with more.
    pub fn preview_mode(&self) -> crate::primitives::clipboard::PreviewMode {
        crate::primitives::clipboard::PreviewMode::resolve(self.preview, self.history)
    }
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            off: false,
            history: crate::primitives::clipboard::DEFAULT_HISTORY,
            max_size: crate::primitives::clipboard::DEFAULT_MAX_SIZE_MIB * 1024 * 1024,
            preview: None,
        }
    }
}

/// The `bell { … }` block, what the system bell does. It sounds unless `silent`, and shows a
/// toast only with `visual`. `sound` is a file of your own instead of the built-in one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BellConfig {
    pub silent: bool,
    pub visual: bool,
    pub sound: Option<String>,
}

/// The `osd { … }` block, the toasts. On unless `off`. A changed `font` applies on reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsdConfig {
    pub off: bool,
    pub timeout_ms: u32,
    pub font: String,
}

impl Default for OsdConfig {
    fn default() -> Self {
        Self {
            off: false,
            timeout_ms: 1800,
            font: "sans-serif".to_owned(),
        }
    }
}

/// Default time (ms) the window switcher's row takes to slide to the selected window.
pub const DEFAULT_SWITCHER_SLIDE_MS: u32 = 120;
/// Bounds for the switcher's `thumbnail-height`, in pixels.
pub const MIN_THUMBNAIL_HEIGHT: i32 = 32;
pub const MAX_THUMBNAIL_HEIGHT: i32 = 4096;
/// Upper bound for the switcher's `slide-ms`.
pub const MAX_SWITCHER_SLIDE_MS: i32 = 2000;

/// The `switcher { … }` block, the Alt+Tab window switcher. `thumbnail-height` is the height in
/// pixels of every thumbnail (a window smaller than that keeps its real size), without it, a
/// third of the monitor's height. `slide-ms` is how long the row takes to slide to the selected
/// window, 0 to jump. `group-containers` (on by default) shows a tiling container as one cell
/// with all its windows in it, like the overview does, and steps over it as one stop, the
/// switcher then picks the window that is focused in it. Off, every window is a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitcherConfig {
    pub thumbnail_height: Option<i32>,
    pub slide_ms: u32,
    pub group_containers: bool,
}

impl Default for SwitcherConfig {
    fn default() -> Self {
        Self {
            thumbnail_height: None,
            slide_ms: DEFAULT_SWITCHER_SLIDE_MS,
            group_containers: true,
        }
    }
}

/// Default time (ms) the overview takes to open and close, and its upper bound.
pub const DEFAULT_OVERVIEW_ANIMATION_MS: u32 = 320;
pub const MAX_OVERVIEW_ANIMATION_MS: i32 = 2000;

/// Default width (px) of the outline around the selected thumbnail of the overview.
pub const DEFAULT_SELECTION_WIDTH: i32 = 4;

/// Default fill of a tiling container's cell in the overview, straight alpha: a translucent dark.
pub const DEFAULT_CONTAINER_BACKGROUND_COLOR: [f32; 4] = [0.05, 0.06, 0.10, 0.40];
/// Default border of a tiling container's cell in the overview: 2 px of a translucent light grey.
pub const DEFAULT_CONTAINER_BORDER_WIDTH: i32 = 2;
pub const DEFAULT_CONTAINER_BORDER_COLOR: [f32; 4] = [0.75, 0.78, 0.88, 0.60];
/// Default width of the border around the workspace squares of the overview (the frames of the
/// stage and the squares of the workspace wall).
pub const DEFAULT_OVERVIEW_BORDER_WIDTH: i32 = 2;
/// Default colour of the name written on a tiling container's cell in the overview.
pub const DEFAULT_CONTAINER_FONT_COLOR: [f32; 4] = [0.95, 0.95, 0.97, 1.0];

/// The `overview { … }` block: how the overview and the switcher mark the selected thumbnail.
/// `selection-width` is the outline's width in pixels (0 draws none), `selection-color` its
/// colour (`#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA`). The square of the workspace wall the
/// pointer is over uses the same outline. `auto-open` (on by default) opens the overview when
/// the monitor in use has no windows, except while `show-desktop` has put them away. `animation-ms` is how long the overview takes to open and
/// close, 0 to skip the animation. `blur` (off by default) blurs the wallpaper around the
/// frames of the workspaces the overview shows, when `blur { … }` is on, inside the frames it
/// stays as it is. `container-background-color` (same colour syntax) is the fill of the cell of a
/// tiling container, over the blur when `blur` is on, `#00000000` leaves the blur alone.
/// `container-border-width` (px, 0 for none) and `container-border-color` draw the border of the
/// cell, `container-radius` (px) rounds the corners of its border, fill and blur together, left
/// out it is half of the windows' `radius`. `container-font-color` (same colour syntax) is the
/// colour of the name written on the cell, in the switcher. `border` (px, 0 for none) and `border-color` draw the
/// border around the squares of the workspaces the overview shows, the frames of the stage and
/// the workspace wall's squares, left out the colour is a translucent light grey. The square the
/// pointer is over keeps the `selection-*` outline. `backdrop-color` (same colour syntax) fills
/// the monitor behind the frames of the stage, over the wallpaper and its blur: with no alpha it
/// is a plain static colour, with alpha the wallpaper shows through. Left out, there is none.
/// `search-background-color` is the fill of the search box and of the grid of apps under it,
/// `search-font-color` the colour of their text (what is typed, the hint and the app names),
/// a colour with alpha lets what is behind show through, or fades the text into the fill.
/// Left out they are the built-in dark fill and light text. `style "glass"` floats the windows
/// over the wallpaper, see [`OverviewStyle`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverviewConfig {
    pub style: OverviewStyle,
    pub selection_width: i32,
    pub selection_color: [f32; 4],
    /// Width of the border around the workspace squares, 0 draws none.
    pub border_width: i32,
    /// Colour of that border, straight alpha, `None` is the built-in translucent light grey.
    pub border_color: Option<[f32; 4]>,
    /// Colour laid over the monitor behind the stage's frames, straight alpha, `None` for none.
    pub backdrop_color: Option<[f32; 4]>,
    /// Fill of the search box and the app grid, straight alpha, `None` for the built-in one.
    pub search_background_color: Option<[f32; 4]>,
    /// Colour of the text of the search box and the app grid, `None` for the built-in one.
    pub search_font_color: Option<[f32; 4]>,
    /// Fill of a tiling container's cell, straight (not premultiplied) alpha.
    pub container_background_color: [f32; 4],
    /// Width of the border of a tiling container's cell, 0 draws none.
    pub container_border_width: i32,
    /// Colour of that border, straight alpha.
    pub container_border_color: [f32; 4],
    /// Colour of the name written on a tiling container's cell, straight alpha.
    pub container_font_color: [f32; 4],
    /// Corner radius of the cell, `None` is half of the windows' `radius`.
    pub container_radius: Option<i32>,
    /// Open the overview by itself when the monitor in use has no windows (the last one closed,
    /// or you switched to an empty workspace), so an app can be started by typing its name.
    pub auto_open: bool,
    pub animation_ms: u32,
    pub blur: bool,
}

/// How the overview draws its windows. The window switcher is always `Plain`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverviewStyle {
    /// Containers have a cell behind their windows, the selected window an outline.
    #[default]
    Plain,
    /// Every window floats on its own with a soft shadow. The selected one is outlined in the
    /// border's `focus-color` with a glass rim around it. Each has a title bar with its icon, name and a close button
    /// instead of the icon and the title over it, and containers have no cell.
    Glass,
}

impl Default for OverviewConfig {
    fn default() -> Self {
        Self::themed(&theme::DARK)
    }
}

impl OverviewConfig {
    /// What it is without a word in the config: the colours are those of the theme.
    fn themed(theme: &Palette) -> Self {
        Self {
            style: OverviewStyle::Plain,
            selection_width: DEFAULT_SELECTION_WIDTH,
            selection_color: with_alpha(theme.accent, 0.6),
            border_width: DEFAULT_OVERVIEW_BORDER_WIDTH,
            border_color: None,
            backdrop_color: None,
            search_background_color: None,
            search_font_color: None,
            container_background_color: DEFAULT_CONTAINER_BACKGROUND_COLOR,
            container_border_width: DEFAULT_CONTAINER_BORDER_WIDTH,
            container_border_color: DEFAULT_CONTAINER_BORDER_COLOR,
            container_font_color: DEFAULT_CONTAINER_FONT_COLOR,
            container_radius: None,
            auto_open: true,
            animation_ms: DEFAULT_OVERVIEW_ANIMATION_MS,
            blur: false,
        }
    }
}

/// Default height (px) of a square of the workspace wall, and its bounds.
pub const DEFAULT_WALL_HEIGHT: i32 = 96;
pub const MIN_WALL_HEIGHT: i32 = 32;
pub const MAX_WALL_HEIGHT: i32 = 400;

/// The `workspace-wall` setting: while a thumbnail is dragged in the overview, a row of squares,
/// one per workspace, appears, dropping the thumbnail on one sends the window to that workspace.
/// `height` is the height in pixels of a square (it has the shape of the monitor). `thumbnails`
/// draws the windows of each workspace inside its square (on unless `thumbnails #false`).
/// `follow_window` (`follow-window`, on unless `follow-window #false`) shows the workspace the
/// window was dropped on and focuses the window there, off it only sends the window and the
/// view stays where it is. Off unless the setting is in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceWallConfig {
    pub height: i32,
    pub thumbnails: bool,
    pub follow_window: bool,
}

/// Default size (px) of a hot corner whose block gives none, and its upper bound.
pub const DEFAULT_HOT_CORNER_SIZE: i32 = 4;
pub const MAX_HOT_CORNER_SIZE: i32 = 64;
/// Default time (ms) the pointer must rest in a hot corner, and its upper bound.
pub const DEFAULT_HOT_CORNER_DWELL_MS: i32 = 250;
pub const MAX_HOT_CORNER_DWELL_MS: i32 = 5000;

/// Default size (px) of the touchscreen's hot corner, and its upper bound.
pub const DEFAULT_HOT_CORNER_TOUCH_SIZE: i32 = 48;
pub const MAX_HOT_CORNER_TOUCH_SIZE: i32 = 200;

/// The `hot-corner { … }` block: resting the pointer in a `size` px square at the top-left of a
/// monitor for `dwell` opens the overview. `touch_size` is the square a finger has to start in
/// to open it with a swipe out of the corner (0: not on a touchscreen). `monitors` are the
/// output names it is limited to, empty for every monitor. Only built for a `size` above 0, see
/// [`Config::hot_corner`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotCorner {
    pub size: i32,
    pub dwell: Duration,
    pub touch_size: i32,
    pub monitors: Vec<String>,
}

/// How a new window appears.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenStyle {
    #[default]
    Fade,
    /// Grows from a bit smaller while fading in.
    Zoom,
    /// Rises into place while fading in.
    Slide,
    /// Grows from small and overshoots a little.
    Pop,
    /// Appears at once.
    None,
}

/// `window-animations`: how windows open and close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowAnimations {
    pub on: bool,
    pub open: OpenStyle,
    pub open_ms: u32,
    pub close_ms: u32,
}

impl Default for WindowAnimations {
    fn default() -> Self {
        Self {
            on: true,
            open: OpenStyle::Fade,
            open_ms: 100,
            close_ms: 80,
        }
    }
}

/// How the border of the focused window moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderAnimation {
    /// Standing still.
    #[default]
    None,
    /// A two-colour gradient that turns around the window.
    Spin,
    /// A short highlight of the second colour that travels around the window.
    Sweep,
    /// Smoke that rises off the border, in `focus-color` close to it and `focus-color-2` as it
    /// thins out. A turn is one loop of the smoke.
    Smoke,
    /// A lit border: bright comets with long tails run round it, it flows from `focus-color`
    /// into `focus-color-2`, and a soft bloom spills off its outer edge. A turn is one lap of
    /// the main comet.
    Neon,
    /// Soft ribbons of light: the border runs through `focus-color`, `focus-color-2` and a third
    /// colour made from them, and curtains of light with fine rays rise off its outer edge.
    /// A turn is one drift of the ribbons.
    Aurora,
}

/// How a border is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderLook {
    /// A plain ring of `width` pixels.
    #[default]
    Plain,
    /// A sheet of torn paper `width` pixels deep around the window, with a soft shadow. It
    /// stands still: `animate` does nothing with it. `color` and `focus-color` are the paper.
    Paper,
    /// The focused window's border runs from `focus-color` to `focus-color-2`, corner to corner,
    /// and lights up what is around it. It stands still: `animate` does nothing with it. The
    /// other windows have a plain ring.
    Glow,
}

/// The `border { … }` block: an outline drawn just outside every window that isn't fullscreen.
///
/// Opt-in: with no block `width` is 0 and nothing is drawn. Colours are straight (not
/// premultiplied) RGBA, 0.0 to 1.0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    /// Width in pixels, 0 = no border.
    pub width: i32,
    /// How the border is drawn.
    pub look: BorderLook,
    /// Colour of a window that doesn't have the keyboard.
    pub color: [f32; 4],
    /// Colour of the window that has it.
    pub focus_color: [f32; 4],
    /// How long the colour takes to change when focus moves, in milliseconds (0 = at once).
    pub fade_ms: i32,
    /// Motion of the focused window's border.
    pub animate: BorderAnimation,
    /// Time of one turn of the animation, in milliseconds (0 = standing still).
    pub period_ms: i32,
    /// Second colour of the animation, `None` = the same as `focus_color` (nothing to see).
    pub focus_color_2: Option<[f32; 4]>,
    /// `focus-color "wallpaper"`: the focus colours are taken from the wallpaper. Until it was
    /// looked at they are the default ones.
    pub accent: bool,
    /// `focus-color-2` is a colour of the config's own, so only the first one is taken.
    pub accent_keeps_second: bool,
}

impl Border {
    pub fn on(&self) -> bool {
        self.width > 0
    }

    /// Second colour of the animation.
    pub fn focus_color_2(&self) -> [f32; 4] {
        self.focus_color_2.unwrap_or(self.focus_color)
    }

    /// Whether the focused window's border moves at all. It doesn't with `animate none`, a
    /// period of 0, a second colour equal to the first (the motion would be invisible), or the
    /// paper look, so no frames are spent on it then.
    pub fn animated(&self) -> bool {
        self.on()
            && self.look == BorderLook::Plain
            && self.animate != BorderAnimation::None
            && self.period_ms > 0
            && self.focus_color_2() != self.focus_color
    }
}

impl Default for Border {
    fn default() -> Self {
        Self::themed(&theme::DARK)
    }
}

impl Border {
    /// What it is without a word in the config: the colours are those of the theme.
    fn themed(theme: &Palette) -> Self {
        Self {
            width: 0,
            look: BorderLook::Plain,
            color: with_alpha(theme.border, 1.0),
            focus_color: with_alpha(theme.accent, 1.0),
            fade_ms: DEFAULT_BORDER_FADE_MS,
            animate: BorderAnimation::None,
            period_ms: DEFAULT_BORDER_PERIOD_MS,
            focus_color_2: None,
            accent: false,
            accent_keeps_second: false,
        }
    }
}

/// How deep includes may nest.
const MAX_INCLUDE_DEPTH: usize = 8;

/// Where `include "FILE"` written in the file `from` points: `~/` is the home directory, a
/// relative path starts at the folder of `from`.
pub fn include_path(from: &Path, file: &str) -> PathBuf {
    if let Some(rest) = file.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    let path = Path::new(file);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        from.parent().unwrap_or_else(|| Path::new(".")).join(path)
    }
}

/// `text` is the content of the config file `path`. Gives back the same text with every
/// top-level `include "FILE"` replaced by the nodes of that file (and theirs), and the files
/// read, `path` first.
///
/// # Errors
///
/// A file that can't be read or is not KDL, an `include` without a path, includes nested
/// deeper than 8, or a file included twice (which also catches a file including itself).
pub fn expand_includes(path: &Path, text: &str) -> anyhow::Result<(String, Vec<PathBuf>)> {
    let mut files = vec![path.to_path_buf()];
    let merged = expand_into(path, text, &mut files)?;
    Ok((merged, files))
}

/// [`expand_includes`] that reports the files it got to even when it fails, which is what the
/// file watcher needs.
fn expand_into(path: &Path, text: &str, files: &mut Vec<PathBuf>) -> anyhow::Result<String> {
    let doc: KdlDocument = text
        .parse()
        .map_err(|e: kdl::KdlError| anyhow::anyhow!("{}: {e:?}", path.display()))?;
    if !doc.nodes().iter().any(|n| n.name().value() == "include") {
        return Ok(text.to_owned());
    }
    Ok(expand_doc(&doc, path, 0, files)?.to_string())
}

fn expand_doc(
    doc: &KdlDocument,
    from: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
) -> anyhow::Result<KdlDocument> {
    if depth > MAX_INCLUDE_DEPTH {
        bail!(
            "{}: includes are nested more than {MAX_INCLUDE_DEPTH} deep",
            from.display()
        );
    }
    let mut out = KdlDocument::new();
    for node in doc.nodes() {
        if node.name().value() != "include" {
            out.nodes_mut().push(node.clone());
            continue;
        }
        let file = node
            .entries()
            .iter()
            .find(|entry| entry.name().is_none())
            .and_then(|entry| entry.value().as_string())
            .filter(|file| !file.is_empty())
            .with_context(|| {
                format!(
                    "{}: include takes the path of a file, like include \"./cfg/binds.kdl\"",
                    from.display()
                )
            })?;
        let target = include_path(from, file);
        if files.contains(&target) {
            bail!("{} is included twice", target.display());
        }
        files.push(target.clone());
        let text = std::fs::read_to_string(&target)
            .with_context(|| format!("{}: include {file:?}", from.display()))?;
        let inner: KdlDocument = text
            .parse()
            .map_err(|e: kdl::KdlError| anyhow::anyhow!("{}: {e:?}", target.display()))?;
        let inner = expand_doc(&inner, &target, depth + 1, files)?;
        out.nodes_mut().extend(inner.nodes().iter().cloned());
    }
    Ok(out)
}

/// How often the config file is looked at for changes.
pub const CONFIG_WATCH_INTERVAL: Duration = Duration::from_millis(500);

/// Modification time and size of the config file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

/// Decides when the config file has been saved and should be read again.
///
/// Fed what the file looks like (`None` = missing) at every poll. A change is not acted on
/// at once: editors write a file in several steps, or replace it by renaming another over it,
/// and reading in the middle would see half a file. [`ConfigWatch::poll`] reports it once the
/// file looked the same on two polls in a row. A file that is saved again while that wait
/// goes on restarts the wait.
#[derive(Debug)]
pub struct ConfigWatch {
    /// What the config in use was read from.
    loaded: Option<FileStamp>,
    /// A change seen on the last poll, not yet acted on.
    pending: Option<Option<FileStamp>>,
}

impl ConfigWatch {
    /// `loaded` is the file as the running config was read from it.
    pub fn new(loaded: Option<FileStamp>) -> Self {
        Self {
            loaded,
            pending: None,
        }
    }

    /// A change was seen and is waiting to hold still: the file has to be looked at again.
    pub fn is_settling(&self) -> bool {
        self.pending.is_some()
    }

    /// `true` when the file has changed and then held still: read the config again now.
    pub fn poll(&mut self, now: Option<FileStamp>) -> bool {
        if now == self.loaded {
            // Back to what was loaded (or never left it).
            self.pending = None;
            return false;
        }
        if self.pending == Some(now) {
            self.loaded = now;
            self.pending = None;
            return true;
        }
        self.pending = Some(now);
        false
    }
}

/// Where a window rule opens a window: on the monitor with this name, or on the monitor the
/// pointer is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleOutput {
    Pointer,
    Named(String),
}

/// One `match` condition of a `window-rule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowMatch {
    /// The app id is exactly this.
    AppId(String),
    /// The title contains this text.
    Title(String),
    /// The tag of the window is exactly this: the one a `tag` rule or the `tag` IPC command gave
    /// it, else the one the app set with xdg-toplevel-tag.
    Tag(String),
    /// The process is called exactly this, as `ps` and `top` show it. Every X11 window belongs
    /// to `xwayland-satellite`.
    Process(String),
    /// The window is a dialog (it has a parent, or said so with xdg-dialog) or is not.
    Dialog(bool),
    /// The app's session put the window back (xdg-session-management) or did not.
    Restored(bool),
    /// `match not-app-id=\"x\"` (also `not-title`, `not-tag`, `not-process`): holds when the inner condition
    /// does not. `dialog` and `restored` already take `#false`, so they need no `not-`.
    Not(Box<WindowMatch>),
    /// `any { match …, match … }`: holds when at least one alternative holds. An alternative is
    /// one `match` line, whose own conditions are ANDed. Never empty (the parser refuses it).
    Any(Vec<Vec<WindowMatch>>),
}

impl WindowMatch {
    /// Whether this one condition holds for `window`.
    pub fn holds(&self, window: &WindowFacts<'_>) -> bool {
        match self {
            WindowMatch::AppId(id) => window.app_id == id.as_str(),
            WindowMatch::Title(text) => window.title.contains(text.as_str()),
            WindowMatch::Tag(tag) => window.tag == Some(tag.as_str()),
            WindowMatch::Process(name) => window.process == Some(name.as_str()),
            WindowMatch::Dialog(want) => window.dialog == *want,
            WindowMatch::Restored(want) => window.restored == *want,
            WindowMatch::Not(inner) => !inner.holds(window),
            WindowMatch::Any(alternatives) => alternatives.iter().any(|all| all_hold(all, window)),
        }
    }

    /// The first `dialog` or `restored` condition inside this one (they describe how a window
    /// opened, which a `container-rule` cannot match), by its key.
    pub fn open_state_key(&self) -> Option<&'static str> {
        match self {
            WindowMatch::Dialog(_) => Some("dialog"),
            WindowMatch::Restored(_) => Some("restored"),
            WindowMatch::Not(inner) => inner.open_state_key(),
            WindowMatch::Any(alternatives) => alternatives
                .iter()
                .flatten()
                .find_map(WindowMatch::open_state_key),
            WindowMatch::AppId(_)
            | WindowMatch::Title(_)
            | WindowMatch::Tag(_)
            | WindowMatch::Process(_) => None,
        }
    }

    /// Whether the condition can be told when the app connects, before it has a window.
    pub fn known_at_connect(&self) -> bool {
        match self {
            WindowMatch::Process(_) => true,
            WindowMatch::Not(inner) => inner.known_at_connect(),
            WindowMatch::Any(alternatives) => alternatives
                .iter()
                .flatten()
                .all(WindowMatch::known_at_connect),
            _ => false,
        }
    }

    /// Whether the condition reads the app id or the title, which a client can change after its
    /// window showed (also inside `any` and `not-`).
    pub fn reads_names(&self) -> bool {
        match self {
            WindowMatch::AppId(_) | WindowMatch::Title(_) => true,
            WindowMatch::Not(inner) => inner.reads_names(),
            WindowMatch::Any(alternatives) => {
                alternatives.iter().flatten().any(WindowMatch::reads_names)
            }
            WindowMatch::Tag(_)
            | WindowMatch::Process(_)
            | WindowMatch::Dialog(_)
            | WindowMatch::Restored(_) => false,
        }
    }

    /// Whether the condition asks for a restored window (`restored=#true`, also inside `any`).
    pub fn requires_restored(&self) -> bool {
        match self {
            WindowMatch::Restored(want) => *want,
            WindowMatch::Any(alternatives) => alternatives
                .iter()
                .flatten()
                .any(WindowMatch::requires_restored),
            _ => false,
        }
    }
}

/// What a window rule is asked about a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowFacts<'a> {
    pub app_id: &'a str,
    pub title: &'a str,
    pub tag: Option<&'a str>,
    pub process: Option<&'a str>,
    pub dialog: bool,
    pub restored: bool,
}

/// `content-frame-rate` of a `window-rule` (`"auto"` or a number of frames a second): where the
/// content frame rate of the window comes from when its client states none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleFrameRate {
    /// Measured from the timing of the window's commits.
    Auto,
    /// A fixed rate, as if the client had stated it.
    Fixed(crate::primitives::frame_rate::FrameRate),
}

/// `content-type` of a `window-rule`: what the window shows, instead of what its client says
/// through wp_content_type_v1. The cases jff acts on (the connector's `content type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleContentType {
    /// `"game"`: the window is a game.
    Game,
    /// `"video"`: the window plays video (the connector's Cinema).
    Video,
    /// `"photo"`: the window shows photos.
    Photo,
    /// `"none"`: it shows none of these, whatever the client says.
    NoType,
}

/// A `window-rule { match …, action … }` block. A window gets the first rule whose `match`
/// lines all hold. A rule without `match` lines holds for every window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowRule {
    pub matches: Vec<WindowMatch>,
    /// `open-on-output`.
    pub output: Option<RuleOutput>,
    /// `open-workspace`, 0-based here (1-based in the file).
    pub workspace: Option<usize>,
    /// `open-maximized`: `Some(false)` keeps the window floating even though new windows are
    /// maximized.
    pub maximized: Option<bool>,
    /// `open-size`: width and height.
    pub size: Option<(i32, i32)>,
    /// `floating #true`: the window stays floating, whatever `maximize-new-windows` says.
    pub floating: bool,
    /// `open-position X Y`: where the window's top left starts, from the top left of its
    /// monitor, kept inside the monitor.
    pub position: Option<(i32, i32)>,
    /// `open-centered`: the window starts in the middle of its monitor.
    pub centered: bool,
    /// `open-in-container "name"`: the window joins the container with this name on its
    /// workspace and monitor, or starts it when there is none. Needs `tiling-containers`.
    pub container: Option<String>,
    /// `tag "name"`: the window gets this tag of the user's, which `match tag` and the other
    /// rules see from then on. It is its own step, see [`Config::user_tag_for`].
    pub tag: Option<String>,
    /// `opacity 0.9`: how opaque the window is drawn, in thousandths (1000 is opaque). Like
    /// `tag` it is its own step, see [`Config::opacity_for`].
    pub opacity: Option<u16>,
    /// `csd-height N`: blur a strip N pixels tall just above the window, where the titlebar its
    /// client draws is. Its own step too, see [`Config::csd_for`].
    pub csd_height: Option<i32>,
    /// `csd-blur`: the strip of `csd-height` is blurred.
    pub csd_blur: bool,
    /// `csd-opacity 0.9`: how opaque that strip is drawn, in thousandths.
    pub csd_opacity: Option<u16>,
    /// `sdr-white N`: the window's own SDR white in cd/m² on an HDR monitor. Like `opacity` it
    /// is its own step, see [`Config::sdr_for`].
    pub sdr_white: Option<u32>,
    /// `sdr`: the window is read as plain sRGB, whatever its client tagged it with. Its own
    /// step too.
    pub sdr: bool,
    /// `content-type "game"`: what the window shows, whatever its client says. Its own step
    /// too, see [`Config::content_type_for`].
    pub content_type: Option<RuleContentType>,
    /// `always-on-top`: the window stays above the others. Its own step too, see [`Config::always_on_top_for`].
    pub always_on_top: bool,
    /// `hide-from-capture`: black in what others get to see of the screen. Its own step too, see [`Config::hides_window`].
    pub hide_from_capture: bool,
    /// `sticky`: the window is shown on every workspace of its monitor. Its own step too, see [`Config::sticky_for`].
    pub sticky: bool,
    /// `live-suggest`: the window asks for spell suggestions by itself when typing pauses (needs
    /// `keyboard { spell-suggest }`). Its own step too, see [`Config::live_suggest_for`].
    pub live_suggest: bool,
    /// `scale-resolution W H` (with `scale-aspect` and `scale-filter`): the window draws at this
    /// size when it is fullscreen, and is stretched to the monitor. Its own step too, see
    /// [`Config::view_scale_for`].
    pub view_scale: Option<crate::primitives::view_scale::ViewScale>,
    /// `fps-limit N`: the window's frame callbacks are held to N a second (1 to 1000). Its own
    /// step too, see [`Config::fps_limit_for`].
    pub fps_limit: Option<u32>,
    /// `content-frame-rate "auto"`: the window's content frame rate is measured from its commits
    /// when its client states none. Its own step too, see [`Config::content_frame_rate_for`].
    pub content_frame_rate: Option<RuleFrameRate>,
    /// `keep-alive`: the app outlives jff and comes back to the next one. Decided when the app
    /// connects, see [`Config::keep_alive_for`].
    pub keep_alive: bool,
}

impl WindowRule {
    /// Whether every `match` line holds for `window`.
    pub fn matches(&self, window: &WindowFacts<'_>) -> bool {
        all_hold(&self.matches, window)
    }

    /// Whether the rule says how the window's mode or size starts: then the window is not
    /// maximized like a new window is by default.
    pub fn places_window(&self) -> bool {
        self.floating
            || self.maximized.is_some()
            || self.size.is_some()
            || self.position.is_some()
            || self.centered
    }

    /// Whether a `match` line reads the app id or the title.
    pub fn reads_names(&self) -> bool {
        self.matches.iter().any(WindowMatch::reads_names)
    }

    /// Whether the rule has any action at all.
    pub fn has_actions(&self) -> bool {
        self.output.is_some()
            || self.workspace.is_some()
            || self.places_window()
            || self.container.is_some()
            || self.tag.is_some()
            || self.opacity.is_some()
            || self.csd_height.is_some()
            || self.sets_sdr()
            || self.content_type.is_some()
            || self.always_on_top
            || self.hide_from_capture
            || self.sticky
            || self.live_suggest
            || self.view_scale.is_some()
            || self.fps_limit.is_some()
            || self.content_frame_rate.is_some()
            || self.keep_alive
    }

    /// Whether the rule says how the window's colors are read: `sdr` or `sdr-white`.
    pub fn sets_sdr(&self) -> bool {
        self.sdr || self.sdr_white.is_some()
    }

    /// What the rule says about how the window's colors are read.
    pub fn window_sdr(&self) -> WindowSdr {
        WindowSdr {
            white: self.sdr_white,
            srgb: self.sdr,
        }
    }

    /// Whether `tag`, `opacity`, `sdr`, `sdr-white`, `content-type`, `always-on-top`, `hide-from-capture`, `sticky`, `live-suggest`, `scale-resolution`, `fps-limit`, `content-frame-rate` and `keep-alive` are all the rule does.
    /// Such a rule only names or dresses windows, so it does not use up the one rule a window
    /// gets for its placement.
    pub fn only_tags(&self) -> bool {
        (self.tag.is_some()
            || self.opacity.is_some()
            || self.csd_height.is_some()
            || self.sets_sdr()
            || self.content_type.is_some()
            || self.always_on_top
            || self.hide_from_capture
            || self.sticky
            || self.live_suggest
            || self.view_scale.is_some()
            || self.fps_limit.is_some()
            || self.content_frame_rate.is_some()
            || self.keep_alive)
            && self.output.is_none()
            && self.workspace.is_none()
            && self.container.is_none()
            && !self.places_window()
    }
}

/// Whether every condition holds for `window`. No conditions: it holds for every window.
fn all_hold(conditions: &[WindowMatch], window: &WindowFacts<'_>) -> bool {
    conditions.iter().all(|condition| condition.holds(window))
}

/// The largest side `open-size` takes.
pub const MAX_RULE_SIZE: i32 = 16384;

/// A `layer-rule { match namespace="…" … }` block, for a panel, a launcher, a notification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerRule {
    /// The whole name the program gives its layer surface.
    pub namespace: String,
    /// `hide-from-capture`: not in what others get to see of the screen.
    pub hide_from_capture: bool,
}

/// A `container-rule { match …, name "…" }` block. It does not create a container: it names the
/// one the user creates, from the first window that fits. A rule without `match` lines fits
/// every window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerRule {
    /// Only `app-id`, `title` and `tag` lines: a container is named for what its window is, not
    /// for how it opened.
    pub matches: Vec<WindowMatch>,
    /// `name`: what the container is called.
    pub name: Option<String>,
    /// `layout`: the saved container layout applied whenever a window that fits joins a container.
    pub layout: Option<String>,
    /// `mode "tabs"|"tiling"`: windows that fit open into the container called `name` (started
    /// when there is none on their workspace and monitor), shown as tabs or tiled. Needs `name`.
    pub mode: Option<ContainerMode>,
}

impl ContainerRule {
    /// Whether every `match` line holds for `window`.
    pub fn matches(&self, window: &WindowFacts<'_>) -> bool {
        all_hold(&self.matches, window)
    }
}

/// How windows that open on a workspace are laid out, from its `layout-rule`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContainerMode {
    /// Nothing special: a window joins the container that had the keyboard, if any.
    #[default]
    Auto,
    /// A new window joins the workspace's container, or starts a tiled one.
    Tiling,
    /// A new window joins the workspace's container, or starts one shown as tabs.
    Tabs,
    /// A new window stays a plain window and joins no container.
    Stacked,
}

/// A `layout-rule { match output="NAME" workspace=N, mode "…" }` block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutRule {
    /// The output it is for. `None` fits every output.
    pub output: Option<String>,
    /// The workspace on that output, from 0. Only ever set together with `output`.
    pub workspace: Option<usize>,
    pub mode: ContainerMode,
}

impl LayoutRule {
    /// Whether the rule is for workspace `workspace` of `output`.
    pub fn fits(&self, output: &str, workspace: usize) -> bool {
        self.output.as_deref().is_none_or(|o| o == output)
            && self.workspace.is_none_or(|w| w == workspace)
    }

    /// Higher wins: a workspace rule beats an output rule, which beats one for every output.
    fn specificity(&self) -> u8 {
        u8::from(self.output.is_some()) + u8::from(self.workspace.is_some())
    }
}

/// One `run` line of a `container-template`: a program to start, and the app id its window
/// will have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateRun {
    /// The program and its arguments, run without a shell.
    pub argv: Vec<String>,
    /// The app id the window opens with. It is how the window is found again: it joins the
    /// template's container, and an app that `restore-apps` is bringing back is not started a
    /// second time. `app-id=` on the line, else the file name of the program.
    pub app_id: String,
}

/// A `container-template "NAME" { run … }` block: a named group of apps that start together in
/// one tiling container called NAME (see the `spawn-container` bind).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerTemplate {
    pub name: String,
    pub runs: Vec<TemplateRun>,
}

/// Biggest cursor `size`.
pub const MAX_CURSOR_SIZE: i32 = 512;
/// Longest `hide-after-ms`.
pub const MAX_CURSOR_HIDE_AFTER_MS: i32 = 600_000;
/// Longest `hide-after-idle`, in seconds.
pub const MAX_CURSOR_HIDE_AFTER_IDLE: i32 = 3_600;
/// Cursor size when nothing says another.
pub const DEFAULT_CURSOR_SIZE: i32 = 24;
/// Cursor theme when nothing says another.
pub const DEFAULT_CURSOR_THEME: &str = "default";

/// The `cursor { … }` block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CursorConfig {
    /// XCursor theme name.
    pub theme: Option<String>,
    /// Nominal size in px.
    pub size: Option<i32>,
    /// Hide on a key press until the pointer moves.
    pub hide_when_typing: bool,
    /// Hide after the pointer rests this many ms, 0 = never.
    pub hide_after_ms: u32,
    /// Hide after the pointer rests this many seconds while the focused window is fullscreen,
    /// 0 = never.
    pub hide_after_idle: u32,
}

impl CursorConfig {
    /// The theme and size to use: this block, else the environment jff was started with, else
    /// the defaults.
    pub fn resolved(&self, env_theme: Option<&str>, env_size: Option<i32>) -> (String, i32) {
        let theme = self
            .theme
            .as_deref()
            .or(env_theme)
            .unwrap_or(DEFAULT_CURSOR_THEME)
            .to_owned();
        let size = self.size.or(env_size).unwrap_or(DEFAULT_CURSOR_SIZE);
        (theme, size)
    }
}

/// The `input { … }` block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputConfig {
    /// For every touchpad.
    pub touchpad: DeviceSettings,
    /// For every other pointer device.
    pub mouse: DeviceSettings,
    /// For the devices with this libinput name, in file order.
    pub devices: Vec<(String, DeviceSettings)>,
    /// `touchscreen { map-to-output … }` blocks, in file order.
    pub touchscreens: Vec<TouchscreenMap>,
}

/// A `touchscreen` block: which monitor a touchscreen covers.
#[derive(Clone, Debug, PartialEq)]
pub struct TouchscreenMap {
    /// The libinput name of the touchscreen, or `None` for every touchscreen.
    pub device: Option<String>,
    /// The monitor's name (`jff msg outputs`).
    pub output: String,
}

impl InputConfig {
    /// What to set on the device called `name` of this kind: jff's built-in behavior, then its
    /// kind's block, then every `device` block for its name.
    pub fn settings_for(&self, name: &str, kind: DeviceKind) -> DeviceSettings {
        let class = match kind {
            DeviceKind::Touchpad => &self.touchpad,
            DeviceKind::Mouse => &self.mouse,
        };
        let mut settings = DeviceSettings::builtin(kind).overridden_by(class);
        for (_, device) in self.devices.iter().filter(|(n, _)| n == name) {
            settings = settings.overridden_by(device);
        }
        settings
    }

    /// The monitor the touchscreen called `device` is mapped to: a block naming the device
    /// wins over one for every touchscreen, and the later block of two wins.
    pub fn touch_output_for(&self, device: &str) -> Option<&str> {
        let named = self
            .touchscreens
            .iter()
            .rev()
            .find(|t| t.device.as_deref() == Some(device));
        let any = self.touchscreens.iter().rev().find(|t| t.device.is_none());
        named.or(any).map(|t| t.output.as_str())
    }
}

/// The parsed configuration.
#[derive(Clone, Debug)]
pub struct Config {
    keyboard: KeyboardConfig,
    input: InputConfig,
    cursor: CursorConfig,
    binds: Vec<Binding>,
    outputs: Vec<OutputConfig>,
    workspaces: usize,
    /// Every monitor has its own shown workspace, `workspaces { per-output }`.
    workspaces_per_output: bool,
    /// A switch shows which workspace it goes to, `workspaces { indicator #false }` for not.
    workspace_indicator: bool,
    maximize_new_windows: bool,
    /// `maximize-fill`: a maximized window fills the area panels leave free, edge to edge, with no gap, no border and square corners. On by default.
    maximize_fill: bool,
    /// `focus-new-windows`: a new window takes the keyboard. Off means strict focus stealing prevention. On by default.
    focus_new_windows: bool,
    /// `warp-mouse-to-focus`: the pointer follows the keyboard focus. Off by default.
    warp_mouse_to_focus: bool,
    /// `minimize-on-freeze`: `toggle-freeze` minimizes a window before it freezes it. Off by default.
    minimize_on_freeze: bool,
    /// `end-session-on-deadlock`: end the session when jff itself hangs on a lock, see
    /// `app::watchdog`. Off by default.
    end_session_on_deadlock: bool,
    /// `freeze-sigstop-fallback`: `toggle-freeze` may use `SIGSTOP` on the process tree when the
    /// cgroup freezer can't be used. Off makes it refuse instead. On by default.
    freeze_sigstop_fallback: bool,
    /// `freeze-toast`: `toggle-freeze` shows a toast saying what it froze or thawed. Off hides that
    /// toast, an error toast is still shown. On by default.
    freeze_toast: bool,
    /// `on-screen-keyboard "PROGRAM" "ARG" …`: what a tap on a text field starts.
    on_screen_keyboard: Option<Vec<String>>,
    /// `focus-follows-mouse`: the window under the pointer gets the keyboard. Off by default.
    focus_follows_mouse: bool,
    /// `edge-warp`: a pointer pushed against a monitor edge that has no monitor in front of it
    /// at that height jumps to the neighbouring monitor, at the same relative position. Off by
    /// default.
    edge_warp: bool,
    /// `pointer-on-transient-outputs`: a mouse or touchpad may move the pointer onto a transient (virtual) output. Off by default: it stays on the real monitors. Absolute devices (tablet, touch, a remote desktop's pointer) still reach it either way.
    pointer_on_transient_outputs: bool,
    /// `late-render`: draw a frame just before its vblank, not right after the last one. Off by
    /// default.
    late_render: bool,
    /// `vrr-low-latency`: with VRR, a fullscreen game with vsync is kept 2% below the refresh
    /// rate, so that no frame of it waits for the one before. On by default.
    vrr_low_latency: bool,
    /// `allow-tearing`: a fullscreen window that asked for it (wp_tearing_control_v1) is shown
    /// with async page flips. Off by default.
    allow_tearing: bool,
    /// `force-tearing`: with `allow-tearing`, every fullscreen window that covers a monitor is
    /// shown with async page flips, whether it asked for it or not (games under Wine never
    /// do). Off by default.
    force_tearing: bool,
    /// `wine-single-output`: a Wine process is shown only the monitor in use when it connects,
    /// as if it had `JFF_SINGLE_OUTPUT=1`. Off by default.
    wine_single_output: bool,
    /// `global-hotkeys`: clients may bind their own global hotkeys (xx-hotkey-v1). Off by default.
    global_hotkeys: bool,
    /// `power-key`: what the PC's power button does. Suspend by default.
    power_key: PowerKey,
    /// `render-device "/dev/dri/cardN"`: the GPU that draws everything, `None` for the primary one.
    render_device: Option<String>,
    /// `restore-apps`: start the apps that were open in the last session, and remember the ones
    /// open now. Off by default.
    restore_apps: bool,
    /// `theme { … }`: the colours of jff and of the programs that belong to it.
    theme: Theme,
    /// `dpms-timeout SECONDS`: the monitors are switched off after this long without input from the keyboard, mouse, touch or pen (monitor by monitor with `dpms_timeout_per_output`), `None` (also 0) to leave them on.
    dpms_timeout: Option<u32>,
    /// `dpms-timeout-per-output #true`: every monitor is switched off on its own idle clock, instead of all together.
    dpms_timeout_per_output: bool,
    window_animations: WindowAnimations,
    no_client_decorations: bool,
    drag_modifier: DragModifier,
    /// Pixels kept free on each side of a maximized window.
    gaps: i32,
    /// Corner radius in pixels of windows that aren't fullscreen. 0 = square.
    radius: i32,
    /// Corner radius of popups (menus, popovers) for the blur behind them. `None`: same as
    /// `radius`.
    popup_radius: Option<i32>,
    border: Border,
    screenshot: ScreenshotConfig,
    log: LogConfig,
    blur: Blur,
    /// Which layer surfaces get blur (`blur { ignore-layer "…", only-layer "…" }`).
    blur_layers: BlurLayers,
    /// Which windows get blur (`blur { ignore-window "…", only-window "…" }`).
    blur_windows: BlurWindows,
    bell: BellConfig,
    osd: OsdConfig,
    close_kill: CloseKillConfig,
    clipboard: ClipboardConfig,
    switcher: SwitcherConfig,
    overview: OverviewConfig,
    workspace_wall: Option<WorkspaceWallConfig>,
    hot_corner: Option<HotCorner>,
    zoom: ZoomConfig,
    tabs: TabsConfig,
    autostart: Vec<Action>,
    /// `window-rule` blocks, in file order.
    window_rules: Vec<WindowRule>,
    /// `tiling-containers`: windows can be grouped in tiling containers. On by default.
    tiling_containers: bool,
    /// `remember-container-layouts`: windows tiled together again get the arrangement their
    /// container had. Off by default.
    remember_container_layouts: bool,
    /// `hide-behind-containers`: while a container has the keyboard, windows behind it are not
    /// drawn, so the gaps between its tiles do not show them. On by default.
    hide_behind_containers: bool,
    /// `container-rule` blocks, in file order.
    container_rules: Vec<ContainerRule>,
    /// `layer-rule` blocks, in file order.
    layer_rules: Vec<LayerRule>,
    /// `layout-rule` blocks, in file order.
    layout_rules: Vec<LayoutRule>,
    /// `container-template` blocks, in file order. The first one with a name is the one used.
    container_templates: Vec<ContainerTemplate>,
    /// `color-representation { yuv }`: draw YUV buffers with the matrix and range the client
    /// declared (wp-color-representation). On by default.
    color_representation_yuv: bool,
    /// `color-management { … }`.
    color_management: ColorManagementConfig,
    /// What [`Config::parse_lenient`] left out of the file because it did not parse, one line each. Empty for a file that is fine, and always for [`Config::parse`], which fails instead.
    skipped: Vec<String>,
}

/// Held while dragging with the mouse, moves or resizes a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DragModifier {
    #[default]
    Alt,
    Super,
    Ctrl,
    Shift,
}

impl DragModifier {
    /// The modifier a config value names.
    fn named(word: &str) -> Option<Self> {
        match word.to_ascii_lowercase().as_str() {
            "alt" => Some(Self::Alt),
            "super" | "logo" | "mod4" => Some(Self::Super),
            "ctrl" | "control" => Some(Self::Ctrl),
            "shift" => Some(Self::Shift),
            _ => None,
        }
    }

    fn held(self, mods: &ModifiersState) -> bool {
        match self {
            Self::Alt => mods.alt,
            Self::Super => mods.logo,
            Self::Ctrl => mods.ctrl,
            Self::Shift => mods.shift,
        }
    }
}

/// The most a change of the zoom can take, in milliseconds.
pub const MAX_ZOOM_ANIMATION_MS: i32 = 2000;
/// What one zoom step can multiply the zoom by, at least and at most.
pub const ZOOM_STEP_RANGE: RangeInclusive<f64> = 1.01..=4.0;

/// Most (px) a tab or a strip may be, and least a tab's height or width.
pub const MAX_TAB_SIZE: i32 = 800;
pub const MIN_TAB_SIZE: i32 = 12;
pub const MAX_TAB_RADIUS: i32 = 64;
pub const MAX_TAB_GAP: i32 = 64;

/// The `tabs { … }` block: the strip of a tabbed container. Colours are straight RGBA.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabsConfig {
    /// Which side the strip is on and how big its tabs are.
    pub layout: Tabs,
    /// Corner radius of a tab.
    pub radius: i32,
    /// The strip behind the tabs.
    pub background: [f32; 4],
    /// The tab of the focused window, and the others.
    pub active: [f32; 4],
    pub inactive: [f32; 4],
    /// The title of the focused window's tab, and of the others.
    pub text: [f32; 4],
    pub inactive_text: [f32; 4],
    /// The dot and the tint of a tab whose window asks for attention (urgent).
    pub urgent: [f32; 4],
    /// The colours of `style "glass"`.
    pub glass: GlassTabs,
}

/// The `glass { … }` block in `tabs`: the colours of the cards. The ones above are for the flat
/// style, so changing the style back and forth leaves both as they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassTabs {
    pub active: [f32; 4],
    pub inactive: [f32; 4],
    /// The thin line around the card of the focused window, and around the others.
    pub active_rim: [f32; 4],
    pub rim: [f32; 4],
    pub text: [f32; 4],
    pub inactive_text: [f32; 4],
}

impl Default for GlassTabs {
    fn default() -> Self {
        Self {
            active: [0.52, 0.55, 0.68, 0.50],
            inactive: [0.07, 0.07, 0.11, 0.55],
            active_rim: [1.0, 1.0, 1.0, 0.62],
            rim: [1.0, 1.0, 1.0, 0.14],
            text: [1.0, 1.0, 1.0, 1.0],
            inactive_text: [0.91, 0.92, 0.96, 1.0],
        }
    }
}

impl Default for TabsConfig {
    fn default() -> Self {
        Self::themed(&theme::DARK)
    }
}

impl TabsConfig {
    /// What it is without a word in the config: the colours are those of the theme.
    fn themed(theme: &Palette) -> Self {
        Self {
            layout: Tabs::default(),
            radius: 6,
            background: with_alpha(theme.base, 0.80),
            active: with_alpha(mix(theme.surface, theme.accent, 0.35), 1.0),
            inactive: with_alpha(theme.text, 0.05),
            text: with_alpha(theme.text, 1.0),
            inactive_text: with_alpha(theme.text_dim, 1.0),
            urgent: [1.0, 0.42, 0.21, 1.0],
            glass: GlassTabs::default(),
        }
    }
}

/// The `zoom { … }` block: how the screen magnifier behaves. The magnifier is always there, the
/// block only tunes it, and the `zoom-*` binds and the scroll modifier turn it on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomConfig {
    /// What one `zoom-in` multiplies the zoom by and one `zoom-out` divides it by.
    pub step: f64,
    /// The zoom `zoom-in` stops at.
    pub max: f64,
    pub tracking: Tracking,
    pub pointer: PointerStyle,
    /// What the zoom starts as, `zoom-mode-toggle` switches it while running.
    pub mode: ZoomMode,
    /// `Band` mode: how much of the monitor's height the band takes, in percent.
    pub band_height: f64,
    /// `Band` mode: how dark the rest of the monitor is, in percent.
    pub band_dim: f64,
    /// `Band` mode: a plain strip or a glass loupe.
    pub band_style: BandStyle,
    /// Glass: the radius of the corners, in logical pixels.
    pub band_radius: f64,
    /// Glass: how far the lens is kept in from the left and right edge of the monitor, in logical
    /// pixels.
    pub band_inset: f64,
    /// Glass: how much the picture bends towards the lens's edges, 0 to 1.
    pub band_refraction: f64,
    /// Glass: how far red and blue part at the lens's edges, 0 to 1.
    pub band_chroma: f64,
    /// How long a change of the zoom takes.
    pub animation: Duration,
    /// Scrolling with it held zooms, `None` for no zoom by scrolling.
    scroll_modifier: Option<DragModifier>,
}

impl Default for ZoomConfig {
    fn default() -> Self {
        Self {
            step: zoom::DEFAULT_STEP,
            max: zoom::DEFAULT_MAX,
            tracking: Tracking::default(),
            pointer: PointerStyle::default(),
            mode: ZoomMode::default(),
            band_height: zoom::DEFAULT_BAND_HEIGHT,
            band_dim: zoom::DEFAULT_BAND_DIM,
            band_style: BandStyle::default(),
            band_radius: zoom::DEFAULT_BAND_RADIUS,
            band_inset: 0.0,
            band_refraction: zoom::DEFAULT_BAND_REFRACTION,
            band_chroma: zoom::DEFAULT_BAND_CHROMA,
            animation: zoom::DEFAULT_ANIMATION,
            scroll_modifier: Some(DragModifier::Super),
        }
    }
}

impl ZoomConfig {
    /// Whether the modifier that makes the wheel zoom is held.
    pub fn scroll_modifier_held(&self, mods: &ModifiersState) -> bool {
        self.scroll_modifier.is_some_and(|m| m.held(mods))
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::parse(DEFAULT_CONFIG).unwrap_or_else(|err| {
            // DEFAULT_CONFIG is supposed to parse. If it doesn't, start anyway
            // with a config that has no binds, no outputs, no autostart.
            tracing::error!("built-in config is invalid: {err:#}");
            Self {
                keyboard: KeyboardConfig::default(),
                input: InputConfig::default(),
                cursor: CursorConfig::default(),
                binds: Vec::new(),
                outputs: Vec::new(),
                workspaces: DEFAULT_WORKSPACES,
                workspaces_per_output: false,
                workspace_indicator: true,
                maximize_new_windows: true,
                maximize_fill: true,
                focus_new_windows: true,
                warp_mouse_to_focus: false,
                minimize_on_freeze: false,
                end_session_on_deadlock: false,
                freeze_sigstop_fallback: true,
                freeze_toast: true,
                on_screen_keyboard: None,
                focus_follows_mouse: false,
                edge_warp: false,
                pointer_on_transient_outputs: false,
                allow_tearing: false,
                late_render: false,
                vrr_low_latency: true,
                force_tearing: false,
                wine_single_output: false,
                global_hotkeys: false,
                power_key: PowerKey::default(),
                render_device: None,
                restore_apps: false,
                dpms_timeout: None,
                theme: Theme::default(),
                dpms_timeout_per_output: false,
                window_animations: WindowAnimations::default(),
                no_client_decorations: false,
                drag_modifier: DragModifier::Alt,
                gaps: DEFAULT_GAPS,
                radius: DEFAULT_RADIUS,
                popup_radius: None,
                border: Border::default(),
                screenshot: ScreenshotConfig::default(),
                log: LogConfig::default(),
                blur: Blur::default(),
                blur_layers: BlurLayers::default(),
                blur_windows: BlurWindows::default(),
                bell: BellConfig::default(),
                osd: OsdConfig::default(),
                close_kill: CloseKillConfig::default(),
                clipboard: ClipboardConfig::default(),
                switcher: SwitcherConfig::default(),
                overview: OverviewConfig::default(),
                workspace_wall: None,
                hot_corner: None,
                zoom: ZoomConfig::default(),
                tabs: TabsConfig::default(),
                autostart: Vec::new(),
                window_rules: Vec::new(),
                tiling_containers: true,
                remember_container_layouts: false,
                hide_behind_containers: true,
                container_rules: Vec::new(),
                layer_rules: Vec::new(),
                layout_rules: Vec::new(),
                container_templates: Vec::new(),
                color_representation_yuv: true,
                color_management: ColorManagementConfig::default(),
                skipped: Vec::new(),
            }
        })
    }
}

impl Config {
    /// Load the file, falling back to defaults when it is missing. A part of it that does not parse is left out and listed in [`Config::skipped`], see [`Config::parse_lenient`].
    ///
    /// # Errors
    ///
    /// File exists but can't be read, or is not KDL.
    pub fn load() -> anyhow::Result<Self> {
        let Some(path) = Self::path() else {
            return Ok(Self::default());
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                tracing::info!("loading config from {}", path.display());
                let (text, _files) = expand_includes(&path, &text)?;
                Self::parse_lenient(&text).with_context(|| format!("in {}", path.display()))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Where the file is looked up. `None` if no home directory is known.
    pub fn path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("JFF_CONFIG") {
            return Some(path.into());
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
        Some(base.join("jff").join("config.kdl"))
    }

    /// The config file and the files it includes, for [`DirWatcher`] to watch the directories
    /// of. The same files [`Self::stamp`] looks at.
    pub fn watched_files() -> Vec<PathBuf> {
        let Some(path) = Self::path() else {
            return Vec::new();
        };
        let mut files = vec![path.clone()];
        if let Ok(text) = std::fs::read_to_string(&path) {
            let _ = expand_into(&path, &text, &mut files);
        }
        files
    }

    /// What the config file looks like on disk right now, for [`ConfigWatch`]. `None` when
    /// there is no file (or no path). Follows symlinks, so a config kept elsewhere and linked
    /// in is noticed when the real file changes.
    pub fn stamp() -> Option<FileStamp> {
        let path = Self::path()?;
        let meta = std::fs::metadata(&path).ok()?;
        let mut stamp = FileStamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        };
        // the files it includes count too: saving one of them reloads the config. A file
        // that can't be read is skipped here, `load` is the one that complains about it
        if let Ok(text) = std::fs::read_to_string(&path) {
            let mut files = vec![path];
            let _ = expand_into(&files[0].clone(), &text, &mut files);
            for file in files.iter().skip(1) {
                if let Ok(meta) = std::fs::metadata(file) {
                    stamp.len = stamp.len.wrapping_add(meta.len());
                    stamp.modified = stamp.modified.max(meta.modified().ok());
                }
            }
        }
        Some(stamp)
    }

    /// What `jff check-config` runs. Fails with the same errors as `parse`, and on top of that
    /// returns warnings for things that load fine but probably aren't what you meant.
    pub fn check_text(text: &str) -> anyhow::Result<Vec<String>> {
        let config = Self::parse(text)?;
        let doc: KdlDocument = text
            .parse()
            .map_err(|e: kdl::KdlError| anyhow::anyhow!("{e:?}"))?;
        let mut warnings = Vec::new();
        for node in doc.nodes() {
            let name = node.name().value();
            if !TOP_LEVEL_NODES.contains(&name) {
                let hint = closest(name, TOP_LEVEL_NODES)
                    .map(|near| format!(", did you mean {near:?}?"))
                    .unwrap_or_default();
                warnings.push(format!("unknown setting {name:?} is ignored{hint}"));
            }
        }
        let has_log_settings = doc
            .get("log")
            .and_then(KdlNode::children)
            .is_some_and(|c| c.nodes().iter().any(|n| n.name().value() != "enable"));
        if has_log_settings && !config.log().enable {
            warnings.push("log has settings but no `enable`, nothing is written".to_string());
        }
        let has_close_kill_settings = doc
            .get("close-kill")
            .and_then(KdlNode::children)
            .is_some_and(|c| c.nodes().iter().any(|n| n.name().value() != "enable"));
        if has_close_kill_settings && !config.close_kill().enable {
            warnings.push("close-kill has settings but no `enable`, nothing is killed".to_string());
        }
        if config.remember_container_layouts() && !config.tiling_containers() {
            warnings.push(
                "remember-container-layouts does nothing without `tiling-containers`".to_string(),
            );
        }
        if !config.tiling_containers() {
            for output in config.outputs.iter().filter(|o| o.split.is_some()) {
                warnings.push(format!(
                    "output {:?} has `split`, which does nothing without `tiling-containers`",
                    output.name
                ));
            }
        }
        let border = config.border();
        if border.animate != BorderAnimation::None && !border.animated() {
            let why = if !border.on() {
                "the border has width 0"
            } else if border.look == BorderLook::Paper {
                "a paper border stands still"
            } else if border.period_ms == 0 {
                "period-ms is 0"
            } else {
                "focus-color-2 is missing or the same as focus-color"
            };
            warnings.push(format!(
                "border animate is set but nothing will move: {why}"
            ));
        }
        for output in &config.outputs {
            warnings.extend(output.hdr_warnings());
        }
        if let Some(warning) = config.hdr_hidden_warning() {
            warnings.push(format!(
                "{warning}, remove `off` from `color-management {{ … }}`"
            ));
        }
        for (i, rule) in config.window_rules().iter().enumerate() {
            let n = i + 1;
            if !rule.has_actions() {
                warnings.push(format!("window-rule {n} has no actions, it does nothing"));
            }
            if rule.sdr_white.is_some() && !config.outputs.iter().any(|output| output.hdr) {
                warnings.push(format!(
                    "window-rule {n} has sdr-white, which does nothing without an output with `hdr`"
                ));
            }
            if rule.content_type.is_some()
                && !config.outputs.iter().any(|output| output.content_type_hint)
            {
                warnings.push(format!(
                    "window-rule {n} has content-type, which does not reach any monitor without \
                     an output with `content-type-hint`"
                ));
            }
            if rule.container.is_some() && !config.tiling_containers() {
                warnings.push(format!(
                    "window-rule {n} has open-in-container, which does nothing without \
                     `tiling-containers`"
                ));
            }
            // A restored window keeps the monitor, size and mode its session saved, only
            // `open-workspace` applies to it.
            let restored = rule.matches.iter().any(WindowMatch::requires_restored);
            if restored
                && (rule.output.is_some() || rule.places_window() || rule.container.is_some())
            {
                warnings.push(format!(
                    "window-rule {n} matches restored windows, which keep their saved monitor, \
                     size, mode and container: only open-workspace applies"
                ));
            }
        }
        for (i, rule) in config.container_rules().iter().enumerate() {
            if rule.name.is_none() && rule.layout.is_none() {
                warnings.push(format!(
                    "container-rule {} has no name or layout, it does nothing",
                    i + 1
                ));
            }
        }
        for (i, rule) in config.layer_rules.iter().enumerate() {
            if !rule.hide_from_capture {
                warnings.push(format!(
                    "layer-rule {} has no actions, it does nothing",
                    i + 1
                ));
            }
        }
        for (i, rule) in config.layout_rules().iter().enumerate() {
            if config
                .layout_rules()
                .iter()
                .take(i)
                .any(|earlier| earlier.output == rule.output && earlier.workspace == rule.workspace)
            {
                warnings.push(format!(
                    "layout-rule {} is for the same output and workspace as an earlier one, \
                     which wins",
                    i + 1
                ));
            }
            if rule.mode != ContainerMode::Stacked && !config.tiling_containers() {
                warnings.push(format!(
                    "layout-rule {} does nothing while tiling-containers is off",
                    i + 1
                ));
            }
        }
        for (i, template) in config.container_templates().iter().enumerate() {
            if config
                .container_templates()
                .iter()
                .take(i)
                .any(|earlier| earlier.name == template.name)
            {
                warnings.push(format!(
                    "container-template {:?} is defined twice, only the first is used",
                    template.name
                ));
            }
        }
        for binding in &config.binds {
            if let Action::SpawnContainer(name) = &binding.action {
                if config.container_template(name).is_none() {
                    warnings.push(format!(
                        "spawn-container {name:?}: there is no container-template with that name"
                    ));
                }
            }
        }
        let uses_templates = !config.container_templates().is_empty()
            || config
                .binds
                .iter()
                .any(|binding| matches!(binding.action, Action::SpawnContainer(_)));
        if uses_templates && !config.tiling_containers() {
            warnings.push(
                "container-template and spawn-container do nothing without `tiling-containers`"
                    .to_string(),
            );
        }
        Ok(warnings)
    }

    /// Parse config text.
    ///
    /// # Errors
    ///
    /// Malformed KDL, unknown keys inside known blocks, unknown modifiers,
    /// unknown or malformed actions.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let doc: KdlDocument = text.parse()?;
        let mut binds = Vec::new();

        if let Some(children) = doc.get("binds").and_then(KdlNode::children) {
            for node in children.nodes() {
                let combo = node.name().value();
                let (mods, trigger) =
                    parse_combo(combo).with_context(|| format!("bind {combo:?}"))?;
                let action_node = node
                    .children()
                    .and_then(|c| c.nodes().first())
                    .with_context(|| format!("bind {combo:?} has no action"))?;
                let action =
                    parse_action(action_node).with_context(|| format!("bind {combo:?}"))?;
                binds.push(Binding {
                    mods,
                    trigger,
                    action,
                });
            }
        }

        let mut outputs = Vec::new();
        if let Some(children) = doc.get("outputs").and_then(KdlNode::children) {
            for node in children.nodes() {
                if node.name().value() != "output" {
                    bail!("unknown entry {:?} in outputs", node.name().value());
                }
                outputs.push(parse_output(node).context("in outputs")?);
            }
        }

        let (workspaces, workspaces_per_output, workspace_indicator) = match doc.get("workspaces") {
            None => (DEFAULT_WORKSPACES, false, true),
            Some(node) => parse_workspaces(node)?,
        };

        let maximize_new_windows = parse_flag(&doc, "maximize-new-windows", true)?;
        let maximize_fill = parse_flag(&doc, "maximize-fill", true)?;
        let focus_new_windows = parse_flag(&doc, "focus-new-windows", true)?;
        let warp_mouse_to_focus = parse_flag(&doc, "warp-mouse-to-focus", false)?;
        let minimize_on_freeze = parse_flag(&doc, "minimize-on-freeze", false)?;
        let end_session_on_deadlock = parse_flag(&doc, "end-session-on-deadlock", false)?;
        let freeze_sigstop_fallback = parse_flag(&doc, "freeze-sigstop-fallback", true)?;
        let freeze_toast = parse_flag(&doc, "freeze-toast", true)?;
        let on_screen_keyboard = parse_on_screen_keyboard(&doc)?;
        let focus_follows_mouse = parse_flag(&doc, "focus-follows-mouse", false)?;
        let edge_warp = parse_flag(&doc, "edge-warp", false)?;
        let pointer_on_transient_outputs = parse_flag(&doc, "pointer-on-transient-outputs", false)?;
        let allow_tearing = parse_flag(&doc, "allow-tearing", false)?;
        let late_render = parse_flag(&doc, "late-render", false)?;
        let vrr_low_latency = parse_flag(&doc, "vrr-low-latency", true)?;
        let force_tearing = parse_flag(&doc, "force-tearing", false)?;
        let wine_single_output = parse_flag(&doc, "wine-single-output", false)?;
        let global_hotkeys = parse_flag(&doc, "global-hotkeys", false)?;
        let power_key = match doc.get("power-key") {
            None => PowerKey::default(),
            Some(node) => match string_arg(node)?.as_str() {
                "suspend" => PowerKey::Suspend,
                "power-off" => PowerKey::PowerOff,
                "ignore" => PowerKey::Ignore,
                "system" => PowerKey::System,
                _ => bail!("power-key takes \"suspend\", \"power-off\", \"ignore\" or \"system\""),
            },
        };
        let render_device = match doc.get("render-device") {
            None => None,
            Some(node) => {
                let path = string_arg(node)?;
                if !path.starts_with('/') {
                    bail!("render-device takes a path like \"/dev/dri/card1\"");
                }
                Some(path)
            }
        };
        let restore_apps = parse_flag(&doc, "restore-apps", false)?;
        let dpms_timeout = match doc.get("dpms-timeout") {
            None => None,
            Some(node) => match int_arg(node, 86_400)? {
                0 => None,
                seconds => Some(seconds as u32),
            },
        };
        let dpms_timeout_per_output = parse_flag(&doc, "dpms-timeout-per-output", false)?;
        let window_animations = match doc.get("window-animations") {
            None => WindowAnimations::default(),
            Some(node) => parse_window_animations(node).context("in window-animations")?,
        };
        let no_client_decorations = parse_flag(&doc, "no-client-decorations", false)?;
        let drag_modifier = match doc.get("drag-modifier") {
            None => DragModifier::Alt,
            Some(node) => match positional(node).as_slice() {
                [value] => match value.as_string().map(str::to_ascii_lowercase).as_deref() {
                    Some("alt") => DragModifier::Alt,
                    Some("super" | "logo" | "mod4") => DragModifier::Super,
                    Some("ctrl" | "control") => DragModifier::Ctrl,
                    Some("shift") => DragModifier::Shift,
                    _ => bail!("drag-modifier takes Alt, Super, Ctrl or Shift"),
                },
                _ => bail!("drag-modifier takes one value: Alt, Super, Ctrl or Shift"),
            },
        };

        let gaps = match doc.get("gaps") {
            None => DEFAULT_GAPS,
            Some(node) => int_arg(node, MAX_GAPS)?,
        };
        let radius = match doc.get("radius") {
            None => DEFAULT_RADIUS,
            Some(node) => int_arg(node, MAX_RADIUS)?,
        };
        let popup_radius = match doc.get("popup-radius") {
            None => None,
            Some(node) => Some(int_arg(node, MAX_RADIUS)?),
        };

        let theme = match doc.get("theme") {
            None => Theme::default(),
            Some(node) => parse_theme(node).context("in theme")?,
        };
        let colors = theme.palette();

        let border = match doc.get("border") {
            None => Border::themed(colors),
            Some(node) => parse_border(node, colors).context("in border")?,
        };

        let keyboard = match doc.get("keyboard") {
            None => KeyboardConfig::default(),
            Some(node) => parse_keyboard(node).context("in keyboard")?,
        };

        let input = match doc.get("input") {
            None => InputConfig::default(),
            Some(node) => parse_input(node).context("in input")?,
        };

        let cursor = match doc.get("cursor") {
            None => CursorConfig::default(),
            Some(node) => parse_cursor(node).context("in cursor")?,
        };

        let screenshot = match doc.get("screenshot") {
            None => ScreenshotConfig::default(),
            Some(node) => parse_screenshot(node).context("in screenshot")?,
        };

        let log = match doc.get("log") {
            None => LogConfig::default(),
            Some(node) => parse_log(node).context("in log")?,
        };

        let (blur, blur_layers, blur_windows) = match doc.get("blur") {
            None => (
                Blur::default(),
                BlurLayers::default(),
                BlurWindows::default(),
            ),
            Some(node) => parse_blur(node).context("in blur")?,
        };

        let bell = match doc.get("bell") {
            None => BellConfig::default(),
            Some(node) => parse_bell(node).context("in bell")?,
        };

        let osd = match doc.get("osd") {
            None => OsdConfig::default(),
            Some(node) => parse_osd(node).context("in osd")?,
        };

        let close_kill = match doc.get("close-kill") {
            None => CloseKillConfig::default(),
            Some(node) => parse_close_kill(node).context("in close-kill")?,
        };

        let clipboard = match doc.get("clipboard") {
            None => ClipboardConfig::default(),
            Some(node) => parse_clipboard(node).context("in clipboard")?,
        };

        let workspace_wall = match doc.get("workspace-wall") {
            None => None,
            Some(node) => parse_workspace_wall(node).context("in workspace-wall")?,
        };

        let switcher = match doc.get("switcher") {
            None => SwitcherConfig::default(),
            Some(node) => parse_switcher(node).context("in switcher")?,
        };

        let overview = match doc.get("overview") {
            None => OverviewConfig::themed(colors),
            Some(node) => parse_overview(node, colors).context("in overview")?,
        };

        let hot_corner = match doc.get("hot-corner") {
            None => None,
            Some(node) => parse_hot_corner(node).context("in hot-corner")?,
        };

        let zoom = match doc.get("zoom") {
            None => ZoomConfig::default(),
            Some(node) => parse_zoom(node).context("in zoom")?,
        };

        let tabs = match doc.get("tabs") {
            None => TabsConfig::themed(colors),
            Some(node) => parse_tabs(node, colors).context("in tabs")?,
        };

        let mut autostart = Vec::new();
        for node in doc.nodes() {
            let name = node.name().value();
            if matches!(name, "autostart" | "sh-autostart") {
                autostart.push(parse_startup(node).with_context(|| format!("in {name}"))?);
            }
        }

        let mut color_representation_yuv = true;
        if let Some(node) = doc.get("color-representation") {
            for child in node.children().map(KdlDocument::nodes).unwrap_or_default() {
                match child.name().value() {
                    "yuv" => color_representation_yuv = flag_value(child)?,
                    other => bail!("unknown color-representation setting {other:?}"),
                }
            }
        }
        let mut color_management = ColorManagementConfig::default();
        if let Some(node) = doc.get("color-management") {
            if !positional(node).is_empty() {
                bail!("color-management takes a block: color-management {{ off; }}");
            }
            for child in node.children().map(KdlDocument::nodes).unwrap_or_default() {
                match child.name().value() {
                    "off" => color_management.off = flag_value(child)?,
                    "fullscreen-passthrough" => {
                        color_management.fullscreen_passthrough = flag_value(child)?
                    }
                    "convert-srgb" => color_management.convert_srgb = flag_value(child)?,
                    other => bail!("unknown color-management setting {other:?}"),
                }
            }
        }
        let mut window_rules = Vec::new();
        for node in doc.nodes() {
            if node.name().value() == "window-rule" {
                let n = window_rules.len() + 1;
                window_rules
                    .push(parse_window_rule(node).with_context(|| format!("in window-rule {n}"))?);
            }
        }

        let tiling_containers = parse_flag(&doc, "tiling-containers", true)?;
        let remember_container_layouts = parse_flag(&doc, "remember-container-layouts", false)?;
        let hide_behind_containers = parse_flag(&doc, "hide-behind-containers", true)?;
        let mut container_rules = Vec::new();
        for node in doc.nodes() {
            if node.name().value() == "container-rule" {
                let n = container_rules.len() + 1;
                container_rules.push(
                    parse_container_rule(node).with_context(|| format!("in container-rule {n}"))?,
                );
            }
        }

        let mut layer_rules = Vec::new();
        for node in doc.nodes() {
            if node.name().value() == "layer-rule" {
                let n = layer_rules.len() + 1;
                layer_rules
                    .push(parse_layer_rule(node).with_context(|| format!("in layer-rule {n}"))?);
            }
        }

        let mut layout_rules = Vec::new();
        for node in doc.nodes() {
            if node.name().value() == "layout-rule" {
                let n = layout_rules.len() + 1;
                layout_rules
                    .push(parse_layout_rule(node).with_context(|| format!("in layout-rule {n}"))?);
            }
        }

        let mut container_templates = Vec::new();
        for node in doc.nodes() {
            if node.name().value() == "container-template" {
                let n = container_templates.len() + 1;
                container_templates.push(
                    parse_container_template(node)
                        .with_context(|| format!("in container-template {n}"))?,
                );
            }
        }

        Ok(Self {
            keyboard,
            input,
            cursor,
            binds,
            outputs,
            workspaces,
            workspaces_per_output,
            workspace_indicator,
            maximize_new_windows,
            maximize_fill,
            focus_new_windows,
            warp_mouse_to_focus,
            minimize_on_freeze,
            end_session_on_deadlock,
            freeze_sigstop_fallback,
            freeze_toast,
            on_screen_keyboard,
            focus_follows_mouse,
            edge_warp,
            pointer_on_transient_outputs,
            allow_tearing,
            late_render,
            vrr_low_latency,
            force_tearing,
            wine_single_output,
            global_hotkeys,
            power_key,
            render_device,
            restore_apps,
            dpms_timeout,
            theme,
            dpms_timeout_per_output,
            window_animations,
            no_client_decorations,
            drag_modifier,
            gaps,
            radius,
            popup_radius,
            border,
            screenshot,
            log,
            blur,
            blur_layers,
            blur_windows,
            bell,
            osd,
            close_kill,
            clipboard,
            switcher,
            overview,
            workspace_wall,
            hot_corner,
            zoom,
            tabs,
            autostart,
            window_rules,
            tiling_containers,
            remember_container_layouts,
            hide_behind_containers,
            container_rules,
            layer_rules,
            layout_rules,
            container_templates,
            color_representation_yuv,
            color_management,
            skipped: Vec::new(),
        })
    }

    /// The same as [`Config::parse`], except that a part of the file that does not parse is left out instead of failing the whole file: one `bind`, one `output`, one `window-rule`, or one of the other top-level settings. What was left out is in [`Config::skipped`]. The rest is exactly what `parse` gives for a file without those parts.
    ///
    /// # Errors
    ///
    /// Text that is not KDL at all: there is no telling where one setting ends and the next begins.
    pub fn parse_lenient(text: &str) -> anyhow::Result<Self> {
        let doc: KdlDocument = text.parse()?;
        let mut kept = String::new();
        let mut skipped = Vec::new();
        // The rules are numbered in the file, so the same name is counted.
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for node in doc.nodes() {
            let name = node.name().value();
            let number = {
                let count = seen.entry(name).or_insert(0);
                *count += 1;
                *count
            };
            let block = matches!(name, "binds" | "outputs")
                .then(|| node.children())
                .flatten();
            let Some(children) = block else {
                match Self::parse(&node.to_string()) {
                    Ok(_) => kept.push_str(&format!("{node}\n")),
                    Err(err) => {
                        let label = match name {
                            "window-rule" | "container-rule" | "layer-rule" | "layout-rule"
                            | "container-template" => {
                                format!("{name} {number}")
                            }
                            _ => name.to_string(),
                        };
                        skipped.push(format!("{label}: {}", err.root_cause()));
                    }
                }
                continue;
            };
            // A block is checked entry by entry: one bad bind must not take the others down.
            let mut body = String::new();
            for child in children.nodes() {
                match Self::parse(&format!("{name} {{\n{child}\n}}\n")) {
                    Ok(_) => body.push_str(&format!("{child}\n")),
                    Err(err) => {
                        let first = child.entries().first().and_then(|e| e.value().as_string());
                        let label = match (name, first) {
                            ("binds", _) => format!("bind {:?}", child.name().value()),
                            (_, Some(first)) => format!("output {first:?}"),
                            _ => name.to_string(),
                        };
                        skipped.push(format!("{label}: {}", err.root_cause()));
                    }
                }
            }
            kept.push_str(&format!("{name} {{\n{body}}}\n"));
        }
        let mut config = Self::parse(&kept)?;
        config.skipped = skipped;
        Ok(config)
    }
}

/// One `output "NAME" { … }` node.
/// What an output's `scale` may be.
const SCALE_RANGE: std::ops::RangeInclusive<f64> = 0.25..=10.0;
