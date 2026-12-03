//! Spelling suggestions from a plain word list, no dependencies. The list is one word per line,
//! optionally followed by a count (a frequency list puts the common words first among equals).
//! A word that is not in the list gets the listed words that are one edit away (a letter
//! dropped, added, changed or two swapped), and two edits away when none is.

use std::collections::{HashMap, HashSet};

use super::spell_text::match_case;

/// Most edits-of-edits looked at for one word: keeps a long word from costing seconds.
const EDIT2_BUDGET: usize = 400_000;

pub struct Dict {
    /// Lower case word -> count.
    words: HashMap<String, u32>,
    /// The letters words are made of, the most used first: what an edit may insert or change to.
    alphabet: Vec<char>,
}

impl Dict {
    pub fn parse(src: &str) -> Dict {
        let mut words: HashMap<String, u32> = HashMap::new();
        let mut letters: HashMap<char, u32> = HashMap::new();
        for line in src.lines() {
            let mut parts = line.split_whitespace();
            let Some(word) = parts.next() else { continue };
            let count = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            let word = word.to_lowercase();
            if !word.chars().all(|c| c.is_alphabetic() || c == '\'') {
                continue;
            }
            for c in word.chars() {
                *letters.entry(c).or_default() += 1;
            }
            let entry = words.entry(word).or_default();
            *entry = (*entry).max(count);
        }
        let mut alphabet: Vec<(char, u32)> = letters.into_iter().collect();
        alphabet.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Dict {
            words,
            alphabet: alphabet.into_iter().take(64).map(|(c, _)| c).collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn contains(&self, word: &str) -> bool {
        self.words.contains_key(&word.to_lowercase())
    }

    /// The best `max` replacements for `word`, in the case it was typed in. Empty when the word
    /// is in the list (or is too short or too odd to guess at).
    pub fn suggest(&self, word: &str, max: usize) -> Vec<String> {
        let lower = word.to_lowercase();
        let chars = lower.chars().count();
        if chars < 2 || self.words.contains_key(&lower) || self.is_empty() {
            return Vec::new();
        }
        let mut found = self.known(self.edits1(&lower));
        if found.is_empty() && chars >= 4 {
            found = self.known(self.edits2(&lower));
        }
        let first = lower.chars().next();
        let mut ranked: Vec<(u32, bool, usize, String)> = found
            .into_iter()
            .map(|w| {
                let count = self.words.get(&w).copied().unwrap_or(0);
                let same_first = w.chars().next() == first;
                let gap = w.chars().count().abs_diff(chars);
                (count, same_first, gap, w)
            })
            .collect();
        // Same first letter, then the commoner, then the closer in length, then A to Z.
        ranked.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then(b.0.cmp(&a.0))
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(&b.3))
        });
        ranked
            .into_iter()
            .take(max)
            .map(|(_, _, _, w)| match_case(word, &w))
            .collect()
    }

    fn known(&self, candidates: HashSet<String>) -> Vec<String> {
        candidates
            .into_iter()
            .filter(|w| self.words.contains_key(w))
            .collect()
    }

    fn edits1(&self, word: &str) -> HashSet<String> {
        let chars: Vec<char> = word.chars().collect();
        let n = chars.len();
        let mut out = HashSet::new();
        let build = |parts: &[&[char]]| -> String { parts.iter().flat_map(|p| p.iter()).collect() };
        for i in 0..=n {
            let (head, tail) = chars.split_at(i);
            if let Some((_, rest)) = tail.split_first() {
                out.insert(build(&[head, rest]));
                if let [a, b, after @ ..] = tail {
                    out.insert(build(&[head, &[*b, *a], after]));
                }
                for c in &self.alphabet {
                    out.insert(build(&[head, &[*c], rest]));
                }
            }
            for c in &self.alphabet {
                out.insert(build(&[head, &[*c], tail]));
            }
        }
        out.remove(word);
        out
    }

    fn edits2(&self, word: &str) -> HashSet<String> {
        let mut out = HashSet::new();
        let mut budget = EDIT2_BUDGET;
        for first in self.edits1(word) {
            if budget == 0 {
                break;
            }
            let more = self.edits1(&first);
            budget = budget.saturating_sub(more.len());
            out.extend(more);
        }
        out.remove(word);
        out
    }
}
