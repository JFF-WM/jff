//! How often each emoji was picked, kept between sessions so the picker can list the most used
//! first. One line per emoji, the count, a space and the glyph, in
//! `$XDG_STATE_HOME/jff-wm/emoji-usage` (the same place the app launch counts go).

use std::path::PathBuf;

use crate::feature::app_index::{absolute_env, home};

fn path() -> Option<PathBuf> {
    let state =
        absolute_env("XDG_STATE_HOME").or_else(|| home().map(|h| h.join(".local/state")))?;
    Some(state.join("jff-wm").join("emoji-usage"))
}

/// The glyph and count of every line that has both. Anything else is skipped.
pub fn parse(text: &str) -> Vec<(String, u32)> {
    text.lines()
        .filter_map(|line| {
            let (count, glyph) = line.trim().split_once(' ')?;
            let count: u32 = count.trim().parse().ok()?;
            let glyph = glyph.trim();
            (!glyph.is_empty()).then(|| (glyph.to_owned(), count))
        })
        .collect()
}

pub fn format(usage: &[(String, u32)]) -> String {
    usage
        .iter()
        .map(|(glyph, count)| format!("{count} {glyph}\n"))
        .collect()
}

pub fn read() -> Vec<(String, u32)> {
    path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// Best effort: a count that can't be saved isn't worth an error.
pub fn write(usage: &[(String, u32)]) {
    let Some(path) = path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
    }
    let temporary = path.with_extension("tmp");
    crate::zone!("write emoji file");
    if std::fs::write(&temporary, format(usage)).is_ok() {
        let _ = std::fs::rename(&temporary, &path);
    }
}
