//! `jff msg pick-list`: a program's list at the text cursor (`primitives/list_picker.rs`).
//!
//! The marked entry is shown in the text field before it is picked, the way an input method shows
//! what is being composed, so moving on leaves nothing behind to undo. A field that does not take
//! text from the compositor gets nothing: the program hears which entry it was, and that it was
//! not inserted.

use std::collections::HashSet;

use smithay::wayland::text_input::TextInputSeat;

use crate::input::key_glue::TextBatch;
use crate::primitives::key_types::{CloseReason, Key, PopupKind, ShellEvent, TextOp};
use crate::primitives::list_picker::{ListKey, ListPicker, PickList};
use crate::state::JffState;

/// The open list, and what stays after it.
#[derive(Default)]
pub struct PickListState {
    open: Option<Open>,
    /// Keys whose press the list kept: their release is kept too.
    consumed: HashSet<u32>,
    /// A program uses lists, so text fields have to be told that jff can put text in them.
    pub wanted: bool,
}

struct Open {
    picker: ListPicker,
    /// The surface that had the keyboard, as in `Ctx`.
    focus: u64,
    /// The text field shows the marked entry.
    previewed: bool,
}

impl PickListState {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

impl JffState {
    /// `pick-list`. A list without items only gets jff ready for the next one.
    pub(crate) fn pick_list_open(&mut self, list: PickList) -> Result<(), String> {
        self.key_glue.pick_list.wanted = true;
        self.sync_compositor_input_method();
        if list.items.is_empty() {
            return Ok(());
        }
        if self.session_locked() || self.overview_active() || self.screenshot.is_some() {
            return Err("nothing can be picked now".to_string());
        }
        self.key_popup_dismiss();
        let ctx = self.key_ctx(true);
        if ctx.focus == 0 {
            return Err("no window has the keyboard".to_string());
        }
        let picker = ListPicker::new(list);
        let view = picker.view();
        self.key_glue.pick_list.open = Some(Open {
            picker,
            focus: ctx.focus,
            previewed: false,
        });
        self.queue_key_event(ShellEvent::Open {
            kind: PopupKind::List,
            caret: ctx.caret,
            view,
        });
        self.pick_list_preview();
        Ok(())
    }

    /// `pick-list-step`: mark another entry. The shortcut that opened the list calls this again.
    pub(crate) fn pick_list_step(&mut self, by: i32) -> Result<(), String> {
        let open = self.key_glue.pick_list.open.as_mut();
        open.ok_or("no list is open")?.picker.step(by);
        self.pick_list_moved();
        Ok(())
    }

    /// A key on its way to the client. True when the list took it.
    pub(crate) fn pick_list_key(&mut self, key: &Key) -> bool {
        if !key.pressed {
            return self.key_glue.pick_list.consumed.remove(&key.code);
        }
        let Some(open) = self.key_glue.pick_list.open.as_mut() else {
            return false;
        };
        let did = open.picker.on_key(key.sym);
        if did == ListKey::Pass {
            return false;
        }
        self.key_glue.pick_list.consumed.insert(key.code);
        match did {
            ListKey::Moved => self.pick_list_moved(),
            ListKey::Pick => self.pick_list_pick(),
            ListKey::Dismiss => self.pick_list_close(CloseReason::Dismissed),
            ListKey::Pass | ListKey::Drop => {}
        }
        true
    }

    /// A click on entry `index`.
    pub(crate) fn pick_list_click(&mut self, index: usize) {
        let open = self.key_glue.pick_list.open.as_mut();
        if open.is_some_and(|open| open.picker.select(index)) {
            self.pick_list_pick();
        }
    }

    /// Once per loop turn: the keys that opened the list were let go of, or the focus moved.
    pub(crate) fn pick_list_tick(&mut self) {
        let Some(open) = &self.key_glue.pick_list.open else {
            return;
        };
        let (focus, hold) = (open.focus, open.picker.list.hold);
        if self.key_ctx(false).focus != focus || self.session_locked() || self.overview_active() {
            self.pick_list_close(CloseReason::Context);
        } else if hold {
            let mods = self.seat.get_keyboard().map(|k| k.modifier_state());
            if !mods.is_some_and(|mods| mods.ctrl || mods.alt || mods.logo) {
                self.pick_list_pick();
            }
        }
    }

    /// The text field takes text from the compositor and shows it to everyone anyway.
    fn pick_list_can_insert(&self) -> bool {
        let mut on = false;
        self.seat
            .text_input()
            .with_active_text_input(|_, _| on = true);
        on
    }

    fn pick_list_moved(&mut self) {
        if let Some(open) = &self.key_glue.pick_list.open {
            let view = open.picker.view();
            self.queue_key_event(ShellEvent::Update {
                kind: PopupKind::List,
                view,
            });
            self.pick_list_preview();
        }
    }

    fn pick_list_preview(&mut self) {
        let can = self.pick_list_can_insert() && !self.key_glue.sensitive;
        let Some(open) = self.key_glue.pick_list.open.as_mut() else {
            return;
        };
        let text = open.picker.item().and_then(|item| item.text.clone());
        let mut batch = TextBatch::default();
        match text.filter(|_| can) {
            Some(text) => {
                open.previewed = true;
                batch.add(TextOp::Preedit(text));
            }
            None if open.previewed => {
                open.previewed = false;
                batch.add(TextOp::ClearPreedit);
            }
            None => {}
        }
        self.send_text(batch);
    }

    fn pick_list_pick(&mut self) {
        let can = self.pick_list_can_insert();
        let Some(open) = self.key_glue.pick_list.open.take() else {
            return;
        };
        let text = open.picker.item().and_then(|item| item.text.clone());
        let mut batch = TextBatch::default();
        if open.previewed {
            batch.add(TextOp::ClearPreedit);
        }
        let text = text.filter(|_| can);
        let inserted = text.is_some();
        if let Some(text) = text {
            batch.add(TextOp::Commit(text));
        }
        self.send_text(batch);
        self.queue_key_event(ShellEvent::Close {
            kind: PopupKind::List,
            reason: CloseReason::Committed,
        });
        self.queue_key_event(ShellEvent::Picked {
            index: Some(open.picker.selected() as u32),
            inserted,
        });
    }

    /// Close the list with nothing picked.
    pub(crate) fn pick_list_close(&mut self, reason: CloseReason) {
        let Some(open) = self.key_glue.pick_list.open.take() else {
            return;
        };
        if open.previewed {
            let mut batch = TextBatch::default();
            batch.add(TextOp::ClearPreedit);
            self.send_text(batch);
        }
        self.queue_key_event(ShellEvent::Close {
            kind: PopupKind::List,
            reason,
        });
        self.queue_key_event(ShellEvent::Picked {
            index: None,
            inserted: false,
        });
    }
}
