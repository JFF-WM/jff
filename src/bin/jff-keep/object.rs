//! What is remembered of each object of the app, enough to make it again.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use wayland_client::backend::protocol::Interface;

use crate::sync::{Point, Points};
use crate::wire::Arg;

pub type Ref = Rc<Object>;
pub type Args = Vec<Arg<Ref>>;

/// A request the app made.
#[derive(Clone)]
pub struct Request {
    pub name: &'static str,
    pub opcode: u16,
    pub args: Rc<Args>,
}

/// How an object came to be. The new object is left out of the arguments: it would hold itself,
/// and with it its fds, for good.
#[derive(Clone)]
pub struct Made {
    pub parent: Ref,
    pub request: Request,
    at: usize,
}

impl Made {
    pub fn new(parent: &Ref, request: &Request) -> Self {
        let is_new = |arg: &Arg<Ref>| matches!(arg, Arg::New(_) | Arg::NewAny(..));
        let args = request.args.iter().filter(|arg| !is_new(arg)).cloned();
        Self {
            parent: parent.clone(),
            request: Request {
                args: Rc::new(args.collect()),
                ..request.clone()
            },
            at: request.args.iter().position(is_new).unwrap_or(0),
        }
    }

    /// The request that makes `object` once more.
    pub fn again(&self, object: &Ref) -> Request {
        let mut args = self.request.args.to_vec();
        args.insert(self.at, Arg::New(object.clone()));
        Request {
            args: Rc::new(args),
            ..self.request.clone()
        }
    }
}

pub struct Object {
    pub iface: &'static Interface,
    pub version: u32,
    /// Its id towards the app, 0 while the app doesn't know it.
    pub app_id: Cell<u32>,
    /// Its id towards jff, 0 while jff doesn't have it.
    pub jff_id: Cell<u32>,
    /// `None` when jff made it.
    pub made_by: RefCell<Option<Made>>,
    /// Objects are made again in this order.
    pub order: u64,
    /// Until the app destroys it.
    pub alive: Cell<bool>,
    /// The requests that shaped it, but for a `wl_surface`, which has `surface`.
    pub state: RefCell<Vec<Request>>,
    /// What a manager was told about it, with the manager.
    pub told: RefCell<Vec<(Ref, Request)>>,
    pub surface: Surface,
    pub shell: Shell,
    /// A `wl_buffer` jff has not released.
    pub busy: Cell<bool>,
    /// Under way: a gesture, a pen near its tablet, an app that knows the user is idle.
    pub active: Cell<bool>,
    /// The app has the answer that comes only once.
    pub answered: Cell<bool>,
    /// The surface a pointer or keyboard is on.
    pub focus: RefCell<Weak<Object>>,
}

/// The double-buffered state of a `wl_surface`.
#[derive(Default)]
pub struct Surface {
    pub pending: RefCell<Vec<Request>>,
    pub current: RefCell<Vec<Request>>,
    pub committed: Cell<bool>,
    pub frames: RefCell<Vec<Ref>>,
    /// Back in jff, but its window has no first configure yet.
    pub waiting: Cell<bool>,
    pub next_points: RefCell<Option<Points>>,
    pub points: RefCell<Option<Points>>,
    /// When the pictures before the current one are free, the latest last.
    pub earlier: RefCell<VecDeque<Point>>,
}

/// An app has no more pictures than this for one surface.
const PICTURES: usize = 16;

impl Surface {
    /// Explicit sync for the next commit, from `owner`.
    pub fn set_point(&self, owner: &Ref, request: &Request) {
        let mut next = self.next_points.borrow_mut();
        let next = next.get_or_insert_with(|| Points {
            owner: owner.clone(),
            acquire: None,
            release: None,
        });
        match request.name {
            "set_acquire_point" => next.acquire = Point::of(request),
            _ => next.release = Point::of(request),
        }
    }

    /// A commit brought a new picture.
    pub fn next_picture(&self) {
        self.end_points();
        *self.points.borrow_mut() = self.next_points.take();
    }

    /// The app destroyed it. Its sync object holds the surface, so this has to let go.
    pub fn clear(&self) {
        self.pending.take();
        self.current.take();
        self.frames.take();
        self.next_points.take();
        self.points.take();
        self.earlier.take();
    }

    /// The points of the current picture mean nothing to jff any more.
    pub fn end_points(&self) {
        let before = self.points.take();
        if let Some(release) = before.and_then(|points| points.release) {
            let mut earlier = self.earlier.borrow_mut();
            earlier.push_back(release);
            if earlier.len() > PICTURES {
                earlier.pop_front();
            }
        }
    }
}

/// What an `xdg_surface` needs.
#[derive(Default)]
pub struct Shell {
    /// Its `wl_surface`, a `wp_linux_drm_syncobj_surface_v1` has one too.
    pub surface: RefCell<Weak<Object>>,
    /// Configures of this jff the app has not acknowledged.
    pub serials: RefCell<VecDeque<u32>>,
}

