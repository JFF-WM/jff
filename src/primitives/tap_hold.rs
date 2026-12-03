//! Tap-hold keys and layers, in the QMK sense: `CapsLock` is Escape when tapped and Ctrl while
//! held, `Space` is Space when tapped and a navigation layer while held (`I J K L` become the
//! arrows).
//!
//! This sits in front of xkb: it sees the physical keys by evdev code and answers with `Emit`
//! events that the input code feeds through the rest of the key path as if they came from the
//! keyboard. xkb therefore only ever sees the keys the user means (a held CapsLock never toggles
//! Caps Lock, a tapped one types an Escape).
//!
//! The one unresolved key is the one buffered: its press waits until it is released (a tap), a
//! timer runs out (a hold), or another key goes down (a chord). A chord is a hold when the trigger
//! is a modifier, and, for a layer, only when the layer maps that key: otherwise it is a fast
//! typist's overlap ("a<space>b" rolling), and the trigger is a tap that comes out first, in
//! order.

use std::collections::{HashMap, HashSet};

use super::key_types::{Ms, Out};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hold {
    /// Press this key while held (a modifier, usually).
    Key(u32),
    /// The layer of this name applies while held.
    Layer(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapHoldBinding {
    pub key: u32,
    /// What a tap types. The key itself for "no change".
    pub tap: u32,
    pub hold: Hold,
    pub term_ms: Ms,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub name: String,
    pub map: Vec<(u32, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TapHoldConfig {
    pub bindings: Vec<TapHoldBinding>,
    pub layers: Vec<Layer>,
}

impl TapHoldConfig {
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// A binding naming a layer that is not defined, or one key bound twice.
    pub fn validate(&self) -> Result<(), String> {
        let mut seen = HashSet::new();
        for binding in &self.bindings {
            if !seen.insert(binding.key) {
                return Err(format!("key {} has two tap-hold bindings", binding.key));
            }
            if let Hold::Layer(name) = &binding.hold {
                if !self.layers.iter().any(|layer| layer.name == *name) {
                    return Err(format!(
                        "tap-hold uses layer {name:?}, which is not defined"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Evdev codes of the key names the config uses (linux/input-event-codes.h).
const KEYS: &[(&str, u32)] = &[
    ("esc", 1),
    ("escape", 1),
    ("1", 2),
    ("2", 3),
    ("3", 4),
    ("4", 5),
    ("5", 6),
    ("6", 7),
    ("7", 8),
    ("8", 9),
    ("9", 10),
    ("0", 11),
    ("minus", 12),
    ("equal", 13),
    ("backspace", 14),
    ("tab", 15),
    ("q", 16),
    ("w", 17),
    ("e", 18),
    ("r", 19),
    ("t", 20),
    ("y", 21),
    ("u", 22),
    ("i", 23),
    ("o", 24),
    ("p", 25),
    ("bracketleft", 26),
    ("bracketright", 27),
    ("enter", 28),
    ("return", 28),
    ("ctrl", 29),
    ("lctrl", 29),
    ("a", 30),
    ("s", 31),
    ("d", 32),
    ("f", 33),
    ("g", 34),
    ("h", 35),
    ("j", 36),
    ("k", 37),
    ("l", 38),
    ("semicolon", 39),
    ("apostrophe", 40),
    ("grave", 41),
    ("shift", 42),
    ("lshift", 42),
    ("backslash", 43),
    ("z", 44),
    ("x", 45),
    ("c", 46),
    ("v", 47),
    ("b", 48),
    ("n", 49),
    ("m", 50),
    ("comma", 51),
    ("period", 52),
    ("slash", 53),
    ("rshift", 54),
    ("alt", 56),
    ("lalt", 56),
    ("space", 57),
    ("capslock", 58),
    ("caps", 58),
    ("f1", 59),
    ("f2", 60),
    ("f3", 61),
    ("f4", 62),
    ("f5", 63),
    ("f6", 64),
    ("f7", 65),
    ("f8", 66),
    ("f9", 67),
    ("f10", 68),
    ("f11", 87),
    ("f12", 88),
    ("rctrl", 97),
    ("ralt", 100),
    ("home", 102),
    ("up", 103),
    ("pageup", 104),
    ("left", 105),
    ("right", 106),
    ("end", 107),
    ("down", 108),
    ("pagedown", 109),
    ("insert", 110),
    ("delete", 111),
    ("super", 125),
    ("lsuper", 125),
    ("meta", 125),
    ("rsuper", 126),
];

/// The evdev code of a key name, case-insensitive.
pub fn key_code(name: &str) -> Option<u32> {
    let name = name.to_ascii_lowercase();
    KEYS.iter().find(|(n, _)| *n == name).map(|(_, code)| *code)
}

struct Pending {
    code: u32,
    token: u64,
    binding: usize,
}

/// What letting go of a physical key does.
enum Held {
    /// Release this key instead.
    Emitted(u32),
    /// Drop the layer it held.
    Layer,
}

pub struct TapHold {
    cfg: TapHoldConfig,
    pending: Option<Pending>,
    held: HashMap<u32, Held>,
    /// Layers in force: the key holding each, and the layer's index. Newest last.
    layers: Vec<(u32, usize)>,
    /// Physical keys down.
    down: HashSet<u32>,
    /// A compositor hotkey fired: no key becomes a tap-hold until everything is released.
    suspended: bool,
}

impl TapHold {
    pub fn new(cfg: TapHoldConfig) -> Self {
        Self {
            cfg,
            pending: None,
            held: HashMap::new(),
            layers: Vec::new(),
            down: HashSet::new(),
            suspended: false,
        }
    }

    pub fn is_enabled(&self) -> bool {
        !self.cfg.is_empty()
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn layers_active(&self) -> usize {
        self.layers.len()
    }

    /// A physical key went down. `bypass`: no new tap-hold may start, the key goes straight
    /// through (keys already held keep their meaning until released).
    pub fn press(&mut self, code: u32, bypass: bool, next_token: &mut u64, outs: &mut Vec<Out>) {
        let fresh = self.down.insert(code);
        if !fresh && self.pending.as_ref().is_some_and(|p| p.code == code) {
            return;
        }
        if let Some(binding) = self.pending.as_ref().map(|p| p.binding) {
            let hold = match &self.cfg.bindings[binding].hold {
                Hold::Key(_) => true,
                Hold::Layer(name) => self
                    .layer_index(name)
                    .is_some_and(|i| self.cfg.layers[i].map.iter().any(|(from, _)| *from == code)),
            };
            self.resolve(hold, true, outs);
        }
        if let Some(to) = self.layer_target(code) {
            self.held.insert(code, Held::Emitted(to));
            outs.push(Out::Emit {
                code: to,
                pressed: true,
            });
            return;
        }
        if !bypass && !self.suspended {
            if let Some(binding) = self.cfg.bindings.iter().position(|b| b.key == code) {
                let token = *next_token;
                *next_token += 1;
                self.pending = Some(Pending {
                    code,
                    token,
                    binding,
                });
                outs.push(Out::Timer {
                    token,
                    ms: self.cfg.bindings[binding].term_ms,
                });
                return;
            }
        }
        outs.push(Out::Emit {
            code,
            pressed: true,
        });
    }

    /// A physical key came up.
    pub fn release(&mut self, code: u32, outs: &mut Vec<Out>) {
        self.down.remove(&code);
        if self.down.is_empty() {
            self.suspended = false;
        }
        if self.pending.as_ref().is_some_and(|p| p.code == code) {
            if let Some(p) = self.pending.take() {
                // A tap: the press that was held back, and the release, in order.
                let tap = self.cfg.bindings[p.binding].tap;
                outs.push(Out::CancelTimer(p.token));
                outs.push(Out::Emit {
                    code: tap,
                    pressed: true,
                });
                outs.push(Out::Emit {
                    code: tap,
                    pressed: false,
                });
            }
            return;
        }
        match self.held.remove(&code) {
            Some(Held::Emitted(to)) => outs.push(Out::Emit {
                code: to,
                pressed: false,
            }),
            Some(Held::Layer) => self.layers.retain(|(holder, _)| *holder != code),
            None => outs.push(Out::Emit {
                code,
                pressed: false,
            }),
        }
    }

    /// The hold timer of `token` fired. False when it is not the pending key's.
    pub fn on_timer(&mut self, token: u64, outs: &mut Vec<Out>) -> bool {
        if self.pending.as_ref().is_some_and(|p| p.token == token) {
            self.resolve(true, false, outs);
            true
        } else {
            false
        }
    }

    /// A compositor hotkey fired: whatever waits becomes a plain tap, and nothing new waits
    /// until every key is up.
    pub fn suspend(&mut self, outs: &mut Vec<Out>) {
        self.flush(outs);
        self.suspended = true;
    }

    /// Give the waiting key back as the tap it would have been. It stays down until released.
    pub fn flush(&mut self, outs: &mut Vec<Out>) {
        self.resolve(false, true, outs);
    }

    fn resolve(&mut self, hold: bool, cancel_timer: bool, outs: &mut Vec<Out>) {
        let Some(p) = self.pending.take() else {
            return;
        };
        if cancel_timer {
            outs.push(Out::CancelTimer(p.token));
        }
        let (kind, tap) = {
            let binding = &self.cfg.bindings[p.binding];
            (binding.hold.clone(), binding.tap)
        };
        if !hold {
            self.held.insert(p.code, Held::Emitted(tap));
            outs.push(Out::Emit {
                code: tap,
                pressed: true,
            });
            return;
        }
        match kind {
            Hold::Key(key) => {
                self.held.insert(p.code, Held::Emitted(key));
                outs.push(Out::Emit {
                    code: key,
                    pressed: true,
                });
            }
            Hold::Layer(name) => {
                if let Some(index) = self.layer_index(&name) {
                    self.layers.push((p.code, index));
                }
                self.held.insert(p.code, Held::Layer);
            }
        }
    }

    fn layer_index(&self, name: &str) -> Option<usize> {
        self.cfg.layers.iter().position(|layer| layer.name == name)
    }

    /// What `code` becomes under the layers in force, the newest first.
    fn layer_target(&self, code: u32) -> Option<u32> {
        self.layers.iter().rev().find_map(|(_, index)| {
            self.cfg.layers[*index]
                .map
                .iter()
                .find(|(from, _)| *from == code)
                .map(|(_, to)| *to)
        })
    }
}
