//! Tests for `jff_wm::primitives::accent`.

use jff_wm::primitives::accent::pick;

/// `count` pixels of each colour.
fn picture(parts: &[([u8; 3], usize)]) -> Vec<u8> {
    parts
        .iter()
        .flat_map(|([r, g, b], count)| [*r, *g, *b, 255].repeat(*count))
        .collect()
}

#[test]
fn the_strongest_colour_comes_first_not_the_biggest_dull_area() {
    let [first, second] = pick(&picture(&[
        ([40, 38, 36], 5000),
        ([230, 120, 40], 800),
        ([60, 90, 200], 300),
    ]));
    assert!(first[0] > first[1] && first[1] > first[2], "{first:?}");
    assert!(second[2] > second[0], "{second:?}");
}

#[test]
fn dark_colours_are_lifted_so_a_border_can_be_seen() {
    let [first, _] = pick(&picture(&[([60, 20, 10], 1000)]));
    assert!(first[0] >= 0.87, "{first:?}");
    assert_eq!(first[3], 1.0);
}

#[test]
fn one_colour_gives_a_lighter_shade_as_the_second() {
    let [first, second] = pick(&picture(&[([200, 60, 60], 1000)]));
    assert!(second.iter().sum::<f32>() > first.iter().sum::<f32>());
    assert!(second[0] > second[1]);
}

#[test]
fn a_grey_or_empty_picture_gives_light_greys() {
    for pixels in [picture(&[([90, 90, 92], 1000)]), Vec::new()] {
        for colour in pick(&pixels) {
            assert!(colour[..3].iter().all(|c| *c > 0.6), "{colour:?}");
        }
    }
}