impl Object {
    pub fn new(iface: &'static Interface, version: u32, app_id: u32, order: u64) -> Ref {
        Rc::new(Self {
            iface,
            version,
            app_id: Cell::new(app_id),
            jff_id: Cell::new(0),
            made_by: RefCell::default(),
            order,
            alive: Cell::new(true),
            state: RefCell::default(),
            told: RefCell::default(),
            surface: Surface::default(),
            shell: Shell::default(),
            busy: Cell::new(false),
            active: Cell::new(false),
            answered: Cell::new(false),
            focus: RefCell::default(),
        })
    }

    pub fn is(&self, name: &str) -> bool {
        self.iface.name == name
    }

    pub fn in_jff(&self) -> bool {
        self.jff_id.get() != 0
    }

    /// Whether it can come back at all.
    pub fn is_kept(&self) -> bool {
        self.made_by.borrow().is_some()
            && !matches!(
                self.iface.name,
                "wl_callback"
                    | "wl_registry"
                    | "xdg_popup"
                    | "xdg_activation_token_v1"
                    | "xdg_toplevel_drag_v1"
                    | "wp_presentation_feedback"
            )
            && (self.alive.get() || !self.ends_with_app())
    }

    /// Once destroyed, what was made from it is of no use either.
    fn ends_with_app(&self) -> bool {
        matches!(
            self.iface.name,
            "wl_surface" | "xdg_surface" | "xdg_toplevel" | "xdg_session_v1" | "xx_session_v1"
        )
    }

    /// `manager` was told `request` about this object.
    pub fn tell(&self, manager: &Ref, request: &Request) {
        let mut told = self.told.borrow_mut();
        told.retain(|(_, old)| old.name != request.name);
        told.push((manager.clone(), request.clone()));
    }

    pub fn remember(&self, request: Request) {
        if self.made_by.borrow().is_none() || !is_state(self.iface.name, request.name) {
            return;
        }
        let mut state = self.state.borrow_mut();
        if !adds_up(self.iface.name, request.name) {
            replace(&mut state, request);
        } else {
            state.push(request);
        }
    }
}

/// `request` takes the place of the one that said the same thing before.
pub fn replace(list: &mut Vec<Request>, request: Request) {
    list.retain(|old| subject(old.name) != subject(request.name));
    list.push(request);
}

/// Requests with the same subject undo each other.
fn subject(name: &str) -> &str {
    match name {
        "unset_maximized" => "set_maximized",
        "unset_fullscreen" => "set_fullscreen",
        "unset_mode" => "set_mode",
        "unset_modal" => "set_modal",
        "unset_image_description" => "set_image_description",
        "set_desync" => "set_sync",
        "place_below" => "place_above",
        name => name,
    }
}

/// Requests that pile up instead of replacing each other.
fn adds_up(iface: &str, name: &str) -> bool {
    matches!(
        (iface, name),
        ("wl_region", _)
            | ("zwp_linux_buffer_params_v1", "add")
            | (
                "wl_data_source" | "zwp_primary_selection_source_v1",
                "offer"
            )
            | ("xdg_toplevel_icon_v1", "add_buffer")
    )
}

/// Not the ones that ask for something once.
fn is_state(iface: &str, name: &str) -> bool {
    !matches!(
        (iface, name),
        ("xdg_wm_base", "pong")
            | ("xdg_surface", "ack_configure")
            | (
                "xdg_toplevel",
                "move"
                    | "resize"
                    | "show_window_menu"
                    | "set_minimized"
                    | "set_initial_output"
                    | "set_initial_output_from_pointer"
            )
            | ("xx_pip_v1", "move" | "resize")
            | ("wp_fifo_v1" | "wp_commit_timer_v1", _)
            | ("wp_pointer_warp_v1" | "xdg_system_bell_v1", _)
            | ("xdg_toplevel_drag_v1", _)
            | ("xdg_session_v1", "remove_toplevel")
            | ("zwlr_layer_surface_v1", "get_popup" | "ack_configure")
            | ("wl_pointer", "set_cursor")
            | ("wp_cursor_shape_device_v1", "set_shape")
            | ("xdg_activation_v1", _)
            | ("gtk_shell1", _)
            | (
                "gtk_surface1",
                "present" | "request_focus" | "titlebar_gesture"
            )
            | ("zwp_text_input_v3", _)
            | ("wl_data_device" | "zwp_primary_selection_device_v1", _)
            | ("wl_data_offer" | "zwp_primary_selection_offer_v1", _)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &'static str) -> Request {
        Request {
            name,
            opcode: 0,
            args: Rc::default(),
        }
    }

    #[test]
    fn the_last_word_counts() {
        let mut list = Vec::new();
        for name in ["set_title", "set_maximized", "unset_maximized", "set_title"] {
            replace(&mut list, request(name));
        }
        let names: Vec<_> = list.iter().map(|request| request.name).collect();
        assert_eq!(names, ["unset_maximized", "set_title"]);
    }

    #[test]
    fn a_region_keeps_every_rectangle() {
        let region = crate::protocols::global(b"wl_compositor").unwrap().requests[1]
            .child_interface
            .unwrap();
        let manager = Object::new(crate::protocols::display(), 1, 1, 0);
        let region = Object::new(region, 1, 3, 0);
        *region.made_by.borrow_mut() = Some(Made::new(&manager, &request("create_region")));
        for name in ["add", "subtract", "add"] {
            region.remember(request(name));
        }
        assert_eq!(region.state.borrow().len(), 3);
    }
}
