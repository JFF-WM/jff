//! Tests for `jff_wm::primitives::i18n`, and that `po/` has every text of the code.
//!
//! After adding or changing one, `JFF_WRITE_POT=1 cargo test every_text` writes `po/jff.pot`
//! again. The test then lists what `po/pt_BR.po` still needs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jff_wm::primitives::i18n::{fill, pick, plural_form, Catalog};

/// The texts of the code, with the plural of those that have one.
type Texts = BTreeMap<String, Option<String>>;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("i18n.rs") {
            out.push(path);
        }
    }
}

/// The string literal `code` starts with, and what comes after it.
fn literal(code: &str) -> Option<(String, &str)> {
    let code = code.trim_start().strip_prefix('"')?;
    let mut text = String::new();
    let mut chars = code.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((text, &code[at + 1..])),
            '\\' => match chars.next()?.1 {
                'n' => text.push('\n'),
                'u' | '\n' => panic!("write the text as it is, on one line: {text}"),
                other => text.push(other),
            },
            c => text.push(c),
        }
    }
    None
}

fn of_the_code() -> Texts {
    let mut files = Vec::new();
    sources(&root().join("src"), &mut files);
    let mut texts = Texts::new();
    for file in files {
        let code = std::fs::read_to_string(file).unwrap();
        for call in ["tr(", "trf!(", "trn!("] {
            for (at, _) in code.match_indices(call) {
                // Not the end of another name.
                if code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let Some((text, after)) = literal(&code[at + call.len()..]) else {
                    continue;
                };
                let many = (call == "trn!(").then(|| {
                    let after = after.trim_start().strip_prefix(',').unwrap();
                    literal(after).expect("the plural is a literal").0
                });
                texts.insert(text, many);
            }
        }
    }
    texts
}

fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn entry(text: &str, many: &Option<String>) -> String {
    match many {
        None => format!("msgid \"{}\"\nmsgstr \"\"\n", escaped(text)),
        Some(many) => format!(
            "msgid \"{}\"\nmsgid_plural \"{}\"\nmsgstr[0] \"\"\nmsgstr[1] \"\"\n",
            escaped(text),
            escaped(many)
        ),
    }
}

const POT_HEADER: &str = "\
# The texts jff shows. Copy this to po/<language>.po (po/de.po, po/pt_BR.po), fill in the
# translations and build: there is nothing else to change.
msgid \"\"
msgstr \"\"
\"Project-Id-Version: jff\\n\"
\"Language: \\n\"
\"MIME-Version: 1.0\\n\"
\"Content-Type: text/plain; charset=UTF-8\\n\"
\"Content-Transfer-Encoding: 8bit\\n\"
\"Plural-Forms: nplurals=2; plural=(n != 1);\\n\"
";

#[test]
fn every_text_is_in_po() {
    let texts = of_the_code();
    let mut pot = POT_HEADER.to_owned();
    for (text, many) in &texts {
        pot += "\n";
        pot += &entry(text, many);
    }
    let path = root().join("po/jff.pot");
    if std::env::var_os("JFF_WRITE_POT").is_some() {
        std::fs::write(&path, &pot).unwrap();
    }
    assert!(
        std::fs::read_to_string(&path).unwrap_or_default() == pot,
        "po/jff.pot is not up to date, run: JFF_WRITE_POT=1 cargo test every_text"
    );

    let po = std::fs::read_to_string(root().join("po/pt_BR.po")).unwrap();
    let known = Catalog::parse(&po).texts;
    let missing: Vec<String> = texts
        .iter()
        .filter(|(text, _)| !known.contains_key(*text))
        .map(|(text, many)| entry(text, many))
        .collect();
    assert!(
        missing.is_empty(),
        "not translated in po/pt_BR.po:\n\n{}",
        missing.join("\n")
    );
    let unused: Vec<&String> = known.keys().filter(|t| !texts.contains_key(*t)).collect();
    assert!(unused.is_empty(), "nothing shows these: {unused:#?}");
}

/// The `{names}` in a text.
fn names(text: &str) -> BTreeSet<&str> {
    text.split('{')
        .skip(1)
        .filter_map(|rest| Some(rest.split_once('}')?.0))
        .collect()
}

#[test]
fn translations_keep_the_names() {
    for file in std::fs::read_dir(root().join("po")).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_none_or(|e| e != "po") {
            continue;
        }
        let po = Catalog::parse(&std::fs::read_to_string(&file).unwrap());
        for (text, forms) in &po.texts {
            for form in forms {
                // "One window" may leave the number out.
                let (wanted, got) = (names(text), names(form));
                let extra: Vec<_> = got.difference(&wanted).collect();
                let lost: Vec<_> = wanted.difference(&got).filter(|n| **n != "count").collect();
                assert!(extra.is_empty() && lost.is_empty(), "{file:?}: {form}");
            }
        }
    }
}

#[test]
fn the_language_follows_the_locale() {
    let names = ["de", "pt_BR", "pt_PT"];
    let found = |locale, language| pick(&names, locale, language).map(|i| names[i]);
    assert_eq!(found("pt_BR.UTF-8", ""), Some("pt_BR"));
    assert_eq!(found("pt_PT", ""), Some("pt_PT"));
    assert_eq!(found("pt_AO", ""), Some("pt_BR"));
    assert_eq!(found("de_AT.UTF-8", ""), Some("de"));
    assert_eq!(found("en_US.UTF-8", "pt_BR:en"), Some("pt_BR"));
    assert_eq!(found("pt_BR.UTF-8", "en_US:pt_BR"), None);
    assert_eq!(found("en_US.UTF-8", ""), None);
    assert_eq!(found("C.UTF-8", "pt_BR"), None);
    assert_eq!(found("", ""), None);
}

#[test]
fn values_go_in_once() {
    let values = [("a", "{b}".to_owned()), ("b", "2".to_owned())];
    assert_eq!(fill("{b}: {a} {c} {", &values), "2: {b} {c} {");
}

#[test]
fn po_files_are_read() {
    let po = r#"
msgid ""
msgstr ""
"Language: pl\n"
"Plural-Forms: nplurals=3; plural=(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);\n"

# a note
msgid "One "
"\"two\""
msgstr "Um\n"
"dois"

msgid "Left"
msgstr ""

msgid "{count} window"
msgid_plural "{count} windows"
msgstr[0] "{count} okno"
msgstr[1] "{count} okna"
msgstr[2] "{count} okien"
"#;
    let po = Catalog::parse(po);
    assert_eq!(po.texts.len(), 2);
    assert_eq!(po.get("One \"two\""), "Um\ndois");
    assert_eq!(po.get("Left"), "Left");
    let form = |count| po.plural("{count} window", count).unwrap();
    assert_eq!(form(1), "{count} okno");
    assert_eq!(form(3), "{count} okna");
    assert_eq!(form(5), "{count} okien");
    assert_eq!(form(12), "{count} okien");
    assert_eq!(form(22), "{count} okna");
}

#[test]
fn plural_rules() {
    assert_eq!(plural_form("n > 1", 0), Some(0));
    assert_eq!(plural_form("(n != 1)", 0), Some(1));
    assert_eq!(plural_form("0", 7), Some(0));
    assert_eq!(plural_form("n%0", 7), None);
    assert_eq!(plural_form("n ==", 7), None);
    assert_eq!(plural_form("nonsense", 7), None);
}
