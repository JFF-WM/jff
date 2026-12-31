//! Touchscreens (wl_touch).
//!
//! Every finger goes to the client under it as `wl_touch` events. The compositor's own
//! behaviour (click-to-focus and raise, the overview, screenshot selection, panels taking the
//! keyboard, Alt+drag) is written for a pointer, so the *primary* finger, the first one down,
//! also drives the seat pointer: it follows the finger and "presses" the left button for as
//! long as the finger is down. Like for the pen (`tablet.rs`), that pointer has no focus, so
//! clients get touch events and never wl_pointer events for the same finger.
//!
//! A client that answers a touch with `xdg_toplevel.move` / `resize` (a titlebar drag) gets
//! its window moved by the same pointer grabs a mouse drag uses. The press carries the serial
//! of the `wl_touch.down`, which is how the request is recognised. The client's touch
//! sequence is then cancelled, as the protocol describes, and the finger belongs to the grab.
//!
//! A touchscreen covers the monitor `input { touchscreen { map-to-output … } }` names for it,
//! else the one it is built into (by the model in its name, or by its size), else the built-in
//! panel, else the first monitor. A turned or scaled monitor is handled by
//! `absolute_on_output`, which undoes the turn on the position the panel reports.
//!
//! Three fingers down are the compositor's own gesture (`primitives::touch::TouchGesture`),
//! like the three-finger touchpad swipe: sideways the workspaces follow them, up opens the overview,
//! down closes it. When the third finger lands, the client gets `wl_touch.cancel`, a press
//! the first finger made on the pointer side is let go, and every finger belongs to the
//! gesture until all are up. That also means a client never sees a three-finger pinch.
//!
//! A client that never bound `wl_touch` would be deaf to all of this, so the primary finger
//! over such a client is passed on as `wl_pointer` events: a tap clicks, a drag scrolls, a long
//! press is a right click and a tap followed by a drag holds the left button (see
//! `primitives/touch_mouse.rs`). Other fingers are not emulated, and the pointer leaves the
//! client when the finger lifts.
//!
//! A finger that starts in the top-left corner of a monitor and swipes diagonally away from it
//! opens the overview, the touchscreen's hot corner (`hot-corner { touch-size }`). The app has
//! the finger until the swipe counts, then it is cancelled like for the three-finger gesture.
//! A tap in the corner, or a drag along an edge, is never taken.
//!
//! Virtual touchscreens (`protocol/ext_virtual_touch.rs`) use the same functions, with slots of
//! their own.
//!
//! Not done yet: Alt+drag keeping its first press from the client.

use std::time::Instant;

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Device, Event, InputBackend, InputTime,
    TouchEvent, TouchSlot,
};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::input::pointer::{AxisFrame, GrabStartData, MotionEvent as PointerMotionEvent};
use smithay::input::touch::{DownEvent, MotionEvent, OrientationEvent, ShapeEvent, UpEvent};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Logical, Point, Serial, SERIAL_COUNTER};
use smithay::wayland::compositor::{get_parent, get_role};
use smithay::wayland::shell::xdg::XDG_POPUP_ROLE;

use super::{BTN_LEFT, BTN_RIGHT};
use crate::desk::WindowMode;
use crate::feature::outputs::output_rect;
use crate::primitives::layout;
use crate::primitives::touch::{touch_output_mapped, Finger, Screen, GESTURE_FINGERS};
use crate::primitives::touch_mouse::{Lifted, Moved, LONG_PRESS};
use crate::state::JffState;

/// A subsurface no thicker than this (px) is a title bar or an edge an app draws around itself.
const DECORATION: i32 = 64;

