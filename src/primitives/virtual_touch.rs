//! The contacts of one virtual touchscreen (`ext_virtual_touch_v1`) as its client sees them:
//! which ids are in use, and the updates that wait for the client's `frame`.
//!
//! No Wayland in here. `protocol/ext_virtual_touch.rs` is the user.

use std::collections::HashSet;

/// One request of a client, kept until its `frame`. Times are in milliseconds, positions in the
/// shared desktop space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Update {
    Down { time: u32, id: i32, at: (f64, f64) },
    Up { time: u32, id: i32 },
    Motion { time: u32, id: i32, at: (f64, f64) },
    Shape { id: i32, major: f64, minor: f64 },
    Orientation { id: i32, degrees: f64 },
}

/// A request the protocol does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactError {
    NotActive,
    AlreadyActive,
    Shape,
    Orientation,
}

/// An id is in use from its `down` to its `up`, also inside a frame that was not sent yet.
#[derive(Debug, Default)]
pub struct Contacts {
    active: HashSet<i32>,
    pending: Vec<Update>,
}

impl Contacts {
    /// Check `update` and keep it for the next [`Contacts::frame`].
    pub fn push(&mut self, update: Update) -> Result<(), ContactError> {
        match update {
            Update::Down { id, .. } => {
                if !self.active.insert(id) {
                    return Err(ContactError::AlreadyActive);
                }
            }
            Update::Up { id, .. } => {
                if !self.active.remove(&id) {
                    return Err(ContactError::NotActive);
                }
            }
            Update::Motion { id, .. } => self.known(id)?,
            Update::Shape { id, major, minor } => {
                self.known(id)?;
                if minor <= 0.0 || major < minor {
                    return Err(ContactError::Shape);
                }
            }
            Update::Orientation { id, degrees } => {
                self.known(id)?;
                if !(-180.0..=180.0).contains(&degrees) {
                    return Err(ContactError::Orientation);
                }
            }
        }
        self.pending.push(update);
        Ok(())
    }

    /// The updates since the last frame, in the order they came.
    pub fn frame(&mut self) -> Vec<Update> {
        std::mem::take(&mut self.pending)
    }

    /// Drop what is pending and free every id.
    pub fn cancel(&mut self) {
        self.active.clear();
        self.pending.clear();
    }

    fn known(&self, id: i32) -> Result<(), ContactError> {
        if self.active.contains(&id) {
            Ok(())
        } else {
            Err(ContactError::NotActive)
        }
    }
}
