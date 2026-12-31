//! Control socket: scripts and other programs ask jff about its windows (windows) and tell it
//! what to do. `jff msg <command>` is the CLI.
//!
//! The socket lives at `$XDG_RUNTIME_DIR/jff.<wayland display>.sock` (without that variable in
//! `<temp dir>/jff-<uid>/`, a directory jff creates with mode 0700 and refuses to use when it is
//! a link, someone else's or not 0700) and is exported to
//! everything jff starts as `$JFF_SOCKET`. A connection carries one request (one line of text)
//! and gets one line of JSON back, then the connection closes. The exception is `watch`: it
//! keeps the connection open and streams events.
//!
//! `jff msg help` shows the commands in groups (`window sticky toggle`, see `groups`), which the socket
//! takes as well. These are the names they stand for:
//!
//! ```text
//! windows                      every window
//! focused                    the window that has the keyboard
//! window-info [ID]             one window (the focused one without an ID)
//! close [ID]                 ask a window to close
//! toggle-freeze [ID]         freeze the process behind a window, or thaw it, reply
//!                            `{"ok":true,"frozen":true,"method":"cgroup"}` (`cgroup` or
//!                            `sigstop`). An X11 window can only be frozen while it has the keyboard.
//!                            A window has `frozen` true while it is, see `minimize-on-freeze`
//! maximize [ID]              maximize a window
//! unmaximize [ID]            put it back
//! toggle-maximize [ID]       maximize, or put back when it already is
//! minimize [ID]              put a window out of sight (the focused one without an ID)
//! unminimize [ID]            bring a minimized window back (the one minimized last without an ID)
//! focus-urgent               focus the window that asked for attention last, on its workspace (a minimized one comes back), as the `focus-urgent` bind does, again for the one before
//! move-to-scratchpad [ID]    put a window (the focused one without an ID) into the scratchpad, out of sight
//! scratchpad [ID]            bring an away scratchpad window to the monitor in use, or put a shown one away (without an ID: as the `scratchpad` bind does)
//! fullscreen [ID]            make a window fullscreen
//! unfullscreen [ID]          leave fullscreen
//! fullscreen WxH|FACTOR [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [ID]  go fullscreen drawing at WxH (1280x720) or at a part of the monitor (0.67 or 67%), stretched to it. The size stays with the window: a later plain `fullscreen` uses it again, `window-scale off` clears it
//! window-fps off|N [ID]  hold a window's frame callbacks to N frames a second (1 to 1000), or with `off` let it run at the monitor's rate again: as `fps-limit` of a `window-rule`, at runtime. A client that draws when its callback arrives (vsynced games) follows it, one that ignores callbacks is not slowed
//! window-scale off|WxH|FACTOR [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [ID]  set (or with `off` clear) that size without going fullscreen, a fullscreen window is told at once: as `scale-resolution`, `scale-factor`, `scale-aspect` and `scale-filter` of a `window-rule`, at runtime
//! focus ID                   raise a window and give it the keyboard (switches workspace if needed)
//! containers                 the tiling containers on the current workspace
//! move-to-container N [ID]   put a window (the focused one without an ID) into the container with the id N, on whatever workspace that is, it leaves the one it is in
//! container-with OTHER [ID]  put a window into the container of the window OTHER, or start one with the two when OTHER is in none
//! leave-container [ID]       take a window out of its container
//! layout-save NAME [ID]      save the layout of a window's container as NAME (without ID: the focused window's, else the only container's)
//! layout-apply NAME [ID]     lay that container out the way the saved layout NAME says
//! layout-list                the saved container layouts
//! layout-delete NAME         forget a saved layout
//! tag [NAME [ID]]            give a window (the focused one without an ID) a tag of yours, or show its tag without arguments
//! untag [ID]                 take the tag you gave a window away again
//! workspaces                 the shown workspace and how many there are
//! workspace N|next|prev      show a workspace (N counts from 1)
//! move-to-workspace N [ID]   send a window (the focused one without an ID) to workspace N
//! focus-monitor TARGET       put the pointer and the keyboard on another monitor
//! move-to-monitor TARGET [ID]  send a window (the focused one without an ID) to another monitor, the keyboard and the pointer follow
//! move-workspace-to-monitor TARGET  trade the workspace the pointer's monitor shows with the one TARGET shows (needs `workspaces { per-output }`)
//! move-cursor X Y            put the pointer at X, Y (pixels in the shared space, like events)
//! move-cursor-rel DX DY      move the pointer by DX, DY pixels from where it is now (negative is left/up), clamped to the monitors, reply `{"ok":true,"x":960,"y":540}` with where it ended up
//! cursor-position            where the pointer is now, reply `{"ok":true,"x":960,"y":540}`, nothing is moved
//! cursor-image [NUMBER]      the cursor as the client under the pointer wants it, for a remote screen that draws it itself: `{"ok":true,"number":7,"same":false,"hidden":false,"width":72,"height":72,"hot_x":12,"hot_y":6,"scale":3.000,"rgba":"..."}`, the pixels premultiplied and in base64, `scale` of them for one of the screen. `"hidden":true` and no picture when the client shows none. `number` changes with the cursor: give the last one and the reply is `{"ok":true,"number":7,"same":true}` until it does
//! ping                      answer at once and touch nothing, reply `{"ok":true,"pong":true}`: for testing that the connection works and how long a round trip takes. On a `pointer-stream` it is answered after every move sent before it, like `cursor-position`, and it does not queue a redraw
//! pointer-stream             keep the connection open and send many requests on it, one per line, for a remote mouse. The reply is one line, `{"ok":true,"stream":"pointer"}`, then `move-cursor` and `move-cursor-rel` get no reply when they work (an error still does), every other request is answered as usual, in order, so `cursor-position` on the stream is also a barrier: its answer comes after every move sent before it. `move-cursor-rel` lines that arrive together are added up and applied as one move, any other request (`click`, `scroll`, `move-cursor`...) is run in order after the moves before it. `watch` and `pointer-stream` are errors inside the stream. Closing the connection ends it
//! dpms [on|off|toggle|get] [MONITOR]  switch monitors off and on (their power, as `wlopm` does): one monitor (an output name as `outputs` lists it), every monitor without MONITOR. `toggle` switches everything off when any monitor of the choice is on, else on. `get` (also without arguments) only reads. Reply `{"ok":true,"outputs":[{"name":"DP-1","powered":false}],"failed":[]}`, `failed` names the monitors that could not be switched (it is an error when none could: jff does not drive the monitor directly, another VT is in front or it has no DPMS property). A monitor `dpms off` switched off comes back on with the next key press, button, scroll, pointer motion or touch (not within half a second of the command, so the release of the key bound to it does not wake it), or with `dpms on`. A monitor a client switched off over wlr-output-power-management is left to that client
//! cursor-size [get|set N|up [N]|down [N]|reset]  the mouse cursor's size: read it, set it to N px (1 to 512), move it by N px (4 without N, kept within 1 to 512) or put the config file's back, reply `{"ok":true,"size":32,"theme":"default","overridden":true}`. A size set this way lasts until `reload-config` or `cursor-size reset`. It applies at once to the cursor jff draws (every client that uses the themed cursor or `wp_cursor_shape`), a program that loads its own cursor theme keeps its size until it is started again, as with a changed `cursor { size }`
//! click left|right|middle    press and release that button where the pointer is
//! scroll up|down|left|right [N]  turn the mouse wheel N notches (1 without N, 1 to 100) where the pointer is, reply `{"ok":true,"direction":"down","clicks":3,"x":960,"y":540}`. It takes the path of a real wheel: the window under the pointer gets it as a wheel scroll (`wl_pointer.axis_value120`), and the zoom, the overview and a tab strip handle it as they handle a physical wheel
//! type-key KEY               press and release a key (`a`, `A`, `Return`, `F5`, `ctrl+c`, `ctrl+shift+t`)
//! type-key-only KEY [N]      `type-key`, N times (1 without N, 1 to 1000), without the modifiers the user holds, for a program that types something while its own shortcut is still down (Ctrl+V for Ctrl+Alt+V). They count again afterwards. A KEY that is held down itself is an error
//! hold-key KEY [MS]          press a key and hold it: for MS milliseconds (1 to 60000) and then release it, or without MS until `release-key`. A key pressed on the real keyboard lets go of the keys held without MS (it is still delivered), so a forgotten hold cannot leave the keyboard stuck. `hold-key ctrl` then `type-key c` types Ctrl+C: a key held that way is not pressed or let go of again. Reply `{"ok":true,"key":"ctrl","ms":null}`. A KEY already held without MS is an error
//! release-key [KEY]          let go of a key `hold-key` holds without MS, written as it was held (`ctrl+c`), every one held without a KEY, reply `{"ok":true,"released":["ctrl"]}` (`[]` when nothing was held, so it is safe to run again)
//! click-hold left|right|middle [MS]  press that button where the pointer is and hold it: for MS milliseconds (1 to 60000) and then release it, or without MS until `click-release` or until a button is pressed on the real mouse (the press is still delivered). The reply comes at once, `{"ok":true,"button":"left","ms":500,"x":960,"y":540}` (`"ms":null` without MS), so `move-cursor` (or `scroll`) in between is a drag, and the release is where the pointer is then. The press and the release take the path of a real button, like `click`. A button already held by `click-hold` is an error
//! click-release [left|right|middle]  let go of a button `click-hold` holds, every one held without a button, and cancel its timer, reply `{"ok":true,"released":["left"]}` (`[]` when nothing was held, so it is safe to run again)
//! show-desktop               minimize every shown window on the monitor in use, again brings those windows back
//! toggle-overview            open the window overview, or close it when it is open
//! toggle-on-screen-keyboard  show the `on-screen-keyboard` of the config, or hide it, reply `{"ok":true,"shown":true}`. Shown this way it stays until it is hidden this way
//! layer-all hide             hide every mapped layer-shell surface but the wallpaper (panels, bars, launchers, notifications) and give the room their exclusive zones held to the windows, as if the panels were not there. The clients are not told: their surfaces stay alive and keep their state, they are only not drawn, take no pointer or keys and get no frame callbacks. Menus they had open are closed. A layer that was not mapped, or was hidden already, is left alone, so a second `hide` only takes what mapped since. Refused while the session is locked. Reply `{"ok":true,"changed":3,"layers":[LAYER,...]}` (`changed` is how many were hidden now, `layers` is what `layer-all get` gives)
//! layer-all unhide           map the layers `layer-all hide` hid again, in the order they went, and take their room back from the windows. Only those: layers not hidden by `layer-all hide` are not touched. Reply like `hide`, `changed` is how many came back
//! layer-all get              read only: every layer-shell surface with its `hidden` flag, the same `layers` as `status`, reply `{"ok":true,"layers":[LAYER,...]}`
//! stats                      what happened to the focused window on its way to the screen, as
//!                            JSON (client, shown and display frame rates, what the frames cost
//!                            jff against the refresh interval, sync, commit-to-screen latency
//!                            and drift from the predicted vblank, how long the app took to start,
//!                            the buffer's format and
//!                            modifier, whether the client uses fifo, commit timing or explicit
//!                            sync, VRR, HDR,
//!                            direct scanout and why not). Starts counting for 10 seconds after
//!                            each request without drawing anything, so the first reply can have
//!                            `"stats":null`
//! hwga [on|off|reset|last]   how often the main steps of jff run and how long they take on the CPU. `on` starts counting from zero, `off` stops and keeps the numbers, `reset` counts from zero again, reply `{"ok":true,"on":true}`. Alone it reads them, a table in a terminal: `{"ok":true,"on":true,"seconds":60,"frame_us":6060.6,"zones":[{"name":"render_crtc","calls":9000,"total_us":1.0,"self_us":1.0,"p50_us":1.0,"p95_us":1.0,"max_us":1.0,"slow":0},...],"slowest":[{"at":"12:00:00","total_us":1.0,"zones":[{"name":"blur","self_us":1.0},...]},...]}`. `slowest` are the passes of the main loop that took the longest, half a frame or more, and what took the time in them, each such pass is logged as well. `self` is without the zones inside, `slow` counts the calls longer than a frame of the fastest monitor. Zones named `gpu: …` are times of the GPU, `delay: …` go from an input event to jff or to the screen. More fields: `"monitors":[{"name":"DP-1","refresh_us":6060.6,"frames":100,"late":1,"missed":1,"worst_us":6060.6,"repeated":0,"replaced":0}]` (a frame is late when it came on screen half a refresh or more after it was due, `missed` counts the refreshes without it, `repeated` the frames with nothing new of the window in use while it keeps drawing, `replaced` its frames that a newer one took the place of before they were shown), `"late":[{"at":"12:00:00","what":"..."}]` (the last ones and the pass that held them up), `"apps":[{"name":"kitty","commits":10,"total_us":1.0,"copied_bytes":0}]` (`copied_bytes`: pictures in shared memory, which go to the GPU by a copy). `last` gives the last 10 seconds instead, the passes from 1 ms and the late frames: `{"ok":true,"on":true,"last":[{"ago_ms":12.5,"what":"..."}]}`. `JFF_HWGA=1` has it on from the start
//! toggle-stats               show or hide the stats overlay (the `toggle-stats` action). While it is shown it is also in screenshots and recordings of its monitor or window
//! toggle-damage-view         point out the parts of the screen that are drawn again, or stop it (the `toggle-damage-view` action), reply `{"ok":true,"shown":true}`. The marks are also in screenshots and recordings of a monitor
//! zoom [PERCENT|reset]       the screen magnifier (`zoom { … }` in the config): `zoom 10` zooms in by 10 percent (the zoom is 10 percent bigger than it is now), `zoom -10` zooms out by 10 percent (exactly undoing a `zoom 10`), `zoom reset` back to the screen as it is, `zoom` alone only reads it. PERCENT is a whole number from 1 to 10000 with an optional sign and `%`. Stops at `zoom { max }` and at no zoom. Reply `{"ok":true,"zoom":120,"max":2000}`: the zoom it is going to, in percent (100 is no zoom, the animation may still be running)
//! quit                       quit jff (the `quit` action), reply `{"ok":true}` before it goes
//! restart                    start jff again, the installed one after an update: apps with `keep-alive` stay open and `restore-apps` brings the others back, reply `{"ok":true}` before it goes. An error while the session is locked, and in a jff that is not on a monitor
//! brightness [get|up [N]|down [N]|set N] [MONITOR]  the built-in panel's backlight: read it, move it by N percent (5 without N) or set it to N percent (1 to 100), reply `{"ok":true,"device":"intel_backlight","percent":50,"level":480,"max":960}`. Without a panel backlight the monitor named by MONITOR (an output name as `outputs` lists it, the one under the pointer when left out) is set over DDC/CI (`ddcutil`) and the reply is at once `{"ok":true,"backend":"ddc","output":"card1-DP-1","pending":true}`, with `"last_percent":50` once the monitor has answered before. No toast shows the new level, only the reason when it fails
//! status                     windows and workspace state in one reply (for panels)
//! outputs                    every monitor: area, scanout, adaptive sync, colors and HDR
//! output on|off|toggle MONITOR  take a monitor out of jff or bring it back: `off` is `output "NAME" { off }` of the config at runtime, the monitor goes dark and leaves the layout, its windows move to the others, and only `output on` lights it again (`dpms off` only powers a panel down and keeps its place, any input wakes it). MONITOR is an output name as `outputs` lists it, or a connected monitor that is off. It lasts until `reload-config`, which puts the config file's `off` back. Switching off the only lit monitor is refused. Reply `{"ok":true,"name":"DP-1","enabled":false}`. Only on a monitor jff drives directly
//! output create [WxH] [fps=N] [hdr[=PEAK]]  make a virtual monitor (a transient output, 1920x1080 without a size) that stays until `output remove`, reply `{"ok":true,"output":"TRANSIENT-0","width":1920,"height":1080,"fps":60,"hdr":false}`. `fps=N` (24 to 240) is its refresh rate, 60 without one. With `hdr` apps are told it is an HDR monitor of PEAK cd/m² (1000 without one), for `output-stream` with `hdr=on`. `"hdr":false` in the reply: this GPU cannot draw it
//! output remove NAME         remove a virtual monitor `output create` made, its windows move to the other monitors
//! open-on MONITOR NAME=VALUE  the windows of every program with that in its environment open on MONITOR, until the monitor is gone or `open-on MONITOR off`, reply `{"ok":true}`. It comes before the window rules. Start a program with a mark of its own (`MARK=1 game`) and what it starts opens there too, X11 apps as well. With `seat=NAME` after it they are also on that seat (see `run-on-seat`): Wayland programs by themselves, X11 ones that were started with `run-on-seat auto`
//! output-scale MONITOR [SCALE]  the scale of a monitor (0.25 to 10): read it, or set it, reply `{"ok":true,"output":"DP-1","scale":1.5}`. Only the picture is drawn again at the new scale: the monitor is not lit again (no blink, nothing leaves it) and windows and panels are fitted to the new size. It is the `scale` of `output "NAME" { }` at runtime, so it lasts until the config is reloaded (put it in the config to keep it)
//! theme                      the colours of the `theme` block of the config, for programs that draw like jff
//! hotkeys                    the global hotkeys clients bound (xx-hotkey-v1): who, which trigger, whether it is held
//! keyboard-layouts           the layouts of the keyboard's keymap and the one in use
//! switch-layout next|prev|N|CODE  make another layout the one in use (N counts from 1, CODE is `us`, `br`, ...)
//! key-popup-pick N        the shell's click on cell N (from 0) of the open accent, emoji or suggestion popup
//! key-popup-dismiss       the shell closes the open accent, emoji or suggestion popup, or the list of `pick-list`
//! pick-list JSON          show a list at the text cursor and insert the entry the user picks:
//!                         `{"items":[{"name":"what the list shows","text":"what is inserted"},...],"hold":true}`,
//!                         1 to 50 items. The marked entry shows in the text field while the user looks for the
//!                         right one. With `hold`, letting go of Ctrl, Alt and Super picks it, for a program whose
//!                         shortcut has them, without it Enter does. The arrows, Tab, 1 to 9 and a click work too,
//!                         Escape closes the list. The `list-picked` event tells the end. An entry without a `text`
//!                         (or with more than 4000 bytes) is only reported. No items: only get ready, so that text
//!                         fields know in time that jff can put text in them
//! pick-list-step [N]      mark the entry N further on in the open list (1 without N, -1 is back), round at the ends
//! hdr on|off|toggle [MONITOR]    turn HDR on a monitor on or off
//! sdr-white [+|-]NITS [MONITOR]  SDR white on an HDR monitor, in cd/m²
//! hdr-set MONITOR KEY VALUE...   change one HDR setting of a monitor (see below)
//! hdr-get MONITOR            HDR settings in use, and the ones changed while jff runs
//! hdr-reset MONITOR          HDR settings of a monitor back to the config file's
//! screenshot-area            freeze the monitor under the pointer and pick a rectangle to save
//! screenshot-fullscreen      save a picture of the monitor under the pointer
//! screenshot-window [ID]     save a picture of a window (the one the user works in without an ID)
//! window-thumbnail ID [MAXW MAXH [own] [raw]]  PNG of a window that fits MAXW x MAXH (default 320 x 200),
//!                            a window in a container gives the whole container's picture (with its
//!                            tabs), unless the word `own` follows the size: then it is the window
//!                            alone at $XDG_RUNTIME_DIR/jff-wm/thumbs/thumb-ID.png, for panel previews,
//!                            reply {"ok":true,"path":...,"width":...,"height":...,"format":"png"}.
//!                            With `raw` the file is thumb-ID.rgba and `format` is `rgba`: the bare
//!                            pixels (premultiplied RGBA, width * 4 bytes a row), which is much less
//!                            work for a preview that is asked for many times a second
//! window-stream ID|focused [fps=N] [bitrate=KBPS] [qp=N] [max=WxH] [codec=auto|vaapi|x264] [video=FORMAT,...] [hdr=on|off] [format=framed|raw] [ws=[HOST:]PORT] [token=auto|none|SECRET] [detach]
//!                            stream a window as H.264 Annex-B Access Units (SPS/PPS + IDR on keyframes,
//!                            zero B-frames) using GPU VAAPI dmabuf encoding when available (with CPU
//!                            libx264 fallback). `video=av1,hevc,h264` names what the client can decode,
//!                            the best first: it gets the first of them the GPU can encode (H.265 with
//!                            VPS/SPS/PPS on keyframes, AV1 as OBUs with its sequence header), H.264 is
//!                            also there without one, and the reply says which in `video`.
//!                            `hdr=on`: the client can show HDR, so what is on an HDR monitor comes as
//!                            10-bit PQ in BT.2020 when the GPU can encode that in H.265 or AV1, and
//!                            the reply has `"hdr":true`. Such a stream ends when the monitor leaves HDR.
//!                            Without `ws=`, replies with one JSON line and then
//!                            switches the IPC connection to a binary stream (`format=framed` prefixes
//!                            each AU with 20 bytes: `[u32 BE len][u32 BE flags][u16 BE w][u16 BE h][u64 BE pts_us]`,
//!                            `format=raw` writes raw Annex-B bytes). An `idr` line from the client
//!                            asks for a keyframe, `bitrate KBPS` changes the bitrate from the next
//!                            frame on (when the reply has `"live_bitrate":true`). With `ws=`, starts an RFC 6455
//!                            Binary WebSocket server sending one H.264 AU per binary frame and keeps
//!                            the connection open until closed (or exits immediately with `detach`).
//!                            A bare `ws=PORT` listens on 127.0.0.1 only. Every `ws=` stream needs a
//!                            token: `token=auto` (the default) makes a random one, or give your own,
//!                            16-128 chars from A-Z a-z 0-9 - . _ ~ (it shows up in `ps`, so prefer
//!                            `auto`). The reply carries `token` and a `url` that already holds it
//!                            (`ws://HOST:PORT/?token=...`), clients may instead send
//!                            `Authorization: Bearer TOKEN`. `token=none` turns the check off, for a
//!                            loopback address only (any local user or app with network access could
//!                            then watch). Requests with an `Origin` header (browser pages) are always
//!                            refused, at most 4 clients stream at once, and a peer that presents 5
//!                            wrong tokens within a minute gets `429` for the rest of it. The stream is
//!                            plain `ws://`, there is no TLS: off loopback, the video and the token
//!                            cross the network unencrypted (jff logs a warning), so go through an SSH
//!                            tunnel (`ssh -L`) or a VPN
//! output-stream MONITOR [cursor=on|off] [...]  the same for a whole monitor, also a virtual one from
//!                            `output create`: every window on it, menus and panels included, and
//!                            the pointer unless `cursor=off`. Takes the parameters of
//!                            `window-stream`, the reply has `"output":"NAME"` in place of `id`
//! window-streams             list active `window-stream` and `output-stream` sessions as JSON
//! window-stream-stop [ID|all]  stop one of them (by stream id or window id), or all
//! phone-cast [fullscreen] [title=TEXT]  show the phone's screen as a window (app id `jff.phone-cast`).
//!                            Replies with one JSON line, then the connection is a binary stream the
//!                            other way round: the sender writes frames `[u32 BE len][u32 BE flags]
//!                            [u16 BE w][u16 BE h][u64 BE pts_us]` + one H.264 Annex-B access unit
//!                            (flag 1 = keyframe, 2 = end, every keyframe starts with SPS + PPS) and
//!                            reads `idr` lines ("send a keyframe"). One cast at a time. jff closes
//!                            the connection when the window is closed or the cast fails. Needs
//!                            FFmpeg at build time. `title=` takes the rest of the line
//! phone-casts                list the running phone cast (peer, size, fps, decoder) as JSON
//! phone-cast-stop [ID|all]   end the phone cast
//! clipboard-history          the copies jff keeps of the clipboard, newest first (see `clipboard { history N }`)
//! clipboard-select ID        make one of them the clipboard again, it moves to the front
//! clipboard-clear            forget every copy (and empty the clipboard when jff is the one holding it)
//! spawn-sh LINE              run LINE through `sh -c` (for panels and scripts)
//! nested-x WxH [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [fps=1-1000] [seat=NAME] [client] -- PROG [ARG...]
//!                            run PROG on an Xwayland of its own whose only mode is WxH
//! run-on-seat NAME [--] PROG [ARG...]
//!                            run PROG with a pointer and keyboard focus of its own, the seat NAME (player1 to
//!                            player8): the PC's mouse and keyboard do not reach it, `seat` does. X11 programs
//!                            have an X server of that seat. `run-on-seat NAME nested-x WxH [...] -- PROG` as well
//! run-on-seat auto [--] PROG [ARG...]
//!                            run PROG on the seat an `open-on` has for it, or as usual when there is none, for a
//!                            Steam launch option: `jff msg run-on-seat auto %command%`. Only as `jff msg`
//! seat NAME x11              the `DISPLAY` of its X server, started when there is none: `{"ok":true,"seat":"player1","display":":3"}`
//! seat auto PID              the seat an `open-on` or JFF_SEAT has for a process: `{"ok":true,"seat":null}`
//! seat NAME                  where the pointer of a seat is, and the window it has
//! seat NAME move X Y | move-rel DX DY | click|press|release BUTTON | scroll DIRECTION [N] | type-key|hold-key|release-key KEY
//!                            use its mouse and keyboard. `code:N` in place of a KEY or BUTTON is one by its evdev code, whatever the layout says
//! seat NAME cursor-image [NUMBER]
//!                            its cursor, as `cursor-image` gives that of the PC
//! spawn PROG [ARG...]        run PROG (whitespace-split, no quoting)
//! watch [GROUP...]           keep the connection open and stream events (see below)
//! ```
//!
//! `spawn` starts programs in jff's environment: `WAYLAND_DISPLAY`, `DISPLAY` (from
//! xwayland-satellite if it's running), `JFF_SOCKET`, `XCURSOR_THEME`, etc. The child is
//! detached and not waited for, the reply only says it started. Intended for a panel or script
//! running as the same user, which the socket's `0600` permissions already restrict it to.
//!
//! `jff msg` prints a reply as it came, one line, when its output is a pipe or a file, so
//! `jff msg windows | jq` and scripts get one JSON object per line. On a terminal it indents the
//! JSON for reading, and so does each event of `watch` (with an empty line after it).
//! `jff msg --pretty COMMAND` indents in any case, `jff msg --compact COMMAND` never does, the
//! flag comes before the command. The socket itself always speaks one line.
//!
//! Replies look like `{"ok":true,"window":{...}}`, `{"ok":true,"windows":[...]}`, or
//! `{"ok":false,"error":"..."}`. Workspace commands reply
//! `{"ok":true,"workspace":2,"count":9}` (the shown workspace, from 1). `status` replies
//! `{"ok":true,"windows":[...],"workspace":2,"count":9}`. `TARGET` of the three monitor commands is `left`,
//! `right`, `up`, `down` (the monitor that lies that way from the one in use, from the window's
//! for `move-to-monitor`), `next`, `prev` (left to right, then top to bottom, wrapping) or the
//! name of a monitor as `outputs` lists it. `focus-monitor` replies `{"ok":true,"output":"DP-2"}`,
//! `move-to-monitor` `{"ok":true,"output":"DP-2","window":{...}}` (the window is on the workspace that
//! monitor shows), `move-workspace-to-monitor`
//! `{"ok":true,"output":"DP-2","workspace":2,"count":9}` with the workspace now shown there. A target
//! that is not there (the edge of the desktop, a name that is not connected) is an error reply.
//! A window is
//! `{"id":1,"app_id":"foot","title":"~","x":40,"y":40,"width":800,"height":600,
//!   "maximized":false,"fullscreen":false,"focused":true,"urgent":false,"output":"DP-1",
//!   "workspace":1,"pid":4242,"container":null,"tag":null,"icon":null,
//!   "pointer_locked":false,"seat":null}`. `seat` is the seat of a player it is on (`run-on-seat`).
//! `pointer_locked` is true while the window holds the pointer in place
//! and is told how the mouse moves (a game that turns its camera with it).
//! `id` is assigned when the window appears and never reused while jff runs. `urgent` is true
//! while the window asked for attention (an xdg-activation token without input, a terminal's
//! bell or a finished download) and hasn't had the keyboard since, the `urgent` event tells when it
//! changes. `pid` is the
//! process id of the client that owns the window (null when unknown), an X11 window reports
//! xwayland-satellite's pid. `container` is `{"id":1,"name":"Terminals"}` for a window that is a
//! member of a tiling container (`name` is null for a container without one), null for any
//! other window. `tag` is the tag that `window-rule { match tag=".." }` sees: the one given with the
//! `tag` command or a rule's `tag` line, else the one the app set itself with xdg-toplevel-tag, null
//! when there is none, the `tag` event tells when it changes. It is in `windows`, `focused`, `window-info`, `status` and the `watch` snapshot.
//!
//! `scratchpad` is true for a window that belongs to the scratchpad, whether it is shown or away,
//! and `hidden` for a window that is out of sight on purpose: minimized, or away in the scratchpad.
//! So `scratchpad && hidden` is an away scratchpad window, `scratchpad && !hidden` one that is
//! shown, and `hidden && !scratchpad` a minimized one (`minimized` is that last case, and still
//! has its own event). The `scratchpad` and `hidden` events tell when they change. They are in the
//! same places as the rest of a window. `move-to-scratchpad` puts a window away into the
//! scratchpad, `scratchpad ID` brings that window to the monitor in use when it is away and puts
//! it away when it is shown, `scratchpad` alone does what the bind does (the one away longest
//! comes, or the focused scratchpad window goes). Both reply `{"ok":true,"window":{...}}`, except
//! `scratchpad` alone, `{"ok":true}`. A window that is not in the scratchpad, an empty scratchpad
//! and a window that cannot be hidden (it is hidden already, or a fullscreen member of a
//! container) are error replies. Sending a window to another workspace takes it out of the
//! scratchpad.
//!
//! `frozen` is true while the app behind a window is frozen (`toggle-freeze`): it runs no code, so
//! the window does not redraw or answer and gets no pointer input, and every window of the app
//! is frozen, not only the one `toggle-freeze` was used on. The `frozen` event tells when it
//! changes, and `frozen` is in the same places as the rest of a window. With `minimize-on-freeze`
//! in the config `toggle-freeze` minimizes the window first, so a frozen window is `frozen &&
//! minimized`. `unminimize`, `focus`, a taskbar click or an activation request on a frozen
//! window thaw it first, so does `maximize`, and `toggle-freeze` alone thaws it and leaves it
//! minimized.
//!
//! `icon` of a window is what the app set with xdg-toplevel-icon, `{"name":"org.example.App",
//! "path":"/usr/share/icons/.../app.png"}`, null when it set none. `name` is the theme name it gave
//! (null for pictures only) and `path` a file a bar can load: the theme's own file when the name can
//! be found, else a PNG of the largest picture the app set, which jff wrote to
//! `$XDG_RUNTIME_DIR/jff-wm/icons` (null when it cannot be written). The `icon` event tells when it
//! changes. It is in the same places as the rest of a window.
//!
//! `containers` replies `{"ok":true,"workspace":2,"containers":[CONTAINER,...]}`, the
//! containers on the shown workspace, oldest first. A container is
//! `{"id":1,"name":null,"workspace":2,"output":"DP-1","x":0,"y":0,"width":1920,"height":1080,
//!   "windows":[3,4],"focused":4,"maximized":null}`: `windows` are the window ids of its windows in tree
//! order, `focused` the one that has the focus inside it, `maximized` the one that fills it
//! (null when none does), and `x`, `y`, `width` and `height` the rectangle it is laid out in
//! (all null before it has been laid out).
//!
//! `layout-save` replies `{"ok":true,"name":"Dev","layout":"h0.7(_,@browser)","slots":[null,"browser"]}`, `layout-apply` replies `{"ok":true,"name":"Dev","slots":2,"empty":0,"extra":0}`, `layout-list` replies `{"ok":true,"layouts":[{"name":..,"layout":..,"slots":[..]}]}`, a tagged window goes to the slot with its tag, layouts are in `$XDG_STATE_HOME/jff-wm/container-layouts`.
//!
//! `clipboard-history` replies `{"ok":true,"enabled":true,"limit":10,"entries":[{"id":3,"time":1767225600,"size":42,"mimes":["text/plain,charset=utf-8"],"preview":"the text, on one line","current":true}]}`.
//! `id` is what `clipboard-select` takes, `time` is unix seconds, `size` bytes over all the mime types, `preview` the start of the text (`[image/png 12.3 KiB]` for anything else), `current` is true for the newest copy.
//! `preview` is optional (`clipboard { preview "full" | "mask" | "off" }`): it is left out with `off`, which is the default while `history` is 1, and with `mask`, the default for a longer history, a text that looks like a password or a token has `"preview":"••••••••"` and `"sensitive":"likely"` (only then is `sensitive` there). `clipboard-select` takes the id of a masked entry as any other.
//! The history lives in memory only. A copy that the password manager marks with the `x-kde-passwordManagerHint` mime type is not kept (not every app sets it).
//! `clipboard-select` and `clipboard-clear` reply `{"ok":true}`, `clipboard-select` with an id that is not there is an error reply.
//!
//! `outputs` replies `{"ok":true,"outputs":[OUTPUT,...]}`, each OUTPUT what `watch` describes
//! below (`name`, `x`, `y`, `width`, `height`, `workspace`, `scanout`, `adaptive_sync`, `powered`, `idle_held`, `color`, `hdr`), as it is
//! now, plus `focused`: true on the monitor the user is working on (the one the pointer is on), false on the others, and only here, not in `watch` or the snapshot. A script that wants one answer gets it here, a panel that wants to follow the changes
//! uses `watch outputs`.
//!
//! `theme` replies `{"ok":true,"theme":{"mode":"dark","dark":{COLORS},"light":{COLORS}}}`, COLORS
//! being every colour of the `theme` block as `"#rrggbb"` (`base`, `surface`, `raised`, `border`,
//! `text`, `text-dim`, `accent`, `on-accent`, `success`, `warning`, `error`), with the built-in one
//! where the config names none. Ask again after a `config-reload` event.
//!
//! `hotkeys` replies `{"ok":true,"enabled":true,"hotkeys":[HOTKEY,...]}`, `enabled` being whether
//! `global-hotkeys` is on (off: the list is empty), the HOTKEYs in the order they were bound, which
//! is the order that decides a clash (first come, first served). Each is
//! `{"app_id":"org.mumble.Mumble","description":"Push to talk","trigger":"Ctrl+F13","kind":"key",
//!   "code":65482,"modifiers":["ctrl"],"tap":false,"seat":null,"held":false}`: `app_id` is what the
//! client claims (null when it gave none, a client can say anything), `trigger` the key or button as
//! a binding writes it (`Super+Shift+b`, `BTN_SIDE`), `kind` `key` or `button`, `code` the keysym
//! number or the button code, `modifiers` the ones that must be held (lowercase), `tap` a lone
//! modifier that fires on release, `seat` the seat name it is limited to (null: all), and `held`
//! whether its key or button is down now (a tap never is).
//!
//! `keyboard-layouts` replies `{"ok":true,"active":2,"layouts":[LAYOUT,...]}` with the layouts of the
//! keymap on the seat in keymap order and `active`, the `index` of the one in use (null when the seat has no
//! keyboard). A LAYOUT is `{"index":2,"name":"Portuguese (Brazil)","code":"br","variant":"abnt2"}`:
//! `index` counts from 1, `name` is what xkb calls the layout, `code` and `variant` the entries of
//! the config's `keyboard { layout }` and `{ variant }` it was built from (`variant` is null for the
//! default one). Both are null when jff can't tell which entry belongs to a layout: a client
//! (a virtual keyboard) set its own keymap, or the config lists fewer entries than the keymap has
//! layouts. `switch-layout` makes another layout the one in use, as the xkb group switch keys
//! do, and replies like `keyboard-layouts` does, after the switch. `next` and `prev` wrap around,
//! `N` is an `index`, `CODE` a `code` (any case). A layout that is not there is an error reply.
//! The `keyboard-layout` event tells a bar when the layout in use changes, by any means.
//!
//! Watching: `watch [GROUP...]`
//!
//! `jff msg watch` is for panels. The connection stays open, and jff writes one JSON object per
//! line, an event, every time something a panel cares about changes. Nothing is sent when
//! nothing changed. Every line is UTF-8, ends with `\n`, and has an `"event"` string. Clients
//! ignore events and members they don't know, more may be added. The client must keep its side
//! open: closing it (EOF) ends the watch, and anything sent after the `watch` line is ignored.
//!
//! The first line is always a `snapshot` of the whole state, so a client never has to call
//! `status` too. Cut up for readability:
//!
//! ```text
//! {"event":"snapshot",
//!  "windows":[VIEW,...],                     every window, topmost first (a window is described above)
//!  "workspace":2,"count":9,                the shown workspace (from 1) and how many there are
//!  "focused":3,                            id of the window that has the keyboard, or null
//!  "outputs":[{"name":"DP-1","x":0,"y":0,"width":1920,"height":1080,"scanout":false,
//!              "adaptive_sync":false,"powered":true,"idle_held":false,"color":COLOR,"hdr":HDR},...],
//!  "overview":false,"overview_output":null,   overview is open, and on which monitor (null while closed)
//!  "screenshot":false,                   screenshot selection is open
//!  "locked":false,                         the session is locked
//!  "popups":[POPUP,...],                   mapped menus and popovers
//!  "layers":[LAYER,...],                   mapped panels, bars, launchers, wallpapers, and the ones `layer-all hide` put aside (`hidden` true)
//!  "dbus_annotations":[ANNOTATION,...],    DBus objects apps tied to a window or to themselves (xdg-dbus-annotation, KDE appmenu, gtk_shell1)
//!  "keyboard":{"active":1,"layouts":[LAYOUT,...]}}    the keyboard layouts and the one in use (see `keyboard-layouts`)
//! ```
//!
//! Following events are written flat, `{"event":"title","id":5,"title":"..."}`, in an order a
//! client can apply: monitors added or changed, windows opened, changes on windows already there,
//! the shown workspace, focus, windows closed (after the `focus` that moved away from them),
//! monitors removed, overview, screenshot selection, lock, keyboard layout. Panels open before windows and close
//! after them, menus open after their window or panel and close before it.
//!
//! ```text
//! event            members                                   group
//! window-opened      all members of a window                     windows
//! window-closed      id                                        windows
//! title            id, title (string or null)                windows
//! app-id           id, app_id (string or null)               windows
//! tag              id, tag (string or null)                  windows
//! icon             id, icon (object or null)                 windows
//! geometry         id, x, y, width, height                   windows
//! drag             id, on                                    windows
//! maximized        id, on                                    windows
//! fullscreen       id, on                                    windows
//! window-workspace   id, workspace                             windows
//! window-container   id, container (see `container` above)     windows
//! scratchpad       id, on                                    windows
//! hidden           id, on                                    windows
//! frozen           id, on                                    windows
//! focus            id, previous (window ids, or null)          focus
//! workspace        workspace, count                          workspaces
//! output-added     name, x, y, width, height, workspace, scanout, adaptive_sync, powered, idle_held, color, hdr   outputs
//! output-changed   name, x, y, width, height, workspace, scanout, adaptive_sync, powered, idle_held, color, hdr   outputs
//! output-removed   name                                      outputs
//! overview         open, output (the monitor it opened or closed on)   modes
//! screenshot       open (the area selection)                 modes
//! lock             on                                        modes
//! config-reload    ok, error (the reason, or null)           modes
//! popup-opened     id, window, layer, x, y, width, height      popups
//! popup-closed     id                                        popups
//! layer-opened     id, namespace, layer, output, x, y,       layers
//!                  width, height, hidden
//! layer-closed     id                                        layers
//! dbus-annotation  id, window, pid, interface, service_name,   dbus-annotation
//!                  object_path
//! dbus-annotation-removed  id                                  dbus-annotation
//! click            button, x, y, target, + see below         clicks
//! keyboard-layout  active, layouts (see `keyboard-layouts`)  keyboard
//! key-popup-open   kind, caret, base, uppercase, query, columns, selected, items  keyboard
//! key-popup-update kind, base, uppercase, query, columns, selected, items         keyboard
//! key-popup-close  kind, reason (committed, dismissed, context)                   keyboard
//! list-picked      index (null: none), inserted (false: the text field takes no text from jff, the program that sent the list has to paste it)  keyboard
//! key-text-commit  kind, text, delete_before (bytes deleted before the cursor)    keyboard
//! ```
//!
//! A popup (menu, popover) belongs to a `window` or to a `layer` (the id of a panel), the other
//! one is null. Its `x`, `y` is its own top-left in the shared space, so a panel can tell where
//! the menu it opened ended up. `layer` is `background`, `bottom`, `top` or `overlay`. Popup and
//! layer ids are numbers of their own, never reused while jff runs.
//!
//! `click` is a mouse button press (`button` is the Linux code, 272 left, 273 right, 274 middle,
//! `x`, `y` the pointer in the shared space). `target` is `window` (with `id`, `app_id`, `title`),
//! `layer` (with `id`, `namespace`, `layer`, `output`, and `popup`, true when the press landed
//! on a menu of that panel) or null for the empty desktop. `namespace` is what
//! `blur { ignore-layer "…" }` matches. A popup also carries `layer_namespace`, the namespace
//! of the panel it belongs to.
//!
//! `workspace` is the workspace the monitor shows now, counting from 1. With `workspaces { per-output }`
//! every monitor has its own, so a bar on each monitor can follow `watch outputs` and show the right
//! one (the top-level `workspace` of the snapshot and of the `workspace` event is only that of the
//! monitor the pointer is on). Without `per-output` all monitors report the shared workspace, and
//! switching it is an `output-changed` event for each of them as well as a `workspace` event.
//!
//! `scanout` is true while the monitor's primary plane shows a client's buffer directly (direct
//! scanout, no copy), false while it shows a frame jff composited. It changes with an
//! `output-changed` event, so `jff msg watch outputs` shows direct scanout starting and stopping.
//!
//! `adaptive_sync` is true while the monitor runs with variable refresh rate, false while it
//! has a fixed refresh. With `adaptive-sync "fullscreen"` it turns on and off as a fullscreen
//! window covers the monitor, and each change is an `output-changed` event too.
//!
//! `powered` is false while the monitor is switched off (`jff msg dpms off`, `dpms-timeout`, or a
//! client of wlr-output-power-management), and `idle_held` is true while an idle inhibitor or the
//! focused fullscreen window keeps `dpms-timeout` from switching it off. Each change is an
//! `output-changed` event, so a panel can show a monitor going dark without polling `dpms`.
//!
//! `config-reload` follows every reload of the config file (the `Modes` group): `ok` is true when
//! the new config is in use, false with the reason in `error` when it was not.
//!
//! `color` is how jff takes the monitor's colors to be, and what `wp_color_management_v1`
//! clients are told about it. It changes with an `output-changed` event, for instance when
//! `reload-config` gives the monitor another `icc-profile`:
//!
//! ```text
//! "color":{"profile":"/home/me/.local/share/color/icc/DP-1.icc",   the config's icc-profile, or null
//!          "primaries":"display-p3",       srgb, display-p3, dci-p3, bt2020, adobe-rgb, pal, ntsc,
//!                                          or null for primaries that have no such name
//!          "transfer":"srgb",              srgb, gamma22, gamma28, or power:2.4
//!          "white":"d65",                  d65, d50, dci, or xy:0.3127,0.3290
//!          "gamut":"wide",                 wide, srgb, or unknown
//!          "icc_readable":true}
//! ```
//!
//! `primaries`, `transfer` and `white` come from the profile, and are sRGB's when the monitor has
//! none or jff can't read it, since that is what clients are told then. Primaries and white match
//! a name within a small tolerance (0.004 and 0.003 in xy): a profile's numbers are rounded and
//! adapted to D50 and back, so they are never exactly a standard's. `gamut` is `wide` when the
//! gamut is clearly (5%) larger than sRGB's, `srgb` otherwise, and `unknown` when jff has no
//! profile data for the panel to tell: no `icc-profile`, or one that can't be read. So a monitor
//! that is `srgb` here is one a profile says is sRGB, not just one nobody described.
//! `icc_readable` is true when the profile was found and read. It is false without a profile
//! too, `profile` being null tells that apart from a profile that is missing or broken.
//!
//! `hdr` is what the monitor is asked to do and what it really does, so a bar or a script can
//! show it without guessing. A change of any member is an `output-changed` event, `jff msg hdr`
//! and `jff msg sdr-white` included:
//!
//! ```text
//! "hdr":{"requested":true,         `hdr` is set (config, or `jff msg hdr on`)
//!        "active":true,            the monitor is really drawn and signalled as HDR
//!        "reason":null,            why it is requested and not active, a sentence (the EDID has
//!                                  no HDR static metadata block, the connector's max bpc is too
//!                                  low, the renderer has no 16-bit float target, ...), else null
//!        "eotf":"PQ",              PQ or HLG, null while not active
//!        "peak":1000,              cd/m² the frame is mapped to and the monitor is told
//!        "peak_source":"edid",     edid, hdr-peak, or assumed when neither gave a peak
//!        "sdr_white":203,          cd/m², always the configured one, also while HDR is off
//!        "bits":10,                bits per color the picture is carried and dithered at
//!        "night_light":false,      a night light tint is applied
//!        "content_light":{"max_cll":800,"max_fall":400},
//!                                  light levels of the window on the primary plane, null when
//!                                  none is there or it states none, either member may be null
//!        "scanout":{"active":false,"reason":"the surface is not PQ in BT.2020"}}
//! ```
//!
//! `scanout.active` is the monitor's `scanout`. `scanout.reason` says why an HDR monitor does not
//! scan a window out directly (no fullscreen window, something drawn over it, the buffer is not a
//! dmabuf, ...), and is null while it does and on a monitor that is not active. On a monitor
//! without HDR, and on winit (which simulates it), `eotf`, `peak`, `peak_source` and `bits` are
//! null or the simulation's, there is no night light, plane or `content_light`.
//!
//! `hdr`, `sdr-white`, `hdr-set` and `hdr-reset` change a monitor's config entry while jff runs,
//! on a monitor jff drives directly, and reply `{"ok":true,"output":"DP-1","hdr":true,
//! "active":true,"sdr_white":203}` (what is asked for, what the monitor does, SDR white). The
//! change lasts until `reload-config`, and the `outputs` and `watch` `hdr` object follows it.
//! `hdr-set MONITOR KEY VALUE` takes `peak` (cd/m², 100 to 10000), `tone-map` (`knee` or
//! `bt2390`), `contrast` (0.5 to 2.0), `black-level` (cd/m², -5.0 to 5.0), `saturation` (0.0 to
//! 2.0), `white-balance` (the gain of red, green and blue, each 0.5 to 1.5: `1.0 0.95 0.9`) and
//! `gamut-map` (`clip` or `compress`), each also as in the config with `hdr-` in front. The value
//! `default` puts the default back, a value out of range is refused. `hdr-reset MONITOR` gives a
//! monitor the `hdr`, `sdr-white` and these settings the config file says (the defaults when the
//! file has no entry for it). It reads the file for that and applies nothing else of it, so
//! other runtime changes and the rest of the config stay as they are.
//!
//! `hdr-get MONITOR` replies with the settings in use and what differs from the config file:
//! `{"ok":true,"output":"DP-1","settings":{"hdr":true,"sdr_white":250,"sdr_transfer":null,
//! "peak":1000,"min_luminance":null,"tone_map":"bt2390","contrast":1.2,"black_level":null,
//! "saturation":null,"white_balance":[1.0,0.95,0.9],"gamut_map":null,"content_metadata":null},
//! "changed":["sdr_white","contrast"],"kdl":"sdr-white 250\nhdr-contrast 1.2"}`. `settings` has
//! every HDR setting of the monitor, also those `hdr-set` does not change (`sdr_transfer`,
//! `min_luminance` in cd/m², `content_metadata`). `null` in it is the default (the EDID's for
//! `peak` and `min_luminance`, on for `content_metadata`). `changed` names the settings that differ from the file, and `kdl` holds the lines for
//! the monitor's `output` block that give the file those values, one per change. A setting that
//! is at its default now but has a value in the file comes as `// remove hdr-contrast`. When the
//! file cannot be read, `changed` and `kdl` are null and `settings` is still there. It is a
//! request, not part of `outputs` and `watch`.
//!
//! `drag` says the user started (`on` true) or stopped (`on` false) moving a window by its
//! titlebar, or carrying its thumbnail in the overview (after the pointer moved far enough to
//! be a drag, not a click). In the overview the window itself doesn't move until it's dropped
//! on another monitor, so there may be no `geometry` between the two. Otherwise the `geometry`
//! events in between are the movement, so a panel can tell a drag from a window that moved by
//! itself. It comes before the first `geometry` of the drag and
//! after the last one. A press and release inside one event-loop iteration makes no event.
//!
//! `geometry` is one move or resize event, however many of the four numbers changed, a window
//! gets at most one per event-loop iteration, so a drag is coalesced. `focus` follows the
//! keyboard, so it's `null` while a panel or launcher has the keyboard. The `focused` flag
//! inside a window object is only a value at the time of that object: use the `focus` events to
//! follow it.
//!
//! `watch` takes the groups to report (`windows`, `focus`, `workspaces`, `outputs`, `modes` for
//! overview, screenshot selection and lock, `popups`, `layers`, `clicks`, `dbus-annotation`,
//! `keyboard`).
//! `watch windows workspaces` sends
//! only those events and a snapshot with only matching members (`windows`, `workspace` and
//! `count`, `focused`, `outputs`, `overview` and `overview_output`, `screenshot` and `locked`, `popups`, `layers`,
//! `dbus_annotations`, `keyboard`).
//! No groups means all of them. An unknown group gets the usual
//! `{"ok":false,...}` reply and the connection closes.
//!
//! ANNOTATION (xdg-dbus-annotation-v1, `watch dbus-annotation`) is
//! `{"id":1,"window":3,"pid":4242,"interface":"com.canonical.dbusmenu",
//! "service_name":":1.42","object_path":"/MenuBar"}`. `window` is null for an annotation the app
//! made for itself, `service_name` and `object_path` are null until the app has sent an address.
//! A `dbus-annotation` event comes when an annotation appears and whenever its address changes,
//! `dbus-annotation-removed` when the app drops it, its window closes or the app exits.
//!
//! GTK windows (gtk_shell1) show up the same way, one annotation per address they gave, under the
//! interfaces `org.gtk.Menus:menubar`, `org.gtk.Menus:app-menu`, `org.gtk.Actions:window` and
//! `org.gtk.Actions:application`.
//!
//! jff never waits for a watcher: one that doesn't read fast enough (256 KiB of unsent events)
//! is disconnected, and can just connect again to get a fresh snapshot.

