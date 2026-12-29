//! The texts on the screen in the user's language. They are written in English in the code, and
//! `po/` has the translations, which are built into the program.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Every `po/*.po` by its name, written by `build.rs`.
const CATALOGS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

static TEXTS: OnceLock<Catalog> = OnceLock::new();

/// Picks the language of the system: that of the session's variables, else of
/// `/etc/locale.conf`. Without this call every text stays in English.
pub fn init() {
    let locale = locale(|name| std::env::var(name).ok()).or_else(|| {
        let conf = std::fs::read_to_string("/etc/locale.conf").ok()?;
        system_locale(&conf)
    });
    let language = std::env::var("LANGUAGE").unwrap_or_default();
    let names: Vec<&str> = CATALOGS.iter().map(|(name, _)| *name).collect();
    if let Some(i) = pick(&names, &locale.unwrap_or_default(), &language) {
        let _ = TEXTS.set(Catalog::parse(CATALOGS[i].1));
    }
}

fn locale(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(var)
        .find(|value| !value.is_empty())
}

/// The locale set in the text of `/etc/locale.conf`.
fn system_locale(conf: &str) -> Option<String> {
    locale(|name| {
        conf.lines()
            .filter_map(|line| line.trim().split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.trim_matches(['"', '\'']).to_owned())
    })
}

/// The one of `names` (`pt_BR`) for `locale`: the same country, else the same language.
/// `language` is a list of languages by preference, which the C locale turns off.
pub fn pick(names: &[&str], locale: &str, language: &str) -> Option<usize> {
    let bare = |name: &str| name.split(['.', '@']).next().unwrap_or_default().to_owned();
    let locale = bare(locale);
    if matches!(locale.as_str(), "" | "C" | "POSIX") {
        return None;
    }
    let code = |name: &str| name.split('_').next().unwrap_or_default().to_owned();
    let wanted = language.split(':').filter(|l| !l.is_empty()).map(bare);
    for wanted in wanted.chain([locale]) {
        if code(&wanted) == "en" {
            return None;
        }
        let exact = names.iter().position(|name| *name == wanted);
        let same = || names.iter().position(|name| code(name) == code(&wanted));
        if let Some(found) = exact.or_else(same) {
            return Some(found);
        }
    }
    None
}

/// `text` in the user's language, as it is when there is no translation.
pub fn tr(text: &str) -> &str {
    TEXTS.get().map_or(text, |texts| texts.get(text))
}

/// `one` or `many` in the user's language, whichever form it uses for `count`.
pub fn plural<'a>(one: &'a str, many: &'a str, count: usize) -> &'a str {
    let english = if count == 1 { one } else { many };
    TEXTS
        .get()
        .and_then(|texts| texts.plural(one, count))
        .unwrap_or(english)
}

