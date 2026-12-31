//! The commands of `jff msg` in groups, `window sticky toggle`, and its help. Each one is another
//! spelling of a command `parse` knows, and those (`toggle-sticky`) go on working.

use std::fmt::Write;

pub struct Group {
    pub name: &'static str,
    about: &'static str,
    pub commands: &'static [Command],
}

pub struct Command {
    pub name: &'static str,
    args: &'static str,
    pub old: Old,
    about: &'static str,
}

/// The command it stands for.
pub enum Old {
    Is(&'static str),
    /// Those of `on`, `off` and `toggle`, `on` when none is said. Not every one has a toggle.
    Switch(&'static str, &'static str, Option<&'static str>),
}

const fn is(
    name: &'static str,
    args: &'static str,
    old: &'static str,
    about: &'static str,
) -> Command {
    Command {
        name,
        args,
        old: Old::Is(old),
        about,
    }
}

const fn switch(
    name: &'static str,
    on: &'static str,
    off: &'static str,
    toggle: Option<&'static str>,
    about: &'static str,
) -> Command {
    Command {
        name,
        args: if toggle.is_some() {
            "[on|off|toggle] [ID]"
        } else {
            "[on|off] [ID]"
        },
        old: Old::Switch(on, off, toggle),
        about,
    }
}

#[rustfmt::skip]
pub const GROUPS: &[Group] = &[
    Group { name: "window", about: "list, focus, move and change windows", commands: &[
        is("list", "", "windows", "list every window"),
        is("focused", "", "focused", "the focused window"),
        is("info", "[ID]", "window-info", "details of a window"),
        is("focus", "ID", "focus", "focus a window"),
        is("focus-urgent", "", "focus-urgent", "focus the window that asked for attention last"),
        is("close", "[ID]", "close", "close a window"),
        switch("maximize", "maximize", "unmaximize", Some("toggle-maximize"), "make a window fill its monitor"),
        switch("minimize", "minimize", "unminimize", None, "put a window out of sight, or bring it back"),
        switch("fullscreen", "fullscreen", "unfullscreen", None, "make a window fullscreen"),
        switch("on-top", "always-on-top", "not-always-on-top", Some("toggle-always-on-top"), "keep a window above the others"),
        switch("sticky", "sticky", "unsticky", Some("toggle-sticky"), "show a window on every workspace"),
        is("freeze", "[ID]", "toggle-freeze", "stop an app, or let it run again"),
        is("to-workspace", "N [ID]", "move-to-workspace", "send a window to workspace N"),
        is("to-monitor", "MONITOR [ID]", "move-to-monitor", "send a window to a monitor"),
        is("to-scratchpad", "[ID]", "move-to-scratchpad", "put a window into the scratchpad"),
        is("scratchpad", "[ID]", "scratchpad", "show or hide a scratchpad window"),
        is("scale", "off|WxH|FACTOR [ASPECT] [FILTER] [ID]", "window-scale", "draw a fullscreen window at a render size"),
        is("fps", "off|N [ID]", "window-fps", "hold a window to N frames a second"),
        is("tag", "[NAME] [ID]", "tag", "tag a window, or show its tag"),
        is("untag", "[ID]", "untag", "remove the tag of a window"),
        is("thumbnail", "ID [MAXW MAXH [own] [raw]]", "window-thumbnail", "small PNG of a window, for previews"),
    ] },
    Group { name: "workspace", about: "list workspaces and go to one", commands: &[
        is("list", "", "workspaces", "list the workspaces"),
        is("go", "N|next|prev", "workspace", "go to a workspace, `workspace N` is the same"),
        is("to-monitor", "MONITOR", "move-workspace-to-monitor", "send the workspace to a monitor"),
    ] },
    Group { name: "monitor", about: "monitors, HDR, brightness, virtual monitors", commands: &[
        is("list", "", "outputs", "list the monitors"),
        is("focus", "MONITOR", "focus-monitor", "focus a monitor"),
        is("on", "NAME", "output on", "bring back a monitor that is off"),
        is("off", "NAME", "output off", "take a monitor out of jff"),
        is("toggle", "NAME", "output toggle", "one or the other"),
        is("create", "[WxH] [fps=N] [hdr[=PEAK]]", "output create", "make a virtual monitor"),
        is("remove", "NAME", "output remove", "remove a virtual monitor"),
        is("scale", "NAME [SCALE]", "output-scale", "read or set the scale"),
        is("power", "[on|off|toggle|get] [MONITOR]", "dpms", "switch monitors off and on"),
        is("brightness", "[get|up [N]|down [N]|set N] [MONITOR]", "brightness", "read or change the backlight"),
        is("hdr", "on|off|toggle [MONITOR]", "hdr", "turn HDR on or off"),
        is("sdr-white", "[+|-]NITS [MONITOR]", "sdr-white", "how bright SDR is on an HDR monitor"),
        is("hdr-get", "MONITOR", "hdr-get", "the HDR settings of a monitor"),
        is("hdr-set", "MONITOR KEY VALUE", "hdr-set", "change one of them"),
        is("hdr-reset", "MONITOR", "hdr-reset", "back to those of the config file"),
    ] },
    Group { name: "container", about: "tiling containers", commands: &[
        is("list", "", "containers", "list the tiling containers"),
        is("join", "N [ID]", "move-to-container", "put a window into a container"),
        is("with", "OTHER [ID]", "container-with", "share a container with another window"),
        is("leave", "[ID]", "leave-container", "take a window out of its container"),
    ] },
    Group { name: "layout", about: "saved layouts of containers", commands: &[
        is("list", "", "layout-list", "list the saved layouts"),
        is("save", "NAME [ID]", "layout-save", "save the layout of a container"),
        is("apply", "NAME [ID]", "layout-apply", "apply a saved layout"),
        is("delete", "NAME", "layout-delete", "delete a saved layout"),
    ] },
    Group { name: "desktop", about: "overview, show desktop, zoom, panels", commands: &[
        is("show", "", "show-desktop", "minimize every window on this monitor, again to bring them back"),
        is("overview", "", "toggle-overview", "open or close the overview"),
        is("zoom", "[PERCENT|reset]", "zoom", "zoom in (10) or out (-10), or reset it"),
        is("panels", "hide|unhide|get", "layer-all", "hide panels and give their room to windows"),
    ] },
    Group { name: "clipboard", about: "the copies jff kept", commands: &[
        is("list", "", "clipboard-history", "list the copies jff kept"),
        is("select", "ID", "clipboard-select", "make a kept copy the clipboard"),
        is("clear", "", "clipboard-clear", "forget every kept copy"),
    ] },
    Group { name: "screenshot", about: "capture an area, the screen or a window", commands: &[
        is("area", "", "screenshot-area", "pick an area and capture it"),
        is("screen", "", "screenshot-fullscreen", "capture the screen"),
        is("window", "[ID]", "screenshot-window", "capture a window"),
    ] },
    Group { name: "stream", about: "video of a window or a monitor", commands: &[
        is("window", "ID|focused [OPTIONS]", "window-stream", "stream a window as H.264, over IPC or ws=[HOST:]PORT"),
        is("monitor", "MONITOR [OPTIONS]", "output-stream", "stream a whole monitor, also takes cursor=on|off"),
        is("list", "", "window-streams", "list the active streams"),
        is("stop", "[ID|all]", "window-stream-stop", "stop active streams"),
    ] },
    Group { name: "pointer", about: "move, click and scroll", commands: &[
        is("position", "", "cursor-position", "where the pointer is"),
        is("move", "X Y", "move-cursor", "move the pointer"),
        is("move-rel", "DX DY", "move-cursor-rel", "move it from where it is"),
        is("click", "left|right|middle", "click", "click a button"),
        is("hold", "left|right|middle [MS]", "click-hold", "hold a button, for MS milliseconds or until `release`"),
        is("release", "[left|right|middle]", "click-release", "let go of a held button"),
        is("scroll", "up|down|left|right [N]", "scroll", "turn the mouse wheel"),
        is("size", "[get|set N|up|down|reset]", "cursor-size", "read or change the cursor size"),
        is("image", "[NUMBER]", "cursor-image", "the cursor as pixels"),
    ] },
    Group { name: "key", about: "press keys, keyboard layouts", commands: &[
        is("type", "KEY", "type-key", "press and release a key, like a or ctrl+c"),
        is("type-only", "KEY [N]", "type-key-only", "the same without the modifiers you hold"),
        is("hold", "KEY [MS]", "hold-key", "hold a key, for MS milliseconds or until `release`"),
        is("release", "[KEY]", "release-key", "let go of a held key"),
        is("layouts", "", "keyboard-layouts", "list the keyboard layouts"),
        is("layout", "next|prev|N|CODE", "switch-layout", "use another keyboard layout"),
        is("hotkeys", "", "hotkeys", "the global hotkeys programs have"),
        is("on-screen", "", "toggle-on-screen-keyboard", "show or hide the on-screen keyboard"),
    ] },
    Group { name: "control", about: "let a program use the computer, after you allow it", commands: &[
        is("ask", "NAME [MINUTES]", "control-ask", "ask on the screen, for 15 minutes when none are said"),
        is("status", "", "control-status", "whether it is allowed"),
        is("stop", "", "control-stop", "take the permission back"),
        is("do", "REQUEST", "control-do", "a request for the mouse, the keyboard or windows, if allowed"),
        is("open", "APP", "control-open", "start an installed app, if allowed"),
    ] },
    Group { name: "debug", about: "statistics, what is drawn, timings", commands: &[
        is("stats", "", "stats", "frame statistics"),
        is("overlay", "", "toggle-stats", "show or hide the statistics on screen"),
        is("damage", "", "toggle-damage-view", "point out what is drawn again"),
        is("timings", "[on|off|reset|last]", "hwga", "how long the steps of jff take"),
        is("ping", "", "ping", "answer at once, to test the connection"),
    ] },
];

/// The commands with no group, as they are typed.
#[rustfmt::skip]
pub const ALONE: &[(&str, &str, &str)] = &[
    ("status", "", "the state of the compositor"),
    ("watch", "[GROUP...]", "print events as they happen"),
    ("spawn", "PROGRAM [ARGS]", "run a program"),
    ("spawn-sh", "COMMAND LINE", "run a command line in the shell"),
    ("nested-x", "WxH [OPTIONS] -- PROGRAM", "run a game in an X server of its own, at a fixed size"),
    ("run-on-seat", "NAME|auto PROGRAM [ARGS]", "run a program with a mouse and keyboard of its own"),
    ("seat", "NAME [ACTION]", "use the mouse and keyboard of such a program"),
    ("open-on", "MONITOR NAME=VALUE", "where programs with that in their environment open"),
    ("theme", "", "the colours of the config"),
    ("restart", "", "start jff again, apps with keep-alive stay open"),
    ("quit", "", "quit jff"),
];

/// What only other programs use, left out of the help. See `request`.
pub const FOR_PROGRAMS: &[&str] = &[
    "pointer-stream",
    "key-popup-pick",
    "key-popup-dismiss",
    "phone-cast",
    "phone-casts",
    "phone-cast-stop",
    "pick-list",
    "pick-list-step",
];

fn group(name: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|group| group.name == name)
}

/// The command `words` stand for and how many of them it took. `None` for one that is not in a
/// group, `Err` when its group has no such command.
pub fn old_spelling(words: &[&str]) -> Result<Option<(&'static str, usize)>, String> {
    let Some(group) = words.first().and_then(|word| group(word)) else {
        return Ok(None);
    };
    let wanted = words.get(1).copied().unwrap_or("");
    let Some(command) = group.commands.iter().find(|c| c.name == wanted) else {
        if group.name == "workspace" {
            return Ok(None); // `workspace 3`
        }
        let names: Vec<&str> = group.commands.iter().map(|c| c.name).collect();
        let name = group.name;
        return Err(format!(
            "{name} takes one of {}, see `jff msg help {name}`",
            names.join(", ")
        ));
    };
    let (on, off, toggle) = match command.old {
        Old::Is(old) => return Ok(Some((old, 2))),
        Old::Switch(on, off, toggle) => (on, off, toggle),
    };
    Ok(Some(match (words.get(2).copied(), toggle) {
        (Some("on"), _) => (on, 3),
        (Some("off"), _) => (off, 3),
        (Some("toggle"), Some(toggle)) => (toggle, 3),
        (Some("toggle"), None) => {
            return Err(format!("{} {wanted} takes on or off", group.name));
        }
        _ => (on, 2),
    }))
}

fn table(out: &mut String, lines: &[(String, &str)]) {
    let width = lines.iter().map(|(what, _)| what.len()).max().unwrap_or(0);
    for (what, about) in lines {
        let _ = writeln!(out, "  {what:<width$}  {about}");
    }
}

fn typed(name: &str, args: &str) -> String {
    format!("{name} {args}").trim_end().to_string()
}

/// The text of `jff msg help`.
pub fn help() -> String {
    let mut out = String::from("Usage: jff msg [--pretty|--compact] COMMAND [ARGS]\n\nGroups, `jff msg help GROUP` lists the commands of one:\n");
    let groups: Vec<_> = GROUPS
        .iter()
        .map(|group| (group.name.to_string(), group.about))
        .collect();
    table(&mut out, &groups);
    out.push_str("\nCommands:\n");
    let alone: Vec<_> = ALONE
        .iter()
        .map(|(name, args, about)| (typed(name, args), *about))
        .collect();
    table(&mut out, &alone);
    out.push_str(
        "\nLike `jff msg window list` or `jff msg window sticky toggle`. The names from before the\n\
         groups (`windows`, `toggle-sticky`) work as well, `jff msg help all` has everything.\n",
    );
    out
}

/// The text of `jff msg help NAME`, `None` when there is no such group or command.
pub fn help_on(name: &str) -> Option<String> {
    let mut out = String::new();
    if name == "all" {
        for group in GROUPS {
            out.push_str(&help_on(group.name)?);
            out.push('\n');
        }
        for (name, ..) in ALONE {
            out.push_str(&help_on(name)?);
        }
        return Some(out);
    }
    if let Some((name, args, about)) = ALONE.iter().find(|(known, ..)| *known == name) {
        table(
            &mut out,
            &[(typed(&format!("jff msg {name}"), args), about)],
        );
        if *name == "watch" {
            let groups = super::events::Group::NAMES;
            let _ = writeln!(out, "  GROUP: {groups}");
        }
        return Some(out);
    }
    let group = group(name)?;
    let lines: Vec<_> = group
        .commands
        .iter()
        .map(|c| {
            (
                typed(&format!("jff msg {name} {}", c.name), c.args),
                c.about,
            )
        })
        .collect();
    let _ = writeln!(out, "{name}: {}", group.about);
    table(&mut out, &lines);
    let uses = |word: &str| group.commands.iter().any(|c| c.args.contains(word));
    if uses("ID")
        && matches!(
            name,
            "window" | "container" | "layout" | "screenshot" | "stream"
        )
    {
        out.push_str("  ID: a window of `jff msg window list`, the focused one when left out\n");
    }
    if uses("MONITOR") {
        out.push_str("  MONITOR: left, right, up, down, next, prev or a monitor name\n");
    }
    Some(out)
}
