//! `cursor { … }` in the config.

use jff_wm::config::{
    Config, CursorConfig, MAX_CURSOR_HIDE_AFTER_IDLE, MAX_CURSOR_HIDE_AFTER_MS, MAX_CURSOR_SIZE,
};

#[test]
fn no_block_changes_nothing() {
    let config = Config::parse("").unwrap();
    assert_eq!(*config.cursor(), CursorConfig::default());
    assert_eq!(Config::default().cursor(), config.cursor());
    assert!(!config.cursor().hide_when_typing);
    assert_eq!(config.cursor().hide_after_ms, 0);
    assert_eq!(config.cursor().hide_after_idle, 0);
}

#[test]
fn every_setting_is_read() {
    let config = Config::parse(
        r#"cursor {
            theme "Bibata-Modern-Ice"
            size 32
            hide-when-typing
            hide-after-ms 3000
            hide-after-idle 5
        }"#,
    )
    .unwrap();
    let c = config.cursor();
    assert_eq!(c.theme.as_deref(), Some("Bibata-Modern-Ice"));
    assert_eq!(c.size, Some(32));
    assert!(c.hide_when_typing);
    assert_eq!(c.hide_after_ms, 3000);
    assert_eq!(c.hide_after_idle, 5);
}

#[test]
fn hide_when_typing_can_be_turned_off_again() {
    let config = Config::parse("cursor { hide-when-typing #false; }").unwrap();
    assert!(!config.cursor().hide_when_typing);
}

#[test]
fn limits_are_enforced() {
    assert!(Config::parse(&format!("cursor {{ size {MAX_CURSOR_SIZE}; }}")).is_ok());
    assert!(Config::parse(&format!("cursor {{ size {}; }}", MAX_CURSOR_SIZE + 1)).is_err());
    assert!(Config::parse("cursor { size 0; }").is_err());
    assert!(Config::parse("cursor { size -4; }").is_err());
    assert!(Config::parse(&format!(
        "cursor {{ hide-after-ms {MAX_CURSOR_HIDE_AFTER_MS}; }}"
    ))
    .is_ok());
    assert!(Config::parse(&format!(
        "cursor {{ hide-after-ms {}; }}",
        MAX_CURSOR_HIDE_AFTER_MS + 1
    ))
    .is_err());
    assert!(Config::parse("cursor { hide-after-ms 0; }").is_ok());
    assert!(Config::parse(&format!(
        "cursor {{ hide-after-idle {MAX_CURSOR_HIDE_AFTER_IDLE}; }}"
    ))
    .is_ok());
    assert!(Config::parse(&format!(
        "cursor {{ hide-after-idle {}; }}",
        MAX_CURSOR_HIDE_AFTER_IDLE + 1
    ))
    .is_err());
    assert!(Config::parse("cursor { hide-after-idle -1; }").is_err());
    assert!(Config::parse("cursor { hide-after-idle 0; }").is_ok());
}

#[test]
fn mistakes_are_errors() {
    for bad in [
        "cursor { theme; }",
        "cursor { theme \"\"; }",
        "cursor { theme 3; }",
        "cursor { size \"big\"; }",
        "cursor { hide-when-typing \"sometimes\"; }",
        "cursor { hide-after-idle; }",
        "cursor { hide-after-idle \"soon\"; }",
        "cursor { shape \"arrow\"; }",
    ] {
        assert!(Config::parse(bad).is_err(), "accepted {bad:?}");
    }
}

#[test]
fn config_wins_over_the_environment_which_wins_over_the_defaults() {
    let none = CursorConfig::default();
    assert_eq!(none.resolved(None, None), ("default".to_string(), 24));
    assert_eq!(
        none.resolved(Some("Adwaita"), Some(36)),
        ("Adwaita".to_string(), 36)
    );
    let set = CursorConfig {
        theme: Some("Bibata".into()),
        size: Some(48),
        ..CursorConfig::default()
    };
    assert_eq!(
        set.resolved(Some("Adwaita"), Some(36)),
        ("Bibata".to_string(), 48)
    );
    let only_size = CursorConfig {
        size: Some(48),
        ..CursorConfig::default()
    };
    assert_eq!(
        only_size.resolved(Some("Adwaita"), None),
        ("Adwaita".to_string(), 48)
    );
}

#[test]
fn cursor_is_a_known_top_level_node() {
    assert!(jff_wm::config::TOP_LEVEL_NODES.contains(&"cursor"));
    let warnings = Config::check_text("cursor { size 32; }").unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// A cursor file with an image of `size` x `size` pixels, all `byte`, for each of `images`.
fn cursor_file(images: &[(u32, u8)]) -> Vec<u8> {
    let mut file = b"Xcur".to_vec();
    for value in [16u32, 0x1_0000, images.len() as u32 + 1] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    // a comment, which is no image
    let mut place = 16 + 12 * (images.len() as u32 + 1);
    let mut table = vec![0xfffe_0001u32, 1, place];
    for (size, _) in images {
        table.extend([0xfffd_0002, *size, place]);
        place += 36 + size * size * 4;
    }
    file.extend(table.iter().flat_map(|value| value.to_le_bytes()));
    for (size, byte) in images {
        for value in [36, 0xfffd_0002, *size, 1, *size, *size, 0, 0, 50] {
            file.extend_from_slice(&value.to_le_bytes());
        }
        file.extend(vec![*byte; (size * size * 4) as usize]);
    }
    file
}

#[test]
fn only_the_images_of_the_nearest_size_are_read_from_a_cursor_file() {
    use jff_wm::render::cursor::one_size;
    use std::io::Cursor;

    let file = cursor_file(&[(2, 1), (4, 2), (8, 3), (4, 4), (8, 5)]);
    let read = |size| {
        let bytes = one_size(&mut Cursor::new(&file), size).unwrap();
        let images = xcursor::parser::parse_xcursor(&bytes).unwrap();
        images
            .iter()
            .map(|image| (image.width, image.pixels_rgba[0], image.delay))
            .collect::<Vec<_>>()
    };
    assert_eq!(read(4), [(4, 2, 50), (4, 4, 50)]);
    assert_eq!(read(24), [(8, 3, 50), (8, 5, 50)]);
    assert_eq!(read(1), [(2, 1, 50)]);

    assert!(one_size(&mut Cursor::new(&file[..60]), 4).is_err());
    assert!(one_size(&mut Cursor::new(b"not a cursor at all"), 4).is_err());
    assert!(one_size(&mut Cursor::new(cursor_file(&[])), 4).is_err());
}
