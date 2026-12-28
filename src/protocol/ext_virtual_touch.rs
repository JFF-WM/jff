//! ext-virtual-touch-v1 (staging, wayland-protocols MR 559): lets a client (remote desktop, test
//! tools) make touchscreens and put fingers on them.
//!
//! The fingers take the road of real ones (`input/touch.rs`), so click-to-focus, the overview,
//! menus, the three-finger gesture and the pointer emulation for clients without `wl_touch` all
//! work with them. Each finger gets a slot of its own on the seat, so ids of two devices never
//! meet. Updates wait for `frame`, as the protocol says.
//!
//! A client that can do this controls the whole desktop, so the global is hidden from sandboxed
//! clients (see `crate::state::is_sandboxed`). The seat argument is ignored, jff has one seat,
//! which never goes away: `finished` is never sent.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use smithay::backend::input::{InputTime, TouchSlot};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::Point;

use super::ext_virtual_touch_bindings::server::ext_virtual_touch_manager_v1::{
    self, ExtVirtualTouchManagerV1,
};
use super::ext_virtual_touch_bindings::server::ext_virtual_touch_v1::{
    self, Error, ExtVirtualTouchV1,
};
use crate::primitives::layout;
use crate::primitives::virtual_touch::{ContactError, Contacts, Update};
use crate::state::JffState;

/// The first seat slot of a virtual finger, far above those of real touchscreens.
const FIRST_SLOT: u32 = 1000;

pub struct VirtualTouchManager {
    _global: GlobalId,
    /// Slots in use by virtual fingers.
    slots: BTreeSet<u32>,
}

impl VirtualTouchManager {
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            _global: display.create_global::<JffState, ExtVirtualTouchManagerV1, ()>(1, ()),
            slots: BTreeSet::new(),
        }
    }

    /// The lowest free slot.
    fn take_slot(&mut self) -> u32 {
        let mut slot = FIRST_SLOT;
        for used in &self.slots {
            if *used != slot {
                break;
            }
            slot += 1;
        }
        self.slots.insert(slot);
        slot
    }
}

/// One virtual touchscreen.
#[derive(Default)]
pub struct VirtualTouch(Mutex<Device>);

#[derive(Default)]
struct Device {
    contacts: Contacts,
    /// The seat slot of every finger that is down, `None` for one that went down outside the
    /// monitors, which nothing gets to see.
    down: HashMap<i32, Option<u32>>,
}

fn seat_slot(slot: u32) -> TouchSlot {
    Some(slot).into()
}

impl JffState {
    /// `frame`: hand the updates to the seat.
    fn virtual_touch_frame(&mut self, data: &VirtualTouch) {
        let (updates, mut down) = {
            let mut device = data.0.lock().unwrap();
            (device.contacts.frame(), std::mem::take(&mut device.down))
        };
        if !updates.is_empty() {
            let touches = updates
                .iter()
                .any(|update| matches!(update, Update::Down { .. }));
            let slot_of = |id: &i32| down.get(id).copied().flatten().map(seat_slot);
            let player = updates.iter().all(|update| match update {
                Update::Down { at, .. } => self.is_player_touch(None, (*at).into()),
                Update::Up { id, .. }
                | Update::Motion { id, .. }
                | Update::Shape { id, .. }
                | Update::Orientation { id, .. } => slot_of(id)
                    .is_none_or(|slot| self.is_player_touch(Some(slot), Point::default())),
            });
            self.touch_activity(touches, player);
        }
        // Free only after the frame: a slot used again inside it would lose the `frame` its
        // last surface is owed.
        let mut freed = Vec::new();
        let mut any = false;
        for update in updates {
            match update {
                Update::Down { time, id, at } => {
                    let shown = self
                        .output_rects()
                        .into_iter()
                        .any(|rect| layout::contains(rect, at));
                    let slot = shown.then(|| self.virtual_touch.take_slot());
                    down.insert(id, slot);
                    if let Some(slot) = slot {
                        self.touch_down_at(
                            seat_slot(slot),
                            at.into(),
                            InputTime::from_millis(time),
                        );
                        any = true;
                    }
                }
                Update::Up { time, id } => {
                    if let Some(slot) = down.remove(&id).flatten() {
                        self.touch_up_at(seat_slot(slot), InputTime::from_millis(time));
                        freed.push(slot);
                        any = true;
                    }
                }
                Update::Motion { time, id, at } => {
                    if let Some(slot) = down.get(&id).copied().flatten() {
                        self.touch_motion_at(
                            seat_slot(slot),
                            at.into(),
                            InputTime::from_millis(time),
                        );
                        any = true;
                    }
                }
                Update::Shape { id, major, minor } => {
                    if let Some(slot) = down.get(&id).copied().flatten() {
                        self.touch_shape(seat_slot(slot), major, minor);
                        any = true;
                    }
                }
                Update::Orientation { id, degrees } => {
                    if let Some(slot) = down.get(&id).copied().flatten() {
                        self.touch_orientation(seat_slot(slot), degrees);
                        any = true;
                    }
                }
            }
        }
        if any {
            self.touch_frame();
        }
        for slot in freed {
            self.virtual_touch.slots.remove(&slot);
        }
        data.0.lock().unwrap().down = down;
    }

