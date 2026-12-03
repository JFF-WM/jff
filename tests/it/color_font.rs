//! Colour emoji out of a bitmap emoji font. These need a real `NotoColorEmoji.ttf`: they use the
//! one in `JFF_EMOJI_FONT` or in the usual places, and do nothing when there is none.

use std::path::PathBuf;

use jff_wm::primitives::color_font::ColorFont;

const PATHS: &[&str] = &[
    "/usr/share/fonts/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf",
    "/usr/share/fonts/noto-color-emoji/NotoColorEmoji.ttf",
];

fn font() -> Option<ColorFont> {
    let from_env = std::env::var_os("JFF_EMOJI_FONT").map(PathBuf::from);
    from_env
        .into_iter()
        .chain(PATHS.iter().map(PathBuf::from))
        .find(|path| path.is_file())
        .and_then(|path| ColorFont::open(&path))
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

#[test]
fn a_single_emoji_has_a_png() {
    let Some(font) = font() else { return };
    let glyph = font.glyph_for("😀").expect("glyph");
    assert!(is_png(&font.png(glyph).expect("picture")));
}

#[test]
fn the_variation_selector_makes_no_difference() {
    let Some(font) = font() else { return };
    assert!(font.glyph_for("\u{2764}").is_some());
    assert_eq!(
        font.glyph_for("\u{2764}\u{fe0f}"),
        font.glyph_for("\u{2764}")
    );
}

#[test]
fn a_flag_is_one_glyph_not_two_letters() {
    let Some(font) = font() else { return };
    let flag = font.glyph_for("🇧🇷").expect("flag glyph");
    assert!(is_png(&font.png(flag).expect("flag picture")));
    assert_ne!(Some(flag), font.glyph_for("\u{1F1E7}"));
}

#[test]
fn joined_sequences_are_found() {
    let Some(font) = font() else { return };
    // Skin tone, family, keycap.
    for text in [
        "\u{1F44B}\u{1F3FB}",
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
        "1\u{fe0f}\u{20e3}",
    ] {
        let glyph = font.glyph_for(text).expect(text);
        assert!(is_png(&font.png(glyph).expect(text)));
    }
}

#[test]
fn what_the_font_lacks_is_none() {
    let Some(font) = font() else { return };
    assert_eq!(font.glyph_for(""), None);
    // Two regional indicators that are no country.
    assert_eq!(font.glyph_for("\u{1F1FF}\u{1F1FF}"), None);
}

#[test]
fn garbage_is_not_a_font() {
    assert!(ColorFont::from_bytes(&[]).is_none());
    assert!(ColorFont::from_bytes(&[0u8; 64]).is_none());
    assert!(ColorFont::from_bytes(b"ttcf\0\x01\0\0").is_none());
}
