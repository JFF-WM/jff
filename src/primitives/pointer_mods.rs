//! Ctrl and the like for the app under the pointer while another one has the keyboard, so that
//! Ctrl+scroll zooms it and Ctrl+click means what it says.

/// The masks of `wl_keyboard.modifiers`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub depressed: u32,
    pub latched: u32,
    pub locked: u32,
    pub layout: u32,
}

impl Mods {
    fn held(self) -> bool {
        self.depressed != 0 || self.latched != 0
    }

    fn let_go(self) -> Self {
        Self {
            depressed: 0,
            latched: 0,
            ..self
        }
    }
}

/// Who was told of held modifiers without having the keyboard.
#[derive(Clone, Debug)]
pub struct PointerMods<C> {
    told: Option<(C, Mods)>,
}

impl<C> Default for PointerMods<C> {
    fn default() -> Self {
        Self { told: None }
    }
}

impl<C: Clone + PartialEq> PointerMods<C> {
    /// Whether there is nothing to do as long as no modifier is held.
    pub fn is_idle(&self) -> bool {
        self.told.is_none()
    }

    /// What to tell whom now. `under` is the app under the pointer, `keyboard` the one with the
    /// keyboard, which hears about modifiers anyway.
    pub fn update(&mut self, under: Option<C>, keyboard: Option<&C>, now: Mods) -> Vec<(C, Mods)> {
        let target = under.filter(|app| Some(app) != keyboard);
        let mut tell = Vec::new();
        if let Some((app, mods)) = self.told.take() {
            if target.as_ref() == Some(&app) {
                if mods != now {
                    tell.push((app.clone(), now));
                }
                self.told = now.held().then_some((app, now));
                return tell;
            }
            // It would take them for held until it gets the keyboard.
            if Some(&app) != keyboard {
                tell.push((app, now.let_go()));
            }
        }
        if let Some(app) = target.filter(|_| now.held()) {
            tell.push((app.clone(), now));
            self.told = Some((app, now));
        }
        tell
    }
}
