//! Picks the colours a wallpaper is about, for `border { focus-color "wallpaper" }`. No
//! Smithay/Wayland types.

/// Hue is sorted into this many bins.
const BINS: usize = 24;
/// Bins the second colour stays away from the first, on both sides.
const APART: usize = 3;
/// How much of the first colour's weight the second one needs.
const ENOUGH: f32 = 0.05;
/// Less colour than this is grey.
const GREY: f32 = 0.12;

/// The two strongest colours of a picture (RGBA bytes), the strongest first, bright enough for
/// a border. A picture with one colour gives a lighter shade of it as the second, one with none
/// gives light greys.
pub fn pick(rgba: &[u8]) -> [[f32; 4]; 2] {
    // Per bin: weight, then the weighted sums of r, g and b.
    let mut bins = [[0.0f32; 4]; BINS];
    let mut seen = 0.0f32;
    for pixel in rgba.chunks_exact(4) {
        let rgb = [pixel[0], pixel[1], pixel[2]].map(|c| f32::from(c) / 255.0);
        let (hue, saturation, value) = hsv(rgb);
        seen += 1.0;
        if saturation < GREY || value < 0.10 {
            continue;
        }
        // Strong colours count for more than big dull areas.
        let weight = saturation * saturation * value;
        let bin = &mut bins[(hue * BINS as f32) as usize % BINS];
        bin[0] += weight;
        for (sum, c) in bin[1..].iter_mut().zip(rgb) {
            *sum += c * weight;
        }
    }
    let strongest = |skip: Option<usize>| {
        (0..BINS)
            .filter(|bin| skip.map_or(true, |from| distance(*bin, from) >= APART))
            .max_by(|a, b| bins[*a][0].total_cmp(&bins[*b][0]))
            .filter(|bin| bins[*bin][0] > 0.0)
    };
    let colour = |bin: usize| {
        let [weight, r, g, b] = bins[bin];
        vivid([r / weight, g / weight, b / weight])
    };
    let Some(first) = strongest(None).filter(|bin| bins[*bin][0] > seen * 0.001) else {
        return [[0.95, 0.93, 0.87, 1.0], [0.62, 0.62, 0.66, 1.0]];
    };
    let second = strongest(Some(first)).filter(|bin| bins[*bin][0] >= bins[first][0] * ENOUGH);
    let main = colour(first);
    [main, second.map_or_else(|| lighter(main), colour)]
}

fn distance(a: usize, b: usize) -> usize {
    let d = a.abs_diff(b);
    d.min(BINS - d)
}

/// Hue, saturation and value, 0.0 to 1.0 each (hue below 1.0).
fn hsv([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let spread = max - min;
    if spread <= 0.0 {
        return (0.0, 0.0, max);
    }
    let sixth = if max == r {
        (g - b) / spread
    } else if max == g {
        (b - r) / spread + 2.0
    } else {
        (r - g) / spread + 4.0
    };
    ((sixth / 6.0).rem_euclid(1.0), spread / max, max)
}

fn rgb(hue: f32, saturation: f32, value: f32) -> [f32; 4] {
    let channel = |offset: f32| {
        let k = (offset + hue * 6.0).rem_euclid(6.0);
        value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [channel(5.0), channel(3.0), channel(1.0), 1.0]
}

/// The same hue, bright and clear enough to be seen as a thin line.
fn vivid(colour: [f32; 3]) -> [f32; 4] {
    let (hue, saturation, value) = hsv(colour);
    rgb(hue, (saturation * 1.3).clamp(0.50, 0.85), value.max(0.90))
}

fn lighter([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    let up = |c: f32| c + (1.0 - c) * 0.55;
    [up(r), up(g), up(b), a]
}