impl JffState {
    /// The monitor the touchscreen called `device` covers, as an index into the outputs.
    pub(crate) fn touch_monitor(&self, device: &str) -> Option<usize> {
        let screens: Vec<Screen> = self
            .outputs
            .iter()
            .map(|output| {
                let physical = output.physical_properties();
                Screen {
                    name: output.name(),
                    model: physical.model,
                    mm: (physical.size.w, physical.size.h),
                }
            })
            .collect();
        let wanted = self.config.input().touch_output_for(device);
        let mm = self.touch_sizes.get(device).copied();
        touch_output_mapped(&screens, wanted, device, mm)
    }

    /// Where a finger is in shared space. A touchscreen covers one monitor edge to edge.
    fn touch_position<B: InputBackend, E: AbsolutePositionEvent<B>>(
        &self,
        event: &E,
    ) -> Option<Point<f64, Logical>> {
        let rects = self.output_rects();
        let index = self.touch_monitor(&event.device().name())?;
        let rect = rects.get(index)?;
        let pos = self.absolute_on_output::<B, _>(self.outputs.get(index)?, event)
            + Point::from((rect.0 as f64, rect.1 as f64));
        Some(layout::clamp_to_rects((pos.x, pos.y), &self.pointer_bounds()).into())
    }

    /// Whether `p` is in the corner a finger starts the hot corner swipe in: `touch-size` px at
    /// the top-left of a monitor the hot corner is on for, and not on one it is blocked on.
    fn touch_corner_at(&self, p: Point<f64, Logical>) -> bool {
        let Some(hot) = self.config.hot_corner() else {
            return false;
        };
        if hot.touch_size <= 0 {
            return false;
        }
        self.outputs
            .iter()
            .filter(|output| hot.monitors.is_empty() || hot.monitors.contains(&output.name()))
            .map(output_rect)
            .find(|rect| {
                layout::contains(layout::hot_corner_rect(*rect, hot.touch_size), (p.x, p.y))
            })
            .is_some_and(|rect| !self.hot_corner_blocked(rect))
    }

