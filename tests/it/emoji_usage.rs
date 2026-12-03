//! The file that keeps how often each emoji was picked.

use jff_wm::feature::emoji_usage::{format, parse};

#[test]
fn counts_round_trip() {
    let usage = vec![("🔥".to_string(), 12), ("👍🏽".to_string(), 3)];
    assert_eq!(parse(&format(&usage)), usage);
}

#[test]
fn lines_that_are_not_counts_are_skipped() {
    let text = "5 😀\nnot a count\n7\n\nx 🔥\n 2 👍 \n";
    assert_eq!(
        parse(text),
        vec![("😀".to_string(), 5), ("👍".to_string(), 2)]
    );
}
