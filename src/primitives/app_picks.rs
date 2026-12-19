//! What the overview's search learns from what you pick: the pair of the text typed and the app
//! started. Type "ff" and start Firefox a few times, and Firefox comes first for "ff" from then
//! on, whatever else matches it better. The same goes for the start of it ("f", "ffo"), at half
//! the weight, since that is where the typing is going through on its way to the text.
//!
//! Pure, like the rest of the search: the file side (`feature/app_index.rs`) reads and writes
//! the text this parses and formats.

use std::collections::HashMap;

/// How much of the ranking one remembered pick of the same text is worth. The text of an app
/// scores in the thousands (an exact name 10000, the start of a name 8000, the start of a word
/// 6000, letters in order 1000 to 4000), so one pick only breaks a tie or beats a worse match,
/// two beat a match on the start of a word, and three beat a name that starts with the text.
const PER_PICK: u32 = 3000;
/// Picks beyond this count for nothing more: a habit does not need to be unlearned for long.
const MAX_COUNTED: u32 = 4;
/// The most picks kept for one pair, so one that held for years can still change.
const MAX_KEPT: u32 = 6;
/// The most pairs kept, the least used go first.
const MAX_PAIRS: usize = 500;

/// The text as it is remembered: letters folded, words separated by one space.
pub use super::app_search::normalize_query;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picks {
    /// (text typed, entry ID of the app) to how many times it was picked.
    counts: HashMap<(String, String), u32>,
}

impl Picks {
    /// `app` (an entry ID) was started with `query` typed. The other apps picked for the same
    /// text each lose one, so a changed habit takes over after a few picks.
    pub fn record(&mut self, query: &str, app: &str) {
        let query = normalize_query(query);
        if query.is_empty() || app.is_empty() {
            return;
        }
        self.counts.retain(|(text, id), count| {
            if *text == query && id != app {
                *count -= 1;
            }
            *count > 0
        });
        let count = self.counts.entry((query, app.to_owned())).or_insert(0);
        *count = (*count + 1).min(MAX_KEPT);
        if self.counts.len() > MAX_PAIRS {
            let least = self
                .counts
                .iter()
                .min_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(b.0)))
                .map(|(pair, _)| pair.clone());
            if let Some(pair) = least {
                self.counts.remove(&pair);
            }
        }
    }

    /// What each app earns for `query`, by entry ID. Only apps with something to earn are in it.
    pub fn bonuses(&self, query: &str) -> HashMap<&str, u32> {
        let query = normalize_query(query);
        let mut bonuses: HashMap<&str, u32> = HashMap::new();
        if query.is_empty() {
            return bonuses;
        }
        for ((text, id), count) in &self.counts {
            let worth = count.min(&MAX_COUNTED) * PER_PICK;
            let bonus = if *text == query {
                worth
            } else if text.starts_with(&query) || query.starts_with(text.as_str()) {
                worth / 2
            } else {
                continue;
            };
            let best = bonuses.entry(id.as_str()).or_insert(0);
            *best = (*best).max(bonus);
        }
        bonuses
    }

    /// How many pairs are remembered.
    pub fn len(&self) -> usize {
        self.counts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    /// Read what [`Picks::format`] wrote. Lines that are not one are skipped.
    pub fn parse(text: &str) -> Self {
        let mut picks = Self::default();
        for line in text.lines() {
            let mut parts = line.splitn(3, '\t');
            let (Some(count), Some(id), Some(query)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(count) = count.trim().parse::<u32>() else {
                continue;
            };
            let query = normalize_query(query);
            if count == 0 || id.is_empty() || query.is_empty() {
                continue;
            }
            picks
                .counts
                .insert((query, id.to_owned()), count.min(MAX_KEPT));
        }
        picks
    }

    /// One line per pair: the count, the entry ID and the text, separated by tabs.
    pub fn format(&self) -> String {
        let mut lines: Vec<(&(String, String), &u32)> = self.counts.iter().collect();
        lines.sort();
        lines
            .into_iter()
            .map(|((query, id), count)| format!("{count}\t{id}\t{query}\n"))
            .collect()
    }
}