    /// Move the seat pointer to the primary finger, without giving any client pointer focus.
    /// No hot corners: the corner of a touchscreen is where the close button of a maximized
    /// window is.
    ///
    /// `focus` is `None` except for pointer emulation, where the client under the finger is
    /// the pointer's focus.
    fn touch_move_pointer(
        &mut self,
        pos: Point<f64, Logical>,
        time: InputTime,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
    ) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        pointer.motion(
            self,
            focus,
            &PointerMotionEvent {
                location: pos,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
        self.update_toplevel_drag();
    }

    /// The overview or the screenshot selection has the input: clients don't get the touch.
    fn touch_modal(&self) -> bool {
        self.overview_active() || self.screenshot.is_some()
    }

    /// `pos` is on a surface of the client whose menu holds the pointer. A tap there belongs
    /// to the menu: as a pointer press with no pointer focus it would read as a click outside
    /// the menu and close it before the menu saw the touch.
    fn touch_in_popup_grab(&self, pos: Point<f64, Logical>) -> bool {
        let Some(grab) = self.popup_grab.as_ref() else {
            return false;
        };
        self.pointer_focus_under(pos)
            .is_some_and(|(surface, _)| surface.id().same_client_as(&grab.root.id()))
    }

    /// `pos` is on the client whose menu is open, but not on a menu. The client is supposed to
    /// close it then, and some only do that for a mouse (Firefox).
    fn touch_beside_popup(&self, pos: Point<f64, Logical>) -> bool {
        let Some(grab) = self.popup_grab.as_ref() else {
            return false;
        };
        self.pointer_focus_under(pos).is_some_and(|(surface, _)| {
            surface.id().same_client_as(&grab.root.id()) && {
                let mut root = surface;
                while let Some(parent) = get_parent(&root) {
                    root = parent;
                }
                get_role(&root) != Some(XDG_POPUP_ROLE)
            }
        })
    }

    /// Whether the client that owns `surface` has a `wl_touch` object. Asked of the protocol
    /// objects themselves, as nothing else says whether a client bound one. A client that
    /// can't be looked at counts as having one: it gets touches as before.
    pub(super) fn client_has_touch(&self, surface: &WlSurface) -> bool {
        let Some(client) = surface.client() else {
            return true;
        };
        let mut found = false;
        let walked =
            self.display_handle
                .backend_handle()
                .with_all_objects_for(client.id(), |object| {
                    if object.interface().name == "wl_touch" {
                        found = true;
                    }
                });
        walked.is_err() || found
    }

    /// The compositor takes every finger down for its own gesture: the client's touch is
    /// cancelled, and presses held on the pointer side are let go.
    fn touch_begin_gesture(&mut self, time: InputTime) {
        self.overview_forget_press();
        let owed = self.fingers.settle_all();
        self.touch_send_cancel(&owed);
        for finger in owed {
            self.touch_release_pointer(&finger, time);
        }
    }

    /// `wl_touch.cancel` for the clients that have one of `fingers`.
    fn touch_send_cancel(&mut self, fingers: &[Finger<TouchSlot, WlSurface>]) {
        let Some(touch) = self.seat.get_touch() else {
            return;
        };
        let mut any = false;
        for finger in fingers.iter().filter(|finger| finger.forwarded) {
            // Smithay cancels only the touches with an event since the last frame: give it one.
            self.touch_sent = true;
            touch.motion(
                self,
                None,
                &MotionEvent {
                    slot: finger.slot,
                    location: finger.at.into(),
                    time: InputTime::now(),
                },
            );
            any = true;
        }
        if any {
            // That was their frame too.
            self.touch_sent = false;
            touch.cancel(self);
        }
    }

    /// Let go of what the pointer side of `finger` holds: its press, and the focus a pointer
    /// emulation gave a client.
    fn touch_release_pointer(&mut self, finger: &Finger<TouchSlot, WlSurface>, time: InputTime) {
        if finger.pressed {
            self.pointer_button_with(
                BTN_LEFT,
                ButtonState::Released,
                time,
                SERIAL_COUNTER.next_serial(),
            );
        }
        if finger.emulated {
            let lifted = self.touch_mouse.cancel();
            self.touch_scroll_end(lifted, time);
            self.touch_move_pointer(Point::from(finger.at), time, None);
        }
    }

    /// Whether a drag on `surface` of an app without touch is one of the mouse: on the title bar
    /// or the edge it draws itself, in fullscreen (a game), or with a modifier held.
    fn touch_wants_button(&self, surface: &WlSurface) -> bool {
        let held = self
            .seat
            .get_keyboard()
            .map(|keyboard| keyboard.modifier_state())
            .is_some_and(|mods| mods.ctrl || mods.alt || mods.shift || mods.logo);
        if held {
            return true;
        }
        if get_parent(surface).is_some() {
            let size = with_renderer_surface_state(surface, |state| state.surface_size()).flatten();
            return size.is_some_and(|size| size.w.min(size.h) <= DECORATION);
        }
        self.desk
            .find_by(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .is_some_and(|entry| entry.mode == WindowMode::Fullscreen)
    }

    /// Look again when the finger has rested long enough for a right click.
    fn touch_wait_long_press(&mut self) {
        let timer = Timer::from_duration(LONG_PRESS);
        let added = self.loop_handle.insert_source(timer, |_, _, state| {
            if state.touch_mouse.long_press(Instant::now()) {
                // Not a tap on a text field.
                state.osk.when.cancel_tap();
                state.touch_click(BTN_RIGHT, InputTime::now());
            }
            TimeoutAction::Drop
        });
        if let Err(err) = added {
            tracing::warn!("no timer for a long press: {}", err.error);
        }
    }

    /// Click `button` where the finger is.
    fn touch_click(&mut self, button: u32, time: InputTime) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.pointer_button_with(button, state, time, SERIAL_COUNTER.next_serial());
        }
    }