/// `text` with its `{name}`s filled in. Values are not looked at again, so they can hold braces.
pub fn fill(text: &str, values: &[(&str, String)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let found = after.split_once('}').and_then(|(name, tail)| {
            let (_, value) = values.iter().find(|(known, _)| *known == name)?;
            Some((value, tail))
        });
        match found {
            Some((value, tail)) => {
                out.push_str(value);
                rest = tail;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A translated text with values in it: `trf!("On {monitor}", monitor = name)`.
#[macro_export]
macro_rules! trf {
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::primitives::i18n::fill(
            $crate::primitives::i18n::tr($text),
            &[$((stringify!($name), $value.to_string())),+],
        )
    };
}

/// A translated text about a number of things, which is its `{count}`:
/// `trn!("{count} window", "{count} windows", n)`.
#[macro_export]
macro_rules! trn {
    ($one:literal, $many:literal, $count:expr $(,)?) => {{
        let count: usize = $count;
        $crate::primitives::i18n::fill(
            $crate::primitives::i18n::plural($one, $many, count),
            &[("count", count.to_string())],
        )
    }};
}

/// The translations of a `.po` file. What is not translated is left out.
#[derive(Default)]
pub struct Catalog {
    /// By English text, with one form or, for what has a plural, several.
    pub texts: HashMap<String, Vec<String>>,
    /// Which form a number takes, as C code (`Plural-Forms:` of the header).
    plural: Option<String>,
}

impl Catalog {
    pub fn parse(po: &str) -> Self {
        let mut catalog = Self::default();
        let (mut id, mut forms): (String, Vec<String>) = Default::default();
        // What a line that is only a string goes on with.
        enum Part {
            Id,
            Many,
            Form,
        }
        let mut part = Part::Many;
        for line in po.lines().map(str::trim) {
            let quoted = if let Some(rest) = line.strip_prefix("msgid ") {
                catalog.keep(std::mem::take(&mut id), std::mem::take(&mut forms));
                part = Part::Id;
                rest
            } else if let Some(rest) = line.strip_prefix("msgid_plural ") {
                part = Part::Many;
                rest
            } else if line.starts_with("msgstr") {
                part = Part::Form;
                forms.push(String::new());
                line.split_once(' ').map_or("", |(_, rest)| rest)
            } else if line.starts_with('"') {
                line
            } else {
                continue;
            };
            let piece = unquote(quoted);
            match part {
                Part::Id => id.push_str(&piece),
                Part::Many => {}
                Part::Form => {
                    if let Some(form) = forms.last_mut() {
                        form.push_str(&piece);
                    }
                }
            }
        }
        catalog.keep(id, forms);
        catalog
    }

    fn keep(&mut self, id: String, forms: Vec<String>) {
        if !id.is_empty() {
            if forms.iter().all(|form| !form.is_empty()) && !forms.is_empty() {
                self.texts.insert(id, forms);
            }
            return;
        }
        let header = forms.first().map(String::as_str).unwrap_or_default();
        self.plural = header
            .lines()
            .find_map(|line| line.strip_prefix("Plural-Forms:"))
            .and_then(|rule| rule.split_once("plural="))
            .map(|(_, rule)| rule.trim().trim_end_matches(';').to_owned())
            .or(self.plural.take());
    }

    pub fn get<'a>(&'a self, text: &'a str) -> &'a str {
        let found = self.texts.get(text).and_then(|forms| forms.first());
        found.map_or(text, String::as_str)
    }

    /// The form of the text whose English singular is `one` for `count`.
    pub fn plural(&self, one: &str, count: usize) -> Option<&str> {
        let forms = self.texts.get(one)?;
        let form = match &self.plural {
            Some(rule) => plural_form(rule, count as i64)?,
            None => usize::from(count != 1),
        };
        forms.get(form).map(String::as_str)
    }
}

fn unquote(quoted: &str) -> String {
    let inner = quoted
        .strip_prefix('"')
        .and_then(|q| q.strip_suffix('"'))
        .unwrap_or_default();
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}

/// The form `rule` gives for `n`, as in `n%10==1 && n%100!=11 ? 0 : 1`. `None` when it can't be
/// read.
pub fn plural_form(rule: &str, n: i64) -> Option<usize> {
    let rule: String = rule.chars().filter(|c| !c.is_whitespace()).collect();
    let mut rest = rule.as_str();
    let value = choice(&mut rest, n)?;
    usize::try_from(value).ok().filter(|_| rest.is_empty())
}

fn take(rest: &mut &str, token: &str) -> bool {
    match rest.strip_prefix(token) {
        Some(after) => {
            *rest = after;
            true
        }
        None => false,
    }
}

fn choice(rest: &mut &str, n: i64) -> Option<i64> {
    let test = operation(rest, n, 0)?;
    if !take(rest, "?") {
        return Some(test);
    }
    let yes = choice(rest, n)?;
    if !take(rest, ":") {
        return None;
    }
    let no = choice(rest, n)?;
    Some(if test != 0 { yes } else { no })
}

/// The operators of the rules, those that bind the least first. `<=` is before `<`, or that would
/// be found in it.
const OPERATORS: &[&[&str]] = &[
    &["||"],
    &["&&"],
    &["==", "!="],
    &["<=", ">=", "<", ">"],
    &["+", "-"],
    &["*", "/", "%"],
];

fn operation(rest: &mut &str, n: i64, level: usize) -> Option<i64> {
    let Some(operators) = OPERATORS.get(level) else {
        return value(rest, n);
    };
    let mut left = operation(rest, n, level + 1)?;
    while let Some(operator) = operators.iter().find(|operator| take(rest, operator)) {
        let right = operation(rest, n, level + 1)?;
        left = match *operator {
            "||" => i64::from(left != 0 || right != 0),
            "&&" => i64::from(left != 0 && right != 0),
            "==" => i64::from(left == right),
            "!=" => i64::from(left != right),
            "<=" => i64::from(left <= right),
            ">=" => i64::from(left >= right),
            "<" => i64::from(left < right),
            ">" => i64::from(left > right),
            "+" => left.checked_add(right)?,
            "-" => left.checked_sub(right)?,
            "*" => left.checked_mul(right)?,
            "/" => left.checked_div(right)?,
            _ => left.checked_rem(right)?,
        };
    }
    Some(left)
}

fn value(rest: &mut &str, n: i64) -> Option<i64> {
    if take(rest, "n") {
        return Some(n);
    }
    if take(rest, "!") {
        return value(rest, n).map(|value| i64::from(value == 0));
    }
    if take(rest, "(") {
        let inside = choice(rest, n)?;
        return take(rest, ")").then_some(inside);
    }
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, after) = rest.split_at(digits);
    *rest = after;
    number.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_variable_that_is_set_wins() {
        let var = |name: &str| match name {
            "LC_ALL" => Some(String::new()),
            "LC_MESSAGES" => Some("pt_BR.UTF-8".to_owned()),
            _ => Some("en_US.UTF-8".to_owned()),
        };
        assert_eq!(locale(var).as_deref(), Some("pt_BR.UTF-8"));
        assert_eq!(locale(|_| None), None);
    }

    #[test]
    fn the_system_locale_is_read() {
        let conf = "# system\nLANG=\"pt_BR.UTF-8\"\nLC_TIME=en_GB.UTF-8\n";
        assert_eq!(system_locale(conf).as_deref(), Some("pt_BR.UTF-8"));
        assert_eq!(system_locale(""), None);
    }

    #[test]
    fn without_a_language_texts_stay() {
        assert_eq!(tr("Minimized"), "Minimized");
        assert_eq!(trf!("On {monitor}", monitor = "DP-1"), "On DP-1");
        assert_eq!(trn!("{count} window", "{count} windows", 1), "1 window");
        assert_eq!(trn!("{count} window", "{count} windows", 3), "3 windows");
    }
}