use super::events::Group;
use crate::desk::Goto;
use crate::input::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::primitives::layout::MonitorTarget;

// ---- requests ---------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maximize {
    On,
    Off,
    Toggle,
}

/// What `always-on-top`, `not-always-on-top` and `toggle-always-on-top` ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnTop {
    On,
    Off,
    Toggle,
}

/// What `sticky`, `unsticky` and `toggle-sticky` ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stick {
    On,
    Off,
    Toggle,
}

/// The directions `scroll` turns the wheel in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl ClickButton {
    /// The evdev code of the button.
    pub(super) fn code(self) -> u32 {
        match self {
            Self::Left => BTN_LEFT,
            Self::Right => BTN_RIGHT,
            Self::Middle => BTN_MIDDLE,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

impl ScrollDirection {
    pub fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// The most notches one `scroll` turns.
pub const MAX_SCROLL_CLICKS: u32 = 100;

/// The buttons `click` can press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickButton {
    Left,
    Right,
    Middle,
}

/// What `tag` and `untag` ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagOp {
    /// `tag`: say what the tag of the window is.
    Show,
    /// `tag NAME`: give it this one.
    Set(String),
    /// `untag`: take the user's tag away.
    Clear,
}

/// What `switch-layout` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutTarget {
    /// `next`: the layout after the one in use, the first one after the last.
    Next,
    /// `prev`: the layout before the one in use, the last one before the first.
    Prev,
    /// A layout number, counted from 1 as `keyboard-layouts` lists them.
    Number(usize),
    /// The `code` of a layout (`us`), matched without regard to case.
    Code(String),
}

