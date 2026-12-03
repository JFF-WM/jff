//! Text helpers for spell and grammar suggestions: the word before the text cursor, byte and
//! UTF-16 offsets (`zwp_text_input_v3` counts bytes, LanguageTool counts UTF-16 units), and the
//! case a suggestion takes from the word it replaces.

/// A word in a text, by byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word<'a> {
    pub start: usize,
    pub end: usize,
    pub text: &'a str,
}

fn is_word_char(c: char) -> bool {
    c.is_alphabetic() || c == '\'' || c == '\u{2019}'
}

/// The word that ends at or just before byte `cursor`: what lies between the word and the cursor
/// (a space, a comma) is left alone. `None` when `cursor` is not on a character boundary or no
/// word precedes it on its line.
pub fn word_before_cursor(text: &str, cursor: usize) -> Option<Word<'_>> {
    let head = text.get(..cursor)?;
    let mut end = head.len();
    for (at, c) in head.char_indices().rev() {
        if c == '\n' || c.is_alphanumeric() {
            break;
        }
        if is_word_char(c) {
            break;
        }
        end = at;
    }
    let mut start = end;
    for (at, c) in head[..end].char_indices().rev() {
        if !is_word_char(c) {
            break;
        }
        start = at;
    }
    // A quote that opens the word is not part of it.
    while let Some(c) = head[start..end].chars().next() {
        if c == '\'' || c == '\u{2019}' {
            start += c.len_utf8();
        } else {
            break;
        }
    }
    (start < end).then(|| Word {
        start,
        end,
        text: &head[start..end],
    })
}

/// Byte offset of the UTF-16 offset `units` in `text`. `None` when it falls inside a character.
pub fn byte_of_utf16(text: &str, units: usize) -> Option<usize> {
    let mut seen = 0;
    for (at, c) in text.char_indices() {
        if seen == units {
            return Some(at);
        }
        if seen > units {
            return None;
        }
        seen += c.len_utf16();
    }
    (seen == units).then_some(text.len())
}

/// UTF-16 offset of byte `byte` in `text`.
pub fn utf16_of_byte(text: &str, byte: usize) -> Option<usize> {
    Some(text.get(..byte)?.chars().map(char::len_utf16).sum())
}

/// `candidate` in the case `word` was typed in: ALL CAPS stays caps, a Capital first letter
/// stays capital, anything else leaves the candidate as it is.
pub fn match_case(word: &str, candidate: &str) -> String {
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        return candidate.to_uppercase();
    }
    if letters.first().is_some_and(|c| c.is_uppercase()) {
        let mut chars = candidate.chars();
        return match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => String::new(),
        };
    }
    candidate.to_string()
}
