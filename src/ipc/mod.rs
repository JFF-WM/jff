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

pub mod events;

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{bail, Context};
use smithay::backend::input::{ButtonState, InputTime};
use smithay::desktop::{layer_map_for_output, PopupManager, Window};
use smithay::input::keyboard::Layout;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use crate::app::Backend;
use crate::desk::Goto;
use crate::feature::outputs::output_rect;
use crate::input::shared_pointer::PointerUser;
use crate::input::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::ipc::events::{
    ClickInfo, ClickTarget, ContainerInfo, ContainerRef, DbusAnnotationInfo, Event, Group,
    GroupSet, KeyboardInfo, LayerInfo, OutputColor, OutputInfo, PopupInfo, Snapshot, WindowInfo,
};
use crate::primitives::hwga;
use crate::primitives::json::{json_opt, json_str, pretty};
use crate::primitives::layout::MonitorTarget;
use crate::protocol::layer_shell::{is_mapped, Under};
use crate::protocol::xx_hotkey::HotkeyInfo;
use crate::state::JffState;

/// Requests longer than this are dropped.
const MAX_REQUEST: usize = 128 * 1024;

/// The most `pointer-stream` reads from a connection before it handles what it has: a client
/// sending without pause cannot keep the compositor in one read loop.
const MAX_STREAM_READ: usize = 64 * 1024;

/// Bytes of events a slow watcher can have waiting before it's dropped.
pub const MAX_PENDING: usize = 256 * 1024;

/// A watcher may send nothing but EOF. Past this, it's dropped (also keeps one client from
/// keeping the event loop busy reading what's ignored anyway).
const MAX_WATCH_INPUT: usize = 64 * 1024;

/// The number clients use to name a window. Attached to the window when it appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowId(pub u64);

/// Whether a window asked for attention (an activation token without input, see
/// `XdgActivationHandler`) and hasn't had the keyboard since. Attached to the window. Zero is
/// "not urgent", anything else is the place of its last request in line, a higher number is
/// a later one (`focus-urgent` takes the highest first).
#[derive(Debug, Default)]
struct Urgent(AtomicU64);

/// Whether `window` asked for attention and hasn't had the keyboard since.
pub fn window_is_urgent(window: &Window) -> bool {
    window
        .user_data()
        .get::<Urgent>()
        .is_some_and(|u| u.0.load(std::sync::atomic::Ordering::Relaxed) != 0)
}

/// The next place in line for an urgent window.
static NEXT_URGENT: AtomicU64 = AtomicU64::new(1);

/// Same for popups and layer surfaces, given the first time one is listed.
struct SurfaceId(u64);

static NEXT_SURFACE_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn surface_id(surface: &WlSurface) -> u64 {
    with_states(surface, |states| {
        states.data_map.insert_if_missing_threadsafe(|| {
            SurfaceId(NEXT_SURFACE_ID.fetch_add(1, Ordering::Relaxed))
        });
        states.data_map.get::<SurfaceId>().map_or(0, |id| id.0)
    })
}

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
    fn code(self) -> u32 {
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

/// The most `zoom PERCENT` takes.
pub const MAX_ZOOM_PERCENT: i32 = 10_000;

/// The `PERCENT` of `zoom PERCENT`: `10`, `+10`, `-10` or `10%`, never 0.
fn parse_zoom_percent(word: &str) -> Result<i32, String> {
    word.trim_end_matches('%')
        .parse::<i32>()
        .ok()
        .filter(|n| *n != 0 && n.abs() <= MAX_ZOOM_PERCENT)
        .ok_or_else(|| {
            format!(
                "{word:?} is not a percentage, use 1 to {MAX_ZOOM_PERCENT}, negative to zoom out"
            )
        })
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
    /// `watch [GROUP...]`: keep the connection and stream events. No groups means all of them.
    /// Only the accept loop can carry this out (see `serve`).
    Watch(Vec<Group>),
}

impl Request {
    /// Whether answering changes nothing on screen, so the reply costs no redraw. `cursor-position`
    /// is not one: it nudges the pointer by zero, and `stats` starts the overlay's counting.
    fn leaves_screen_alone(&self) -> bool {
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

/// The word of `click-hold` and `click-release`, already checked by the caller.
fn parse_click_button(word: &str) -> ClickButton {
    match word {
        "left" => ClickButton::Left,
        "right" => ClickButton::Right,
        _ => ClickButton::Middle,
    }
}

/// The `MS` of `hold-key KEY MS` and `click-hold BUTTON MS`.
fn parse_hold_ms(time: &str) -> Result<u64, String> {
    time.parse::<u64>()
        .ok()
        .filter(|ms| (1..=crate::input::inject::MAX_HOLD_MS).contains(ms))
        .ok_or_else(|| {
            format!(
                "{time:?} is not a time in milliseconds, use 1 to {}",
                crate::input::inject::MAX_HOLD_MS
            )
        })
}

/// The word of `scroll up|down|left|right`, already checked by the caller.
fn parse_scroll_direction(word: &str) -> ScrollDirection {
    match word {
        "up" => ScrollDirection::Up,
        "down" => ScrollDirection::Down,
        "left" => ScrollDirection::Left,
        _ => ScrollDirection::Right,
    }
}

/// The word of `dpms on|off|toggle|get`, already checked by the caller.
fn parse_dpms_op(word: &str) -> DpmsOp {
    match word {
        "on" => DpmsOp::On,
        "off" => DpmsOp::Off,
        "toggle" => DpmsOp::Toggle,
        _ => DpmsOp::Get,
    }
}

/// Step of `cursor-size up` and `down` without a number.
const CURSOR_SIZE_STEP: i32 = 4;

/// The `N` of `cursor-size set|up|down N`.
fn parse_cursor_size_number(word: &str) -> Result<i32, String> {
    let max = crate::config::MAX_CURSOR_SIZE;
    match word.parse::<i32>() {
        Ok(n) if (1..=max).contains(&n) => Ok(n),
        _ => Err(format!("{word:?} is not a size from 1 to {max} pixels")),
    }
}

/// `window-scale off|WxH|FACTOR [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [ID]`, and the same
/// words after `fullscreen` (`enter`: the window goes fullscreen at that size). A size is
/// `1280x720`, a factor `0.67` or `67%`, and a number with neither is the window id. Words in
/// any order after the size.
pub(crate) fn parse_window_scale(words: &[&str], enter: bool) -> Result<Request, String> {
    use crate::primitives::view_scale::{Aspect, Filter, ViewScale};
    const USAGE: &str = "needs off or a size (1280x720) or a factor (0.67, 67%), then optionally fit|stretch|fill|integer, linear|nearest|fsr1|cas, sharp=0-100 (how hard fsr1 and cas sharpen) and a window id";
    let command = if enter { "fullscreen" } else { "window-scale" };
    let mut id = None;
    let mut size = None;
    let mut factor = None;
    let mut off = false;
    let (mut aspect, mut filter) = (Aspect::Fit, Filter::Linear);
    let mut sharpness = None;
    for word in words {
        if let Some(percent) = word.strip_prefix("sharp=") {
            sharpness = Some(
                percent
                    .parse::<u8>()
                    .ok()
                    .filter(|p| *p <= 100)
                    .ok_or_else(|| {
                        format!("sharp= takes a number from 0 to 100, {command} {USAGE}")
                    })?,
            );
            continue;
        }
        match *word {
            "off" => off = true,
            "fit" => aspect = Aspect::Fit,
            "stretch" => aspect = Aspect::Stretch,
            "fill" => aspect = Aspect::Fill,
            "integer" => aspect = Aspect::Integer,
            "linear" => filter = Filter::Linear,
            "nearest" => filter = Filter::Nearest,
            "fsr1" => filter = Filter::Fsr1,
            "cas" => filter = Filter::Cas,
            other => {
                let part = |text: &str| -> Option<u32> {
                    // Thousandths, from 0.1 to 2.
                    let value: f64 = text.parse().ok()?;
                    (0.1..=2.0)
                        .contains(&value)
                        .then(|| (value * 1000.0).round() as u32)
                };
                if let Some((w, h)) = other.split_once('x') {
                    let side = |s: &str| s.parse::<i32>().ok().filter(|n| (1..=16384).contains(n));
                    match (side(w), side(h)) {
                        (Some(w), Some(h)) => size = Some((w, h)),
                        _ => return Err(format!("{other:?} is not a size like 1280x720")),
                    }
                } else if let Some(percent) = other.strip_suffix('%') {
                    let value = percent
                        .parse::<f64>()
                        .ok()
                        .and_then(|p| part(&(p / 100.0).to_string()));
                    factor = Some(value.ok_or_else(|| {
                        format!("{other:?} is not a factor, it goes from 10% to 200%")
                    })?);
                } else if other.contains('.') {
                    factor = Some(part(other).ok_or_else(|| {
                        format!("{other:?} is not a factor, it goes from 0.1 to 2")
                    })?);
                } else if let Ok(n) = other.parse::<u64>() {
                    id = Some(n);
                } else {
                    return Err(format!(
                        "unknown {command} option {other:?}, {command} {USAGE}"
                    ));
                }
            }
        }
    }
    if size.is_some() && factor.is_some() {
        return Err(format!("{command} takes a size or a factor, not both"));
    }
    match (off, size, factor) {
        (true, None, None) if !enter => Ok(Request::WindowScale(id, None, false)),
        (false, None, None) => Err(format!("{command} {USAGE}")),
        (false, size, factor) => Ok(Request::WindowScale(
            id,
            Some(ViewScale {
                render: size.unwrap_or((0, 0)),
                factor: factor.unwrap_or(0),
                aspect,
                filter,
                sharpness,
            }),
            enter,
        )),
        _ => Err(format!("{command} {USAGE}")),
    }
}

/// `window-fps off|N [ID]`: N is 1 to 1000, a number after it is the window id.
pub(crate) fn parse_window_fps(words: &[&str]) -> Result<Request, String> {
    const USAGE: &str = "window-fps needs off or a number of frames a second (1 to 1000), then optionally a window id";
    let (rate, id) = match words {
        [rate] => (*rate, None),
        [rate, id] => (
            *rate,
            Some(
                id.parse::<u64>()
                    .map_err(|_| format!("{id:?} is not a window id, {USAGE}"))?,
            ),
        ),
        _ => return Err(USAGE.to_string()),
    };
    if rate == "off" {
        return Ok(Request::WindowFps(id, None));
    }
    let fps = rate
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=1000).contains(n))
        .ok_or_else(|| format!("{rate:?} is not a rate, {USAGE}"))?;
    Ok(Request::WindowFps(id, Some(fps)))
}

pub const COMMANDS: &str =
    "windows, status, outputs, focused, window-info, close, toggle-freeze, maximize, unmaximize, toggle-maximize, \
     output, open-on, minimize, unminimize, show-desktop, move-to-scratchpad, scratchpad, fullscreen, unfullscreen, window-scale, window-fps, always-on-top, not-always-on-top, toggle-always-on-top, sticky, unsticky, toggle-sticky, focus, focus-urgent, containers, move-to-container, container-with, leave-container, layout-save, layout-apply, layout-list, layout-delete, tag, untag, workspaces, workspace, move-to-workspace, focus-monitor, move-to-monitor, move-workspace-to-monitor, spawn, spawn-sh, nested-x, run-on-seat, seat, \
     screenshot-area, screenshot-fullscreen, screenshot-window, window-thumbnail, window-stream, output-stream, window-streams, window-stream-stop, phone-cast, phone-casts, phone-cast-stop, move-cursor, move-cursor-rel, cursor-position, cursor-image, ping, pointer-stream, cursor-size, click, scroll, zoom, type-key, type-key-only, hold-key, release-key, click-hold, click-release, toggle-overview, layer-all, dpms, clipboard-history, clipboard-select, clipboard-clear, pick-list, pick-list-step, hdr, sdr-white, hdr-set, hdr-reset, hdr-get, stats, toggle-stats, toggle-damage-view, hwga, quit, restart, brightness, hotkeys, theme, keyboard-layouts, switch-layout, watch";

/// The size `output create` was given: `1920x1080`, or the two numbers apart (`1920 1080`).
fn parse_output_size(words: &[&str]) -> Result<(i32, i32), String> {
    let not_size = |text: &str| format!("{text:?} is not a size, use 1920x1080");
    let (width, height) = match words {
        [one] => one.split_once(['x', 'X']).ok_or_else(|| not_size(*one))?,
        [width, height] => (*width, *height),
        _ => return Err("output create takes a size like 1920x1080".to_string()),
    };
    let side = |word: &str| {
        word.parse::<i32>()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| not_size(&words.join(" ")))
    };
    Ok((side(width)?, side(height)?))
}

/// `fps=N` of `output create`.
fn parse_output_fps(word: &str) -> Result<u32, String> {
    use crate::protocol::ext_transient_output::FPS_RANGE;
    word.strip_prefix("fps=")
        .and_then(|fps| fps.parse().ok())
        .filter(|fps| FPS_RANGE.contains(fps))
        .ok_or_else(|| {
            format!(
                "{word:?} is not fps=N, {} to {}",
                FPS_RANGE.start(),
                FPS_RANGE.end()
            )
        })
}

/// `hdr` or `hdr=PEAK` of `output create`, in cd/m².
fn parse_hdr_peak(word: &str) -> Result<u32, String> {
    use crate::primitives::hdr_output::{HDR_PEAK_RANGE, HDR_VIRTUAL_PEAK};
    if word == "hdr" {
        return Ok(HDR_VIRTUAL_PEAK);
    }
    word.strip_prefix("hdr=")
        .and_then(|peak| peak.parse().ok())
        .filter(|peak| HDR_PEAK_RANGE.contains(peak))
        .ok_or_else(|| {
            format!(
                "{word:?} is not hdr or hdr=PEAK, {} to {} cd/m²",
                HDR_PEAK_RANGE.start(),
                HDR_PEAK_RANGE.end()
            )
        })
}

/// The words after `brightness`: nothing or `get` only reads, `up`/`down` take an optional step
/// in percent, `set` a level in percent. A last word that is not a number names the monitor
/// (`brightness up 10 card1-DP-1`, `brightness get DP-1`), only used when the monitor is driven
/// over DDC/CI.
fn parse_brightness(
    words: &[&str],
) -> Result<(Option<crate::feature::brightness::Change>, Option<String>), String> {
    use crate::feature::brightness::Change;
    use crate::primitives::brightness::{Direction, DEFAULT_STEP};

    let percent = |word: &str| {
        word.parse::<u32>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| format!("{word:?} is not a percentage from 1 to 100"))
    };
    let is_number = |word: &str| word.bytes().all(|byte| byte.is_ascii_digit());
    let usage = || "brightness takes get, up [N], down [N] or set N, then an optional monitor";
    let (op, rest) = match words {
        [] => return Ok((None, None)),
        [op, rest @ ..] => (*op, rest),
    };
    // The step or level, then the monitor.
    let (number, monitor) = match rest {
        [] => (None, None),
        [one] if is_number(one) => (Some(*one), None),
        [one] => (None, Some(*one)),
        [number, monitor] if is_number(number) && !is_number(monitor) => {
            (Some(*number), Some(*monitor))
        }
        _ => return Err(usage().to_string()),
    };
    let monitor = monitor.map(str::to_owned);
    let change = match (op, number) {
        ("get", None) => None,
        ("up", None) => Some(Change::Step(Direction::Up, DEFAULT_STEP)),
        ("down", None) => Some(Change::Step(Direction::Down, DEFAULT_STEP)),
        ("up", Some(step)) => Some(Change::Step(Direction::Up, percent(step)?)),
        ("down", Some(step)) => Some(Change::Step(Direction::Down, percent(step)?)),
        ("set", Some(level)) => Some(Change::Set(percent(level)?)),
        _ => return Err(usage().to_string()),
    };
    Ok((change, monitor))
}

fn parse_workspace_number(word: &str) -> Result<usize, String> {
    word.parse::<usize>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| format!("{word:?} is not a workspace number (they count from 1)"))
}

/// A monitor target of `focus-monitor`, `move-to-monitor` or `move-workspace-to-monitor`.
fn parse_monitor(word: &str) -> Result<MonitorTarget, String> {
    MonitorTarget::parse(word)
        .ok_or_else(|| format!("{word:?} is not a monitor, use {}", MonitorTarget::WORDS))
}

/// The slot tags of `template` as a JSON array, `null` for a free slot.
fn layout_slots_json(template: &crate::primitives::layout_template::Template) -> String {
    let slots: Vec<String> = template.slots().into_iter().map(json_opt).collect();
    format!("[{}]", slots.join(","))
}

/// The reply of `keyboard-layouts` and `switch-layout`.
fn keyboard_reply(keyboard: &KeyboardInfo) -> String {
    format!("{{\"ok\":true,{}}}\n", keyboard.members())
}

/// The reply of the commands that change HDR: what the monitor is set to now.
fn hdr_report_json(report: &crate::feature::hdr_control::HdrReport) -> String {
    format!(
        "{{\"ok\":true,\"output\":{},\"hdr\":{},\"active\":{},\"sdr_white\":{}}}\n",
        json_str(&report.output),
        report.requested,
        report.active,
        report.sdr_white,
    )
}

/// `layout-save` or `layout-apply` (`command`) for the layout `name` and the window `id`.
fn layout_request(command: &str, name: &str, id: Option<u64>) -> Request {
    if command == "layout-save" {
        Request::LayoutSave(name.to_string(), id)
    } else {
        Request::LayoutApply(name.to_string(), id)
    }
}