impl LayoutTarget {
    /// Read the word after `switch-layout`: `next`, `prev`, a number from 1, or a layout code.
    pub fn parse(word: &str) -> Result<LayoutTarget, String> {
        match word {
            "next" => Ok(LayoutTarget::Next),
            "prev" => Ok(LayoutTarget::Prev),
            _ if word.bytes().all(|byte| byte.is_ascii_digit()) => word
                .parse::<usize>()
                .ok()
                .filter(|n| *n >= 1)
                .map(LayoutTarget::Number)
                .ok_or_else(|| format!("{word:?} is not a layout number (they count from 1)")),
            _ => Ok(LayoutTarget::Code(word.to_string())),
        }
    }
}

/// What `zoom` asks of the screen magnifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomCmd {
    /// Only read the zoom.
    Status,
    /// Back to the screen as it is.
    Reset,
    /// Zoom in (positive) or out (negative) by this many percent.
    ByPercent(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Windows,
    Status,
    /// `outputs`: every monitor, as `watch` describes them.
    Outputs,
    /// `hotkeys`: the global hotkeys clients have bound (xx-hotkey-v1).
    Hotkeys,
    /// `theme`: the colours other programs should draw with.
    Theme,
    /// `keyboard-layouts`: the layouts of the keymap and the one in use.
    KeyboardLayouts,
    /// `switch-layout next|prev|N|CODE`: make another layout the one in use.
    SwitchLayout(LayoutTarget),
    /// `key-popup-pick N`: the shell clicked cell N of the open accent or emoji popup.
    KeyPopupPick(usize),
    /// `key-popup-dismiss`: the shell closed the open popup.
    KeyPopupDismiss,
    /// `pick-list JSON`: a list at the text cursor.
    PickList(crate::primitives::list_picker::PickList),
    /// `pick-list-step [N]`: mark another entry of it.
    PickListStep(i32),
    Focused,
    Info(Option<u64>),
    Close(Option<u64>),
    /// `toggle-freeze [ID]`: freeze the process behind a window, or let it run again.
    ToggleFreeze(Option<u64>),
    Maximize(Option<u64>, Maximize),
    /// `minimize` (true) and `unminimize` (false): put a window out of sight, or bring one back.
    Minimize(Option<u64>, bool),
    /// `move-to-scratchpad [ID]`: put a window into the scratchpad, out of sight.
    MoveToScratchpad(Option<u64>),
    /// `scratchpad [ID]`: show an away scratchpad window, or put a shown one away.
    Scratchpad(Option<u64>),
    Fullscreen(Option<u64>, bool),
    /// `window-scale`: draw a window at a render size of its own while it is fullscreen
    /// (`Some`), or at the monitor's size again (`off`, `None`).
    /// The last field: the window also goes fullscreen (`fullscreen 1280x720 ...`).
    WindowScale(
        Option<u64>,
        Option<crate::primitives::view_scale::ViewScale>,
        bool,
    ),
    /// `window-fps`: hold a window's frame callbacks to a rate (`Some`), or let it run at the
    /// monitor's rate again (`off`, `None`).
    WindowFps(Option<u64>, Option<u32>),
    /// `always-on-top`, `not-always-on-top` and `toggle-always-on-top`: keep a window above the others, or not.
    AlwaysOnTop(Option<u64>, OnTop),
    /// `sticky`, `unsticky` and `toggle-sticky`: show a window on every workspace of its monitor, or not.
    Sticky(Option<u64>, Stick),
    Focus(u64),
    /// `focus-urgent`: focus the window that asked for attention last.
    FocusUrgent,
    Workspaces,
    /// `containers`: the tiling containers on the shown workspace.
    Containers,
    /// `move-to-container N [ID]`: the container and the window that joins it.
    MoveToContainer(u64, Option<u64>),
    /// `container-with OTHER [ID]`: the window to share a container with, and the one that does.
    ContainerWith(u64, Option<u64>),
    /// `leave-container [ID]`: take a window out of its container.
    LeaveContainer(Option<u64>),
    /// `tag [NAME [ID]]` and `untag [ID]`: what to do with the user's tag of a window.
    Tag(Option<u64>, TagOp),
    /// `layout-save NAME [ID]`: keep the layout of the window's container.
    LayoutSave(String, Option<u64>),
    /// `layout-apply NAME [ID]`: lay the window's container out as the saved layout says.
    LayoutApply(String, Option<u64>),
    /// `layout-list`: the saved layouts.
    LayoutList,
    /// `layout-delete NAME`: forget a saved layout.
    LayoutDelete(String),
    /// `clipboard-history`: the copies kept of the clipboard, newest first.
    ClipboardHistory,
    /// `clipboard-select ID`: make a kept copy the clipboard again.
    ClipboardSelect(u64),
    /// `clipboard-clear`: forget every kept copy.
    ClipboardClear,
    Workspace(Goto),
    /// Workspace number, counted from 1, as typed.
    MoveToWorkspace(Option<u64>, usize),
    /// `focus-monitor TARGET`: the pointer and the keyboard go to that monitor.
    FocusMonitor(MonitorTarget),
    /// `move-to-monitor TARGET [ID]`: send a window to that monitor.
    MoveToMonitor(Option<u64>, MonitorTarget),
    /// `move-workspace-to-monitor TARGET`: trade workspaces with that monitor.
    MoveWorkspaceToMonitor(MonitorTarget),
    /// `run-on-seat NAME PROG ARG...`: PROG on the seat of a player.
    RunOnSeat(String, Vec<String>),
    /// `seat NAME …`: the mouse and keyboard of a player.
    Seat(String, crate::input::player_seat::SeatOp),
    /// `spawn-sh LINE`: the command line, verbatim.
    SpawnShell(String),
    /// `spawn PROG ARG...`: split on whitespace, no shell, no quoting.
    Spawn(Vec<String>),
    /// `nested-x WxH [ASPECT] [FILTER] -- PROG ARG...`: PROG on an Xwayland of its own.
    NestedX(crate::feature::nested_x::NestedSpec),
    /// `screenshot-area`: start the rectangle selection (reply comes when it has started).
    ScreenshotArea,
    /// `screenshot-fullscreen`: monitor under the pointer.
    ScreenshotFullscreen,
    /// `screenshot-window [ID]`: a window, the one the user works in without an ID.
    ScreenshotWindow(Option<u64>),
    /// `window-thumbnail ID [MAXW MAXH [own] [raw]]`: a small picture of a window, in a file. For a window
    /// in a container it is a picture of the whole container, unless the third field (`own`) is set:
    /// then it is the window alone, so every member of a container (every tab of a tabbed one) has
    /// a picture of its own. The last field (`raw`) asks for bare pixels instead of a PNG.
    WindowThumbnail(u64, Option<(u32, u32)>, bool, bool),
    /// `window-stream ID|focused ...` or `output-stream MONITOR ...`: stream a window or a
    /// monitor as H.264 Access Units over IPC or WebSocket.
    WindowStream(crate::feature::window_stream::StreamOptions),
    /// `window-streams`: list active window streams.
    WindowStreams,
    /// `window-stream-stop [ID|all]`: stop one or all active window streams.
    WindowStreamStop(Option<u64>),
    /// `phone-cast [fullscreen] [title=TEXT]`: the connection becomes a binary stream from the
    /// phone, shown as a window.
    PhoneCast(crate::feature::phone_cast::CastOptions),
    /// `phone-casts`: list the running phone cast.
    PhoneCasts,
    /// `phone-cast-stop [ID|all]`: end the phone cast.
    PhoneCastStop(Option<u64>),
    /// `move-cursor X Y`: put the pointer there (clamped to the monitors).
    MoveCursor(i32, i32),
    /// `move-cursor-rel DX DY`: move the pointer by that many pixels from where it is now
    /// (clamped to the monitors).
    MoveCursorRel(i32, i32),
    /// `cursor-position`: where the pointer is now.
    CursorPosition,
    /// `cursor-image [NUMBER]`: the cursor as pixels, unless it is the one with that number.
    CursorImage(Option<u64>),
    /// `ping`: answer `pong`, change nothing (and draw nothing).
    Ping,
    /// `pointer-stream`: keep the connection and take one request per line from it, without a
    /// reply for a move that works (a remote mouse).
    PointerStream,
    /// `output on|off|toggle MONITOR`: take a monitor out of jff or bring it back until the config is reloaded.
    OutputEnable(OutputOp, String),
    /// `dpms [on|off|toggle|get] [MONITOR]`: switch monitors off and on, every monitor without a name.
    Dpms(DpmsOp, Option<String>),
    /// `cursor-size [get|set N|up [N]|down [N]|reset]`: read or change the cursor size until the config is reloaded.
    CursorSize(CursorSizeOp),
    /// `toggle-overview`: open the overview, or close it when it is open.
    ToggleOverview,
    /// `toggle-on-screen-keyboard`: show the on-screen keyboard, or hide it.
    ToggleOnScreenKeyboard,
    /// `show-desktop`: minimize every shown window, or bring those back when pressed again.
    ShowDesktop,
    /// `layer-all hide|unhide|get`: put every panel aside and give its room to the windows, bring
    /// them back, or list the layers.
    LayerAll(LayerAllOp),
    /// `hdr on|off|toggle [MONITOR]` and `sdr-white [+|-]NITS [MONITOR]`: change HDR on a monitor until the config is reloaded.
    Hdr(crate::primitives::hdr_output::HdrChange, Option<String>),
    /// `hdr-set MONITOR KEY VALUE...`: change one HDR setting of a monitor until the config is reloaded or `hdr-reset`.
    HdrSet(String, crate::feature::hdr_control::HdrSetting),
    /// `hdr-get MONITOR`: the HDR settings of a monitor, and which of them were changed while jff runs.
    HdrGet(String),
    /// `hdr-reset MONITOR`: the HDR settings of a monitor back to the config file's, without reloading the rest.
    HdrReset(String),
    /// `output create [WxH] [fps=N] [hdr[=PEAK]]`: make a transient output (a virtual monitor, for `wayvnc --output`
    /// and the like) that stays until `output remove`.
    OutputCreate(Option<(i32, i32)>, Option<u32>, Option<u32>),
    /// `output remove NAME`: end a transient output `output create` made.
    OutputRemove(String),
    /// `open-on MONITOR NAME=VALUE|off`: where the windows of the programs with that in their
    /// environment open.
    OpenOn(String, Option<String>),
    /// `open-on MONITOR NAME=VALUE seat=SEAT`: and on that seat.
    OpenOnSeat(String, String, String),
    /// `seat auto PID`: the seat for what that process starts.
    SeatAuto(u32),
    /// `output-scale MONITOR [SCALE]`: read or set the scale of a lit monitor, without lighting it again.
    /// The scale is in 1/120, as the config keeps it (an `f64` is no `Eq`).
    OutputScale(String, Option<u32>),
    /// `stats`: the numbers of the stats overlay for the focused window, as JSON. Starts
    /// counting if nothing is (for a few seconds after the last request, nothing is drawn).
    Stats,
    /// `hwga [on|off|reset|last]`: the timings of `primitives/hwga.rs`.
    Hwga(HwgaOp),
    /// `zoom [PERCENT|reset]`: change or read the screen magnifier.
    Zoom(ZoomCmd),
    /// `toggle-stats`: show or hide the stats overlay.
    ToggleStats,
    /// `toggle-damage-view`: point out what is drawn again, or stop it.
    ToggleDamageView,
    /// `quit`: stop the compositor, as the `quit` action does.
    Quit,
    /// `restart`: start the compositor again, see `crate::app::supervise`.
    Restart,
    /// `brightness [get|up [N]|down [N]|set N]`: read or change the built-in panel's backlight.
    /// `None` only reads it.
    Brightness(Option<crate::feature::brightness::Change>, Option<String>),
    /// `click left|right|middle`: a press and release at the pointer.
    Click(ClickButton),
    /// `click-hold left|right|middle [MS]`: press a button, and release it after MS milliseconds, or never without MS.
    ClickHold(ClickButton, Option<u64>),
    /// `click-release [left|right|middle]`: let go of a button `click-hold` holds, every one without a button.
    ClickRelease(Option<ClickButton>),
    /// `scroll up|down|left|right [N]`: turn the wheel N notches where the pointer is.
    Scroll(ScrollDirection, u32),
    /// `type-key KEY`: a press and release of a key, as typed (`a`, `Return`, `ctrl+c`).
    TypeKey(String),
    /// `type-key-only KEY [N]`: the same N times, without the modifiers the user holds.
    TypeKeyOnly(String, u32),
    /// `hold-key KEY [MS]`: press a key, and release it after MS milliseconds, or never without MS.
    HoldKey(String, Option<u64>),
    /// `release-key [KEY]`: let go of a key `hold-key` holds without a time, every one without a KEY.
    ReleaseKey(Option<String>),
    /// `control WHAT`: use the computer in place of the user, who has to allow it.
    Control(crate::feature::control::ControlCmd),
    /// `watch [GROUP...]`: keep the connection and stream events. No groups means all of them.
    /// Only the accept loop can carry this out (see `serve`).
    Watch(Vec<Group>),
}