    /// `cancel`, `destroy`, and a client that went away: the fingers of this device are gone.
    fn virtual_touch_cancel(&mut self, data: &VirtualTouch) {
        let down = {
            let mut device = data.0.lock().unwrap();
            device.contacts.cancel();
            std::mem::take(&mut device.down)
        };
        let slots: Vec<u32> = down.into_values().flatten().collect();
        let on_seat: Vec<TouchSlot> = slots.iter().copied().map(seat_slot).collect();
        self.touch_cancel_slots(&on_seat, InputTime::now());
        for slot in slots {
            self.virtual_touch.slots.remove(&slot);
        }
    }
}

impl GlobalDispatch<ExtVirtualTouchManagerV1, ()> for JffState {
    // Sandboxed apps must not be able to touch the screen.
    fn can_view(client: Client, _: &()) -> bool {
        !crate::state::is_sandboxed(&client)
    }

    fn bind(
        _state: &mut JffState,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtVirtualTouchManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, JffState>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ExtVirtualTouchManagerV1, ()> for JffState {
    fn request(
        _state: &mut JffState,
        _client: &Client,
        _resource: &ExtVirtualTouchManagerV1,
        request: ext_virtual_touch_manager_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, JffState>,
    ) {
        if let ext_virtual_touch_manager_v1::Request::CreateVirtualTouch { seat: _, id } = request {
            data_init.init(id, VirtualTouch::default());
        }
    }
}

impl Dispatch<ExtVirtualTouchV1, VirtualTouch> for JffState {
    fn request(
        state: &mut JffState,
        _client: &Client,
        resource: &ExtVirtualTouchV1,
        request: ext_virtual_touch_v1::Request,
        data: &VirtualTouch,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, JffState>,
    ) {
        use ext_virtual_touch_v1::Request;

        state.redraw_all_after_batch();
        let update = match request {
            Request::Down { time, id, x, y } => Update::Down {
                time,
                id,
                at: (x, y),
            },
            Request::Up { time, id } => Update::Up { time, id },
            Request::Motion { time, id, x, y } => Update::Motion {
                time,
                id,
                at: (x, y),
            },
            Request::Shape { id, major, minor } => Update::Shape { id, major, minor },
            Request::Orientation { id, orientation } => Update::Orientation {
                id,
                degrees: orientation,
            },
            Request::Frame => {
                state.virtual_touch_frame(data);
                return;
            }
            Request::Cancel => {
                state.virtual_touch_cancel(data);
                return;
            }
            // `destroyed` below cleans up.
            _ => return,
        };
        let pushed = data.0.lock().unwrap().contacts.push(update);
        if let Err(error) = pushed {
            let (code, message) = match error {
                ContactError::NotActive => (Error::InvalidId, "no contact with this id is down"),
                ContactError::AlreadyActive => {
                    (Error::DuplicateId, "a contact with this id is down already")
                }
                ContactError::Shape => (
                    Error::InvalidShape,
                    "the diameters must be positive, and major not below minor",
                ),
                ContactError::Orientation => (
                    Error::InvalidOrientation,
                    "the angle must be from -180 to 180 degrees",
                ),
            };
            resource.post_error(code, message);
        }
    }

    // Also runs when the client goes away without destroying it.
    fn destroyed(
        state: &mut JffState,
        _client: ClientId,
        _resource: &ExtVirtualTouchV1,
        data: &VirtualTouch,
    ) {
        state.virtual_touch_cancel(data);
    }
}
