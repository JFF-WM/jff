//! The key engine: gaming bypass, the emoji picker, press-and-hold accents and tap-hold layers.
//! No compositor here: the engine is pure, so each test plays keys into it and reads its answers.

use jff_wm::config::Config;
use jff_wm::primitives::accent_picker::AccentConfig;
use jff_wm::primitives::emoji_data::TABLE;
use jff_wm::primitives::emoji_picker::EmojiConfig;
use jff_wm::primitives::emoji_picker::{search, search_by_use};
use jff_wm::primitives::key_bypass::{is_gaming_bypass, BypassFacts, Feature};
use jff_wm::primitives::key_engine::{Ctx, KeyEngine, KeyEngineConfig};
use jff_wm::primitives::key_types::{
    Caret, CloseReason, Key, Mods, Out, PopupKind, ShellEvent, Sym, TextOp,
};
use jff_wm::primitives::tap_hold::{key_code, Hold, Layer, TapHoldBinding, TapHoldConfig};

// Evdev codes used below.
const E: u32 = 18;
const X: u32 = 45;
const DOT: u32 = 52;
const SPACE: u32 = 57;
const CAPS: u32 = 58;
const ESC: u32 = 1;
const CTRL: u32 = 29;
const A: u32 = 30;
const B: u32 = 48;
const J: u32 = 36;
const I: u32 = 23;
const LEFT: u32 = 105;
const UP: u32 = 103;
const TWO: u32 = 3;
const ENTER: u32 = 28;
const SUPER: u32 = 125;

const NONE: Mods = Mods {
    shift: false,
    ctrl: false,
    alt: false,
    logo: false,
};
const LOGO: Mods = Mods { logo: true, ..NONE };
const SHIFT: Mods = Mods {
    shift: true,
    ..NONE
};

fn facts(game: bool, inhibit: bool, locked: bool, text: bool) -> BypassFacts {
    BypassFacts {
        focused: true,
        content_game: game,
        shortcuts_inhibited: inhibit,
        pointer_constrained: locked,
        text_input_enabled: text,
    }
}

fn ctx(f: BypassFacts, focus: u64) -> Ctx {
    Ctx {
        facts: f,
        focus,
        caret: Some(Caret {
            x: 100,
            y: 200,
            w: 2,
            h: 18,
        }),
    }
}

/// An editor: a text field is on, nothing game-like.
fn editor() -> Ctx {
    ctx(facts(false, false, false, true), 1)
}

struct Rig {
    engine: KeyEngine,
    ctx: Ctx,
    serial: u32,
}

impl Rig {
    fn new(cfg: KeyEngineConfig) -> Self {
        Self {
            engine: KeyEngine::new(cfg),
            ctx: editor(),
            serial: 0,
        }
    }

    fn key(
        &mut self,
        code: u32,
        sym: Sym,
        mods: Mods,
        pressed: bool,
        repeat: bool,
    ) -> (u32, Vec<Out>) {
        self.serial += 1;
        let key = Key {
            serial: self.serial,
            code,
            pressed,
            repeat,
            sym,
            mods,
        };
        let outs = self.engine.typed(key, &self.ctx);
        (self.serial, outs)
    }

    fn down(&mut self, code: u32, sym: Sym) -> (u32, Vec<Out>) {
        self.key(code, sym, NONE, true, false)
    }

    fn down_with(&mut self, code: u32, sym: Sym, mods: Mods) -> (u32, Vec<Out>) {
        self.key(code, sym, mods, true, false)
    }

    fn up(&mut self, code: u32, sym: Sym) -> (u32, Vec<Out>) {
        self.key(code, sym, NONE, false, false)
    }

    fn repeat(&mut self, code: u32, sym: Sym) -> (u32, Vec<Out>) {
        self.key(code, sym, NONE, true, true)
    }

    fn chr(&mut self, c: char) -> Vec<Out> {
        // Any code will do for a character: the engine goes by the symbol.
        let (_, outs) = self.down(200 + c as u32 % 40, Sym::Char(c));
        outs
    }
}

fn emoji_only() -> KeyEngineConfig {
    KeyEngineConfig {
        emoji: Some(EmojiConfig::default()),
        ..Default::default()
    }
}

fn accent_only() -> KeyEngineConfig {
    KeyEngineConfig {
        accent: Some(AccentConfig::default()),
        ..Default::default()
    }
}

fn timer_of(outs: &[Out]) -> u64 {
    outs.iter()
        .find_map(|out| match out {
            Out::Timer { token, .. } => Some(*token),
            _ => None,
        })
        .expect("a timer was asked for")
}

fn has_timer(outs: &[Out]) -> bool {
    outs.iter().any(|out| matches!(out, Out::Timer { .. }))
}