pub fn parse_request(line: &str) -> Result<Request, String> {
    let line = line.trim();
    let mut words = line.split_whitespace();
    let Some(command) = words.next() else {
        return Err(format!("empty request, commands: {COMMANDS}"));
    };

    // `spawn` commands take the rest of the line verbatim: `spawn-sh` is split by the shell,
    // not here. Strip the command word and exactly one separator.
    match command {
        "spawn-sh" => {
            let rest = line[command.len()..].strip_prefix(' ').unwrap_or("").trim();
            if rest.is_empty() {
                return Err("spawn-sh needs a command line".to_string());
            }
            return Ok(Request::SpawnShell(rest.to_string()));
        }
        "spawn" => {
            let rest: Vec<String> = line[command.len()..]
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            if rest.is_empty() {
                return Err("spawn needs a program".to_string());
            }
            return Ok(Request::Spawn(rest));
        }
        "pick-list" => {
            return crate::primitives::list_picker::PickList::parse(line[command.len()..].trim())
                .map(Request::PickList);
        }
        "seat" => {
            let rest: Vec<&str> = words.collect();
            if let ["auto", pid] = rest[..] {
                let pid = pid
                    .parse()
                    .map_err(|_| format!("{pid:?} is not a process"))?;
                return Ok(Request::SeatAuto(pid));
            }
            return crate::input::player_seat::parse(&rest)
                .map(|(name, op)| Request::Seat(name, op));
        }
        "run-on-seat" => {
            let rest: Vec<String> = words.map(str::to_owned).collect();
            let (name, program) = split_run_on_seat(&rest)?;
            if name == "auto" {
                return Err("`run-on-seat auto` is for `jff msg`, it runs the program".to_string());
            }
            if program.first().is_some_and(|word| word == "nested-x") {
                let nested = nested_on_seat(name, program);
                return crate::feature::nested_x::parse(&nested[1..]).map(Request::NestedX);
            }
            return Ok(Request::RunOnSeat(name.to_string(), program.to_vec()));
        }
        "nested-x" => {
            let rest: Vec<String> = words.map(str::to_owned).collect();
            return crate::feature::nested_x::parse(&rest).map(Request::NestedX);
        }
        "watch" => {
            let groups = words
                .map(|word| {
                    Group::parse(word).ok_or_else(|| {
                        format!("unknown watch group {word:?}, groups: {}", Group::NAMES)
                    })
                })
                .collect::<Result<Vec<Group>, String>>()?;
            return Ok(Request::Watch(groups));
        }
        _ => {}
    }

    let rest: Vec<&str> = words.clone().collect();
    match (command, rest.as_slice()) {
        ("workspaces", []) => return Ok(Request::Workspaces),
        ("workspaces", _) => return Err("workspaces takes no arguments".to_string()),
        ("hdr", [action]) | ("hdr", [action, _]) => {
            use crate::primitives::hdr_output::HdrChange;
            let change = match *action {
                "on" => HdrChange::On,
                "off" => HdrChange::Off,
                "toggle" => HdrChange::Toggle,
                other => return Err(format!("{other:?} is not on, off or toggle")),
            };
            return Ok(Request::Hdr(change, rest.get(1).map(|s| s.to_string())));
        }
        ("hdr", _) => {
            return Err("hdr needs on, off or toggle and optionally a monitor".to_string())
        }
        ("sdr-white", [value]) | ("sdr-white", [value, _]) => {
            use crate::primitives::hdr_output::HdrChange;
            let not_nits = || format!("{value:?} is not a luminance in cd/m², use 203, +20 or -20");
            let change = if value.starts_with(['+', '-']) {
                HdrChange::SdrWhiteBy(value.parse().map_err(|_| not_nits())?)
            } else {
                HdrChange::SdrWhite(value.parse().map_err(|_| not_nits())?)
            };
            return Ok(Request::Hdr(change, rest.get(1).map(|s| s.to_string())));
        }
        ("sdr-white", _) => {
            return Err(
                "sdr-white needs cd/m² (203, +20, -20) and optionally a monitor".to_string(),
            );
        }
        ("hdr-set", [monitor, key, values @ ..]) if !values.is_empty() => {
            let setting = crate::feature::hdr_control::HdrSetting::parse(key, values)?;
            return Ok(Request::HdrSet(monitor.to_string(), setting));
        }
        ("hdr-set", _) => {
            return Err(format!(
                "hdr-set needs a monitor, a setting and a value (hdr-set DP-1 contrast 1.2), settings: {}",
                crate::feature::hdr_control::HdrSetting::KEYS
            ))
        }
        ("hdr-get", [monitor]) => return Ok(Request::HdrGet(monitor.to_string())),
        ("hdr-get", _) => return Err("hdr-get needs a monitor".to_string()),
        ("hdr-reset", [monitor]) => return Ok(Request::HdrReset(monitor.to_string())),
        ("hdr-reset", _) => return Err("hdr-reset needs a monitor".to_string()),
        ("dpms", [] | ["get"]) => return Ok(Request::Dpms(DpmsOp::Get, None)),
        ("dpms", [op @ ("on" | "off" | "toggle")]) => {
            return Ok(Request::Dpms(parse_dpms_op(op), None));
        }
        ("dpms", [op @ ("on" | "off" | "toggle" | "get"), monitor]) => {
            return Ok(Request::Dpms(parse_dpms_op(op), Some(monitor.to_string())));
        }
        ("dpms", _) => {
            return Err(
                "dpms takes on, off, toggle or get and optionally a monitor (dpms off DP-1)"
                    .to_string(),
            );
        }
        ("cursor-size", [] | ["get"]) => return Ok(Request::CursorSize(CursorSizeOp::Get)),
        ("cursor-size", ["set", n]) => {
            return Ok(Request::CursorSize(CursorSizeOp::Set(
                parse_cursor_size_number(n)?,
            )));
        }
        ("cursor-size", ["up"]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(CURSOR_SIZE_STEP)));
        }
        ("cursor-size", ["down"]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(-CURSOR_SIZE_STEP)));
        }
        ("cursor-size", ["up", n]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(
                parse_cursor_size_number(n)?,
            )));
        }
        ("cursor-size", ["down", n]) => {
            return Ok(Request::CursorSize(CursorSizeOp::By(
                -parse_cursor_size_number(n)?,
            )));
        }
        ("cursor-size", ["reset"]) => return Ok(Request::CursorSize(CursorSizeOp::Reset)),
        ("cursor-size", _) => {
            return Err(
                "cursor-size takes get, set N, up [N], down [N] or reset (N from 1 to 512)"
                    .to_string(),
            );
        }
        ("layer-all", ["hide"]) => return Ok(Request::LayerAll(LayerAllOp::Hide)),
        ("layer-all", ["unhide"]) => return Ok(Request::LayerAll(LayerAllOp::Unhide)),
        ("layer-all", ["get"]) => return Ok(Request::LayerAll(LayerAllOp::Get)),
        ("layer-all", _) => return Err("layer-all takes hide, unhide or get".to_string()),
        ("show-desktop", []) => return Ok(Request::ShowDesktop),
        ("show-desktop", _) => return Err("show-desktop takes no arguments".to_string()),
        ("toggle-overview", []) => return Ok(Request::ToggleOverview),
        ("toggle-overview", _) => return Err("toggle-overview takes no arguments".to_string()),
        ("stats", []) => return Ok(Request::Stats),
        ("stats", _) => return Err("stats takes no arguments".to_string()),
        ("hwga", []) => return Ok(Request::Hwga(HwgaOp::Get)),
        ("hwga", ["on"]) => return Ok(Request::Hwga(HwgaOp::On)),
        ("hwga", ["off"]) => return Ok(Request::Hwga(HwgaOp::Off)),
        ("hwga", ["reset"]) => return Ok(Request::Hwga(HwgaOp::Reset)),
        ("hwga", ["last"]) => return Ok(Request::Hwga(HwgaOp::Last)),
        ("hwga", _) => return Err("hwga takes on, off, reset, last or nothing".to_string()),
        ("zoom", []) => return Ok(Request::Zoom(ZoomCmd::Status)),
        ("zoom", ["reset"]) => return Ok(Request::Zoom(ZoomCmd::Reset)),
        ("zoom", [percent]) => {
            return Ok(Request::Zoom(ZoomCmd::ByPercent(parse_zoom_percent(percent)?)));
        }
        ("zoom", _) => return Err("zoom takes a percentage like 10 or -10, or reset".to_string()),
        ("toggle-damage-view", []) => return Ok(Request::ToggleDamageView),
        ("toggle-damage-view", _) => {
            return Err("toggle-damage-view takes no arguments".to_string());
        }
        ("toggle-stats", []) => return Ok(Request::ToggleStats),
        ("toggle-stats", _) => return Err("toggle-stats takes no arguments".to_string()),
        ("quit", []) => return Ok(Request::Quit),
        ("quit", _) => return Err("quit takes no arguments".to_string()),
        ("restart", []) => return Ok(Request::Restart),
        ("restart", _) => return Err("restart takes no arguments".to_string()),
        ("brightness", rest) => {
            let (change, monitor) = parse_brightness(rest)?;
            return Ok(Request::Brightness(change, monitor));
        }
        ("status", []) => return Ok(Request::Status),
        ("status", _) => return Err("status takes no arguments".to_string()),
        ("output", ["create", rest @ ..]) => {
            let (rest, hdr) = match rest.split_last() {
                Some((last, rest)) if last.starts_with("hdr") => (rest, Some(parse_hdr_peak(last)?)),
                _ => (rest, None),
            };
            let (size, fps) = match rest.split_last() {
                Some((last, size)) if last.starts_with("fps") => (size, Some(parse_output_fps(last)?)),
                _ => (rest, None),
            };
            let size = match size {
                [] => None,
                size => Some(parse_output_size(size)?),
            };
            return Ok(Request::OutputCreate(size, fps, hdr));
        }
        ("output", ["remove", name]) => return Ok(Request::OutputRemove(name.to_string())),
        ("open-on", [monitor, "off"]) => return Ok(Request::OpenOn(monitor.to_string(), None)),
        ("open-on", [monitor, mark]) if crate::feature::open_on::is_mark(mark) => {
            return Ok(Request::OpenOn(monitor.to_string(), Some(mark.to_string())));
        }
        ("open-on", [monitor, mark, seat])
            if crate::feature::open_on::is_mark(mark) && seat.starts_with("seat=") =>
        {
            let name = &seat["seat=".len()..];
            crate::input::player_seat::check_name(name)?;
            return Ok(Request::OpenOnSeat(
                monitor.to_string(),
                mark.to_string(),
                name.to_string(),
            ));
        }
        ("open-on", _) => {
            return Err("open-on takes MONITOR and NAME=VALUE [seat=SEAT] or off".to_string());
        }
        ("output", [op @ ("on" | "off" | "toggle"), monitor]) => {
            let op = match *op {
                "on" => OutputOp::On,
                "off" => OutputOp::Off,
                _ => OutputOp::Toggle,
            };
            return Ok(Request::OutputEnable(op, monitor.to_string()));
        }
        ("output", _) => {
            return Err(
                "output needs on|off|toggle MONITOR, create [WxH] or remove NAME".to_string(),
            );
        }
        ("output-scale", [name]) => return Ok(Request::OutputScale(name.to_string(), None)),
        ("output-scale", [name, value]) => {
            let scale: f64 = value
                .parse()
                .map_err(|_| format!("output-scale needs a number like 1.5, not {value:?}"))?;
            if !(0.25..=10.0).contains(&scale) {
                return Err(format!("{value} is out of range, a scale is 0.25 to 10"));
            }
            let units = (scale * 120.0).round() as u32;
            return Ok(Request::OutputScale(name.to_string(), Some(units)));
        }
        ("output-scale", _) => {
            return Err("output-scale takes MONITOR and a scale, like output-scale DP-1 1.5".to_string());
        }
        ("outputs", []) => return Ok(Request::Outputs),
        ("outputs", _) => return Err("outputs takes no arguments".to_string()),
        ("hotkeys", []) => return Ok(Request::Hotkeys),
        ("theme", []) => return Ok(Request::Theme),
        ("theme", _) => return Err("theme takes no arguments".to_string()),
        ("hotkeys", _) => return Err("hotkeys takes no arguments".to_string()),
        ("keyboard-layouts", []) => return Ok(Request::KeyboardLayouts),
        ("keyboard-layouts", _) => return Err("keyboard-layouts takes no arguments".to_string()),
        ("switch-layout", [word]) => {
            return Ok(Request::SwitchLayout(LayoutTarget::parse(word)?));
        }
        ("key-popup-pick", [n]) => {
            let n = n
                .parse::<usize>()
                .map_err(|_| "key-popup-pick needs a cell number from 0".to_string())?;
            return Ok(Request::KeyPopupPick(n));
        }
        ("key-popup-pick", _) => return Err("key-popup-pick needs a cell number".to_string()),
        ("pick-list-step", []) => return Ok(Request::PickListStep(1)),
        ("pick-list-step", [by]) => {
            let by = by
                .parse()
                .map_err(|_| format!("{by:?} is not a number of entries, like 1 or -1"))?;
            return Ok(Request::PickListStep(by));
        }
        ("pick-list-step", _) => return Err("pick-list-step takes one number".to_string()),
        ("key-popup-dismiss", []) => return Ok(Request::KeyPopupDismiss),
        ("key-popup-dismiss", _) => {
            return Err("key-popup-dismiss takes no arguments".to_string());
        }
        ("switch-layout", _) => {
            return Err(
                "switch-layout needs next, prev, a layout number or a layout code".to_string(),
            );
        }
        ("window-thumbnail", [id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::WindowThumbnail(id, None, false, false));
        }
        ("window-thumbnail", [id, w, h, words @ ..]) => {
            let (own, raw) = match words {
                [] => (false, false),
                ["own"] => (true, false),
                ["raw"] => (false, true),
                ["own", "raw"] => (true, true),
                _ => return Err(format!("{:?} is not `own`, `raw` or `own raw`", words.join(" "))),
            };
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            let side = |word: &str| match word.parse::<u32>() {
                Ok(n) if (1..=4096).contains(&n) => Ok(n),
                _ => Err(format!("{word:?} is not a size from 1 to 4096 pixels")),
            };
            return Ok(Request::WindowThumbnail(
                id,
                Some((side(w)?, side(h)?)),
                own,
                raw,
            ));
        }
        ("window-thumbnail", _) => {
            return Err("window-thumbnail needs ID and optionally MAXW MAXH [own] [raw]".to_string());
        }
        ("window-stream", rest) => {
            return Ok(Request::WindowStream(
                crate::feature::window_stream::parse_stream_options(rest)?,
            ));
        }
        ("output-stream", rest) => {
            return Ok(Request::WindowStream(
                crate::feature::window_stream::parse_output_stream_options(rest)?,
            ));
        }
        ("window-streams", []) => return Ok(Request::WindowStreams),
        ("window-streams", _) => return Err("window-streams takes no arguments".to_string()),
        ("window-stream-stop", []) | ("window-stream-stop", ["all"]) => {
            return Ok(Request::WindowStreamStop(None));
        }
        ("window-stream-stop", [id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a stream or window id"))?;
            return Ok(Request::WindowStreamStop(Some(id)));
        }
        ("window-stream-stop", _) => {
            return Err("window-stream-stop takes a stream/window ID or `all`".to_string());
        }
        ("phone-cast", rest) => {
            return Ok(Request::PhoneCast(
                crate::feature::phone_cast::parse_cast_options(rest)?,
            ));
        }
        ("phone-casts", []) => return Ok(Request::PhoneCasts),
        ("phone-casts", _) => return Err("phone-casts takes no arguments".to_string()),
        ("phone-cast-stop", []) | ("phone-cast-stop", ["all"]) => {
            return Ok(Request::PhoneCastStop(None));
        }
        ("phone-cast-stop", [id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a cast id"))?;
            return Ok(Request::PhoneCastStop(Some(id)));
        }
        ("phone-cast-stop", _) => {
            return Err("phone-cast-stop takes a cast ID or `all`".to_string());
        }
        ("screenshot-area", []) => return Ok(Request::ScreenshotArea),
        ("screenshot-fullscreen", []) => return Ok(Request::ScreenshotFullscreen),
        ("screenshot-area" | "screenshot-fullscreen", _) => {
            return Err(format!("{command} takes no arguments"));
        }
        ("move-cursor", [x, y]) => {
            let coord = |word: &str| {
                word.parse::<i32>()
                    .map_err(|_| format!("{word:?} is not a whole number of pixels"))
            };
            return Ok(Request::MoveCursor(coord(x)?, coord(y)?));
        }
        ("move-cursor", _) => return Err("move-cursor needs X and Y".to_string()),
        ("move-cursor-rel", [dx, dy]) => {
            let delta = |word: &str| {
                word.parse::<i32>()
                    .map_err(|_| format!("{word:?} is not a whole number of pixels"))
            };
            return Ok(Request::MoveCursorRel(delta(dx)?, delta(dy)?));
        }
        ("move-cursor-rel", _) => {
            return Err("move-cursor-rel needs DX and DY".to_string());
        }
        ("cursor-position", []) => return Ok(Request::CursorPosition),
        ("cursor-position", _) => return Err("cursor-position takes no arguments".to_string()),
        ("cursor-image", []) => return Ok(Request::CursorImage(None)),
        ("cursor-image", [number]) => {
            let number = number
                .parse()
                .map_err(|_| format!("{number:?} is not a number of `cursor-image`"))?;
            return Ok(Request::CursorImage(Some(number)));
        }
        ("cursor-image", _) => return Err("cursor-image takes one number".to_string()),
        ("ping", []) => return Ok(Request::Ping),
        ("ping", _) => return Err("ping takes no arguments".to_string()),
        ("pointer-stream", []) => return Ok(Request::PointerStream),
        ("pointer-stream", _) => return Err("pointer-stream takes no arguments".to_string()),
        ("click", ["left"]) => return Ok(Request::Click(ClickButton::Left)),
        ("click", ["right"]) => return Ok(Request::Click(ClickButton::Right)),
        ("click", ["middle"]) => return Ok(Request::Click(ClickButton::Middle)),
        ("click", _) => return Err("click needs left, right or middle".to_string()),
        ("scroll", [direction @ ("up" | "down" | "left" | "right")]) => {
            return Ok(Request::Scroll(parse_scroll_direction(direction), 1));
        }
        ("scroll", [direction @ ("up" | "down" | "left" | "right"), clicks]) => {
            let clicks = match clicks.parse::<u32>() {
                Ok(n) if (1..=MAX_SCROLL_CLICKS).contains(&n) => n,
                _ => {
                    return Err(format!(
                        "{clicks:?} is not a number of notches from 1 to {MAX_SCROLL_CLICKS}"
                    ))
                }
            };
            return Ok(Request::Scroll(parse_scroll_direction(direction), clicks));
        }
        ("scroll", _) => {
            return Err("scroll needs up, down, left or right and optionally a number of notches".to_string());
        }
        ("type-key", [key]) => return Ok(Request::TypeKey((*key).to_string())),
        ("type-key", _) => {
            return Err("type-key needs one key, like a, Return or ctrl+c".to_string());
        }
        ("type-key-only", [key, rest @ ..]) if rest.len() < 2 => {
            let times = match rest {
                [times] => times
                    .parse()
                    .ok()
                    .filter(|times| (1..=1000).contains(times))
                    .ok_or_else(|| format!("{times:?} is not a number from 1 to 1000"))?,
                _ => 1,
            };
            return Ok(Request::TypeKeyOnly((*key).to_string(), times));
        }
        ("type-key-only", _) => {
            return Err("type-key-only needs one key, like Return or ctrl+c, and optionally how many times".to_string());
        }
        ("hold-key", [key]) => return Ok(Request::HoldKey((*key).to_string(), None)),
        ("hold-key", [key, time]) => {
            return Ok(Request::HoldKey(
                (*key).to_string(),
                Some(parse_hold_ms(time)?),
            ));
        }
        ("click-hold", [button @ ("left" | "right" | "middle")]) => {
            return Ok(Request::ClickHold(parse_click_button(button), None));
        }
        ("click-hold", [button @ ("left" | "right" | "middle"), time]) => {
            return Ok(Request::ClickHold(
                parse_click_button(button),
                Some(parse_hold_ms(time)?),
            ));
        }
        ("click-hold", _) => {
            return Err(
                "click-hold needs left, right or middle and optionally a time in milliseconds, like click-hold left 500"
                    .to_string(),
            );
        }
        ("click-release", []) => return Ok(Request::ClickRelease(None)),
        ("click-release", [button @ ("left" | "right" | "middle")]) => {
            return Ok(Request::ClickRelease(Some(parse_click_button(button))));
        }
        ("click-release", _) => {
            return Err("click-release takes left, right or middle, or nothing for every held button".to_string());
        }
        ("hold-key", _) => {
            return Err(
                "hold-key needs a key and optionally a time in milliseconds, like hold-key b 100"
                    .to_string(),
            );
        }
        ("release-key", []) => return Ok(Request::ReleaseKey(None)),
        ("release-key", [key]) => return Ok(Request::ReleaseKey(Some((*key).to_string()))),
        ("release-key", _) => {
            return Err("release-key takes a key, or nothing for every held key".to_string());
        }
        ("workspace", ["next"]) => return Ok(Request::Workspace(Goto::Next)),
        ("workspace", ["prev"]) => return Ok(Request::Workspace(Goto::Prev)),
        ("tag", []) => return Ok(Request::Tag(None, TagOp::Show)),
        ("tag", [name]) => return Ok(Request::Tag(None, TagOp::Set((*name).to_string()))),
        ("tag", [name, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::Tag(Some(id), TagOp::Set((*name).to_string())));
        }
        ("tag", _) => return Err("tag takes a name and optionally a window id".to_string()),
        ("move-to-container" | "container-with", [target, rest @ ..]) if rest.len() < 2 => {
            let number = |word: &str| {
                word.parse::<u64>()
                    .map_err(|_| format!("{word:?} is not an id"))
            };
            let id = rest.first().map(|word| number(word)).transpose()?;
            let target = number(target)?;
            return Ok(if command == "move-to-container" {
                Request::MoveToContainer(target, id)
            } else {
                Request::ContainerWith(target, id)
            });
        }
        ("move-to-container", _) => {
            return Err(
                "move-to-container takes a container id and optionally a window id".to_string(),
            );
        }
        ("container-with", _) => {
            return Err("container-with takes a window id and optionally another".to_string());
        }
        ("layout-save" | "layout-apply", [name]) => {
            return Ok(layout_request(command, name, None));
        }
        ("layout-save" | "layout-apply", [name, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(layout_request(command, name, Some(id)));
        }
        ("layout-save" | "layout-apply", _) => {
            return Err(format!(
                "{command} takes a layout name and optionally a window id"
            ));
        }
        ("layout-list", []) => return Ok(Request::LayoutList),
        ("layout-list", _) => return Err("layout-list takes no arguments".to_string()),
        ("layout-delete", [name]) => return Ok(Request::LayoutDelete((*name).to_string())),
        ("layout-delete", _) => return Err("layout-delete takes a layout name".to_string()),
        ("clipboard-history", []) => return Ok(Request::ClipboardHistory),
        ("clipboard-history", _) => {
            return Err("clipboard-history takes no arguments".to_string());
        }
        ("clipboard-select", [id]) => {
            return id.parse::<u64>().map(Request::ClipboardSelect).map_err(|_| {
                format!("{id:?} is not a clipboard entry id (see clipboard-history)")
            });
        }
        ("clipboard-select", _) => {
            return Err("clipboard-select takes an entry id".to_string());
        }
        ("clipboard-clear", []) => return Ok(Request::ClipboardClear),
        ("clipboard-clear", _) => return Err("clipboard-clear takes no arguments".to_string()),
        ("workspace", [n]) => {
            return Ok(Request::Workspace(Goto::To(parse_workspace_number(n)? - 1)));
        }
        ("workspace", _) => return Err("workspace needs a number, next or prev".to_string()),
        ("move-to-workspace", [n]) => {
            return Ok(Request::MoveToWorkspace(None, parse_workspace_number(n)?));
        }
        ("move-to-workspace", [n, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::MoveToWorkspace(
                Some(id),
                parse_workspace_number(n)?,
            ));
        }
        ("move-to-workspace", _) => {
            return Err(
                "move-to-workspace needs a workspace number and optionally a window id".to_string(),
            );
        }
        ("window-scale", rest) => return parse_window_scale(rest, false),
        ("window-fps", rest) => return parse_window_fps(rest),
        // `fullscreen` alone or with a window id is the plain one, anything else is a size.
        ("fullscreen", rest) if rest.iter().any(|word| word.parse::<u64>().is_err()) => {
            return parse_window_scale(rest, true);
        }
        ("focus-monitor", [word]) => return Ok(Request::FocusMonitor(parse_monitor(word)?)),
        ("focus-monitor", _) => {
            return Err(format!(
                "focus-monitor needs one monitor: {}",
                MonitorTarget::WORDS
            ));
        }
        ("move-to-monitor", [word]) => {
            return Ok(Request::MoveToMonitor(None, parse_monitor(word)?));
        }
        ("move-to-monitor", [word, id]) => {
            let id = id
                .parse::<u64>()
                .map_err(|_| format!("{id:?} is not a window id"))?;
            return Ok(Request::MoveToMonitor(Some(id), parse_monitor(word)?));
        }
        ("move-to-monitor", _) => {
            return Err(format!(
                "move-to-monitor needs a monitor ({}) and optionally a window id",
                MonitorTarget::WORDS
            ));
        }
        ("move-workspace-to-monitor", [word]) => {
            return Ok(Request::MoveWorkspaceToMonitor(parse_monitor(word)?));
        }
        ("move-workspace-to-monitor", _) => {
            return Err(format!(
                "move-workspace-to-monitor needs one monitor: {}",
                MonitorTarget::WORDS
            ));
        }
        _ => {}
    }
    let id = match words.next() {
        None => None,
        Some(word) => Some(
            word.parse::<u64>()
                .map_err(|_| format!("{word:?} is not a window id"))?,
        ),
    };
    if words.next().is_some() {
        return Err(format!("too many arguments to {command}"));
    }
    let no_id = |request| match id {
        None => Ok(request),
        Some(_) => Err(format!("{command} takes no window id")),
    };

    match command {
        "windows" => no_id(Request::Windows),
        "focused" => no_id(Request::Focused),
        "containers" => no_id(Request::Containers),
        "leave-container" => Ok(Request::LeaveContainer(id)),
        "screenshot-window" => Ok(Request::ScreenshotWindow(id)),
        "window-info" => Ok(Request::Info(id)),
        "untag" => Ok(Request::Tag(id, TagOp::Clear)),
        "close" => Ok(Request::Close(id)),
        "toggle-freeze" => Ok(Request::ToggleFreeze(id)),
        "maximize" => Ok(Request::Maximize(id, Maximize::On)),
        "unmaximize" => Ok(Request::Maximize(id, Maximize::Off)),
        "toggle-maximize" => Ok(Request::Maximize(id, Maximize::Toggle)),
        "minimize" => Ok(Request::Minimize(id, true)),
        "unminimize" => Ok(Request::Minimize(id, false)),
        "move-to-scratchpad" => Ok(Request::MoveToScratchpad(id)),
        "scratchpad" => Ok(Request::Scratchpad(id)),
        "fullscreen" => Ok(Request::Fullscreen(id, true)),
        "unfullscreen" => Ok(Request::Fullscreen(id, false)),
        "always-on-top" => Ok(Request::AlwaysOnTop(id, OnTop::On)),
        "not-always-on-top" => Ok(Request::AlwaysOnTop(id, OnTop::Off)),
        "toggle-always-on-top" => Ok(Request::AlwaysOnTop(id, OnTop::Toggle)),
        "sticky" => Ok(Request::Sticky(id, Stick::On)),
        "unsticky" => Ok(Request::Sticky(id, Stick::Off)),
        "toggle-sticky" => Ok(Request::Sticky(id, Stick::Toggle)),
        "focus-urgent" => no_id(Request::FocusUrgent),
        "focus" => id
            .map(Request::Focus)
            .ok_or_else(|| "focus needs a window id".to_string()),
        other => Err(format!("unknown command {other:?}, commands: {COMMANDS}")),
    }
}

pub(crate) fn error_reply(message: &str) -> String {
    format!("{{\"ok\":false,\"error\":{}}}\n", json_str(message))
}

// ---- running requests -------------------------------------------------------------------------

impl JffState {
    /// Give a new window its id.
    pub fn assign_window_id(&mut self, window: &Window) {
        let id = self.next_window_id;
        self.next_window_id += 1;
        window.user_data().insert_if_missing(|| WindowId(id));
    }

    /// Carry out one request, return the reply line.
    /// Move the pointer by `dx`, `dy` from where it is now (clamped to the monitors) and return
    /// where it ended up. It starts from the exact position, not the rounded one, so many small
    /// steps do not drift.
    fn move_cursor_rel(&mut self, dx: f64, dy: f64) -> (i32, i32) {
        let from = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        if dx == 0.0 && dy == 0.0 {
            // Nothing to move: do not send the clients a motion event that changes nothing.
            return (from.x.round() as i32, from.y.round() as i32);
        }
        self.injected_pointer_activity();
        self.move_cursor_injected((from.x + dx, from.y + dy))
    }

    fn ipc_reply(&mut self, request: Request) -> String {
        match self.run_request(request) {
            Ok(reply) => reply,
            Err(message) => error_reply(&message),
        }
    }

    fn run_request(&mut self, request: Request) -> Result<String, String> {
        crate::zone!("run_request");
        match request {
            Request::Windows => {
                let windows = self.windows_json();
                Ok(format!(
                    "{{\"ok\":true,\"windows\":[{}]}}\n",
                    windows.join(",")
                ))
            }
            Request::Status => {
                let windows = self.windows_json();
                Ok(format!(
                    "{{\"ok\":true,\"windows\":[{}],\"workspace\":{},\"count\":{}}}\n",
                    windows.join(","),
                    self.current_workspace() + 1,
                    self.workspace_count(),
                ))
            }
            Request::Outputs => {
                let active = self.active_output_name();
                let outputs: Vec<String> = self
                    .output_list()
                    .iter()
                    .map(|info| info.to_json_focused(info.name == active))
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"outputs\":[{}]}}\n",
                    outputs.join(",")
                ))
            }
            Request::Theme => Ok(format!(
                "{{\"ok\":true,\"theme\":{}}}\n",
                self.config.theme().json()
            )),
            Request::Hotkeys => {
                let hotkeys: Vec<String> =
                    self.hotkey_list().iter().map(HotkeyInfo::to_json).collect();
                Ok(format!(
                    "{{\"ok\":true,\"enabled\":{},\"hotkeys\":[{}]}}\n",
                    self.hotkeys_enabled(),
                    hotkeys.join(",")
                ))
            }
            Request::KeyboardLayouts => Ok(keyboard_reply(&self.keyboard_info())),
            Request::SwitchLayout(target) => {
                let keyboard = self.switch_keyboard_layout(&target)?;
                Ok(keyboard_reply(&keyboard))
            }
            Request::KeyPopupPick(index) => {
                self.key_popup_pick(index);
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::PickList(list) => {
                self.pick_list_open(list)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::PickListStep(by) => {
                self.pick_list_step(by)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::KeyPopupDismiss => {
                self.key_popup_dismiss();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Focused => Ok(match self.focused_window() {
                Some(window) => {
                    format!("{{\"ok\":true,\"window\":{}}}\n", self.window_json(&window))
                }
                None => "{\"ok\":true,\"window\":null}\n".to_string(),
            }),
            Request::Containers => Ok(format!(
                "{{\"ok\":true,\"workspace\":{},\"containers\":[{}]}}\n",
                self.current_workspace() + 1,
                self.container_list()
                    .iter()
                    .map(ContainerInfo::to_json)
                    .collect::<Vec<_>>()
                    .join(",")
            )),
            Request::MoveToContainer(container, id) => {
                let window = self.target_window(id)?;
                let target = self
                    .desk
                    .containers()
                    .map(|c| c.id())
                    .find(|c| c.get() == container)
                    .ok_or_else(|| format!("there is no container {container}"))?;
                self.move_to_container(&window, target)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::ContainerWith(other, id) => {
                let window = self.target_window(id)?;
                let other = self.target_window(Some(other))?;
                self.container_with(&window, &other)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::LeaveContainer(id) => {
                let window = self.target_window(id)?;
                self.leave_container(&window)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::LayoutSave(name, id) => {
                let window = self.layout_target(id)?;
                let template = self.save_container_layout(&name, &window)?;
                Ok(format!(
                    "{{\"ok\":true,\"name\":{},\"layout\":{},\"slots\":{}}}\n",
                    json_str(&name),
                    json_str(&template.to_text()),
                    layout_slots_json(&template),
                ))
            }
            Request::LayoutApply(name, id) => {
                let window = self.layout_target(id)?;
                let applied = self.apply_container_layout(&name, &window)?;
                Ok(format!(
                    "{{\"ok\":true,\"name\":{},\"slots\":{},\"empty\":{},\"extra\":{}}}\n",
                    json_str(&name),
                    applied.slots,
                    applied.empty,
                    applied.extra,
                ))
            }
            Request::LayoutList => {
                let layouts: Vec<String> = crate::desk::layout_store::load_layouts()
                    .iter()
                    .map(|(name, template)| {
                        format!(
                            "{{\"name\":{},\"layout\":{},\"slots\":{}}}",
                            json_str(name),
                            json_str(&template.to_text()),
                            layout_slots_json(template),
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"layouts\":[{}]}}\n",
                    layouts.join(",")
                ))
            }
            Request::LayoutDelete(name) => {
                self.delete_container_layout(&name)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::ClipboardHistory => Ok(self.clipboard_history_json()),
            Request::ClipboardSelect(id) => {
                self.clipboard_select(id)?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::ClipboardClear => {
                self.clipboard_clear();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Info(id) => {
                let window = self.target_window(id)?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Tag(id, op) => {
                let window = self.target_window(id)?;
                let surface = window
                    .toplevel()
                    .map(|toplevel| toplevel.wl_surface().clone())
                    .ok_or("the window cannot be tagged")?;
                match op {
                    TagOp::Show => {}
                    TagOp::Set(name) => {
                        crate::protocol::toplevel_tag::set_user_tag(&surface, Some(name));
                    }
                    TagOp::Clear => crate::protocol::toplevel_tag::set_user_tag(&surface, None),
                }
                let window = window.user_data().get::<WindowId>().map_or(0, |id| id.0);
                // `tag` is what rules see, `app_tag` is what the app set itself, if it did.
                Ok(format!(
                    "{{\"ok\":true,\"id\":{window},\"tag\":{},\"app_tag\":{}}}\n",
                    json_opt(crate::protocol::toplevel_tag::tag_of(&surface).as_deref()),
                    json_opt(crate::protocol::toplevel_tag::app_tag_of(&surface).as_deref()),
                ))
            }
            Request::Close(id) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot be closed")?;
                self.request_close(&toplevel);
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::ToggleFreeze(id) => {
                let window = self.target_window(id)?;
                let outcome = self.toggle_freeze(&window)?;
                self.show_info(&outcome.title, &outcome.detail);
                Ok(format!(
                    "{{\"ok\":true,\"frozen\":{},\"method\":\"{}\"}}\n",
                    outcome.frozen, outcome.method
                ))
            }
            Request::Maximize(id, how) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot be maximized")?;
                let now = self.desk.is_maximized(|w| *w == window);
                let want = match how {
                    Maximize::On => true,
                    Maximize::Off => false,
                    Maximize::Toggle => !now,
                };
                if want != now {
                    self.set_maximized(&toplevel, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Minimize(id, true) => {
                let window = self.target_window(id)?;
                self.minimize_window(&window);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Minimize(Some(id), false) => {
                let window = self.target_window(Some(id))?;
                self.unminimize_window(&window);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            // Without an ID: the window minimized last, as the `unminimize` bind does.
            Request::Minimize(None, false) => {
                let last = self
                    .desk
                    .newest_hidden(false)
                    .map(|entry| entry.window.clone())
                    .ok_or("there is no minimized window")?;
                self.unminimize_window(&last);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&last)
                ))
            }
            Request::MoveToScratchpad(id) => {
                let window = self.target_window(id)?;
                if !self.move_to_scratchpad_window(&window) {
                    return Err(
                        "the window cannot go into the scratchpad (it is hidden already, or a fullscreen member of a container)"
                            .to_string(),
                    );
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            // Without an ID: what the `scratchpad` bind does.
            Request::Scratchpad(None) => {
                if !self.scratchpad_has_windows() {
                    return Err("the scratchpad is empty".to_string());
                }
                self.toggle_scratchpad();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Scratchpad(Some(id)) => {
                let window = self.target_window(Some(id))?;
                if !self.toggle_scratchpad_window(&window) {
                    return Err(format!("window {id} is not in the scratchpad"));
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Fullscreen(id, want) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot go fullscreen")?;
                let now = toplevel.with_pending_state(|state| {
                    state.states.contains(xdg_toplevel::State::Fullscreen)
                });
                if want != now {
                    self.set_filled(&toplevel, xdg_toplevel::State::Fullscreen, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::WindowScale(id, view, enter) => {
                let window = self.target_window(id)?;
                let toplevel = window
                    .toplevel()
                    .cloned()
                    .ok_or("the window cannot be scaled")?;
                self.desk.set_view_where(|w| *w == window, view);
                // A window that is fullscreen already is told its new size at once.
                let fullscreen = toplevel.with_pending_state(|state| {
                    state.states.contains(xdg_toplevel::State::Fullscreen)
                });
                if fullscreen || enter {
                    self.set_filled(&toplevel, xdg_toplevel::State::Fullscreen, true);
                }
                self.queue_redraw_all();
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::WindowFps(id, fps) => {
                let window = self.target_window(id)?;
                self.desk.set_fps_limit_where(|w| *w == window, fps);
                // A held window may be waiting on a cycle that is not coming any more.
                self.queue_redraw_all();
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::AlwaysOnTop(id, how) => {
                let window = self.target_window(id)?;
                let now = self.desk.is_above(|w| *w == window);
                let want = match how {
                    OnTop::On => true,
                    OnTop::Off => false,
                    OnTop::Toggle => !now,
                };
                if want != now {
                    self.set_always_on_top(&window, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Sticky(id, how) => {
                let window = self.target_window(id)?;
                let now = self.desk.is_sticky(|w| *w == window);
                let want = match how {
                    Stick::On => true,
                    Stick::Off => false,
                    Stick::Toggle => !now,
                };
                if want != now {
                    if self.desk.container_of(|w| *w == window).is_some() {
                        return Err(
                            "the window is in a container, which is on one workspace: take it out first"
                                .to_string(),
                        );
                    }
                    self.set_sticky(&window, want);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::FocusUrgent => {
                let window = self.focus_urgent().ok_or("no window is urgent")?;
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Focus(id) => {
                let window = self.target_window(Some(id))?;
                self.show_workspace_of(&window);
                // With the overview open, pick the window right away and close the overview
                // (a plain focus would be taken back on the next frame).
                if self.overview_active() {
                    self.end_overview(Some(window.clone()));
                } else {
                    self.focus_window(&window);
                }
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::Workspaces => Ok(self.workspace_reply()),
            Request::Workspace(goto) => {
                let count = self.workspace_count();
                if let Goto::To(n) = goto {
                    if n >= count {
                        return Err(format!("there are only {count} workspaces"));
                    }
                }
                self.goto_workspace(goto);
                Ok(self.workspace_reply())
            }
            Request::MoveToWorkspace(id, number) => {
                let count = self.workspace_count();
                if number > count {
                    return Err(format!("there are only {count} workspaces"));
                }
                let window = self.target_window(id)?;
                self.send_to_workspace(&window, number - 1);
                Ok(format!(
                    "{{\"ok\":true,\"window\":{}}}\n",
                    self.window_json(&window)
                ))
            }
            Request::FocusMonitor(target) => {
                let output = self.focus_monitor(&target)?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{}}}\n",
                    json_str(&output)
                ))
            }
            Request::MoveToMonitor(id, target) => {
                let window = self.target_window(id)?;
                let output = self.move_to_monitor(&window, &target)?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"window\":{}}}\n",
                    json_str(&output),
                    self.window_json(&window)
                ))
            }
            Request::MoveWorkspaceToMonitor(target) => {
                let output = self.move_workspace_to_monitor(&target)?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"workspace\":{},\"count\":{}}}\n",
                    json_str(&output),
                    self.current_workspace() + 1,
                    self.workspace_count()
                ))
            }
            Request::SpawnShell(line) => {
                let argv = vec!["sh".to_string(), "-c".to_string(), line];
                let pid = crate::feature::app_index::spawn_detached_pid(&argv, None)
                    .map_err(|err| format!("could not start sh: {err}"))?;
                Ok(format!("{{\"ok\":true,\"pid\":{pid}}}\n"))
            }
            Request::Spawn(argv) => {
                if argv.is_empty() {
                    return Err("spawn needs a program".to_string());
                }
                let pid = crate::feature::app_index::spawn_detached_pid(&argv, None)
                    .map_err(|err| format!("could not start {}: {err}", argv[0]))?;
                Ok(format!("{{\"ok\":true,\"pid\":{pid}}}\n"))
            }
            Request::RunOnSeat(name, argv) => {
                self.ready_player_seat(&name)?;
                let program = argv[0].clone();
                let display = self.seat_x_display(&name);
                let argv = on_seat_command(&name, display.as_deref(), argv);
                let pid = crate::feature::app_index::spawn_detached_pid(&argv, None)
                    .map_err(|err| format!("could not start {program}: {err}"))?;
                Ok(format!("{{\"ok\":true,\"pid\":{pid}}}\n"))
            }
            Request::Seat(name, op) => self.seat_request(&name, op),
            Request::NestedX(spec) => {
                if let Some(name) = &spec.seat {
                    self.ready_player_seat(name)?;
                }
                let launched = crate::feature::nested_x::launch(&spec)?;
                // Same turn of the event loop as the launch: the window cannot show up
                // before this.
                self.nested_x.register(
                    launched.xwayland_pid,
                    spec.view,
                    spec.fps,
                    &launched.display,
                );
                Ok(format!(
                    "{{\"ok\":true,\"pid\":{},\"display\":{}}}\n",
                    launched.xwayland_pid,
                    json_str(&launched.display)
                ))
            }
            Request::ScreenshotArea => self
                .start_screenshot_area()
                .map(|()| "{\"ok\":true}\n".to_string()),
            Request::ScreenshotFullscreen => self
                .screenshot_fullscreen()
                .map(|()| "{\"ok\":true}\n".to_string()),
            Request::ScreenshotWindow(id) => {
                let window = id.map(|id| self.target_window(Some(id))).transpose()?;
                self.screenshot_window(window)
                    .map(|()| "{\"ok\":true}\n".to_string())
            }
            Request::WindowThumbnail(id, max, own, raw) => {
                let window = self.target_window(Some(id))?;
                let (max_w, max_h) = max.unwrap_or((320, 200));
                use crate::feature::screenshot::save;
                // For a panel, whose previews a capture shows.
                let _private = crate::render::private::enter(self.private_now());
                let picture = self.capture_window_thumbnail(&window, max_w, max_h, own)?;
                let dir = save::thumbnail_dir()
                    .ok_or("there is no $XDG_RUNTIME_DIR to put the picture in")?;
                let (width, height) = (picture.width, picture.height);
                let (path, format) = if raw {
                    let path = save::write_raw_thumbnail(&dir, id, &picture.rgba)?;
                    (path, "rgba")
                } else {
                    let path = save::write_thumbnail(&dir, id, picture.rgba, width, height)?;
                    (path, "png")
                };
                Ok(format!(
                    "{{\"ok\":true,\"path\":{},\"width\":{width},\"height\":{height},\"format\":\"{format}\"}}\n",
                    json_str(&path.to_string_lossy())
                ))
            }
            Request::WindowStreams => Ok(self.window_streams.list_json()),
            Request::WindowStreamStop(id) => {
                let stopped = self.stop_window_streams_matching(id);
                Ok(format!("{{\"ok\":true,\"stopped\":{stopped}}}\n"))
            }
            Request::PhoneCasts => Ok(self.phone_casts.list_json()),
            Request::PhoneCastStop(id) => {
                let stopped = self.stop_phone_casts_matching(id);
                Ok(format!("{{\"ok\":true,\"stopped\":{stopped}}}\n"))
            }
            Request::ShowDesktop => {
                // Same as the key binding, the reply says whether windows are put away now on
                // the monitor it acted on.
                self.toggle_show_desktop();
                let windows = self.show_desktop_windows_on(&self.active_output_name());
                Ok(format!(
                    "{{\"ok\":true,\"active\":{},\"windows\":{}}}\n",
                    windows > 0,
                    windows
                ))
            }
            Request::ToggleOverview => {
                // Same as the key binding. It can decline (a move or resize is going on), so the
                // reply says what state it ended in.
                self.toggle_overview();
                Ok(format!(
                    "{{\"ok\":true,\"open\":{},\"output\":{}}}\n",
                    self.overview_active(),
                    self.overview_output_name()
                        .map_or("null".to_owned(), |name| json_str(&name))
                ))
            }
            Request::Hdr(change, output) => {
                let report = self.change_hdr(output.as_deref(), change)?;
                Ok(hdr_report_json(&report))
            }
            Request::HdrSet(output, setting) => {
                let report = self.set_hdr_setting(&output, setting)?;
                Ok(hdr_report_json(&report))
            }
            Request::HdrGet(output) => self.hdr_get(&output),
            Request::HdrReset(output) => {
                let report = self.reset_hdr(&output)?;
                Ok(hdr_report_json(&report))
            }
            Request::OutputCreate(size, fps, hdr) => {
                let output = self.create_manual_transient_output(size, fps, hdr)?;
                let (_, _, width, height) = output_rect(&output);
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"width\":{width},\"height\":{height},\"fps\":{},\"hdr\":{}}}\n",
                    json_str(&output.name()),
                    output.current_mode().map_or(0, |mode| mode.refresh / 1000),
                    self.transient_outputs.hdr_peak(&output).is_some(),
                ))
            }
            Request::OutputEnable(op, name) => {
                let enabled = self.set_output_enabled(op, &name)?;
                Ok(format!(
                    "{{\"ok\":true,\"name\":{},\"enabled\":{enabled}}}\n",
                    json_str(&name),
                ))
            }
            Request::OutputScale(name, scale) => {
                let scale =
                    self.set_output_scale(&name, scale.map(|units| f64::from(units) / 120.0))?;
                Ok(format!(
                    "{{\"ok\":true,\"output\":{},\"scale\":{scale}}}\n",
                    json_str(&name),
                ))
            }
            Request::OpenOnSeat(monitor, mark, seat) => {
                if self.outputs.iter().all(|output| output.name() != monitor) {
                    return Err(format!("no monitor {monitor:?}"));
                }
                self.open_on.add(&monitor, &mark, Some(&seat))?;
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::SeatAuto(pid) => Ok(self.seat_auto(pid)),
            Request::OpenOn(monitor, mark) => {
                if self.outputs.iter().all(|output| output.name() != monitor) {
                    return Err(format!("no monitor {monitor:?}"));
                }
                match mark {
                    Some(mark) => self.open_on.add(&monitor, &mark, None)?,
                    None => self.open_on.forget(&monitor),
                }
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::OutputRemove(name) => {
                self.remove_manual_transient_output(&name)?;
                Ok(format!("{{\"ok\":true,\"output\":{}}}\n", json_str(&name)))
            }
            Request::Stats => {
                // Counts for a few seconds after this request, drawing nothing. The first
                // answer can be empty: there is nothing measured yet.
                self.stats.request_collect(std::time::Instant::now());
                self.arm_stats_timer();
                self.queue_redraw_all();
                Ok(self.stats.json())
            }
            Request::Hwga(op) => {
                match op {
                    HwgaOp::Get => return Ok(hwga::to_json(&hwga::snapshot(), &hwga::slowest())),
                    HwgaOp::Last => return Ok(crate::primitives::hwga_frames::last_json()),
                    HwgaOp::On => hwga::set_on(true),
                    HwgaOp::Off => hwga::set_on(false),
                    HwgaOp::Reset => hwga::reset(),
                }
                self.watch_hwga_passes();
                Ok(format!("{{\"ok\":true,\"on\":{}}}\n", hwga::is_on()))
            }
            Request::Zoom(cmd) => {
                let (level, max) = self.zoom_command(cmd);
                Ok(format!(
                    "{{\"ok\":true,\"zoom\":{},\"max\":{}}}\n",
                    (level * 100.0).round() as i64,
                    (max * 100.0).round() as i64
                ))
            }
            Request::ToggleDamageView => {
                self.toggle_damage_view();
                Ok(format!(
                    "{{\"ok\":true,\"shown\":{}}}\n",
                    self.damage_view.on()
                ))
            }
            Request::ToggleStats => {
                self.toggle_stats();
                Ok(format!(
                    "{{\"ok\":true,\"shown\":{}}}\n",
                    self.stats.drawn()
                ))
            }
            Request::Quit => {
                // Same as the `quit` bind. Stopping the loop only takes effect once this
                // callback returns, so the reply still goes out first.
                self.loop_signal.stop();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Restart => {
                if self.session_locked() {
                    return Err("the session is locked".to_string());
                }
                if !crate::app::supervise::can_restart() {
                    return Err(
                        "only the jff of a session can restart, not a nested one".to_string()
                    );
                }
                // After the reply is out.
                let timer = smithay::reexports::calloop::timer::Timer::from_duration(
                    std::time::Duration::from_millis(50),
                );
                self.loop_handle
                    .insert_source(
                        timer,
                        |_, _, _| -> smithay::reexports::calloop::timer::TimeoutAction {
                            crate::app::supervise::restart()
                        },
                    )
                    .map_err(|err| err.to_string())?;
                // The windows as they are now, not as they go away.
                self.app_restore_finish();
                Ok("{\"ok\":true}\n".to_string())
            }
            Request::Brightness(change, monitor) => {
                match self.brightness_change(change, monitor, false)? {
                    crate::feature::brightness::Outcome::Done(device) => Ok(format!(
                        "{{\"ok\":true,\"device\":{},\"percent\":{},\"level\":{},\"max\":{}}}\n",
                        json_str(&device.name),
                        device.percent(),
                        device.current,
                        device.max,
                    )),
                    crate::feature::brightness::Outcome::Queued(output, known) => Ok(format!(
                        "{{\"ok\":true,\"backend\":\"ddc\",\"output\":{},\"pending\":true{}}}\n",
                        json_str(&output),
                        known.map_or(String::new(), |p| format!(",\"last_percent\":{p}")),
                    )),
                }
            }
            Request::LayerAll(op) => {
                let changed = match op {
                    LayerAllOp::Hide => Some(self.hide_all_layers()?),
                    LayerAllOp::Unhide => Some(self.unhide_all_layers()),
                    LayerAllOp::Get => None,
                };
                let layers: Vec<String> =
                    self.layer_list().iter().map(LayerInfo::to_json).collect();
                let changed = changed.map_or(String::new(), |n| format!("\"changed\":{n},"));
                Ok(format!(
                    "{{\"ok\":true,{changed}\"layers\":[{}]}}\n",
                    layers.join(",")
                ))
            }
            Request::Dpms(op, monitor) => {
                let report = self.dpms(op, monitor.as_deref())?;
                let outputs: Vec<String> = report
                    .outputs
                    .iter()
                    .map(|(name, powered)| {
                        format!("{{\"name\":{},\"powered\":{powered}}}", json_str(name))
                    })
                    .collect();
                let failed: Vec<String> = report.failed.iter().map(|n| json_str(n)).collect();
                Ok(format!(
                    "{{\"ok\":true,\"outputs\":[{}],\"failed\":[{}]}}\n",
                    outputs.join(","),
                    failed.join(","),
                ))
            }
            Request::CursorSize(op) => {
                let max = crate::config::MAX_CURSOR_SIZE;
                let current = self.cursor.size();
                let target = match op {
                    CursorSizeOp::Get => None,
                    CursorSizeOp::Set(size) => Some(Some(size)),
                    CursorSizeOp::By(delta) => Some(Some((current + delta).clamp(1, max))),
                    CursorSizeOp::Reset => Some(None),
                };
                if let Some(size) = target {
                    let was_size = self.cursor.size();
                    self.cursor.set_size_override(self.config.cursor(), size);
                    if self.cursor.size() != was_size {
                        // The drawn cursor, a screencast's and the pointer plane's picture
                        // all change.
                        self.queue_redraw_all();
                    }
                }
                Ok(format!(
                    "{{\"ok\":true,\"size\":{},\"theme\":{},\"overridden\":{}}}\n",
                    self.cursor.size(),
                    json_str(self.cursor.theme_name()),
                    self.cursor.size_overridden(),
                ))
            }
            Request::MoveCursor(x, y) => {
                self.injected_pointer_activity();
                let (x, y) = self.move_cursor_injected((f64::from(x), f64::from(y)));
                Ok(format!("{{\"ok\":true,\"x\":{x},\"y\":{y}}}\n"))
            }
            Request::MoveCursorRel(dx, dy) => {
                let (x, y) = self.move_cursor_rel(f64::from(dx), f64::from(dy));
                Ok(format!("{{\"ok\":true,\"x\":{x},\"y\":{y}}}\n"))
            }
            Request::Ping => Ok("{\"ok\":true,\"pong\":true}\n".to_string()),
            Request::CursorPosition => {
                let (x, y) = self.move_cursor_rel(0.0, 0.0);
                Ok(format!("{{\"ok\":true,\"x\":{x},\"y\":{y}}}\n"))
            }
            Request::CursorImage(known) => self.cursor_image_json(known),
            Request::Click(button) => {
                let (code, name) = match button {
                    ClickButton::Left => (BTN_LEFT, "left"),
                    ClickButton::Right => (BTN_RIGHT, "right"),
                    ClickButton::Middle => (BTN_MIDDLE, "middle"),
                };
                self.injected_pointer_activity();
                if !self.take_pointer_button(PointerUser::Player, ButtonState::Pressed) {
                    return Err("the mouse of the PC holds a button down".to_string());
                }
                // The same path a real mouse takes, so focus, panels, grabs and `click`
                // events for watchers all behave as for a physical click.
                self.pointer_button(code, ButtonState::Pressed, InputTime::now());
                self.pointer_button(code, ButtonState::Released, InputTime::now());
                let at = self
                    .seat
                    .get_pointer()
                    .map(|p| p.current_location())
                    .unwrap_or_default();
                Ok(format!(
                    "{{\"ok\":true,\"button\":\"{name}\",\"x\":{},\"y\":{}}}\n",
                    at.x.round() as i32,
                    at.y.round() as i32
                ))
            }
            Request::ClickHold(button, ms) => {
                self.injected_pointer_activity();
                if !self.take_pointer_button(PointerUser::Player, ButtonState::Pressed) {
                    return Err("the mouse of the PC holds a button down".to_string());
                }
                self.inject_click_hold(button.code(), ms)?;
                let at = self
                    .seat
                    .get_pointer()
                    .map(|p| p.current_location())
                    .unwrap_or_default();
                Ok(format!(
                    "{{\"ok\":true,\"button\":\"{}\",\"ms\":{},\"x\":{},\"y\":{}}}\n",
                    button.name(),
                    ms.map_or_else(|| "null".to_string(), |ms| ms.to_string()),
                    at.x.round() as i32,
                    at.y.round() as i32
                ))
            }
            Request::ClickRelease(button) => {
                let released = self.inject_click_release(button.map(ClickButton::code));
                let names: Vec<String> = released
                    .iter()
                    .map(|&code| match code {
                        BTN_LEFT => json_str("left"),
                        BTN_RIGHT => json_str("right"),
                        _ => json_str("middle"),
                    })
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"released\":[{}]}}\n",
                    names.join(",")
                ))
            }
            Request::Scroll(direction, clicks) => {
                self.injected_pointer_activity();
                if !self.take_pointer(PointerUser::Player) {
                    return Err("the mouse of the PC holds a button down".to_string());
                }
                self.inject_scroll(direction, clicks);
                let at = self
                    .seat
                    .get_pointer()
                    .map(|p| p.current_location())
                    .unwrap_or_default();
                Ok(format!(
                    "{{\"ok\":true,\"direction\":\"{}\",\"clicks\":{clicks},\"x\":{},\"y\":{}}}\n",
                    direction.name(),
                    at.x.round() as i32,
                    at.y.round() as i32
                ))
            }
            Request::TypeKey(key) => {
                self.inject_key(&key, None)?;
                Ok(format!("{{\"ok\":true,\"key\":{}}}\n", json_str(&key)))
            }
            Request::TypeKeyOnly(key, times) => {
                self.inject_key_only(&key, times)?;
                Ok(format!("{{\"ok\":true,\"key\":{}}}\n", json_str(&key)))
            }
            Request::HoldKey(key, ms) => {
                match ms {
                    Some(ms) => self.inject_key(&key, Some(ms))?,
                    None => self.inject_key_hold(&key)?,
                }
                Ok(format!(
                    "{{\"ok\":true,\"key\":{},\"ms\":{}}}\n",
                    json_str(&key),
                    ms.map_or_else(|| "null".to_string(), |ms| ms.to_string()),
                ))
            }
            Request::ReleaseKey(key) => {
                let released: Vec<String> = self
                    .inject_key_release_held(key.as_deref())
                    .iter()
                    .map(|name| json_str(name))
                    .collect();
                Ok(format!(
                    "{{\"ok\":true,\"released\":[{}]}}\n",
                    released.join(",")
                ))
            }
            // The connection has to stay open, which a reply can't express. `serve` handles
            // `watch` before it gets here.
            Request::Watch(_) => {
                Err("watch keeps the connection open, it has no single reply".to_string())
            }
            // Likewise, `serve` starts the stream before it gets here.
            Request::PointerStream => {
                Err("pointer-stream keeps the connection open, it has no single reply".to_string())
            }
            Request::WindowStream(_) => {
                Err("window-stream keeps the connection open, it has no single reply".to_string())
            }
            Request::PhoneCast(_) => {
                Err("phone-cast keeps the connection open, it has no single reply".to_string())
            }
        }
    }

    /// Every visible window, top-to-bottom stacking order. `windows`, `status` and the `watch`
    /// snapshot all come from here, so they can't disagree.
    pub(crate) fn window_list(&self) -> Vec<WindowInfo> {
        // Not shared (nothing else holds the list): it is handed over as it is, not copied.
        let list = self.window_list_shared();
        Arc::try_unwrap(list).unwrap_or_else(|shared| (*shared).clone())
    }

    /// [`JffState::window_list`] without a copy: while the list is shared, every caller gets
    /// the same one. For callers that only read it.
    pub(crate) fn window_list_shared(&self) -> Arc<Vec<WindowInfo>> {
        {
            let memo = self
                .window_list_memo
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let (true, Some(list)) = &*memo {
                return Arc::clone(list);
            }
        }
        let list = Arc::new(self.build_window_list());
        let mut memo = self
            .window_list_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if memo.0 {
            memo.1 = Some(Arc::clone(&list));
        }
        list
    }

    /// From now until [`Self::stop_sharing_window_list`], `window_list` is built once and
    /// handed out again: the publishers of one event-loop iteration all want the same list, and
    /// nothing they do changes a window.
    pub fn share_window_list(&self) {
        crate::zone!("share_window_list");
        *self
            .window_list_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (true, None);
    }

    /// Back to building `window_list` on every call.
    pub fn stop_sharing_window_list(&self) {
        *self
            .window_list_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (false, None);
    }

    fn build_window_list(&self) -> Vec<WindowInfo> {
        let focused = self.focused_window();
        self.desk
            .all_top_down()
            .filter(|entry| {
                let size = entry.window.geometry().size;
                size.w > 0 && size.h > 0
            })
            .map(|entry| self.window_info(&entry.window, Some(entry), focused.as_ref()))
            .collect()
    }

    /// The tiling containers on the shown workspace, oldest first, as `containers` lists them.
    fn container_list(&self) -> Vec<ContainerInfo> {
        let window_id = |window: &Window| window.user_data().get::<WindowId>().map(|id| id.0);
        self.desk
            .containers_on(self.current_workspace())
            .into_iter()
            .map(|container| {
                let of = |id| {
                    self.desk
                        .find_by_id(id)
                        .and_then(|entry| window_id(&entry.window))
                };
                ContainerInfo {
                    id: container.id().get(),
                    name: container.name().map(str::to_owned),
                    workspace: container.workspace() + 1,
                    output: Some(container.output().to_owned()).filter(|name| !name.is_empty()),
                    area: container.area(),
                    windows: self
                        .desk
                        .members(container.id())
                        .into_iter()
                        .filter_map(|entry| window_id(&entry.window))
                        .collect(),
                    focused: of(container.focused()),
                    maximized: container.maximized().and_then(of),
                }
            })
            .collect()
    }

    /// The container the window of `entry` is a member of, as a window says it.
    fn container_ref(&self, entry: &crate::desk::Entry<Window>) -> Option<ContainerRef> {
        let container = self.desk.container(entry.container?)?;
        Some(ContainerRef {
            id: container.id().get(),
            name: container.name().map(str::to_owned),
        })
    }

    /// Every visible window, as JSON objects, top-to-bottom stacking order.
    fn windows_json(&self) -> Vec<String> {
        self.window_list().iter().map(WindowInfo::to_json).collect()
    }

    fn workspace_reply(&self) -> String {
        format!(
            "{{\"ok\":true,\"workspace\":{},\"count\":{}}}\n",
            self.current_workspace() + 1,
            self.workspace_count()
        )
    }

    /// The window a request is about: the one with `id`, else the focused one.
    pub(crate) fn target_window(&self, id: Option<u64>) -> Result<Window, String> {
        match id {
            Some(id) => self
                .desk
                .find_by(|w| w.user_data().get::<WindowId>() == Some(&WindowId(id)))
                .map(|entry| entry.window.clone())
                .ok_or_else(|| format!("no window with id {id}")),
            None => self
                .focused_window()
                .ok_or_else(|| "no focused window".to_string()),
        }
    }

    /// The window a layout request is about: the window `id`, else the focused one when it is in a container, else the focused window of the only container on the shown workspace.
    fn layout_target(&self, id: Option<u64>) -> Result<Window, String> {
        if id.is_some() {
            return self.target_window(id);
        }
        let focused = self.focused_window();
        if focused
            .as_ref()
            .is_some_and(|w| self.desk.container_of(|c| c == w).is_some())
        {
            return self.target_window(None);
        }
        let containers = self.desk.containers_on(self.current_workspace());
        match containers.as_slice() {
            [only] => self
                .desk
                .find_by_id(only.focused())
                .map(|entry| entry.window.clone())
                .ok_or_else(|| "the container has no windows".to_string()),
            [] => Err("there is no tiling container on this workspace".to_string()),
            _ => Err("the focused window is not in a container and there are several: pass the id of a window of the one you mean".to_string()),
        }
    }

    /// The window that has the keyboard, if the keyboard is on a window (it can also be on a
    /// panel or launcher).
    pub fn focused_window(&self) -> Option<Window> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.desk
            .find_by(|w| w.toplevel().is_some_and(|t| *t.wl_surface() == focus))
            .map(|entry| entry.window.clone())
    }

    /// A window as a JSON object.
    fn window_json(&self, window: &Window) -> String {
        self.window_data(window, self.focused_window().as_ref())
            .to_json()
    }

    /// What's known about a window. `focused` is the window that has the keyboard (asked once by
    /// callers that describe many windows).
    fn window_data(&self, window: &Window, focused: Option<&Window>) -> WindowInfo {
        let entry = self.desk.find_by(|w| w == window);
        self.window_info(window, entry, focused)
    }

    /// [`JffState::window_data`] for a window whose desk entry is in hand (`None`: the window
    /// is not on the desk). Everything the desk knows is read from the entry itself: asking
    /// `Desk` by predicate searches the whole stack once per question, and this runs for every
    /// window on every event-loop iteration (`window_list`).
    fn window_info(
        &self,
        window: &Window,
        entry: Option<&crate::desk::Entry<Window>>,
        focused: Option<&Window>,
    ) -> WindowInfo {
        let id = window.user_data().get::<WindowId>().map_or(0, |id| id.0);
        let pos = entry.map(|e| e.pos).unwrap_or_default();
        let size = window.geometry().size;
        let maximized = entry.is_some_and(|e| self.desk.entry_is_maximized(e));
        let minimized = entry.is_some_and(|e| e.hidden.is_some() && !e.scratch);
        let focused = focused.is_some_and(|w| w == window);
        let workspace = entry.map_or(0, |e| e.workspace) + 1;

        let (mut app_id, mut title, mut fullscreen, mut tag, mut icon) =
            (None, None, false, None, None);
        if let Some(toplevel) = window.toplevel() {
            tag = crate::protocol::toplevel_tag::tag_of(toplevel.wl_surface());
            icon = crate::protocol::toplevel_icon::ipc_icon(toplevel.wl_surface());
            (app_id, title) = with_states(toplevel.wl_surface(), |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .map(|data| {
                        let data = data.lock().unwrap_or_else(|e| e.into_inner());
                        (data.app_id.clone(), data.title.clone())
                    })
                    .unwrap_or_default()
            });
            fullscreen = toplevel
                .with_pending_state(|state| state.states.contains(xdg_toplevel::State::Fullscreen));
        }

        let monitor = self.rect_for_window(pos, (size.w, size.h));
        let output = self
            .outputs
            .iter()
            .find(|o| output_rect(o) == monitor)
            .map(|o| o.name());

        WindowInfo {
            id,
            app_id,
            title,
            x: pos.0,
            y: pos.1,
            width: size.w,
            height: size.h,
            maximized,
            minimized,
            fullscreen,
            focused,
            urgent: self.is_urgent(window),
            always_on_top: entry.is_some_and(|e| self.desk.entry_is_above(e)),
            sticky: entry.is_some_and(|e| e.sticky),
            scratchpad: entry.is_some_and(|e| e.scratch),
            hidden: entry.is_some_and(|e| e.hidden.is_some()),
            frozen: self.is_window_frozen(window),
            output,
            workspace,
            pid: self.window_pid(window),
            container: entry.and_then(|e| self.container_ref(e)),
            tag,
            icon,
            pointer_locked: (focused && self.window_locks_pointer(window))
                || window
                    .toplevel()
                    .is_some_and(|toplevel| self.player_locks_pointer(toplevel.wl_surface())),
            seat: window
                .toplevel()
                .and_then(|toplevel| self.seat_of_surface(toplevel.wl_surface())),
        }
    }

    /// Whether `window` asked for attention and hasn't been focused since.
    pub fn is_urgent(&self, window: &Window) -> bool {
        window_is_urgent(window)
    }

    /// [`JffState::set_urgent`] on for `window`, and an open overview draws again to show the
    /// badge. Returns whether it changed.
    pub fn mark_urgent(&mut self, window: &Window) -> bool {
        let changed = self.set_urgent(window, true);
        // The overview draws a badge, a tab strip a dot.
        if changed && (self.overview_active() || self.desk.container_of(|w| w == window).is_some())
        {
            self.queue_redraw_all();
        }
        changed
    }

    /// The urgent window that asked last, on any workspace, hidden ones included.
    pub fn newest_urgent(&self) -> Option<Window> {
        use std::sync::atomic::Ordering::Relaxed;
        self.desk
            .all_top_down()
            .filter_map(|entry| {
                let since = entry.window.user_data().get::<Urgent>()?.0.load(Relaxed);
                (since != 0).then_some((since, &entry.window))
            })
            .max_by_key(|(since, _)| *since)
            .map(|(_, window)| window.clone())
    }

    /// Mark `window` as wanting attention (`true`) or clear it. Returns whether it changed. A
    /// window that asks again moves to the front of the line for `focus-urgent`.
    pub fn set_urgent(&self, window: &Window, on: bool) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if !on && window.user_data().get::<Urgent>().is_none() {
            return false;
        }
        window.user_data().insert_if_missing(Urgent::default);
        let flag = window.user_data().get::<Urgent>();
        flag.is_some_and(|u| {
            let next = if on {
                NEXT_URGENT.fetch_add(1, Relaxed)
            } else {
                0
            };
            (u.0.swap(next, Relaxed) != 0) != on
        })
    }

    /// Process id of the client that owns `window`, if the socket can tell.
    fn window_pid(&self, window: &Window) -> Option<u32> {
        // The pid of a client does not change, and asking the socket is a system call.
        if let Some(known) = window.user_data().get::<KnownPid>() {
            return Some(known.0);
        }
        let surface = window.toplevel()?.wl_surface();
        let client = surface.client()?;
        let pid = self.client_pid(&client)?;
        window.user_data().insert_if_missing(|| KnownPid(pid));
        Some(pid)
    }

    /// Every monitor, as `watch` and `outputs` describe them.
    fn output_list(&self) -> Vec<OutputInfo> {
        self.outputs
            .iter()
            .map(|output| {
                let (x, y, width, height) = output_rect(output);
                OutputInfo {
                    name: output.name(),
                    x,
                    y,
                    width,
                    height,
                    workspace: self.desk.current_on(&output.name()) + 1,
                    scanout: match &self.backend {
                        Backend::Tty(tty) => tty.scanning_out(output),
                        _ => false,
                    },
                    adaptive_sync: match &self.backend {
                        Backend::Tty(tty) => tty.adaptive_sync(output),
                        _ => false,
                    },
                    powered: self.output_powered(output),
                    idle_held: self.output_power.is_held(&output.name()),
                    color: self.output_color(&output.name()),
                    hdr: match (self.transient_outputs.hdr_peak(output), &self.backend) {
                        (Some(peak), _) => events::OutputHdr::virtual_monitor(peak),
                        (None, Backend::Tty(tty)) => tty.output_hdr(output, &self.config),
                        (None, Backend::Winit(_)) => self.winit_output_hdr(output),
                    },
                }
            })
            .collect()
    }

    /// The colors of the monitor `name`: its ICC profile (the config's) and what jff took from
    /// it. Without a profile, or with one that can't be read, that is sRGB.
    fn output_color(&self, name: &str) -> OutputColor {
        let profile = self
            .config
            .output(name)
            .and_then(|config| config.icc_profile.as_deref());
        let readable = profile.is_some() && self.color_management.monitor_has_profile(name);
        OutputColor::new(
            profile.map(|path| path.to_string_lossy().into_owned()),
            &self.color_management.monitor_description(name),
            readable,
        )
    }

    /// Everything `watch` reports, right now. The focus is the keyboard's (`focused_window()`),
    /// not the `focused_window` field, which only says what the user picked last.
    pub fn take_snapshot(&mut self) -> Snapshot {
        let keyboard = self.keyboard_info();
        let windows = self.window_list();
        // A window that has the keyboard but isn't in `windows` yet (no size) isn't announced
        // either, so a `focus` event never names a window the client hasn't been told about.
        let focused = windows.iter().find(|v| v.focused).map(|v| v.id);
        let outputs = self.output_list();
        Snapshot {
            windows,
            workspace: self.current_workspace() + 1,
            count: self.workspace_count(),
            focused,
            outputs,
            overview: self.overview_active(),
            overview_output: self.overview_output_name(),
            screenshot: self.screenshot.is_some(),
            locked: self.session_locked(),
            popups: self.popup_list(),
            layers: self.layer_list(),
            dbus_annotations: self.dbus_annotation_list(),
            keyboard,
            dragging: self
                .dragging_window
                .or_else(|| self.overview_dragged_view()),
        }
    }

    /// The layouts of the seat's keymap and the one in use. `code` and `variant` come from the
    /// config, so they're left out while a client's keymap is on the seat.
    pub(crate) fn keyboard_info(&mut self) -> KeyboardInfo {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return KeyboardInfo::default();
        };
        let (names, active) = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap_or_else(|e| e.into_inner());
            let names: Vec<String> = xkb
                .layouts()
                .map(|layout| xkb.layout_name(layout).to_owned())
                .collect();
            (names, xkb.active_layout().0 as usize)
        });
        let config = self.config.keyboard();
        let (layout, variant) = match self.active_virtual_keymap {
            Some(_) => ("", ""),
            None => (config.layout.as_str(), config.variant.as_str()),
        };
        KeyboardInfo::new(names, active, layout, variant)
    }

    /// Make the layout `target` names the one in use, and say what the keyboard looks like
    /// after. The focused client hears about it through the modifiers event.
    fn switch_keyboard_layout(&mut self, target: &LayoutTarget) -> Result<KeyboardInfo, String> {
        let keyboard = self.seat.get_keyboard().ok_or("there is no keyboard")?;
        let info = self.keyboard_info();
        let count = info.layouts.len();
        if count == 0 {
            return Err("the keyboard has no layouts".to_string());
        }
        let current = info.active.map_or(0, |index| index - 1);
        let next = match target {
            LayoutTarget::Next => (current + 1) % count,
            LayoutTarget::Prev => (current + count - 1) % count,
            LayoutTarget::Number(n) if (1..=count).contains(n) => n - 1,
            LayoutTarget::Number(n) => {
                return Err(format!("there is no layout {n}, there are {count}"));
            }
            LayoutTarget::Code(code) => info
                .layouts
                .iter()
                .position(|layout| {
                    layout
                        .code
                        .as_deref()
                        .is_some_and(|known| known.eq_ignore_ascii_case(code))
                })
                .ok_or_else(|| {
                    let codes: Vec<&str> = info
                        .layouts
                        .iter()
                        .filter_map(|layout| layout.code.as_deref())
                        .collect();
                    format!(
                        "{code:?} is not a layout of the keyboard, codes: {}",
                        codes.join(", ")
                    )
                })?,
        };
        keyboard.with_xkb_state(self, |mut context| context.set_layout(Layout(next as u32)));
        Ok(self.keyboard_info())
    }

    /// Every DBus annotation of a window, then those of apps that annotated themselves.
    fn dbus_annotation_list(&self) -> Vec<DbusAnnotationInfo> {
        use crate::protocol::xdg_dbus_annotation::{surface_annotations, DbusAnnotation};

        let info = |annotation: DbusAnnotation, window: Option<u64>, pid: Option<u32>| {
            let (service_name, object_path) = match annotation.address {
                Some(address) => (Some(address.service_name), Some(address.object_path)),
                None => (None, None),
            };
            DbusAnnotationInfo {
                id: annotation.id,
                window,
                pid,
                interface: annotation.interface,
                service_name,
                object_path,
            }
        };
        let mut out = Vec::new();
        for entry in self.desk.all_top_down() {
            let Some(toplevel) = entry.window.toplevel() else {
                continue;
            };
            let window = entry.window.user_data().get::<WindowId>().map(|id| id.0);
            let pid = self.window_pid(&entry.window);
            for annotation in surface_annotations(toplevel.wl_surface()) {
                out.push(info(annotation, window, pid));
            }
        }
        for (client, annotations) in self.dbus_annotation.all_client_annotations() {
            // `get_client` takes an object id, not a client id, so ask the backend directly.
            let backend = self.display_handle.backend_handle();
            let kept = backend.get_client_data(client.clone()).ok();
            let kept =
                kept.and_then(|data| data.downcast_ref::<crate::state::ClientState>()?.kept_pid);
            let pid = kept.or_else(|| {
                let creds = backend.get_client_credentials(client).ok()?;
                u32::try_from(creds.pid).ok()
            });
            for annotation in annotations {
                out.push(info(annotation, None, pid));
            }
        }
        out
    }

    /// Every mapped menu, of windows and of panels. Position is the menu's own top-left in the
    /// shared space.
    fn popup_list(&self) -> Vec<PopupInfo> {
        let mut out = Vec::new();
        let mut add = |root: &WlSurface,
                       origin: (i32, i32),
                       window,
                       layer,
                       layer_namespace: Option<String>| {
            for (popup, offset) in PopupManager::popups_for_surface(root) {
                if !is_mapped(popup.wl_surface()) {
                    continue;
                }
                let size = popup.geometry().size;
                out.push(PopupInfo {
                    id: surface_id(popup.wl_surface()),
                    window,
                    layer,
                    layer_namespace: layer_namespace.clone(),
                    x: origin.0 + offset.x,
                    y: origin.1 + offset.y,
                    width: size.w,
                    height: size.h,
                });
            }
        };
        for entry in self.desk.all_top_down() {
            let Some(toplevel) = entry.window.toplevel() else {
                continue;
            };
            let window = entry.window.user_data().get::<WindowId>().map(|id| id.0);
            add(toplevel.wl_surface(), entry.pos, window, None, None);
        }
        for output in &self.outputs {
            let (ox, oy, _, _) = output_rect(output);
            let map = layer_map_for_output(output);
            for surface in map.layers() {
                let Some(geo) = map.layer_geometry(surface) else {
                    continue;
                };
                let layer = Some(surface_id(surface.wl_surface()));
                let origin = (ox + geo.loc.x, oy + geo.loc.y);
                add(
                    surface.wl_surface(),
                    origin,
                    None,
                    layer,
                    Some(surface.namespace().to_string()),
                );
            }
        }
        out.sort_by_key(|p| p.id);
        out
    }

    /// Every mapped panel, bar, launcher and wallpaper, and the ones `layer-all hide` put aside.
    fn layer_list(&self) -> Vec<LayerInfo> {
        let mut out = Vec::new();
        for output in &self.outputs {
            let (ox, oy, _, _) = output_rect(output);
            let map = layer_map_for_output(output);
            for surface in map.layers() {
                let Some(geo) = map.layer_geometry(surface) else {
                    continue;
                };
                if !is_mapped(surface.wl_surface()) {
                    continue;
                }
                out.push(LayerInfo {
                    id: surface_id(surface.wl_surface()),
                    namespace: surface.namespace().to_string(),
                    layer: match surface.layer() {
                        Layer::Background => "background",
                        Layer::Bottom => "bottom",
                        Layer::Top => "top",
                        Layer::Overlay => "overlay",
                    }
                    .to_string(),
                    output: output.name(),
                    x: ox + geo.loc.x,
                    y: oy + geo.loc.y,
                    width: geo.size.w,
                    height: geo.size.h,
                    hidden: false,
                });
            }
        }
        for hidden in &self.hidden_layers {
            let (ox, oy, _, _) = output_rect(&hidden.output);
            let geo = hidden.geometry;
            out.push(LayerInfo {
                id: surface_id(hidden.layer.wl_surface()),
                namespace: hidden.layer.namespace().to_string(),
                layer: match hidden.layer.layer() {
                    Layer::Background => "background",
                    Layer::Bottom => "bottom",
                    Layer::Top => "top",
                    Layer::Overlay => "overlay",
                }
                .to_string(),
                output: hidden.output.name(),
                x: ox + geo.loc.x,
                y: oy + geo.loc.y,
                width: geo.size.w,
                height: geo.size.h,
                hidden: true,
            });
        }
        out.sort_by_key(|l| l.id);
        out
    }
}

// ---- watchers ---------------------------------------------------------------------------------

/// Bytes waiting to be written to a watcher: what its socket didn't take yet.
pub struct Outbox {
    pub pending: VecDeque<u8>,
    limit: usize,
}

impl Outbox {
    pub fn new(limit: usize) -> Self {
        Self {
            pending: VecDeque::new(),
            limit,
        }
    }

    /// Queue `bytes`. Returns false (and queues nothing) when that would go over the limit.
    pub fn enqueue(&mut self, bytes: &[u8]) -> bool {
        if self.pending.len().saturating_add(bytes.len()) > self.limit {
            return false;
        }
        self.pending.extend(bytes);
        true
    }

    /// Write as much as `to` takes. A full socket (`WouldBlock`) isn't an error, the rest stays
    /// queued for the next try. Any other error means the watcher is gone.
    pub fn flush<W: Write>(&mut self, to: &mut W) -> io::Result<()> {
        while !self.pending.is_empty() {
            match to.write(self.pending.make_contiguous()) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

/// The process id of a window's client, kept on the window once the socket has told it.
struct KnownPid(u32);

/// A client that sent `watch` and gets events (see `JffState::publish_events`).
pub struct Subscriber {
    pub id: u64,
    pub stream: UnixStream,
    pub groups: GroupSet,
    pub out: Outbox,
}

impl Subscriber {
    /// Queue `bytes` and write what the socket takes. False means drop this watcher.
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        if !self.out.enqueue(bytes) {
            tracing::warn!(
                "ipc watcher {} does not read its events (over {MAX_PENDING} bytes waiting), \
                 dropping it",
                self.id
            );
            return false;
        }
        self.flush()
    }

    /// Write what's queued. False means drop this watcher.
    pub fn flush(&mut self) -> bool {
        let mut conn: &UnixStream = &self.stream;
        match self.out.flush(&mut conn) {
            Ok(()) => true,
            Err(err) => {
                tracing::debug!("ipc watcher {} is gone: {err}", self.id);
                false
            }
        }
    }

    /// The socket became readable or writable: look for EOF, write what's queued. Whatever the
    /// client sends is read and thrown away. False means drop this watcher.
    pub fn service(&mut self) -> bool {
        let mut conn: &UnixStream = &self.stream;
        let mut chunk = [0u8; 512];
        let mut total = 0usize;
        loop {
            match conn.read(&mut chunk) {
                // EOF: the client went away, or closed its sending side (which ends a watch).
                Ok(0) => return false,
                Ok(n) => {
                    total += n;
                    if total > MAX_WATCH_INPUT {
                        tracing::warn!("ipc watcher {} keeps sending, dropping it", self.id);
                        return false;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        self.flush()
    }
}

impl Drop for Subscriber {
    /// Hang up for real: the event loop holds another handle to the same socket (to be woken
    /// by it), so just dropping this one wouldn't make the client see EOF.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl JffState {
    /// Tell watchers what changed since the last call. Runs once per event-loop iteration and
    /// does nothing but one `is_empty()` check while nobody watches.
    ///
    /// The previous snapshot is only kept while somebody watches (the first watcher's snapshot
    /// is the starting point), so the first diff is against what that watcher was told. Writes
    /// never block: whatever a socket doesn't take stays in the watcher's `Outbox` and goes out
    /// when the event loop says the socket is writable again.
    pub fn publish_events(&mut self) {
        if self.subscribers.is_empty() {
            self.pending_events.clear();
            return;
        }
        let new = self.take_snapshot();
        // The usual pass (a video commits, nothing a watcher reads changed): no diff to build,
        // the maps and sets of `diff` are only worth it when something differs.
        if self.pending_events.is_empty() && self.last_snapshot.as_ref() == Some(&new) {
            return;
        }
        let mut events: Vec<Event> = match self.last_snapshot.take() {
            Some(old) => events::diff(&old, &new),
            None => Vec::new(),
        };
        // Clicks happened before whatever changed because of them.
        if !self.pending_events.is_empty() {
            let mut clicks = std::mem::take(&mut self.pending_events);
            clicks.append(&mut events);
            events = clicks;
        }
        self.last_snapshot = Some(new);
        if events.is_empty() {
            return;
        }

        // Written once, copied to every watcher that wants the group.
        let lines: Vec<(Group, String)> = events
            .iter()
            .map(|event| (event.group(), format!("{}\n", event.to_json())))
            .collect();
        self.subscribers.retain_mut(|watcher| {
            let mut bytes = Vec::new();
            for (group, line) in &lines {
                if watcher.groups.contains(*group) {
                    bytes.extend_from_slice(line.as_bytes());
                }
            }
            bytes.is_empty() || watcher.send(&bytes)
        });
        self.subscribers_changed();
    }

    /// The watcher-facing publishers for the event loop: IPC events, the toplevel lists, workspaces
    /// and capture colors, at most once per `EVENTS_MIN_GAP`.
    ///
    /// Every wakeup used to build a full snapshot (every window, popup, layer and output), diff
    /// it, and compare every window's title, and a video wakes the loop on every commit and
    /// every vblank. A pass that is turned away sets a timer, so the loop wakes once the wait
    /// is over and the last change still goes out on an idle screen (same pattern as
    /// `app_restore_flush_soon`).
    pub fn publish_paced(&mut self) {
        crate::zone!("publish_paced");
        if self.publish_due() {
            self.publish_events();
            self.publish_ext_foreign_toplevels();
            // The same gate: each of these walks every window, and the loop wakes at the input rate.
            self.publish_foreign_toplevels();
            self.publish_ext_foreign_toplevel_pidfds();
            self.publish_ext_workspaces();
            self.refresh_capture_colors();
        }
    }

    /// Skip the wait of [`Self::publish_paced`] once: watchers should hear about a window that
    /// opened or closed right away.
    pub fn publish_now(&mut self) {
        self.events_published_at = None;
    }

    /// Have the main loop say when it wakes up while hwga is on, and only then.
    pub fn watch_hwga_passes(&mut self) {
        match (hwga::is_on(), self.hwga_passes.take()) {
            (true, None) => {
                self.hwga_passes = self
                    .loop_handle
                    .insert_source(hwga::PassStart, |_, _, _| {})
                    .ok();
            }
            (false, Some(token)) => self.loop_handle.remove(token),
            (_, token) => self.hwga_passes = token,
        }
    }

    /// Whether the publishers may run now. If not, a timer wakes the loop when they may.
    fn publish_due(&mut self) -> bool {
        // Watchers (the shell's bar, taskbar, overview) don't need more than ~10 updates a
        // second, and each pass builds a full snapshot, so a video playing on any output
        // would otherwise pay for it at 30 Hz.
        const EVENTS_MIN_GAP: std::time::Duration = std::time::Duration::from_millis(100);
        let now = std::time::Instant::now();
        if let Some(last) = self.events_published_at {
            let waited = now.duration_since(last);
            if waited < EVENTS_MIN_GAP {
                if !self.events_timer_armed {
                    self.events_timer_armed = true;
                    let timer = smithay::reexports::calloop::timer::Timer::from_duration(
                        EVENTS_MIN_GAP - waited,
                    );
                    let armed = self.loop_handle.insert_source(timer, |_, _, state| {
                        state.events_timer_armed = false;
                        smithay::reexports::calloop::timer::TimeoutAction::Drop
                    });
                    if armed.is_err() {
                        self.events_timer_armed = false;
                    }
                }
                return false;
            }
        }
        self.events_published_at = Some(now);
        true
    }

    /// Queue a `config-reload` event for watchers. Costs one `is_empty()` check while nobody
    /// watches.
    pub fn note_config_reload(&mut self, error: Option<String>) {
        if self.subscribers.is_empty() {
            return;
        }
        self.pending_events.push(Event::ConfigReload { error });
    }

    /// Queue a `click` event for watchers: the button, where the pointer was, and what was
    /// under it (a window, a panel's namespace, a panel's menu, or nothing). Costs one
    /// `is_empty()` check while nobody watches.
    pub fn record_click(&mut self, button: u32, pos: (f64, f64), under: Option<&Under>) {
        if self.subscribers.is_empty() {
            return;
        }
        let target = match under {
            Some(Under::Window(window, _, _)) => ClickTarget::Window {
                id: window.user_data().get::<WindowId>().map(|id| id.0),
                app_id: window.toplevel().and_then(|t| {
                    with_states(t.wl_surface(), |states| {
                        states
                            .data_map
                            .get::<XdgToplevelSurfaceData>()
                            .and_then(|d| {
                                d.lock().unwrap_or_else(|e| e.into_inner()).app_id.clone()
                            })
                    })
                }),
                title: window.toplevel().and_then(|t| {
                    with_states(t.wl_surface(), |states| {
                        states
                            .data_map
                            .get::<XdgToplevelSurfaceData>()
                            .and_then(|d| d.lock().unwrap_or_else(|e| e.into_inner()).title.clone())
                    })
                }),
            },
            Some(Under::Layer(layer, surface, _)) => {
                let output = self
                    .outputs
                    .iter()
                    .find(|o| {
                        layer_map_for_output(o)
                            .layers()
                            .any(|l| l.wl_surface() == layer.wl_surface())
                    })
                    .map(|o| o.name());
                ClickTarget::Layer {
                    id: surface_id(layer.wl_surface()),
                    namespace: layer.namespace().to_string(),
                    layer: match layer.layer() {
                        Layer::Background => "background",
                        Layer::Bottom => "bottom",
                        Layer::Top => "top",
                        Layer::Overlay => "overlay",
                    }
                    .to_string(),
                    output,
                    // The press landed on a menu of the panel, not the panel itself.
                    popup: surface != layer.wl_surface(),
                }
            }
            Some(Under::Pip(..)) | None => ClickTarget::None,
        };
        self.pending_events.push(Event::Click(ClickInfo {
            button,
            x: pos.0.round() as i32,
            y: pos.1.round() as i32,
            target,
        }));
    }

    /// Forget the snapshot when the last watcher is gone.
    fn subscribers_changed(&mut self) {
        if self.subscribers.is_empty() {
            self.last_snapshot = None;
        }
    }

    /// Add a watcher and write its snapshot. Returns its id, or `None` when it couldn't be
    /// written to.
    fn subscribe(&mut self, stream: UnixStream, groups: GroupSet) -> Option<u64> {
        // Bring the other watchers up to date first. Then `last_snapshot` is the state right
        // now, the new watcher starts from it, and the next diff holds only what comes later:
        // nobody gets an event twice and nobody misses one.
        self.publish_events();
        let snapshot = match &self.last_snapshot {
            Some(snapshot) => snapshot.clone(),
            None => {
                let snapshot = self.take_snapshot();
                self.last_snapshot = Some(snapshot.clone());
                snapshot
            }
        };

        let id = self.next_subscriber_id;
        self.next_subscriber_id += 1;
        let mut watcher = Subscriber {
            id,
            stream,
            groups,
            out: Outbox::new(MAX_PENDING),
        };
        let line = format!("{}\n", snapshot.to_json(groups));
        if !watcher.send(line.as_bytes()) {
            drop(watcher);
            self.subscribers_changed();
            return None;
        }
        self.subscribers.push(watcher);
        tracing::debug!("ipc watcher {id} added, {} in all", self.subscribers.len());
        Some(id)
    }

    /// The socket of watcher `id` is readable or writable. Returns false when the watcher is
    /// gone (or was already), so the caller stops watching its socket.
    fn subscriber_ready(&mut self, id: u64) -> bool {
        crate::zone!("subscriber_ready");
        let Some(index) = self.subscribers.iter().position(|w| w.id == id) else {
            return false;
        };
        if self.subscribers[index].service() {
            return true;
        }
        self.subscribers.remove(index);
        self.subscribers_changed();
        false
    }
}

// ---- the socket (compositor side) -------------------------------------------------------------

/// The directory the socket lives in: `$XDG_RUNTIME_DIR`, which only the user can reach, or
/// without it `<temp dir>/jff-<uid>`, a directory of ours with mode 0700 (the temp dir itself
/// is shared by everyone and a name in it can be taken by somebody else beforehand). The
/// private one is created when `create` is set (the compositor) and has to be a real
/// directory (not a link) of this user with mode exactly 0700 either way, else this is an
/// error and it is not used. The same code runs on both sides so that they agree on the path.
pub(crate) fn socket_dir(create: bool) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::temp_dir().join(format!("jff-{uid}"));
    if create {
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err).with_context(|| format!("cannot create {}", dir.display()))
            }
        }
    }
    let meta = std::fs::symlink_metadata(&dir)
        .with_context(|| format!("cannot look at {}", dir.display()))?;
    if let Some(why) = crate::primitives::private_dir::problem(
        meta.file_type().is_dir(),
        meta.uid(),
        meta.mode(),
        uid,
    ) {
        bail!("{} cannot be used for the ipc socket: {why}", dir.display());
    }
    Ok(dir)
}

/// Where the socket for the Wayland display `display` goes.
fn socket_path(display: &str) -> anyhow::Result<PathBuf> {
    Ok(socket_dir(true)?.join(format!("jff.{display}.sock")))
}

/// Sets the umask of the process and puts the old one back when dropped, on every way out.
/// The umask is process-wide, so this is only for startup, before other threads create files
/// at the same time.
struct UmaskGuard(rustix::fs::Mode);

impl UmaskGuard {
    fn set(mask: u32) -> Self {
        Self(rustix::process::umask(rustix::fs::Mode::from_raw_mode(
            mask,
        )))
    }
}

impl Drop for UmaskGuard {
    fn drop(&mut self) {
        rustix::process::umask(self.0);
    }
}

/// Start listening and export `JFF_SOCKET`. Returns the socket's path, to delete on exit.
pub fn init(handle: &LoopHandle<'static, JffState>, display: &str) -> anyhow::Result<PathBuf> {
    let path = socket_path(display)?;
    // A socket file left behind by a crashed jff.
    let _ = std::fs::remove_file(&path);
    // `bind` creates the file with the mode the umask leaves, so make it 0600 from the start
    // instead of fixing it afterwards. The umask is process-wide: this runs during startup,
    // before anything else makes files, and the guard puts it back on every way out.
    let listener = {
        let _umask = UmaskGuard::set(0o177);
        UnixListener::bind(&path).with_context(|| format!("cannot listen on {}", path.display()))?
    };
    listener.set_nonblocking(true)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;

    let clients = handle.clone();
    handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, _state| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => serve(&clients, stream),
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(err) => {
                            tracing::warn!("ipc accept failed: {err}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| anyhow::anyhow!("failed to watch the ipc socket: {}", e.error))?;

    std::env::set_var("JFF_SOCKET", &path);
    tracing::info!("ipc on JFF_SOCKET={}", path.display());
    Ok(path)
}

/// Read one request from `stream` as it arrives, answer it, hang up. Except `watch`, which
/// answers with a snapshot and keeps the stream (see `start_watch`).
fn serve(handle: &LoopHandle<'static, JffState>, stream: UnixStream) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    // The closure needs the loop handle too (to register a watcher's socket).
    let loop_handle = handle.clone();
    let mut request: Vec<u8> = Vec::new();
    let result = handle.insert_source(
        Generic::new(stream, Interest::READ, Mode::Level),
        move |_, stream, state| {
            crate::zone!("ipc: request");
            let mut conn: &UnixStream = &**stream;
            let mut chunk = [0u8; 512];
            loop {
                let finished = match conn.read(&mut chunk) {
                    // The client is done sending: whatever came is the request.
                    Ok(0) => true,
                    Ok(n) => {
                        request.extend_from_slice(&chunk[..n]);
                        if request.len() > MAX_REQUEST {
                            return Ok(PostAction::Remove);
                        }
                        request.contains(&b'\n')
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        return Ok(PostAction::Continue);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return Ok(PostAction::Remove),
                };
                if finished {
                    let text = String::from_utf8_lossy(&request);
                    let line = text.lines().next().unwrap_or("");
                    let reply = match parse_request(line) {
                        Ok(Request::Watch(groups)) => {
                            start_watch(&loop_handle, state, conn, &groups);
                            // Its own source took over, this one has nothing left to do.
                            return Ok(PostAction::Remove);
                        }
                        Ok(Request::PointerStream) => {
                            // Whatever the client already sent after the first line belongs
                            // to the stream.
                            let rest = request
                                .iter()
                                .position(|&b| b == b'\n')
                                .map_or_else(Vec::new, |i| request[i + 1..].to_vec());
                            let _ = conn.write_all(b"{\"ok\":true,\"stream\":\"pointer\"}\n");
                            start_pointer_stream(&loop_handle, conn, rest);
                            return Ok(PostAction::Remove);
                        }
                        Ok(Request::WindowStream(opts)) => {
                            start_window_stream_ipc(&loop_handle, state, conn, opts);
                            return Ok(PostAction::Remove);
                        }
                        Ok(Request::PhoneCast(opts)) => {
                            // Frames may already follow the request line.
                            let rest = request
                                .iter()
                                .position(|&b| b == b'\n')
                                .map_or_else(Vec::new, |i| request[i + 1..].to_vec());
                            crate::feature::phone_cast::start_phone_cast_ipc(
                                &loop_handle,
                                state,
                                conn,
                                opts,
                                rest,
                            );
                            return Ok(PostAction::Remove);
                        }
                        Ok(parsed) => {
                            let quiet = parsed.leaves_screen_alone();
                            let reply = state.ipc_reply(parsed);
                            // a command may have moved, focused or changed anything (a ping
                            // or a query changes nothing: it must not cost a frame)
                            if !quiet {
                                state.queue_redraw_all();
                            }
                            reply
                        }
                        Err(message) => error_reply(&message),
                    };
                    // Replies are small: if the client can't take one, drop it.
                    let _ = conn.write_all(reply.as_bytes());
                    return Ok(PostAction::Remove);
                }
            }
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc client not served: {}", err.error);
    }
}

/// Make `conn` a watcher: write its snapshot, then keep it for `JffState::publish_events`.
///
/// The event loop gets its own handle to the socket, edge-triggered for reading and writing.
/// Reading tells us at once when the client hangs up (the watcher is forgotten without waiting
/// for the next event). Writing tells us when a socket that was full has room again, so events
/// that didn't fit go out even if jff is otherwise idle. Retrying on every loop iteration
/// instead would cost work while nothing changes, and would leave the tail of a burst unsent
/// until something else woke the loop.
fn start_watch(
    handle: &LoopHandle<'static, JffState>,
    state: &mut JffState,
    conn: &UnixStream,
    groups: &[Group],
) {
    let (Ok(kept), Ok(polled)) = (conn.try_clone(), conn.try_clone()) else {
        tracing::warn!("ipc watcher not served: cannot duplicate the socket");
        return;
    };
    let Some(id) = state.subscribe(kept, GroupSet::from_groups(groups)) else {
        return;
    };
    let result = handle.insert_source(
        Generic::new(polled, Interest::BOTH, Mode::Edge),
        move |_, _, state| {
            Ok(if state.subscriber_ready(id) {
                PostAction::Continue
            } else {
                // Gone, or dropped for being too slow: this handle closes with the source.
                PostAction::Remove
            })
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc watcher not served: {}", err.error);
        // Not watching its socket means nobody notices it going away: drop it now.
        if let Some(index) = state.subscribers.iter().position(|w| w.id == id) {
            state.subscribers.remove(index);
            state.subscribers_changed();
        }
    }
}

/// `pointer-stream`: keep `conn` and run the requests that come in on it, one per line.
///
/// For a remote mouse, where a connection, a reply and a redraw per request would cost more than
/// the move. A move that works gets no reply (an error does), every other request is answered. Everything that arrived since
/// the last time the loop looked is handled together: `move-cursor-rel` lines are added up into
/// one move, and any other request first applies the moves before it, so a move then a click
/// still clicks where the move ended. One redraw is queued for the whole batch.
fn start_pointer_stream(handle: &LoopHandle<'static, JffState>, conn: &UnixStream, first: Vec<u8>) {
    let Ok(polled) = conn.try_clone() else {
        tracing::warn!("ipc pointer stream not served: cannot duplicate the socket");
        return;
    };
    let mut pending = first;
    let result = handle.insert_source(
        Generic::new(polled, Interest::READ, Mode::Level),
        move |_, stream, state| {
            let mut conn: &UnixStream = &**stream;
            let mut hung_up = false;
            let mut chunk = [0u8; 4096];
            while pending.len() < MAX_STREAM_READ {
                match conn.read(&mut chunk) {
                    Ok(0) => {
                        hung_up = true;
                        break;
                    }
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return Ok(PostAction::Remove),
                }
            }

            // The complete lines (all of it once the client has hung up: the last line may
            // have no newline), the rest waits for the next read.
            let end = if hung_up {
                pending.len()
            } else {
                pending
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map_or(0, |i| i + 1)
            };
            let complete: Vec<u8> = pending.drain(..end).collect();
            if pending.len() > MAX_REQUEST {
                return Ok(PostAction::Remove);
            }

            let text = String::from_utf8_lossy(&complete);
            let mut rel = (0.0_f64, 0.0_f64);
            let mut ran = false;
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                match parse_request(line) {
                    Ok(Request::MoveCursorRel(dx, dy)) => {
                        rel.0 += f64::from(dx);
                        rel.1 += f64::from(dy);
                        ran = true;
                    }
                    Ok(Request::Watch(_) | Request::PointerStream) => {
                        let message = "watch and pointer-stream cannot run inside a pointer-stream";
                        let _ = conn.write_all(error_reply(message).as_bytes());
                    }
                    Ok(other) => {
                        if rel != (0.0, 0.0) {
                            state.move_cursor_rel(rel.0, rel.1);
                            rel = (0.0, 0.0);
                        }
                        // A move that works is not answered, anything else is: the client
                        // reads those in order, so `cursor-position` is also a barrier.
                        let silent = matches!(other, Request::MoveCursor(..));
                        let is_ping = matches!(other, Request::Ping);
                        let reply = state.ipc_reply(other);
                        if !is_ping {
                            ran = true;
                        }
                        if !silent || !reply.starts_with("{\"ok\":true") {
                            let _ = conn.write_all(reply.as_bytes());
                        }
                    }
                    Err(message) => {
                        let _ = conn.write_all(error_reply(&message).as_bytes());
                    }
                }
            }
            if rel != (0.0, 0.0) {
                state.move_cursor_rel(rel.0, rel.1);
            }
            if ran {
                state.queue_redraw_all();
            }
            Ok(if hung_up {
                PostAction::Remove
            } else {
                PostAction::Continue
            })
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc pointer stream not served: {}", err.error);
    }
}

/// `window-stream`: start the H.264 stream, send the initial JSON header, and keep watching the
/// IPC connection for client hangup (unless `detach` was requested for `ws=`).
fn start_window_stream_ipc(
    handle: &LoopHandle<'static, JffState>,
    state: &mut JffState,
    mut conn: &UnixStream,
    opts: crate::feature::window_stream::StreamOptions,
) {
    let (stream_id, detach) = match state.start_window_stream(conn, opts) {
        Ok(started) => started,
        Err(message) => {
            let _ = conn.write_all(error_reply(&message).as_bytes());
            return;
        }
    };
    if detach {
        return;
    }
    let Ok(polled) = conn.try_clone() else {
        state.stop_window_stream(stream_id);
        return;
    };
    let result = handle.insert_source(
        Generic::new(polled, Interest::READ, Mode::Level),
        move |_, stream, state| {
            let mut conn: &UnixStream = &**stream;
            let mut buf = [0u8; 256];
            loop {
                match conn.read(&mut buf) {
                    Ok(0) => {
                        state.stop_window_stream(stream_id);
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => {
                        for word in buf[..n].split(|b| *b == b'\n') {
                            match crate::feature::window_stream::parse_stream_word(word) {
                                Some(crate::feature::window_stream::StreamWord::Keyframe) => {
                                    state.request_stream_keyframe(stream_id);
                                }
                                Some(crate::feature::window_stream::StreamWord::Bitrate(kbps)) => {
                                    state.set_stream_bitrate(stream_id, kbps);
                                }
                                None => {}
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        return Ok(PostAction::Continue);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        state.stop_window_stream(stream_id);
                        return Ok(PostAction::Remove);
                    }
                }
            }
        },
    );
    if let Err(err) = result {
        tracing::warn!("ipc window stream not served: {}", err.error);
        state.stop_window_stream(stream_id);
    }
}

// ---- the command line client (`jff msg ...`) --------------------------------------------------

/// The socket of a running jff: `$JFF_SOCKET`, else the first live `jff.*.sock` in the runtime
/// directory.
fn find_socket() -> anyhow::Result<UnixStream> {
    if let Some(path) = std::env::var_os("JFF_SOCKET") {
        return UnixStream::connect(&path)
            .with_context(|| format!("cannot connect to {}", Path::new(&path).display()));
    }
    let dir = socket_dir(false)?;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("jff.") && name.ends_with(".sock") {
            if let Ok(stream) = UnixStream::connect(entry.path()) {
                return Ok(stream);
            }
        }
    }
    bail!("no running jff found (JFF_SOCKET is not set)")
}

/// The leading `--pretty` / `-p` and `--compact` / `-c` flags of `jff msg`, and the rest. The
/// flag is `Some(true)` for pretty, `Some(false)` for compact, `None` when none was given (a
/// terminal gets pretty, anything else compact). Only leading words count: after the command
/// they are its arguments (`spawn-sh ls -c`). The last flag wins.
pub fn split_style(args: &[String]) -> (Option<bool>, &[String]) {
    let mut style = None;
    let mut rest = args;
    while let Some((first, tail)) = rest.split_first() {
        match first.as_str() {
            "--pretty" | "-p" => style = Some(true),
            "--compact" | "-c" => style = Some(false),
            _ => break,
        }
        rest = tail;
    }
    (style, rest)
}

/// What `jff msg` prints for the reply or event `text`: as it is, or each line of JSON in it
/// indented. Text that is not a JSON object stays as it was.
fn render(text: &str, pretty_print: bool) -> String {
    if !pretty_print {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() * 2);
    for line in text.lines() {
        if line.starts_with('{') {
            out.push_str(&pretty(line));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// The commands for the help text, in groups: the command with its arguments, and what it does.
const HELP_GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "Windows",
        &[
            ("windows", "list every window"),
            ("focused", "the focused window"),
            ("window-info [ID]", "details of a window"),
            ("focus ID", "focus a window"),
            (
                "focus-urgent",
                "focus the window that asked for attention last",
            ),
            ("close [ID]", "close a window"),
            ("maximize [ID]", "maximize a window"),
            ("unmaximize [ID]", "restore a maximized window"),
            ("toggle-maximize [ID]", "toggle maximize"),
            ("minimize [ID]", "put a window out of sight"),
            ("unminimize [ID]", "bring a minimized window back"),
            (
                "move-to-scratchpad [ID]",
                "put a window into the scratchpad",
            ),
            ("scratchpad [ID]", "show or hide a scratchpad window"),
            ("fullscreen [ID]", "make a window fullscreen"),
            ("unfullscreen [ID]", "leave fullscreen"),
            (
                "window-scale off|WxH|FACTOR [ASPECT] [FILTER] [ID]",
                "draw a fullscreen window at a render size",
            ),
            (
                "window-fps off|N [ID]",
                "hold a window's frame callbacks to N frames a second",
            ),
            ("always-on-top [ID]", "keep a window above the others"),
            ("not-always-on-top [ID]", "stop keeping a window above"),
            ("toggle-always-on-top [ID]", "toggle always on top"),
            ("sticky [ID]", "show a window on every workspace"),
            ("unsticky [ID]", "keep a window on its workspace only"),
            ("toggle-sticky [ID]", "toggle sticky"),
            ("tag [NAME] [ID]", "tag a window, or show its tag"),
            ("untag [ID]", "remove the tag of a window"),
        ],
    ),
    (
        "Workspaces and monitors",
        &[
            ("workspaces", "list the workspaces"),
            ("workspace N|next|prev", "go to a workspace"),
            ("move-to-workspace N [ID]", "send a window to workspace N"),
            ("outputs", "list the monitors"),
            (
                "output create [WxH] [fps=N] [hdr[=PEAK]]",
                "make a virtual monitor (transient output)",
            ),
            ("output remove NAME", "remove a virtual monitor"),
            ("focus-monitor MONITOR", "focus a monitor"),
            ("move-to-monitor MONITOR [ID]", "send a window to a monitor"),
            (
                "move-workspace-to-monitor MONITOR",
                "send the workspace to a monitor",
            ),
        ],
    ),
    (
        "Containers and layouts",
        &[
            ("containers", "list the tiling containers"),
            ("move-to-container N [ID]", "put a window into a container"),
            (
                "container-with OTHER [ID]",
                "share a container with another window",
            ),
            ("leave-container [ID]", "take a window out of its container"),
            ("layout-save NAME [ID]", "save the layout of a container"),
            ("layout-apply NAME [ID]", "apply a saved layout"),
            ("layout-list", "list the saved layouts"),
            ("layout-delete NAME", "delete a saved layout"),
        ],
    ),
    (
        "Clipboard",
        &[
            ("clipboard-history", "list the copies jff kept"),
            ("clipboard-select ID", "make a kept copy the clipboard"),
            ("clipboard-clear", "forget every kept copy"),
            ("pick-list JSON", "show a list at the text cursor to insert from"),
            ("pick-list-step [N]", "mark another entry of that list"),
        ],
    ),
    (
        "Screenshots",
        &[
            ("screenshot-area", "pick an area and capture it"),
            ("screenshot-fullscreen", "capture the screen"),
            ("screenshot-window [ID]", "capture a window"),
            (
                "window-thumbnail ID [MAXW MAXH [own] [raw]]",
                "small PNG of a window, for previews",
            ),
            (
                "window-stream ID|focused [OPTIONS]",
                "stream a window as H.264 Access Units (GPU VAAPI / x264) over IPC or ws=[HOST:]PORT",
            ),
            (
                "output-stream MONITOR [OPTIONS]",
                "stream a whole monitor, takes what window-stream takes and cursor=on|off",
            ),
            ("window-streams", "list the active streams"),
            ("window-stream-stop [ID|all]", "stop active stream(s)"),
        ],
    ),
    (
        "Other",
        &[
            ("status", "the state of the compositor"),
            ("hotkeys", "the global hotkeys clients have bound"),
            ("theme", "the colours of the `theme` block of the config"),
            ("spawn PROGRAM [ARGS]", "run a program"),
            ("spawn-sh COMMAND LINE", "run a command line in the shell"),
            (
                "run-on-seat NAME PROGRAM [ARGS]",
                "run a program with a mouse and keyboard focus of its own",
            ),
            ("seat NAME [ACTION]", "use the mouse and keyboard of a seat"),
            ("move-cursor X Y", "move the pointer"),
            (
                "move-cursor-rel DX DY",
                "move the pointer relative to where it is",
            ),
            ("cursor-position", "where the pointer is"),
            ("cursor-image [NUMBER]", "the cursor as pixels"),
            ("ping", "answer at once, to test the connection"),
            (
                "pointer-stream",
                "keep the connection open for many pointer requests (remote mouse)",
            ),
            (
                "open-on MONITOR NAME=VALUE",
                "open the windows of programs with that in their environment there",
            ),
            (
                "output-scale MONITOR [SCALE]",
                "read or set a monitor's scale, without relighting it",
            ),
            (
                "output on|off|toggle MONITOR",
                "take a monitor out of jff or bring it back",
            ),
            (
                "dpms [on|off|toggle|get] [MONITOR]",
                "switch monitors off and on",
            ),
            (
                "cursor-size [get|set N|up|down|reset]",
                "read or change the cursor size",
            ),
            ("click left|right|middle", "click a button"),
            ("scroll up|down|left|right [N]", "turn the mouse wheel"),
            ("type-key KEY", "press and release a key, like a or ctrl+c"),
            (
                "type-key-only KEY [N]",
                "the same without the modifiers you hold",
            ),
            (
                "hold-key KEY [MS]",
                "hold a key, for MS milliseconds or until release-key",
            ),
            ("release-key [KEY]", "let go of a key hold-key holds"),
            (
                "click-hold left|right|middle [MS]",
                "hold a mouse button, for MS milliseconds or until click-release",
            ),
            (
                "click-release [left|right|middle]",
                "let go of a button click-hold holds",
            ),
            ("show-desktop", "minimize every window on this monitor, again to bring them back"),
            ("toggle-overview", "open or close the overview"),
            (
                "layer-all hide|unhide|get",
                "hide panels and give their room to windows, bring them back, or list layers",
            ),
            (
                "hdr on|off|toggle [MONITOR]",
                "turn HDR on a monitor on or off",
            ),
            (
                "sdr-white [+|-]NITS [MONITOR]",
                "set SDR white on an HDR monitor",
            ),
            (
                "hdr-set MONITOR KEY VALUE",
                "change an HDR setting of a monitor",
            ),
            (
                "hdr-reset MONITOR",
                "HDR settings back to the config file's",
            ),
            ("stats", "frame statistics"),
            (
                "hwga [on|off|reset|last]",
                "how long the steps of jff take",
            ),
            (
                "zoom [PERCENT|reset]",
                "zoom the screen in (10) or out (-10) by a percentage, or reset it",
            ),
            ("toggle-stats", "show or hide the statistics"),
            (
                "toggle-damage-view",
                "point out what is drawn again",
            ),
            ("quit", "quit jff"),
            (
                "restart",
                "start jff again, apps with keep-alive stay open",
            ),
            (
                "brightness [get|up [N]|down [N]|set N] [MONITOR]",
                "read or change the panel's backlight",
            ),
        ],
    ),
];

/// The help text of `jff msg`.
fn usage() -> String {
    let width = HELP_GROUPS
        .iter()
        .flat_map(|(_, commands)| commands.iter())
        .map(|(command, _)| command.len())
        .max()
        .unwrap_or(0);
    let mut out = String::from(
        "Usage: jff msg [--pretty|--compact] <command> [args]\n       \
         jff msg [--pretty|--compact] watch [GROUP...]\n\n\
         ID is a window id (see `windows`), the focused window when left out.\n",
    );
    for (title, commands) in HELP_GROUPS {
        out.push_str(&format!("\n{title}:\n"));
        for (command, what) in *commands {
            out.push_str(&format!("  {command:<width$}  {what}\n"));
        }
    }
    out.push_str(&format!(
        "\nwatch [GROUP...]: print events as they happen. Groups: {}\n\
         MONITOR: {}\n",
        Group::NAMES,
        MonitorTarget::WORDS
    ));
    out
}

/// `jff msg <command...>`: send the command, print the reply. Returns the exit code.
pub fn client(args: &[String]) -> anyhow::Result<i32> {
    let (style, args) = split_style(args);
    if matches!(
        args.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        print!("{}", usage());
        return Ok(0);
    }
    if args.is_empty() {
        eprint!("{}", usage());
        return Ok(2);
    }
    let pretty_print = style.unwrap_or_else(|| io::stdout().is_terminal());
    if args[0] == "watch" {
        return watch_client(args, pretty_print);
    }
    if matches!(args[0].as_str(), "window-stream" | "output-stream") {
        return window_stream_client(args, pretty_print);
    }
    if args[0] == "nested-x" {
        return nested_x_client(args);
    }
    if args[0] == "run-on-seat" {
        return run_on_seat_client(&args[1..]);
    }
    let mut stream = find_socket()?;
    stream.write_all(args.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;
    stream.shutdown(Shutdown::Write)?;

    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    // `--pretty` asks for JSON.
    let table = match args {
        _ if style.is_some() || !pretty_print => None,
        [hwga] if hwga == "hwga" => hwga::table(&reply),
        [hwga, last] if hwga == "hwga" && last == "last" => {
            crate::primitives::hwga_frames::last_table(&reply)
        }
        _ => None,
    };
    print!("{}", table.unwrap_or_else(|| render(&reply, pretty_print)));
    Ok(if reply.starts_with("{\"ok\":true") {
        0
    } else {
        1
    })
}

/// The name and the program of `run-on-seat NAME [--] PROG [ARG...]`.
fn split_run_on_seat(words: &[String]) -> Result<(&str, &[String]), String> {
    const USAGE: &str = "usage: run-on-seat NAME [--] PROG [ARG...], or run-on-seat NAME nested-x WxH [...] -- PROG [ARG...]";
    let (name, program) = words.split_first().ok_or(USAGE)?;
    if name != "auto" {
        crate::input::player_seat::check_name(name)?;
    }
    let program = match program {
        [dashes, rest @ ..] if dashes == "--" => rest,
        all => all,
    };
    if program.is_empty() {
        return Err(USAGE.to_string());
    }
    Ok((name, program))
}

/// `nested-x WxH … -- PROG` with `seat=NAME` after the size.
fn nested_on_seat(name: &str, words: &[String]) -> Vec<String> {
    let mut words = words.to_vec();
    if words.len() > 2 {
        words.insert(2, format!("seat={name}"));
    }
    words
}

/// The command line that runs `program` on the seat `name`, once its X server is there.
fn on_seat_command(name: &str, display: Option<&str>, program: Vec<String>) -> Vec<String> {
    const WAIT: &str =
        "n=0; while [ ! -S \"$0\" ] && [ $n -lt 50 ]; do sleep 0.1; n=$((n+1)); done; exec \"$@\"";
    let mut words = Vec::new();
    if let Some(display) = display {
        let socket = format!("/tmp/.X11-unix/X{}", display.trim_start_matches(':'));
        words.extend(["sh".to_string(), "-c".to_string(), WAIT.to_string(), socket]);
    }
    words.push("env".to_string());
    words.push(format!("{}={name}", crate::input::player_seat::SEAT_VAR));
    words.extend(display.map(|display| format!("DISPLAY={display}")));
    words.extend(program);
    words
}

/// The text of `key` in the reply to `request`, `Err` with the reply of a jff that refuses it.
fn ask_for(request: &str, key: &str) -> anyhow::Result<Result<Option<String>, String>> {
    let mut stream = find_socket()?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    if !reply.starts_with("{\"ok\":true") {
        return Ok(Err(reply));
    }
    let found = reply
        .split_once(&format!("\"{key}\":\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(text, _)| text.to_owned());
    Ok(Ok(found))
}

/// `jff msg run-on-seat`: jff readies the seat, and the program runs here, in place of this
/// process, with its arguments and environment (a Steam launch option).
fn run_on_seat_client(args: &[String]) -> anyhow::Result<i32> {
    use std::os::unix::process::CommandExt;
    let (name, program) = match split_run_on_seat(args) {
        Ok(found) => found,
        Err(err) => {
            eprintln!("{err}");
            return Ok(2);
        }
    };
    let run = |words: &[String]| {
        let err = std::process::Command::new(&words[0])
            .args(&words[1..])
            .exec();
        eprintln!("could not start {}: {err}", words[0]);
        Ok(127)
    };
    let name = if name == "auto" {
        // A game must start whatever is wrong here.
        match ask_for(&format!("seat auto {}", std::process::id()), "seat") {
            Ok(Ok(Some(name))) => name,
            _ => return run(program),
        }
    } else {
        name.to_owned()
    };
    if program[0] == "nested-x" {
        return nested_x_client(&nested_on_seat(&name, program));
    }
    match ask_for(&format!("seat {name} x11"), "display")? {
        Ok(display) => run(&on_seat_command(
            &name,
            display.as_deref(),
            program.to_vec(),
        )),
        Err(reply) => {
            print!("{}", render(&reply, io::stdout().is_terminal()));
            Ok(1)
        }
    }
}

/// `jff msg nested-x WxH [...] -- PROG [ARG...]`: jff starts the Xwayland, and the game runs
/// here, in this process's environment, which is what a Steam launch option needs. Returns the
/// game's exit code.
fn nested_x_client(args: &[String]) -> anyhow::Result<i32> {
    let Some(split) = args.iter().position(|a| a == "--") else {
        eprintln!("usage: nested-x WxH [fit|stretch|fill|integer] [linear|nearest|fsr1|cas] [sharp=0-100] [fps=1-1000] [seat=NAME] -- PROG [ARG...]");
        return Ok(2);
    };
    let program = &args[split + 1..];
    if program.is_empty() {
        eprintln!("nested-x needs a program after `--`");
        return Ok(2);
    }
    // The program stays here, with its arguments as they are, so spaces in them survive.
    let mut request: Vec<&str> = args[..split].iter().map(String::as_str).collect();
    request.extend(["client", "--"]);
    let mut stream = find_socket()?;
    stream.write_all(request.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    let display = reply
        .split_once("\"display\":\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(display, _)| display.to_owned());
    let pid = reply
        .split_once("\"pid\":")
        .map(|(_, rest)| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|digits| digits.parse::<u32>().ok());
    match (reply.starts_with("{\"ok\":true"), display, pid) {
        (true, Some(display), Some(pid)) => Ok(crate::feature::nested_x::run_as_client(
            &display, pid, program,
        )),
        _ => {
            print!("{}", render(&reply, io::stdout().is_terminal()));
            Ok(1)
        }
    }
}

/// `jff msg watch [group...]`: print every line jff sends as it arrives. Returns the exit code:
/// 0 when the connection closed or stdout did (`| head -1`), 1 for an error reply.
fn watch_client(args: &[String], pretty_print: bool) -> anyhow::Result<i32> {
    let mut stream = find_socket()?;
    stream.write_all(args.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;
    // Unlike other commands, the sending side stays open: jff takes EOF as the end of the watch.

    let mut events = BufReader::new(stream);
    let mut stdout = io::stdout().lock();
    let mut line = Vec::new();
    let mut first = true;
    loop {
        line.clear();
        match events.read_until(b'\n', &mut line) {
            Ok(0) => {
                if first {
                    eprintln!("jff closed the connection without an answer");
                    return Ok(1);
                }
                return Ok(0);
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
        // `write_all` and `flush` instead of `print!`: a closed stdout is an error to handle,
        // not a panic.
        let written = if pretty_print {
            // An empty line after each event, since an event is now many lines.
            let text = render(&String::from_utf8_lossy(&line), true);
            stdout
                .write_all(text.as_bytes())
                .and_then(|()| stdout.write_all(b"\n"))
        } else {
            stdout.write_all(&line)
        };
        let written = written.and_then(|()| stdout.flush());
        match written {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return Ok(0),
            Err(err) => return Err(err.into()),
        }
        if first && line.starts_with(b"{\"ok\":false") {
            return Ok(1);
        }
        first = false;
    }
}

/// `jff msg window-stream ...`: prints the initial JSON status (to stdout for `ws=`, or stderr
/// before piping binary H.264 frames to stdout for IPC mode).
fn window_stream_client(args: &[String], pretty_print: bool) -> anyhow::Result<i32> {
    let mut stream = find_socket()?;
    stream.write_all(args.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;

    let mut reader = BufReader::new(stream);
    let mut first_line = Vec::new();
    match reader.read_until(b'\n', &mut first_line) {
        Ok(0) => {
            eprintln!("jff closed the connection without an answer");
            return Ok(1);
        }
        Ok(_) => {}
        Err(err) => return Err(err.into()),
    }
    let header_text = String::from_utf8_lossy(&first_line);
    if first_line.starts_with(b"{\"ok\":false") {
        // not into the player the video is piped to
        eprint!("{}", render(&header_text, pretty_print));
        return Ok(1);
    }

    if header_text.contains("\"stream\":\"websocket\"") {
        print!("{}", render(&header_text, pretty_print));
        let _ = io::stdout().flush();
        let mut rest = [0u8; 256];
        loop {
            match reader.read(&mut rest) {
                Ok(0) => return Ok(0),
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Ok(0),
            }
        }
    }

    eprint!("{header_text}");
    if io::stdout().is_terminal() {
        eprintln!(
            "refusing to write binary H.264 stream to a terminal; pipe stdout or use ws=PORT"
        );
        return Ok(1);
    }

    let mut stdout = io::stdout().lock();
    let buffered = reader.buffer();
    if !buffered.is_empty() {
        if let Err(err) = stdout.write_all(buffered) {
            if err.kind() == io::ErrorKind::BrokenPipe {
                return Ok(0);
            }
            return Err(err.into());
        }
        let n = buffered.len();
        reader.consume(n);
    }
    let mut inner = reader.into_inner();
    let mut buf = [0u8; 65536];
    loop {
        match inner.read(&mut buf) {
            Ok(0) => return Ok(0),
            Ok(n) => {
                if let Err(err) = stdout.write_all(&buf[..n]).and_then(|()| stdout.flush()) {
                    if err.kind() == io::ErrorKind::BrokenPipe {
                        return Ok(0);
                    }
                    return Err(err.into());
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
}