    /// Scroll what is under the pointer so that it goes along with the finger.
    fn touch_scroll(&mut self, dx: f64, dy: f64, time: InputTime) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        self.sync_pointer_mods();
        let mut frame = AxisFrame::new(time).source(AxisSource::Finger);
        if dx != 0.0 {
            frame = frame.value(Axis::Horizontal, -dx);
        }
        if dy != 0.0 {
            frame = frame.value(Axis::Vertical, -dy);
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// The finger that scrolled is gone: the client may let the content roll on.
    fn touch_scroll_end(&mut self, lifted: Lifted, time: InputTime) {
        let (Lifted::ScrollEnd { across }, Some(pointer)) = (lifted, self.seat.get_pointer())
        else {
            return;
        };
        let axis = if across {
            Axis::Horizontal
        } else {
            Axis::Vertical
        };
        let frame = AxisFrame::new(time).source(AxisSource::Finger).stop(axis);
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    pub(crate) fn touch_down<B: InputBackend>(&mut self, event: &B::TouchDownEvent) {
        if let Some(pos) = self.touch_position::<B, _>(event) {
            self.touch_down_at(event.slot(), pos, event.time());
        }
    }

    /// Input from a virtual touchscreen came in, `down` when a finger landed: what
    /// `process_input_event` does for a real one. The cursor stays for the fingers of a player.
    pub(crate) fn touch_activity(&mut self, down: bool, player: bool) {
        self.idle_notifier_state.notify_activity(&self.seat);
        if down && self.output_power.waits_for_input() {
            self.wake_dpms_outputs();
        }
        if !player {
            self.cursor.set_touch_hidden(true);
        }
    }

    /// A finger landed at `pos`, in shared space.
    pub(crate) fn touch_down_at(
        &mut self,
        slot: TouchSlot,
        pos: Point<f64, Logical>,
        time: InputTime,
    ) {
        if self.player_touch_down(slot, pos, time) {
            return;
        }
        // One serial for the pointer press and the client's `touch.down`.
        let serial = SERIAL_COUNTER.next_serial();
        let modal = self.touch_modal();

        // A finger whose lift never came (a lost event): let it go first, so nothing stays
        // pressed.
        if let Some(stale) = self.fingers.up(slot) {
            self.touch_settle(slot, stale, time);
        }
        let primary = self.fingers.down(slot);
        if let Some(finger) = self.fingers.get_mut(slot) {
            finger.at = (pos.x, pos.y);
        }
        self.osk_touch_down(pos, primary);
        // Only a lone finger can swipe out of the corner.
        if primary && !modal && self.screenshot.is_none() {
            let inside = self.touch_corner_at(pos);
            self.touch_corner.begin(slot, (pos.x, pos.y), inside);
        } else {
            self.touch_corner.cancel();
        }

        // Three fingers are the compositor's gesture. Once it is going, fingers that join
        // it belong to it too.
        if self.touch_gesture.is_active() {
            self.touch_gesture.add(slot, (pos.x, pos.y));
            return;
        }
        let allowed = !self.session_locked() && self.screenshot.is_none();
        if self.touch_gesture.begin(self.fingers.positions(), allowed) {
            self.swipe_axis.reset();
            self.touch_begin_gesture(time);
            return;
        }

        // The tap closes the menu and does nothing else.
        if primary && !modal && self.touch_beside_popup(pos) {
            self.end_popup_grab();
            return;
        }

        // A client with no `wl_touch` gets the primary finger as a pointer.
        let emulated = if primary && !modal {
            self.pointer_focus_under(pos)
                .filter(|(surface, _)| !self.client_has_touch(surface))
        } else {
            None
        };
        if primary {
            self.touch_move_pointer(pos, time, emulated.clone());
            if emulated.is_some() {
                // The first one only enters. kitty has no use for a click before a move.
                self.touch_move_pointer(pos, time, emulated.clone());
            }
            // The overview and the screenshot selection act on the press themselves. An open
            // menu keeps a tap on itself to the menu alone (see `touch_in_popup_grab`),
            // unless the client is getting a pointer, which sees the tap as it is.
            let direct = emulated
                .as_ref()
                .is_none_or(|(surface, _)| self.touch_wants_button(surface));
            let press = self
                .touch_mouse
                .down((pos.x, pos.y), direct, Instant::now());
            if !press {
                self.touch_wait_long_press();
            } else if modal || emulated.is_some() || !self.touch_in_popup_grab(pos) {
                self.pointer_button_with(BTN_LEFT, ButtonState::Pressed, time, serial);
                if let Some(finger) = self.fingers.get_mut(slot) {
                    finger.pressed = true;
                }
            }
        }
        if emulated.is_some() {
            if let Some(finger) = self.fingers.get_mut(slot) {
                finger.emulated = true;
            }
            return;
        }
        if modal {
            return;
        }

        // Asked after the press: it may have raised a window or closed a menu.
        let under = self.pointer_focus_under(pos);
        let Some(touch) = self.seat.get_touch() else {
            return;
        };
        if let Some(finger) = self.fingers.get_mut(slot) {
            finger.forwarded = true;
            finger.target = under.as_ref().map(|(surface, _)| surface.clone());
        }
        if let Some((surface, _)) = &under {
            self.stamp_touch(surface, time);
        }
        self.input_serials
            .note(serial, under.as_ref().map(|(surface, _)| surface));
        self.touch_sent = true;
        touch.down(
            self,
            under,
            &DownEvent {
                slot,
                location: pos,
                serial,
                time,
            },
        );
    }

    pub(crate) fn touch_motion<B: InputBackend>(&mut self, event: &B::TouchMotionEvent) {
        let slot = event.slot();
        if self.fingers.get(slot).is_none() {
            return;
        }
        if let Some(pos) = self.touch_position::<B, _>(event) {
            self.touch_motion_at(slot, pos, event.time());
        }
    }

    /// A finger moved to `at`, in shared space. Outside the monitors the client still gets it as
    /// it is, jff itself keeps the finger at the edge.
    pub(crate) fn touch_motion_at(
        &mut self,
        slot: TouchSlot,
        at: Point<f64, Logical>,
        time: InputTime,
    ) {
        if self.player_touch_motion(slot, at, time) {
            return;
        }
        let Some(finger) = self.fingers.get(slot) else {
            return;
        };
        self.osk.when.moved((at.x, at.y));
        let (forwarded, target, emulated) =
            (finger.forwarded, finger.target.clone(), finger.emulated);
        let pos: Point<f64, Logical> =
            layout::clamp_to_rects((at.x, at.y), &self.pointer_bounds()).into();
        if let Some(finger) = self.fingers.get_mut(slot) {
            finger.at = (pos.x, pos.y);
        }
        if self.touch_gesture.is_active() {
            let swipe = self.touch_gesture.moved(slot, (pos.x, pos.y));
            // Once a finger lifted, the slide goes on by itself.
            if self.fingers.len() >= GESTURE_FINGERS {
                self.swipe_moved(self.touch_gesture.delta(), swipe, true);
            }
            return;
        }
        if self.touch_corner.moved(slot, (pos.x, pos.y)) {
            // Like the three-finger gesture: the app's touch is cancelled, and the overview
            // takes over from the finger.
            self.touch_begin_gesture(time);
            self.open_overview();
            return;
        }
        if self.fingers.is_primary(slot) {
            let moved = self.touch_mouse.moved((pos.x, pos.y));
            if emulated {
                match moved {
                    Moved::Pointer => {}
                    Moved::Nothing => return,
                    Moved::Scroll(dx, dy) => {
                        self.touch_scroll(dx, dy, time);
                        return;
                    }
                }
            }
            let focus = if emulated {
                self.pointer_focus_under(pos)
            } else {
                None
            };
            self.touch_move_pointer(pos, time, focus);
        }
        if !forwarded {
            return;
        }
        let Some(touch) = self.seat.get_touch() else {
            return;
        };
        if let Some(surface) = &target {
            self.stamp_touch(surface, time);
        }
        let under = self.pointer_focus_under(pos);
        self.touch_sent = true;
        touch.motion(
            self,
            under,
            &MotionEvent {
                slot,
                location: at,
                time,
            },
        );
    }

    pub(crate) fn touch_up<B: InputBackend>(&mut self, event: &B::TouchUpEvent) {
        self.touch_up_at(event.slot(), event.time());
    }

    pub(crate) fn touch_up_at(&mut self, slot: TouchSlot, time: InputTime) {
        if self.player_touch_up(slot, time) {
            return;
        }
        let primary = self.fingers.is_primary(slot);
        let Some(finger) = self.fingers.up(slot) else {
            return;
        };
        let now = Instant::now();
        self.osk.when.up(now);
        self.touch_corner.cancel();
        if primary {
            let rested = self.touch_mouse.rested(now);
            let lifted = self.touch_mouse.up(now);
            if finger.emulated && lifted == Lifted::Click {
                self.touch_click(BTN_LEFT, time);
            }
            self.touch_scroll_end(lifted, time);
            if rested && finger.pressed && self.overview_active() {
                self.overview_long_press(finger.at.into(), time);
            }
        }
        self.touch_settle(slot, finger, time);
        if self.touch_gesture.is_active() {
            self.touch_gesture.lift(slot);
            self.slide_release();
            if self.fingers.is_empty() {
                self.touch_gesture.end();
            }
        }
    }

    /// Give back what a finger that is gone was owed: the client its `touch.up`, the pointer
    /// side the release of the press.
    fn touch_settle(
        &mut self,
        slot: TouchSlot,
        finger: Finger<TouchSlot, WlSurface>,
        time: InputTime,
    ) {
        if finger.forwarded {
            if let Some(touch) = self.seat.get_touch() {
                if let Some(surface) = &finger.target {
                    self.stamp_touch(surface, time);
                }
                let serial = SERIAL_COUNTER.next_serial();
                self.input_serials.note(serial, finger.target.as_ref());
                self.touch_sent = true;
                touch.up(self, &UpEvent { slot, serial, time });
            }
        }
        self.touch_release_pointer(&finger, time);
    }

    /// The client that has the finger `slot`, when all its `wl_touch` objects know the events for
    /// the form of a finger (version 6).
    fn touch_takes_form(&self, slot: TouchSlot) -> bool {
        let client = self
            .fingers
            .get(slot)
            .filter(|finger| finger.forwarded)
            .and_then(|finger| finger.target.as_ref()?.client());
        let (Some(client), Some(touch)) = (client, self.seat.get_touch()) else {
            return false;
        };
        let known = touch
            .client_touch(&client)
            .all(|touch| touch.version() >= 6);
        known
    }

    /// The ellipse a finger covers, its diameters in logical pixels.
    pub(crate) fn touch_shape(&mut self, slot: TouchSlot, major: f64, minor: f64) {
        if !self.touch_takes_form(slot) {
            return;
        }
        if let Some(touch) = self.seat.get_touch() {
            self.touch_sent = true;
            touch.shape(self, &ShapeEvent { slot, major, minor });
        }
    }

    /// How far that ellipse is turned, in degrees.
    pub(crate) fn touch_orientation(&mut self, slot: TouchSlot, orientation: f64) {
        if !self.touch_takes_form(slot) {
            return;
        }
        if let Some(touch) = self.seat.get_touch() {
            self.touch_sent = true;
            touch.orientation(self, &OrientationEvent { slot, orientation });
        }
    }

    /// The end of a batch of finger events that belong together.
    pub(crate) fn touch_frame(&mut self) {
        self.player_touch_frame();
        // Fingers jff keeps or passes on as a mouse are no news to a client's touch.
        if !std::mem::take(&mut self.touch_sent) {
            return;
        }
        if let Some(touch) = self.seat.get_touch() {
            touch.frame(self);
        }
    }

    /// The device dropped every touch (a palm, a suspend): clients get a cancel, and a press
    /// the compositor still holds for the primary finger is let go.
    pub(crate) fn touch_cancel(&mut self, time: InputTime) {
        if self.touch_gesture.is_active() {
            self.slide_release();
        }
        self.touch_gesture.end();
        let fingers = self.fingers.clear();
        self.touch_send_cancel(&fingers);
        for finger in fingers {
            self.touch_release_pointer(&finger, time);
        }
    }

    /// The fingers in `slots` are gone without a lift, those of other devices stay. A client
    /// that loses one loses all its touches: that is what `wl_touch.cancel` says.
    pub(crate) fn touch_cancel_slots(&mut self, slots: &[TouchSlot], time: InputTime) {
        self.player_touch_cancel(slots, time);
        let gone: Vec<Finger<TouchSlot, WlSurface>> = slots
            .iter()
            .filter_map(|slot| self.fingers.up(*slot))
            .collect();
        if gone.is_empty() {
            return;
        }
        self.touch_corner.cancel();
        if self.touch_gesture.is_active() {
            for finger in &gone {
                self.touch_gesture.lift(finger.slot);
            }
            self.slide_release();
            if self.fingers.is_empty() {
                self.touch_gesture.end();
            }
        }
        let mut cancelled = gone.clone();
        for (slot, _) in self.fingers.positions() {
            let Some(finger) = self.fingers.get_mut(slot) else {
                continue;
            };
            let same_client = finger.target.as_ref().is_some_and(|target| {
                gone.iter()
                    .filter_map(|finger| finger.target.as_ref())
                    .any(|lost| lost.id().same_client_as(&target.id()))
            });
            if finger.forwarded && same_client {
                cancelled.push(finger.clone());
                finger.forwarded = false;
                finger.target = None;
            }
        }
        self.touch_send_cancel(&cancelled);
        for finger in &gone {
            self.touch_release_pointer(finger, time);
        }
    }

    /// The pointer grab a touch counts as, for a client's `xdg_toplevel.move` / `resize` that
    /// answers a touch of its own surface: the press the client reacts to has `serial` as
    /// its `wl_touch.down`. Start data like the other grabs the compositor starts itself
    /// (no focus: the client must not see the drag).
    pub(crate) fn touch_interactive_start(
        &self,
        client_surface: &WlSurface,
        serial: Serial,
    ) -> Option<GrabStartData<JffState>> {
        let touch = self.seat.get_touch()?;
        if !touch.has_grab(serial) {
            return None;
        }
        let start = touch.grab_start_data()?;
        let same_client = start
            .focus
            .as_ref()
            .is_some_and(|(focus, _)| focus.id().same_client_as(&client_surface.id()));
        same_client.then(|| GrabStartData {
            focus: None,
            button: BTN_LEFT,
            location: start.location,
        })
    }

    /// A move or resize started from the touch `serial` belongs to: from now on the finger
    /// drives a compositor grab, and the client's sequence is cancelled (`wl_touch.cancel`).
    /// Does nothing for a request that answers a mouse press.
    pub(crate) fn touch_taken_by_grab(&mut self, serial: Serial) {
        let Some(touch) = self.seat.get_touch() else {
            return;
        };
        if !touch.has_grab(serial) {
            return;
        }
        let fingers: Vec<_> = self
            .fingers
            .positions()
            .into_iter()
            .filter_map(|(slot, _)| self.fingers.get(slot).cloned())
            .collect();
        self.fingers.detach_all();
        self.touch_send_cancel(&fingers);
    }
}