fn shell(outs: &[Out]) -> Vec<&ShellEvent> {
    outs.iter()
        .filter_map(|out| match out {
            Out::Shell(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn texts(outs: &[Out]) -> Vec<&TextOp> {
    outs.iter()
        .filter_map(|out| match out {
            Out::Text(op) => Some(op),
            _ => None,
        })
        .collect()
}

fn emoji_chord(rig: &mut Rig) -> (u32, Vec<Out>) {
    rig.down_with(DOT, Sym::Char('.'), LOGO)
}

// ---------------------------------------------------------------------------------------------
// The gaming bypass predicate
// ---------------------------------------------------------------------------------------------

#[test]
fn each_game_signal_bypasses_every_feature() {
    // Text input off: nothing to call it a chat.
    for f in [
        facts(true, false, false, false),
        facts(false, true, false, false),
        facts(false, false, true, false),
    ] {
        for feature in [Feature::Accent, Feature::Emoji, Feature::TapHold] {
            assert!(is_gaming_bypass(&f, feature), "{f:?} {feature:?}");
        }
    }
}

#[test]
fn a_locked_pointer_keeps_the_bypass_even_with_text_input_on() {
    let f = facts(true, true, true, true);
    for feature in [Feature::Accent, Feature::Emoji, Feature::TapHold] {
        assert!(is_gaming_bypass(&f, feature));
    }
}

#[test]
fn text_input_off_only_stops_the_pickers() {
    let f = facts(false, false, false, false);
    assert!(is_gaming_bypass(&f, Feature::Accent));
    assert!(is_gaming_bypass(&f, Feature::Emoji));
    assert!(!is_gaming_bypass(&f, Feature::TapHold));
}

#[test]
fn a_games_chat_turns_the_engine_back_on() {
    // Content type, inhibitor still up, text input on and the pointer free.
    let chat = facts(true, true, false, true);
    for feature in [Feature::Accent, Feature::Emoji, Feature::TapHold] {
        assert!(!is_gaming_bypass(&chat, feature));
    }
}

#[test]
fn nothing_focused_is_a_bypass() {
    assert!(is_gaming_bypass(&BypassFacts::default(), Feature::TapHold));
}

// ---------------------------------------------------------------------------------------------
// Emoji picker
// ---------------------------------------------------------------------------------------------

#[test]
fn search_ranks_names_first_and_matches_keywords() {
    let hits = search(TABLE, "thumbs up", 10);
    assert_eq!(TABLE[hits[0]].0, "👍");
    let hits = search(TABLE, "lol", 50);
    assert!(hits.iter().any(|&i| TABLE[i].0 == "😂"));
    assert!(search(TABLE, "zzzzqqq", 10).is_empty());
    assert_eq!(search(TABLE, "", 5).len(), 5);
}

#[test]
fn super_period_opens_the_picker_at_the_caret_and_keeps_the_key() {
    let mut rig = Rig::new(emoji_only());
    let (serial, outs) = emoji_chord(&mut rig);
    assert!(outs.contains(&Out::Drop(serial)));
    let events = shell(&outs);
    match events.as_slice() {
        [ShellEvent::Open { kind, caret, view }] => {
            assert_eq!(*kind, PopupKind::Emoji);
            assert_eq!(caret.map(|c| (c.x, c.y)), Some((100, 200)));
            assert!(!view.items.is_empty());
            assert_eq!(view.query, "");
        }
        other => panic!("{other:?}"),
    }
    assert!(rig.engine.emoji_open());
}

#[test]
fn super_semicolon_opens_it_too() {
    let mut rig = Rig::new(emoji_only());
    let (_, outs) = rig.down_with(39, Sym::Char(';'), LOGO);
    assert!(rig.engine.emoji_open());
    assert_eq!(shell(&outs).len(), 1);
}

#[test]
fn no_text_input_means_the_shortcut_passes_through() {
    let mut rig = Rig::new(emoji_only());
    rig.ctx = ctx(facts(false, false, false, false), 1);
    let (serial, outs) = emoji_chord(&mut rig);
    assert_eq!(outs, vec![Out::Pass(serial)]);
    assert!(!rig.engine.emoji_open());
}

#[test]
fn typing_filters_live_and_mirrors_the_preedit() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    let mut last = Vec::new();
    for c in "thumbs".chars() {
        last = rig.chr(c);
    }
    assert!(texts(&last).contains(&&TextOp::Preedit("thumbs".to_string())));
    match shell(&last).as_slice() {
        [ShellEvent::Update { view, .. }] => {
            assert_eq!(view.query, "thumbs");
            assert!(view.items.iter().any(|i| i.text == "👍"));
            assert!(view.items.iter().any(|i| i.text == "👎"));
            assert!(!view.items.iter().any(|i| i.text == "🔥"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_key_is_consumed_while_open_except_modifiers() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    let (serial, outs) = rig.down(E, Sym::Char('e'));
    assert!(outs.contains(&Out::Drop(serial)));
    let (serial, outs) = rig.down(60, Sym::Other);
    assert!(outs.contains(&Out::Drop(serial)));
    let (serial, outs) = rig.down(42, Sym::Modifier);
    assert_eq!(outs, vec![Out::Pass(serial)]);
    // The release of a consumed key is consumed, that of a key the client saw goes through.
    let (serial, outs) = rig.up(E, Sym::Char('e'));
    assert_eq!(outs, vec![Out::Drop(serial)]);
    let (serial, outs) = rig.up(SUPER, Sym::Modifier);
    assert_eq!(outs, vec![Out::Pass(serial)]);
}

#[test]
fn backspace_deletes_then_closes_on_an_empty_query() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    rig.chr('s');
    rig.chr('m');
    let (_, outs) = rig.down(14, Sym::Backspace);
    match shell(&outs).as_slice() {
        [ShellEvent::Update { view, .. }] => assert_eq!(view.query, "s"),
        other => panic!("{other:?}"),
    }
    let (_, outs) = rig.down(14, Sym::Backspace);
    assert_eq!(texts(&outs), vec![&TextOp::ClearPreedit]);
    assert!(rig.engine.emoji_open());
    let (serial, outs) = rig.down(14, Sym::Backspace);
    assert!(outs.contains(&Out::Drop(serial)));
    assert!(!rig.engine.emoji_open());
    assert!(matches!(
        shell(&outs).as_slice(),
        [ShellEvent::Close {
            reason: CloseReason::Dismissed,
            ..
        }]
    ));
}

#[test]
fn arrows_and_tab_move_the_selection_over_the_grid() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    let selected = |outs: &[Out]| match shell(outs).as_slice() {
        [ShellEvent::Update { view, .. }] => view.selected,
        other => panic!("{other:?}"),
    };
    let (_, outs) = rig.down(106, Sym::Right);
    assert_eq!(selected(&outs), 1);
    let (_, outs) = rig.down(15, Sym::Tab);
    assert_eq!(selected(&outs), 2);
    let (_, outs) = rig.down(108, Sym::Down);
    assert_eq!(selected(&outs), 10); // 8 columns
    let (_, outs) = rig.down(103, Sym::Up);
    assert_eq!(selected(&outs), 2);
    let (_, outs) = rig.down(15, Sym::BackTab);
    assert_eq!(selected(&outs), 1);
    let (_, outs) = rig.down(105, Sym::Left);
    assert_eq!(selected(&outs), 0);
    // Left from the first cell wraps to the last.
    let (_, outs) = rig.down(105, Sym::Left);
    assert_eq!(selected(&outs), 47);
}

#[test]
fn the_grid_scrolls_when_the_results_outgrow_the_screen() {
    let cfg = KeyEngineConfig {
        emoji: Some(EmojiConfig {
            max_results: 100,
            ..EmojiConfig::default()
        }),
        ..Default::default()
    };
    let mut rig = Rig::new(cfg);
    let (_, outs) = emoji_chord(&mut rig);
    // Six rows of eight are on screen, however many results there are.
    match shell(&outs).as_slice() {
        [ShellEvent::Open { view, .. }] => assert_eq!(view.items.len(), 48),
        other => panic!("{other:?}"),
    }
    let down = |rig: &mut Rig| {
        let (_, outs) = rig.down(108, Sym::Down);
        match shell(&outs).as_slice() {
            [ShellEvent::Update { view, .. }] => view.clone(),
            other => panic!("{other:?}"),
        }
    };
    // Rows 1 to 5 are already on screen.
    for _ in 0..5 {
        assert_eq!(down(&mut rig).items[0].text, TABLE[0].0);
    }
    // Row 6 is not: the grid moves down by a row, and `selected` counts from its new top.
    let view = down(&mut rig);
    assert_eq!(view.items.len(), 48);
    assert_eq!(view.items[0].text, TABLE[8].0);
    assert_eq!(view.selected, 40);
    // A click counts from the top of what is on screen too.
    let outs = rig.engine.pick(0);
    assert!(texts(&outs).contains(&&TextOp::Commit(TABLE[8].0.to_string())));
}

#[test]
fn the_most_used_emoji_come_first() {
    let mut rig = Rig::new(emoji_only());
    rig.engine
        .set_emoji_usage(vec![("🔥".to_string(), 5), ("👍".to_string(), 2)]);
    let (_, outs) = emoji_chord(&mut rig);
    match shell(&outs).as_slice() {
        [ShellEvent::Open { view, .. }] => {
            assert_eq!(view.items[0].text, "🔥");
            assert_eq!(view.items[1].text, "👍");
            // Then the rest, as the table has them.
            assert_eq!(view.items[2].text, TABLE[0].0);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_pick_is_counted_and_a_used_emoji_beats_a_look_alike_in_a_search() {
    let mut rig = Rig::new(emoji_only());
    assert!(rig.engine.emoji_usage().is_empty());
    emoji_chord(&mut rig);
    for c in "thumbs up".chars() {
        rig.chr(c);
    }
    rig.down(ENTER, Sym::Enter);
    assert_eq!(rig.engine.emoji_usage(), vec![("👍".to_string(), 1)]);
}

#[test]
fn a_used_emoji_beats_an_unused_one_whose_name_starts_the_same_way() {
    let table: &[(&str, &str, &str)] = &[
        ("🚒", "fire engine", ""),
        ("🔥", "fire", ""),
        ("🧯", "fire extinguisher", ""),
        ("🕯️", "candle", "fire"),
    ];
    let order = |uses: &dyn Fn(&str) -> u32| -> Vec<&str> {
        search_by_use(table, "fire", 10, uses)
            .into_iter()
            .map(|i| table[i].0)
            .collect()
    };
    // Unused: the shortest name first, a name that only has the word at the end.
    assert_eq!(order(&|_| 0), vec!["🔥", "🚒", "🧯", "🕯️"]);
    // The extinguisher picked most: first among the names that start with it, but the candle
    // (the word only in its keywords) stays below however much it is used.
    let uses = |glyph: &str| match glyph {
        "🧯" => 3,
        "🕯️" => 99,
        _ => 0,
    };
    assert_eq!(order(&uses), vec!["🧯", "🔥", "🚒", "🕯️"]);
}

#[test]
fn a_shorter_name_ranks_above_a_longer_one() {
    let hits = search(TABLE, "fire", 10);
    assert_eq!(TABLE[hits[0]].0, "🔥");
}

#[test]
fn enter_commits_the_selection_clears_the_preedit_and_closes() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    for c in "thumbs up".chars() {
        rig.chr(c);
    }
    let (serial, outs) = rig.down(ENTER, Sym::Enter);
    assert!(outs.contains(&Out::Drop(serial)));
    assert_eq!(
        texts(&outs),
        vec![&TextOp::ClearPreedit, &TextOp::Commit("👍".to_string())]
    );
    let events = shell(&outs);
    assert!(matches!(events[0], ShellEvent::Commit { text, delete_before: 0, .. } if text == "👍"));
    assert!(matches!(
        events[1],
        ShellEvent::Close {
            reason: CloseReason::Committed,
            ..
        }
    ));
    assert!(!rig.engine.emoji_open());
    // Back to passthrough.
    let (serial, outs) = rig.down(E, Sym::Char('e'));
    assert!(outs.contains(&Out::Pass(serial)));
}

#[test]
fn a_click_commits_the_cell() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    rig.chr('f');
    rig.chr('i');
    rig.chr('r');
    let outs = rig.engine.pick(0);
    assert!(texts(&outs).contains(&&TextOp::Commit("🔥".to_string())));
    assert!(!rig.engine.emoji_open());
}

#[test]
fn escape_clears_the_preedit_closes_and_restores_passthrough() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    rig.chr('s');
    let (serial, outs) = rig.down(ESC, Sym::Escape);
    assert!(outs.contains(&Out::Drop(serial)));
    assert_eq!(texts(&outs), vec![&TextOp::ClearPreedit]);
    assert!(!rig.engine.emoji_open());
    let (serial, outs) = rig.down(E, Sym::Char('e'));
    assert_eq!(outs, vec![Out::Pass(serial)]);
}

#[test]
fn the_chord_again_closes_and_its_repeats_do_not() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    // The compositor repeats the held chord key: not a second toggle, not a search character.
    let (serial, outs) = rig.key(DOT, Sym::Char('.'), LOGO, true, true);
    assert_eq!(outs, vec![Out::Drop(serial)]);
    assert!(rig.engine.emoji_open());
    emoji_chord(&mut rig);
    assert!(!rig.engine.emoji_open());
}

#[test]
fn losing_focus_clears_the_preedit_and_closes() {
    let mut rig = Rig::new(emoji_only());
    emoji_chord(&mut rig);
    rig.chr('s');
    let outs = rig
        .engine
        .context_changed(&ctx(facts(false, false, false, true), 2));
    assert_eq!(texts(&outs), vec![&TextOp::ClearPreedit]);
    assert!(matches!(
        shell(&outs).as_slice(),
        [ShellEvent::Close {
            reason: CloseReason::Context,
            ..
        }]
    ));
    assert!(!rig.engine.emoji_open());
}

// ---------------------------------------------------------------------------------------------
// Press-and-hold accents
// ---------------------------------------------------------------------------------------------

#[test]
fn the_first_press_goes_through_at_once_with_a_timer_of_350_ms() {
    let mut rig = Rig::new(accent_only());
    let (serial, outs) = rig.down(E, Sym::Char('e'));
    assert!(outs.contains(&Out::Pass(serial)));
    assert!(outs.contains(&Out::Timer {
        token: timer_of(&outs),
        ms: 350
    }));
    assert!(rig.engine.deferred() == 0);
}

#[test]
fn a_tap_cancels_the_timer_and_leaves_no_trace() {
    let mut rig = Rig::new(accent_only());
    let (_, outs) = rig.down(E, Sym::Char('e'));
    let token = timer_of(&outs);
    let (serial, outs) = rig.up(E, Sym::Char('e'));
    assert_eq!(outs, vec![Out::CancelTimer(token), Out::Pass(serial)]);
    assert!(!rig.engine.accent_open());
}

#[test]
fn a_late_timer_after_a_tap_does_nothing() {
    let mut rig = Rig::new(accent_only());
    let (_, outs) = rig.down(E, Sym::Char('e'));
    let token = timer_of(&outs);
    rig.up(E, Sym::Char('e'));
    let outs = rig.engine.on_timer(token, &rig.ctx);
    assert!(outs.is_empty());
    assert!(!rig.engine.accent_open());
}

#[test]
fn repeats_wait_for_the_timer_and_are_flushed_in_order_on_an_early_release() {
    let mut rig = Rig::new(accent_only());
    rig.down(E, Sym::Char('e'));
    let (r1, outs) = rig.repeat(E, Sym::Char('e'));
    assert!(outs.is_empty());
    let (r2, outs) = rig.repeat(E, Sym::Char('e'));
    assert!(outs.is_empty());
    assert_eq!(rig.engine.deferred(), 2);
    let (release, outs) = rig.up(E, Sym::Char('e'));
    let passes: Vec<u32> = outs
        .iter()
        .filter_map(|o| match o {
            Out::Pass(s) => Some(*s),
            _ => None,
        })
        .collect();
    assert_eq!(passes, vec![r1, r2, release]);
    assert_eq!(rig.engine.deferred(), 0);
}

#[test]
fn a_hold_drops_the_queued_repeats_and_opens_the_popup() {
    let mut rig = Rig::new(accent_only());
    let (_, outs) = rig.down(E, Sym::Char('e'));
    let token = timer_of(&outs);
    let (r1, _) = rig.repeat(E, Sym::Char('e'));
    let outs = rig.engine.on_timer(token, &rig.ctx);
    assert!(outs.contains(&Out::Drop(r1)));
    match shell(&outs).as_slice() {
        [ShellEvent::Open { kind, caret, view }] => {
            assert_eq!(*kind, PopupKind::Accent);
            assert!(caret.is_some());
            assert_eq!(view.base, "e");
            assert!(!view.uppercase);
            assert_eq!(view.items[0].text, "è");
            assert_eq!(view.items[1].text, "é");
            assert!(view.items.len() <= 9);
        }
        other => panic!("{other:?}"),
    }
    assert!(rig.engine.accent_open());
    // Later repeats never leak.
    let (serial, outs) = rig.repeat(E, Sym::Char('e'));
    assert_eq!(outs, vec![Out::Drop(serial)]);
}

fn hold_e(rig: &mut Rig, mods: Mods, sym: char) -> Vec<Out> {
    let (_, outs) = rig.down_with(E, Sym::Char(sym), mods);
    let token = timer_of(&outs);
    rig.engine.on_timer(token, &rig.ctx)
}

#[test]
fn a_number_replaces_the_letter_and_the_filter_goes_back_to_passthrough() {
    let mut rig = Rig::new(accent_only());
    hold_e(&mut rig, NONE, 'e');
    let (serial, outs) = rig.down(TWO, Sym::Char('2'));
    assert!(outs.contains(&Out::Drop(serial)));
    assert_eq!(
        texts(&outs),
        vec![&TextOp::Replace {
            delete_before: 1,
            text: "é".to_string()
        }]
    );
    assert!(outs.contains(&Out::StopRepeat));
    let events = shell(&outs);
    assert!(matches!(events[0], ShellEvent::Commit { text, delete_before: 1, .. } if text == "é"));
    assert!(matches!(
        events[1],
        ShellEvent::Close {
            reason: CloseReason::Committed,
            ..
        }
    ));
    assert!(!rig.engine.accent_open());
    // The digit's own repeats do not leak after the popup is gone.
    let (serial, outs) = rig.repeat(TWO, Sym::Char('2'));
    assert_eq!(outs, vec![Out::Drop(serial)]);
    // The digit's release is consumed, the letter's goes to the client that saw it go down.
    let (serial, outs) = rig.up(TWO, Sym::Char('2'));
    assert_eq!(outs, vec![Out::Drop(serial)]);
    let (serial, outs) = rig.up(E, Sym::Char('e'));
    assert_eq!(outs, vec![Out::Pass(serial)]);
}

#[test]
fn shift_gives_uppercase_accents() {
    let mut rig = Rig::new(accent_only());
    let outs = hold_e(&mut rig, SHIFT, 'E');
    match shell(&outs).as_slice() {
        [ShellEvent::Open { view, .. }] => {
            assert_eq!(view.base, "E");
            assert!(view.uppercase);
            assert_eq!(view.items[1].text, "É");
        }
        other => panic!("{other:?}"),
    }
    rig.down(TWO, Sym::Char('2'));
}

#[test]
fn arrows_move_and_enter_or_space_select() {
    let mut rig = Rig::new(accent_only());
    hold_e(&mut rig, NONE, 'e');
    let (_, outs) = rig.down(106, Sym::Right);
    assert!(
        matches!(shell(&outs).as_slice(), [ShellEvent::Update { view, .. }] if view.selected == 1)
    );
    let (_, outs) = rig.down(SPACE, Sym::Char(' '));
    assert_eq!(
        texts(&outs),
        vec![&TextOp::Replace {
            delete_before: 1,
            text: "é".to_string()
        }]
    );
    hold_e(&mut rig, NONE, 'e');
    let (_, outs) = rig.down(ENTER, Sym::Enter);
    assert_eq!(
        texts(&outs),
        vec![&TextOp::Replace {
            delete_before: 1,
            text: "è".to_string()
        }]
    );
}

#[test]
fn escape_dismisses_without_touching_the_text() {
    let mut rig = Rig::new(accent_only());
    hold_e(&mut rig, NONE, 'e');
    let (serial, outs) = rig.down(ESC, Sym::Escape);
    assert!(outs.contains(&Out::Drop(serial)));
    assert!(texts(&outs).is_empty());
    assert!(!rig.engine.accent_open());
}

#[test]
fn typing_another_letter_closes_the_popup_and_the_letter_goes_on() {
    let mut rig = Rig::new(accent_only());
    hold_e(&mut rig, NONE, 'e');
    let (serial, outs) = rig.down(X, Sym::Char('x'));
    assert!(outs.contains(&Out::Pass(serial)));
    assert!(!rig.engine.accent_open());
}

#[test]
fn letters_without_accents_and_shortcuts_never_arm() {
    let mut rig = Rig::new(accent_only());
    let (_, outs) = rig.down(X, Sym::Char('x'));
    assert!(!has_timer(&outs));
    let (_, outs) = rig.down_with(E, Sym::Char('e'), Mods { ctrl: true, ..NONE });
    assert!(!has_timer(&outs));
}

#[test]
fn a_second_letter_while_one_is_armed_ends_the_first() {
    let mut rig = Rig::new(accent_only());
    let (_, outs) = rig.down(E, Sym::Char('e'));
    let first = timer_of(&outs);
    let (serial, outs) = rig.down(A, Sym::Char('a'));
    assert!(outs.contains(&Out::CancelTimer(first)));
    assert!(outs.contains(&Out::Pass(serial)));
    assert!(has_timer(&outs));
}

// ---------------------------------------------------------------------------------------------
// Game -> chat transitions
// ---------------------------------------------------------------------------------------------

fn everything() -> KeyEngineConfig {
    KeyEngineConfig {
        accent: Some(AccentConfig::default()),
        emoji: Some(EmojiConfig::default()),
        suggest: None,
        tap_hold: caps_space(),
    }
}

#[test]
fn in_a_game_every_key_is_an_immediate_pass_with_no_timer() {
    let mut rig = Rig::new(everything());
    rig.ctx = ctx(facts(true, true, true, false), 7);
    let (serial, outs) = rig.down(E, Sym::Char('e'));
    assert_eq!(outs, vec![Out::Pass(serial)]);
    let (serial, outs) = emoji_chord(&mut rig);
    assert_eq!(outs, vec![Out::Pass(serial)]);
    let outs = rig.engine.physical(CAPS, true, &rig.ctx);
    assert_eq!(
        outs,
        vec![Out::Emit {
            code: CAPS,
            pressed: true
        }]
    );
}

#[test]
fn the_chat_turns_filtering_on_and_closing_it_turns_it_off_at_once() {
    let mut rig = Rig::new(everything());
    // In the game.
    rig.ctx = ctx(facts(true, true, true, false), 7);
    let (_, outs) = rig.down(E, Sym::Char('e'));
    assert!(!has_timer(&outs));
    rig.up(E, Sym::Char('e'));
    // The chat opens: text input on, pointer released. The inhibitor and content type stay.
    rig.ctx = ctx(facts(true, true, false, true), 7);
    let (_, outs) = rig.down(E, Sym::Char('e'));
    let token = timer_of(&outs);
    let outs = rig.engine.on_timer(token, &rig.ctx);
    assert!(rig.engine.accent_open());
    assert_eq!(shell(&outs).len(), 1);
    // The chat closes in the middle of it: the popup goes, no key needed to notice.
    rig.ctx = ctx(facts(true, true, true, false), 7);
    let outs = rig.engine.context_changed(&rig.ctx);
    assert!(matches!(
        shell(&outs).as_slice(),
        [ShellEvent::Close {
            reason: CloseReason::Context,
            ..
        }]
    ));
    assert!(!rig.engine.accent_open());
    let (serial, outs) = rig.down(A, Sym::Char('a'));
    assert_eq!(outs, vec![Out::Pass(serial)]);
}

#[test]
fn the_emoji_shortcut_works_in_a_games_chat() {
    let mut rig = Rig::new(everything());
    rig.ctx = ctx(facts(true, false, false, true), 7);
    emoji_chord(&mut rig);
    assert!(rig.engine.emoji_open());
}

#[test]
fn a_game_taking_the_keys_mid_hold_flushes_the_queue() {
    let mut rig = Rig::new(accent_only());
    rig.down(E, Sym::Char('e'));
    let (r1, _) = rig.repeat(E, Sym::Char('e'));
    // A game's content type, and now it locks the pointer: no chat, bypass.
    rig.ctx = ctx(facts(true, false, true, true), 1);
    let outs = rig.engine.context_changed(&rig.ctx);
    assert!(outs.contains(&Out::Pass(r1)));
    assert_eq!(rig.engine.deferred(), 0);
}

// ---------------------------------------------------------------------------------------------
// Clean flush on focus change
// ---------------------------------------------------------------------------------------------

#[test]
fn a_focus_change_gives_back_queued_repeats_and_cancels_the_timer() {
    let mut rig = Rig::new(accent_only());
    let (_, outs) = rig.down(E, Sym::Char('e'));
    let token = timer_of(&outs);
    let (r1, _) = rig.repeat(E, Sym::Char('e'));
    let outs = rig
        .engine
        .context_changed(&ctx(facts(false, false, false, true), 2));
    assert_eq!(outs, vec![Out::CancelTimer(token), Out::Pass(r1)]);
    assert_eq!(rig.engine.deferred(), 0);
}

#[test]
fn a_focus_change_closes_an_open_accent_popup() {
    let mut rig = Rig::new(accent_only());
    hold_e(&mut rig, NONE, 'e');
    let outs = rig
        .engine
        .context_changed(&ctx(facts(false, false, false, true), 2));
    assert!(matches!(
        shell(&outs).as_slice(),
        [ShellEvent::Close {
            kind: PopupKind::Accent,
            reason: CloseReason::Context
        }]
    ));
}

#[test]
fn a_focus_change_gives_back_a_waiting_tap_hold_key_as_its_tap() {
    let mut rig = Rig::new(KeyEngineConfig {
        tap_hold: caps_space(),
        ..Default::default()
    });
    let outs = rig.engine.physical(CAPS, true, &rig.ctx);
    assert!(has_timer(&outs));
    assert!(rig.engine.tap_hold_pending());
    let outs = rig
        .engine
        .context_changed(&ctx(facts(false, false, false, true), 2));
    assert!(outs.contains(&Out::Emit {
        code: ESC,
        pressed: true
    }));
    assert!(!rig.engine.tap_hold_pending());
    // Its release finishes the tap: no stuck key.
    let outs = rig.engine.physical(CAPS, false, &rig.ctx);
    assert_eq!(
        outs,
        vec![Out::Emit {
            code: ESC,
            pressed: false
        }]
    );
}

#[test]
fn shutdown_leaves_nothing_half_done() {
    let mut rig = Rig::new(everything());
    emoji_chord(&mut rig);
    rig.chr('s');
    let outs = rig.engine.shutdown();
    assert!(!outs.is_empty());
    assert!(!rig.engine.emoji_open());
    assert!(!rig.engine.tap_hold_pending());
}

// ---------------------------------------------------------------------------------------------
// Tap-hold and layers
// ---------------------------------------------------------------------------------------------

fn caps_space() -> TapHoldConfig {
    TapHoldConfig {
        bindings: vec![
            TapHoldBinding {
                key: CAPS,
                tap: ESC,
                hold: Hold::Key(CTRL),
                term_ms: 200,
            },
            TapHoldBinding {
                key: SPACE,
                tap: SPACE,
                hold: Hold::Layer("nav".to_string()),
                term_ms: 200,
            },
        ],
        layers: vec![Layer {
            name: "nav".to_string(),
            map: vec![(I, UP), (J, LEFT)],
        }],
    }
}

fn tap_hold_rig() -> Rig {
    Rig::new(KeyEngineConfig {
        tap_hold: caps_space(),
        ..Default::default()
    })
}

fn emit(code: u32, pressed: bool) -> Out {
    Out::Emit { code, pressed }
}

#[test]
fn a_tap_gives_the_tap_key_when_released_and_nothing_before() {
    let mut rig = tap_hold_rig();
    let outs = rig.engine.physical(CAPS, true, &rig.ctx);
    assert!(has_timer(&outs));
    assert!(!outs.iter().any(|o| matches!(o, Out::Emit { .. })));
    let outs = rig.engine.physical(CAPS, false, &rig.ctx);
    assert!(outs.contains(&emit(ESC, true)));
    assert!(outs.contains(&emit(ESC, false)));
}

#[test]
fn a_tap_on_space_flushes_the_original_key() {
    let mut rig = tap_hold_rig();
    rig.engine.physical(SPACE, true, &rig.ctx);
    let outs = rig.engine.physical(SPACE, false, &rig.ctx);
    let keys: Vec<&Out> = outs
        .iter()
        .filter(|o| matches!(o, Out::Emit { .. }))
        .collect();
    assert_eq!(keys, vec![&emit(SPACE, true), &emit(SPACE, false)]);
}

#[test]
fn holding_past_the_term_presses_the_modifier_until_release() {
    let mut rig = tap_hold_rig();
    let outs = rig.engine.physical(CAPS, true, &rig.ctx);
    let token = timer_of(&outs);
    let outs = rig.engine.on_timer(token, &rig.ctx);
    assert_eq!(outs, vec![emit(CTRL, true)]);
    let outs = rig.engine.physical(CAPS, false, &rig.ctx);
    assert_eq!(outs, vec![emit(CTRL, false)]);
}

#[test]
fn another_key_while_waiting_makes_a_modifier_hold_at_once() {
    let mut rig = tap_hold_rig();
    rig.engine.physical(CAPS, true, &rig.ctx);
    let outs = rig.engine.physical(A, true, &rig.ctx);
    let keys: Vec<&Out> = outs
        .iter()
        .filter(|o| matches!(o, Out::Emit { .. }))
        .collect();
    assert_eq!(keys, vec![&emit(CTRL, true), &emit(A, true)]);
}

#[test]
fn the_layer_maps_keys_while_space_is_held() {
    let mut rig = tap_hold_rig();
    rig.engine.physical(SPACE, true, &rig.ctx);
    let outs = rig.engine.physical(J, true, &rig.ctx);
    let keys: Vec<&Out> = outs
        .iter()
        .filter(|o| matches!(o, Out::Emit { .. }))
        .collect();
    assert_eq!(keys, vec![&emit(LEFT, true)]);
    assert_eq!(rig.engine.layers_active(), 1);
    // Letting go of the layer key first still releases the mapped key.
    let outs = rig.engine.physical(SPACE, false, &rig.ctx);
    assert!(outs.is_empty());
    assert_eq!(rig.engine.layers_active(), 0);
    let outs = rig.engine.physical(J, false, &rig.ctx);
    assert_eq!(outs, vec![emit(LEFT, false)]);
}

#[test]
fn a_fast_typist_rolling_space_into_a_letter_gets_the_space_first() {
    let mut rig = tap_hold_rig();
    rig.engine.physical(SPACE, true, &rig.ctx);
    // `b` is not on the layer: this is typing, not a hold.
    let outs = rig.engine.physical(B, true, &rig.ctx);
    let keys: Vec<&Out> = outs
        .iter()
        .filter(|o| matches!(o, Out::Emit { .. }))
        .collect();
    assert_eq!(keys, vec![&emit(SPACE, true), &emit(B, true)]);
    assert_eq!(rig.engine.layers_active(), 0);
    let outs = rig.engine.physical(SPACE, false, &rig.ctx);
    assert_eq!(outs, vec![emit(SPACE, false)]);
}

#[test]
fn a_compositor_hotkey_suspends_buffering_until_every_key_is_up() {
    let mut rig = tap_hold_rig();
    rig.engine.physical(SUPER, true, &rig.ctx);
    rig.engine.note_hotkey();
    let outs = rig.engine.physical(CAPS, true, &rig.ctx);
    assert_eq!(outs, vec![emit(CAPS, true)]);
    rig.engine.physical(CAPS, false, &rig.ctx);
    rig.engine.physical(SUPER, false, &rig.ctx);
    // All keys up: tap-hold works again.
    let outs = rig.engine.physical(CAPS, true, &rig.ctx);
    assert!(has_timer(&outs));
}

#[test]
fn a_key_held_before_a_game_started_keeps_its_meaning_until_released() {
    let mut rig = tap_hold_rig();
    let outs = rig.engine.physical(CAPS, true, &rig.ctx);
    let token = timer_of(&outs);
    rig.engine.on_timer(token, &rig.ctx); // Ctrl is down
    rig.ctx = ctx(facts(true, false, true, false), 9);
    let outs = rig.engine.physical(CAPS, false, &rig.ctx);
    assert_eq!(outs, vec![emit(CTRL, false)]);
}

// ---------------------------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------------------------

#[test]
fn the_engine_is_off_by_default() {
    let config = Config::parse("").unwrap();
    assert!(!config.keyboard().engine.is_enabled());
}

#[test]
fn the_keyboard_block_configures_all_three_parts() {
    let config = Config::parse(
        r#"
keyboard {
    accent-picker {
        hold-ms 400
        letter "e" "é" "è"
    }
    emoji-picker {
        columns 6
        keys "." ";" ","
        preedit #false
    }
    tap-hold {
        key "capslock" {
            tap "escape"
            hold "ctrl"
        }
        key "space" {
            hold-layer "nav"
            term-ms 180
        }
        layer "nav" {
            map "i" "up"
            map "j" "left"
        }
    }
}
"#,
    )
    .unwrap();
    let engine = &config.keyboard().engine;
    let accent = engine.accent.as_ref().unwrap();
    assert_eq!(accent.hold_ms, 400);
    assert!(accent.map.contains(&('e', vec!['é', 'è'])));
    let emoji = engine.emoji.as_ref().unwrap();
    assert_eq!((emoji.columns, emoji.preedit), (6, false));
    assert_eq!(emoji.keys, vec!['.', ';', ',']);
    assert_eq!(engine.tap_hold, {
        let mut expected = caps_space();
        expected.bindings[1].term_ms = 180;
        expected
    });
}

#[test]
fn bad_tap_hold_config_is_an_error() {
    let layer_missing = r#"keyboard { tap-hold { key "space" { hold-layer "nope" } } }"#;
    assert!(Config::parse(layer_missing).is_err());
    let unknown_key = r#"keyboard { tap-hold { key "hyperspace" { hold "ctrl" } } }"#;
    assert!(Config::parse(unknown_key).is_err());
    let no_hold = r#"keyboard { tap-hold { key "capslock" { tap "escape" } } }"#;
    assert!(Config::parse(no_hold).is_err());
    let off = Config::parse("keyboard { emoji-picker #false }").unwrap();
    assert!(off.keyboard().engine.emoji.is_none());
}

#[test]
fn key_names_map_to_evdev_codes() {
    assert_eq!(key_code("CapsLock"), Some(CAPS));
    assert_eq!(key_code("space"), Some(SPACE));
    assert_eq!(key_code("j"), Some(J));
    assert_eq!(key_code("nonsense"), None);
}

#[test]
fn popup_events_are_one_line_of_json() {
    let mut rig = Rig::new(emoji_only());
    let (_, outs) = emoji_chord(&mut rig);
    let json = shell(&outs)[0].to_json();
    assert!(
        json.starts_with("{\"event\":\"key-popup-open\",\"kind\":\"emoji\",\"caret\":{\"x\":100")
    );
    assert!(!json.contains('\n'));
    let commit = ShellEvent::Commit {
        kind: PopupKind::Accent,
        text: "é".to_string(),
        delete_before: 1,
    };
    assert_eq!(
        commit.to_json(),
        "{\"event\":\"key-text-commit\",\"kind\":\"accent\",\"text\":\"é\",\"delete_before\":1}"
    );
}