impl Request {
    /// Whether answering changes nothing on screen, so the reply costs no redraw. `cursor-position`
    /// is not one: it nudges the pointer by zero, and `stats` starts the overlay's counting.
    pub(crate) fn leaves_screen_alone(&self) -> bool {
        matches!(
            self,
            Request::Ping
                | Request::CursorImage(_)
                | Request::Windows
                | Request::Status
                | Request::Outputs
                | Request::Hotkeys
                | Request::Theme
                | Request::KeyboardLayouts
                | Request::Focused
                | Request::Info(_)
                | Request::Workspaces
                | Request::Containers
                | Request::LayoutList
                | Request::ClipboardHistory
                | Request::HdrGet(_)
                | Request::Hwga(_)
                | Request::WindowStreams
                | Request::PhoneCasts
                | Request::Control(_)
        )
    }
}

/// What `hwga` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HwgaOp {
    /// Only read.
    Get,
    On,
    Off,
    Reset,
    /// The last seconds.
    Last,
}

/// What `output on|off|toggle` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputOp {
    On,
    Off,
    /// Off when the monitor is lit, else on.
    Toggle,
}

/// What `dpms` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DpmsOp {
    /// Only read the power state.
    Get,
    On,
    Off,
    /// Off when any of the monitors is on, else on.
    Toggle,
}

/// What `layer-all` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerAllOp {
    Hide,
    Unhide,
    /// Only read.
    Get,
}

/// What `cursor-size` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorSizeOp {
    /// Only read the size.
    Get,
    /// Use this size (1 to `MAX_CURSOR_SIZE`).
    Set(i32),
    /// Move the size by this many px, kept within 1 to `MAX_CURSOR_SIZE`.
    By(i32),
    /// The config file's size again.
    Reset,
}
