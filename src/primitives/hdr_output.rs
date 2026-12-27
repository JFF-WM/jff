//! The math of an HDR output: PQ and HLG decoding, the tone curve and the final pass that turns the linear working space into the signal.
//!
//! The tone curve is either chosen by the config ([`ToneMap`]), or, when a visible surface states how bright its content gets (`max_cll`, or the mastering luminance, see [`super::color::ImageDescription::content_light`]), fitted to that peak: content that fits under the panel's peak is shown as it is up to its peak, content brighter than the panel is BT.2390-mapped with its own peak as the source, whatever `hdr-tone-map` says. Which peak that is, for a frame, is [`frame_content_peak`].

use super::color::{
    Chromaticities, ContentLight, ImageDescription, NamedPrimaries, NamedTf, TransferFunction,
};
use super::edid::Primaries;
use super::gamut::{conversion_matrix, map_gamut, rgb_to_xyz, GamutMap, Mat3};
use super::hdr::OutputEotf;

/// Luminance PQ's top code stands for, in cd/m².
pub const PQ_PEAK: f32 = 10_000.0;

/// Where the usual HDR reference white sits, in cd/m².
pub const HDR_REFERENCE_WHITE: f32 = 203.0;

/// SDR white of an output that does not set `sdr-white`, in cd/m².
pub const DEFAULT_SDR_WHITE: u32 = 203;

/// Smallest and largest `sdr-white` accepted, in cd/m².
pub const SDR_WHITE_RANGE: std::ops::RangeInclusive<u32> = 10..=1000;

/// Gamma a monitor is taken to turn a signal into light with, for the curves a client sets with wlr-gamma-control.
const NIGHT_GAMMA: f32 = 2.2;

/// Gain of the light for a client's curve that ends at `top` (of 65535): the curve scales the signal, the monitor makes light of it by [`NIGHT_GAMMA`].
pub fn night_gain(top: u16) -> f32 {
    (f32::from(top) / 65535.0).powf(NIGHT_GAMMA)
}

/// [`night_gain`] for the ends of the red, green and blue curves.
pub fn night_gains(tops: [u16; 3]) -> [f32; 3] {
    tops.map(night_gain)
}

/// What `jff msg hdr` and `jff msg sdr-white` ask for on a monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrChange {
    On,
    Off,
    Toggle,
    /// SDR white at this many cd/m².
    SdrWhite(u32),
    /// SDR white this many cd/m² brighter, or darker when negative.
    SdrWhiteBy(i32),
}

impl HdrChange {
    /// HDR on or off and SDR white after the change, given what they are now. SDR white stays in [`SDR_WHITE_RANGE`].
    pub fn apply(self, enabled: bool, sdr_white: u32) -> (bool, u32) {
        let clamp = |nits: i64| {
            nits.clamp(
                i64::from(*SDR_WHITE_RANGE.start()),
                i64::from(*SDR_WHITE_RANGE.end()),
            ) as u32
        };
        match self {
            Self::On => (true, sdr_white),
            Self::Off => (false, sdr_white),
            Self::Toggle => (!enabled, sdr_white),
            Self::SdrWhite(nits) => (enabled, clamp(i64::from(nits))),
            Self::SdrWhiteBy(by) => (enabled, clamp(i64::from(sdr_white) + i64::from(by))),
        }
    }
}

/// Smallest and largest `hdr-peak` accepted, in cd/m².
pub const HDR_PEAK_RANGE: std::ops::RangeInclusive<u32> = 100..=10_000;

/// Peak of a virtual HDR monitor that is made without one, in cd/m².
pub const HDR_VIRTUAL_PEAK: u32 = 1000;

/// Smallest and largest `hdr-contrast` accepted, 1.0 leaves the picture as it is.
pub const CONTRAST_RANGE: std::ops::RangeInclusive<f32> = 0.5..=2.0;

/// Contrast of an output that does not set `hdr-contrast`.
pub const DEFAULT_CONTRAST: f32 = 1.0;

/// Smallest and largest `hdr-black-level` accepted, in cd/m².
pub const BLACK_LEVEL_RANGE: std::ops::RangeInclusive<f32> = -5.0..=5.0;

/// Black level of an output that does not set `hdr-black-level`, in cd/m².
pub const DEFAULT_BLACK_LEVEL: f32 = 0.0;

/// Smallest and largest `hdr-saturation` accepted, 1.0 leaves the colors as they are.
pub const SATURATION_RANGE: std::ops::RangeInclusive<f32> = 0.0..=2.0;

/// Smallest and largest `hdr-min-luminance` accepted, in cd/m².
pub const MIN_LUMINANCE_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0;

/// Black level of the panel for an output with no EDID value and no `hdr-min-luminance`, in cd/m²: none, black is taken as 0.
pub const DEFAULT_MIN_LUMINANCE: f32 = 0.0;

/// How colors the panel cannot show are handled on an output that does not set `hdr-gamut-map`.
pub const DEFAULT_GAMUT_MAP: GamutMap = GamutMap::Compress;

/// Saturation of an output that does not set `hdr-saturation`.
pub const DEFAULT_SATURATION: f32 = 1.0;

/// Smallest and largest gain of one channel of `hdr-white-balance` accepted, 1.0 leaves it as it is.
pub const WHITE_BALANCE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=1.5;

/// White balance of an output that does not set `hdr-white-balance`.
pub const DEFAULT_WHITE_BALANCE: [f32; 3] = [1.0; 3];

/// Below this ratio of peak to SDR white the panel has little room for highlights.
pub const LOW_HEADROOM: f32 = 2.0;

/// Where the tone curve starts to roll off, as a fraction of the peak.
const KNEE: f32 = 0.75;

/// Peak luminance of the content the BT.2390 curve is fitted to on a panel under it, in cd/m².
pub const BT2390_SOURCE_PEAK: f32 = 1000.0;

/// Content peak the BT.2390 curve is fitted to for a panel of `peak`: 1000 under that, else four times the panel's up to the PQ top, so a bright panel still rolls off what is above it.
pub fn bt2390_source_peak(peak: f32) -> f32 {
    if peak < BT2390_SOURCE_PEAK {
        BT2390_SOURCE_PEAK
    } else {
        (peak * 4.0).min(PQ_PEAK)
    }
}

const M1: f32 = 2610.0 / 16384.0;
const M2: f32 = 2523.0 / 4096.0 * 128.0;
const C1: f32 = 3424.0 / 4096.0;
const C2: f32 = 2413.0 / 4096.0 * 32.0;
const C3: f32 = 2392.0 / 4096.0 * 32.0;

/// PQ code (0 to 1) to light, as a fraction of 10000 cd/m².
pub fn pq_decode(code: f32) -> f32 {
    let p = code.clamp(0.0, 1.0).powf(1.0 / M2);
    let num = (p - C1).max(0.0);
    let den = C2 - C3 * p;
    (num / den).powf(1.0 / M1)
}

/// Light, as a fraction of 10000 cd/m², to PQ code (0 to 1).
pub fn pq_encode(light: f32) -> f32 {
    let y = light.clamp(0.0, 1.0).powf(M1);
    ((C1 + C2 * y) / (1.0 + C3 * y)).powf(M2)
}

/// Peak luminance of the display HLG's absolute values are given for, in cd/m².
pub const HLG_NOMINAL_PEAK: f32 = 1000.0;

/// The HLG system gamma of a 1000 cd/m² display (BT.2100-2).
pub const HLG_SYSTEM_GAMMA: f32 = 1.2;

/// Y of BT.2020's red, green and blue, what the HLG OOTF weighs a color by when its primaries are BT.2020.
pub const BT2020_LUMA: [f32; 3] = [0.2627, 0.6780, 0.0593];

const HLG_A: f32 = 0.178_832_77;
const HLG_B: f32 = 0.284_668_92;
const HLG_C: f32 = 0.559_910_73;

/// HLG signal (0 to 1) to scene light (0 to 1), the inverse OETF of BT.2100-2.
pub fn hlg_inverse_oetf(signal: f32) -> f32 {
    let e = signal.clamp(0.0, 1.0);
    if e <= 0.5 {
        e * e / 3.0
    } else {
        (((e - HLG_C) / HLG_A).exp() + HLG_B) / 12.0
    }
}

/// An HLG color (signal values, `luma` the Y row of its primaries) as light on a 1000 cd/m² display, in cd/m²: the inverse OETF, then the BT.2100 OOTF with a system gamma of 1.2 and no black lift.
pub fn hlg_display_nits(signal: [f32; 3], luma: [f32; 3]) -> [f32; 3] {
    let scene = signal.map(hlg_inverse_oetf);
    let y = dot(luma, scene);
    if y <= 0.0 {
        return [0.0; 3];
    }
    let gain = HLG_NOMINAL_PEAK * y.powf(HLG_SYSTEM_GAMMA - 1.0);
    scene.map(|v| v * gain)
}

/// Scene light (0 to 1) to HLG signal, the OETF of BT.2100-2.
pub fn hlg_oetf(scene: f32) -> f32 {
    let e = scene.clamp(0.0, 1.0);
    if e <= 1.0 / 12.0 {
        (3.0 * e).sqrt()
    } else {
        HLG_A * (12.0 * e - HLG_B).ln() + HLG_C
    }
}

/// Light on a 1000 cd/m² display, in cd/m² (`luma` the Y row of the primaries), to the HLG signal that shows it: the inverse of [`hlg_display_nits`], the inverse OOTF and then the OETF.
pub fn hlg_signal(nits: [f32; 3], luma: [f32; 3]) -> [f32; 3] {
    let y = dot(luma, nits.map(|v| v.max(0.0) / HLG_NOMINAL_PEAK));
    if y <= 0.0 {
        return [0.0; 3];
    }
    let gain = y.powf((1.0 - HLG_SYSTEM_GAMMA) / HLG_SYSTEM_GAMMA);
    nits.map(|v| hlg_oetf(v.max(0.0) / HLG_NOMINAL_PEAK * gain))
}

/// The panel's primaries from an EDID, in the millionths the protocol writes them in.
pub fn chromaticities_of(primaries: &Primaries) -> Chromaticities {
    let pair = |(x, y): (f64, f64)| [(x * 1e6).round() as i32, (y * 1e6).round() as i32];
    Chromaticities {
        red: pair(primaries.red),
        green: pair(primaries.green),
        blue: pair(primaries.blue),
        white: pair(primaries.white),
    }
}

/// Whether `peak` is under [`LOW_HEADROOM`] times `sdr_white`, which leaves little room for highlights.
pub fn low_headroom(sdr_white: f32, peak: f32) -> bool {
    peak < sdr_white * LOW_HEADROOM
}

/// Luminance of a pixel, in cd/m², squeezed under `peak`: untouched up to the knee, then a smooth roll-off that never reaches the peak.
pub fn tone_map(nits: f32, peak: f32) -> f32 {
    let knee = KNEE * peak;
    if nits <= knee {
        return nits;
    }
    let range = peak - knee;
    knee + range * (1.0 - (-(nits - knee) / range).exp())
}

/// Luminance of a pixel, in cd/m², with its contrast set around `pivot`: `pivot` stays where it is, light above it goes up and light under it goes down (or the other way, under 1.0).
pub fn contrast_curve(nits: f32, pivot: f32, contrast: f32) -> f32 {
    pivot * (nits / pivot).powf(contrast)
}

/// The color `rgb` with its saturation scaled around its luminance `y`: 0 is gray, 1 is as it was, and `y` does not change.
pub fn saturate(rgb: [f32; 3], y: f32, saturation: f32) -> [f32; 3] {
    rgb.map(|v| y + (v - y) * saturation)
}

/// The color `nits` (luminance `y`) with its black level moved by `level` cd/m²: a positive level adds neutral light, a negative one scales the color down, and the effect fades out as the luminance goes up to `pivot`, where it is gone.
pub fn set_black_level(nits: [f32; 3], y: f32, pivot: f32, level: f32) -> [f32; 3] {
    let fade = 1.0 - (y / pivot).clamp(0.0, 1.0);
    let delta = level * fade * fade;
    if delta >= 0.0 {
        nits.map(|v| v + delta)
    } else if y > 1e-6 {
        let scale = (y + delta).max(0.0) / y;
        nits.map(|v| v * scale)
    } else {
        nits
    }
}

/// Luminance of a pixel, in cd/m², raised off the panel's black so that the shadows under it are not all shown as the same black. It is the BT.2390 black-lift term in the PQ domain, `E + b t^4` with `b` the code of `min_luminance`, but faded out up to `pivot` (SDR white) like [`set_black_level`] instead of towards the PQ top: `t` is 1 at black and 0 at `pivot`, so SDR white and everything above it are returned as they are. Black itself goes to `min_luminance`, which is what the panel shows for it anyway. `b` is kept under a fifth of the code of `pivot`, which keeps the curve rising, so a black far above what the pivot can carry is lifted less than asked. `min_luminance` of 0 (or less) leaves `nits` alone, and the result never goes above `peak`.
pub fn lift_black(nits: f32, min_luminance: f32, pivot: f32, peak: f32) -> f32 {
    if min_luminance <= 0.0 || nits >= pivot {
        return nits;
    }
    let e = pq_encode(nits.max(0.0) / PQ_PEAK);
    let pivot_code = pq_encode(pivot / PQ_PEAK);
    let b = pq_encode(min_luminance / PQ_PEAK).min(pivot_code / 5.0);
    let t = (1.0 - e / pivot_code).clamp(0.0, 1.0);
    let lifted = e + b * t.powi(4);
    (pq_decode(lifted) * PQ_PEAK).min(peak)
}

/// What a `window-rule` says about how the colors of one window are read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowSdr {
    /// The window's own SDR white in cd/m² (`sdr-white`, see [`SDR_WHITE_RANGE`]) on an HDR output, `None` for the output's.
    pub white: Option<u32>,
    /// `sdr`: the window is read as plain sRGB, whatever color description its client set.
    pub srgb: bool,
}

impl WindowSdr {
    /// Whether the window is drawn as it would be without any rule.
    pub fn is_default(self) -> bool {
        self == Self::default()
    }

    /// Whether a window described as `tag` looks different with this rule on an HDR output.
    pub fn changes(self, tag: &ImageDescription) -> bool {
        self.srgb || self.white.is_some_and(|w| w != tag.luminance.reference)
    }
}

/// How SDR content is decoded into the working space of an HDR output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SdrTransfer {
    /// The piecewise sRGB curve.
    #[default]
    Srgb,
    /// A pure 2.2 power, which is what most SDR displays show: darker darks than sRGB.
    Gamma22,
}

impl SdrTransfer {
    /// The names the config takes, in the order of the variants.
    pub const NAMES: [&'static str; 2] = ["srgb", "gamma22"];

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "srgb" => Some(Self::Srgb),
            "gamma22" => Some(Self::Gamma22),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Srgb => "srgb",
            Self::Gamma22 => "gamma22",
        }
    }

    /// `description` as this setting reads it: a surface in sRGB is decoded with a 2.2 power for [`SdrTransfer::Gamma22`], anything else is left as it is.
    pub fn read(self, description: ImageDescription) -> ImageDescription {
        match (self, description.tf) {
            (Self::Gamma22, TransferFunction::Named(NamedTf::Srgb)) => ImageDescription {
                tf: TransferFunction::Named(NamedTf::Gamma22),
                ..description
            },
            _ => description,
        }
    }
}

impl FinalPass {
    /// The same pass with the black level moved by `black_level` cd/m², 0 for none.
    pub fn with_black_level(self, black_level: f32) -> Self {
        Self {
            black_level,
            ..self
        }
    }
}

/// The curve that rolls highlights off under the panel's peak.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToneMap {
    /// Untouched up to a knee at 75 percent of the peak, then an exponential roll-off.
    #[default]
    Knee,
    /// The BT.2390 EETF, a spline in the PQ domain, fitted to content up to [`bt2390_source_peak`].
    Bt2390,
}

impl ToneMap {
    /// The names the config takes, in the order of the variants.
    pub const NAMES: [&'static str; 2] = ["knee", "bt2390"];

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "knee" => Some(Self::Knee),
            "bt2390" => Some(Self::Bt2390),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Knee => "knee",
            Self::Bt2390 => "bt2390",
        }
    }

    /// The number the shader takes: 1 for BT.2390, 0 for the knee.
    pub fn shader_param(self) -> f32 {
        match self {
            Self::Knee => 0.0,
            Self::Bt2390 => 1.0,
        }
    }
}

/// Luminance of a pixel, in cd/m², squeezed under `peak` with the BT.2390 EETF: untouched up to its knee, then a Hermite spline in the PQ domain that ends on the peak. Black is taken as 0 on both sides, so there is no black lift, and light above [`bt2390_source_peak`] is shown at the peak.
pub fn bt2390_tone_map(nits: f32, peak: f32) -> f32 {
    bt2390_fit(nits, bt2390_source_peak(peak), peak)
}

/// [`bt2390_tone_map`] for content that goes up to `source_peak`, which maps to `peak`. Light above `source_peak` is shown at `peak`, and a `source_peak` at or under `peak` leaves everything up to `peak` as it is.
pub fn bt2390_fit(nits: f32, source_peak: f32, peak: f32) -> f32 {
    let nits = nits.max(0.0);
    if peak >= source_peak {
        return nits.min(peak);
    }
    let source = pq_encode(source_peak / PQ_PEAK);
    let max_lum = pq_encode(peak / PQ_PEAK) / source;
    let knee = (1.5 * max_lum - 0.5).max(0.0);
    let e = pq_encode(nits.min(source_peak) / PQ_PEAK) / source;
    if e <= knee {
        return nits;
    }
    let t = (e - knee) / (1.0 - knee);
    let t2 = t * t;
    let t3 = t2 * t;
    let shaped = (2.0 * t3 - 3.0 * t2 + 1.0) * knee
        + (t3 - 2.0 * t2 + t) * (1.0 - knee)
        + (-2.0 * t3 + 3.0 * t2) * max_lum;
    (pq_decode(shaped * source) * PQ_PEAK).min(peak)
}

/// Luminance of a pixel, in cd/m², for a frame whose content goes up to `content_peak`, on a panel of `peak`.
///
/// Content that fits (`content_peak` up to `peak`) has nothing to roll off: it is shown as it is, and anything above the panel's peak (content that says less than it has) is clipped there. Content that does not fit is BT.2390-mapped with its own peak as the source, so `content_peak` lands on `peak`. The knee is not used: it would squeeze content that is already fitted, and it starts below the peak.
pub fn fitted_tone_map(nits: f32, content_peak: f32, peak: f32) -> f32 {
    bt2390_fit(nits, content_peak, peak)
}

/// The content peak a final pass is fitted to for a frame, in cd/m²: `lights` are the content light of the surfaces that are visible on the output, `peak` is the panel's.
///
/// `None` unless at least one surface states a peak (the tone curve is then the configured one, as it always was). Otherwise the largest peak among them, where a surface that says nothing but can be as bright as its curve allows counts as [`bt2390_source_peak`] for this panel, the peak the BT.2390 curve is fitted to without metadata, so that surface is not mapped harder than it would be on its own. Never above the top of PQ.
pub fn frame_content_peak(
    peak: f32,
    lights: impl IntoIterator<Item = ContentLight>,
) -> Option<f32> {
    let mut stated = false;
    let mut top = 0.0f32;
    for light in lights {
        match light {
            ContentLight::Sdr => {}
            ContentLight::Peak(level) => {
                stated = true;
                top = top.max(level);
            }
            ContentLight::Unknown => top = top.max(bt2390_source_peak(peak)),
        }
    }
    stated.then_some(top.min(PQ_PEAK))
}

/// What the final pass of an HDR output does, worked out once per output and per setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FinalPass {
    /// Luminance of 1.0 in the working space, cd/m².
    pub sdr_white: f32,
    /// Peak luminance of the panel, cd/m².
    pub peak: f32,
    /// BT.2020 to the panel's primaries, identity when they are not known.
    pub to_panel: [[f32; 3]; 3],
    /// The panel's primaries to BT.2020.
    pub from_panel: [[f32; 3]; 3],
    /// Y of BT.2020's red, green and blue.
    pub luma_2020: [f32; 3],
    /// Y of the panel's red, green and blue.
    pub luma_panel: [f32; 3],
    /// The panel's gamut is known: colors outside it are handled by `gamut_map`.
    pub map_gamut: bool,
    /// What happens to a color the panel's gamut cannot show: moved toward the grey of its own luminance, or clipped channel by channel.
    pub gamut_map: GamutMap,
    /// Luminance of the panel's black in cd/m², 0 when it is not known: the shadows are raised off it up to SDR white, see [`lift_black`].
    pub min_luminance: f32,
    /// Black level shift in cd/m², 0 for none, see [`set_black_level`].
    pub black_level: f32,
    /// Gain of the red, green and blue of BT.2020 light, 1.0 for none.
    pub white_balance: [f32; 3],
    /// Gain of the light from the curves a client set with wlr-gamma-control (night light), 1.0 for none. It stays out of screenshots.
    pub night: [f32; 3],
    /// Saturation of the colors, 1.0 for none, 0 for gray.
    pub saturation: f32,
    /// Contrast around SDR white, 1.0 for none.
    pub contrast: f32,
    /// How luminance above the knee is rolled off.
    pub tone: ToneMap,
    /// The signal the result is coded as.
    pub eotf: OutputEotf,
    /// How bright the visible content says it gets, in cd/m² (see [`frame_content_peak`]). Set, it replaces `tone`: the frame is fitted to it. Not part of the settings `new` works out, it changes from frame to frame.
    pub content_peak: Option<f32>,
    /// Highest code value the link carries when it has fewer bits than the signal needs (255 for 8 bits), 0 for no dithering, see [`FinalPass::dither`].
    pub dither_levels: f32,
}

/// Codes at or above this many bits are fine enough that dithering them would only add noise.
pub const DITHER_MAX_BITS: u32 = 10;

fn narrow(m: &Mat3) -> [[f32; 3]; 3] {
    m.map(|row| row.map(|v| v as f32))
}

fn luma_row(primaries: &Chromaticities) -> Option<[f32; 3]> {
    let m = rgb_to_xyz(primaries)?;
    Some([m[1][0] as f32, m[1][1] as f32, m[1][2] as f32])
}

impl FinalPass {
    /// `panel` is the gamut of the monitor, from its EDID or ICC profile, `None` when unknown.
    pub fn new(sdr_white: f32, peak: f32, panel: Option<&Chromaticities>) -> Self {
        let bt2020 = NamedPrimaries::Bt2020.chromaticities();
        let luma_2020 = luma_row(&bt2020).unwrap_or([0.2627, 0.6780, 0.0593]);
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let matrices = panel.and_then(|panel| {
            let to = conversion_matrix(&bt2020, panel)?;
            let from = conversion_matrix(panel, &bt2020)?;
            Some((narrow(&to), narrow(&from), luma_row(panel)?))
        });
        let (to_panel, from_panel, luma_panel, map_gamut) = match matrices {
            Some((to, from, luma)) => (to, from, luma, true),
            None => (identity, identity, luma_2020, false),
        };
        Self {
            sdr_white,
            peak,
            to_panel,
            from_panel,
            luma_2020,
            luma_panel,
            map_gamut,
            gamut_map: DEFAULT_GAMUT_MAP,
            min_luminance: DEFAULT_MIN_LUMINANCE,
            black_level: DEFAULT_BLACK_LEVEL,
            white_balance: DEFAULT_WHITE_BALANCE,
            night: [1.0; 3],
            saturation: DEFAULT_SATURATION,
            contrast: DEFAULT_CONTRAST,
            tone: ToneMap::default(),
            eotf: OutputEotf::default(),
            content_peak: None,
            dither_levels: 0.0,
        }
    }

    /// The same pass dithered for a link of `bits` per color, `None` or [`DITHER_MAX_BITS`] and up for none.
    pub fn with_dither(self, bits: Option<u32>) -> Self {
        let dither_levels = match bits {
            Some(bits) if (1..DITHER_MAX_BITS).contains(&bits) => ((1u32 << bits) - 1) as f32,
            _ => 0.0,
        };
        Self {
            dither_levels,
            ..self
        }
    }

    /// The same pass with `gain` applied to the red, green and blue of the light, `[1.0, 3]` for none.
    pub fn with_white_balance(self, white_balance: [f32; 3]) -> Self {
        Self {
            white_balance,
            ..self
        }
    }

    /// The same pass with colors outside the panel's gamut handled by `gamut_map`.
    pub fn with_gamut_map(self, gamut_map: GamutMap) -> Self {
        Self { gamut_map, ..self }
    }

    /// The same pass for a panel whose black is `min_luminance` cd/m², 0 for unknown. Kept inside [`MIN_LUMINANCE_RANGE`].
    pub fn with_min_luminance(self, min_luminance: f32) -> Self {
        let range = &MIN_LUMINANCE_RANGE;
        Self {
            min_luminance: min_luminance.clamp(*range.start(), *range.end()),
            ..self
        }
    }

    /// The same pass with the saturation set to `saturation`, 1.0 for none.
    pub fn with_saturation(self, saturation: f32) -> Self {
        Self { saturation, ..self }
    }

    /// The same pass with the contrast set to `contrast`, 1.0 for none.
    pub fn with_contrast(self, contrast: f32) -> Self {
        Self { contrast, ..self }
    }

    /// The same pass with another tone curve.
    pub fn with_tone_map(self, tone: ToneMap) -> Self {
        Self { tone, ..self }
    }

    /// The same pass coding for another signal.
    pub fn with_eotf(self, eotf: OutputEotf) -> Self {
        Self { eotf, ..self }
    }

    /// The same pass with the night light's `gain` on the red, green and blue of the light, `[1.0, 3]` for none.
    pub fn with_night(self, night: [f32; 3]) -> Self {
        Self { night, ..self }
    }

    /// Whether the user's picture settings change the frame. The night light is not one of them.
    pub fn changes_picture(&self) -> bool {
        self.contrast != DEFAULT_CONTRAST
            || self.saturation != DEFAULT_SATURATION
            || self.white_balance != DEFAULT_WHITE_BALANCE
            || self.black_level != DEFAULT_BLACK_LEVEL
    }

    /// The gain of the light the shader applies: the white balance and the night light together.
    pub fn light_gain(&self) -> [f32; 3] {
        [0, 1, 2].map(|i| self.white_balance[i] * self.night[i])
    }

    /// The same pass fitted to content that goes up to `content_peak` cd/m², `None` for the configured tone curve.
    pub fn with_content_peak(self, content_peak: Option<f32>) -> Self {
        Self {
            content_peak,
            ..self
        }
    }

    /// The shader on one pixel: linear BT.2020 (1.0 is SDR white) in, signal code values out.
    pub fn apply(&self, working: [f32; 3]) -> [f32; 3] {
        let mut nits = working.map(|v| v.max(0.0) * self.sdr_white);
        for (v, gain) in nits.iter_mut().zip(self.light_gain()) {
            *v *= gain;
        }
        // Saturating keeps the luminance, so `y` is the one of the color before and after.
        let y = dot(self.luma_2020, nits);
        nits = saturate(nits, y, self.saturation);
        nits = set_black_level(nits, y, self.sdr_white, self.black_level);
        let y = dot(self.luma_2020, nits);
        if y > 1e-6 {
            let contrasted = contrast_curve(y, self.sdr_white, self.contrast);
            let mapped = match (self.content_peak, self.tone) {
                (Some(content), _) => fitted_tone_map(contrasted, content, self.peak),
                (None, ToneMap::Knee) => tone_map(contrasted, self.peak),
                (None, ToneMap::Bt2390) => bt2390_tone_map(contrasted, self.peak),
            };
            let scale = mapped / y;
            let lift = lift_black(mapped, self.min_luminance, self.sdr_white, self.peak) - mapped;
            nits = nits.map(|v| v * scale + lift);
        }
        if self.map_gamut {
            let panel = mul_vec(&self.to_panel, nits).map(|v| v / self.peak);
            let mapped = map_gamut(panel, self.luma_panel, self.gamut_map);
            nits = mul_vec(&self.from_panel, mapped.map(|v| v * self.peak));
        }
        match self.eotf {
            OutputEotf::Pq => nits.map(|v| pq_encode(v.clamp(0.0, PQ_PEAK) / PQ_PEAK)),
            OutputEotf::Hlg => hlg_signal(nits, self.luma_2020),
        }
    }
}

/// Interleaved gradient noise at a pixel, 0 to 1 (the shader's `ign`).
pub fn dither_noise(x: f32, y: f32) -> f32 {
    let inner = (x * 0.067_110_56 + y * 0.005_837_15).fract();
    (52.982_92 * inner).fract()
}

impl FinalPass {
    /// The shader's `dither` on the code values `code` of pixel (`x`, `y`): triangular noise of one step of the link is added, black is left alone, and the result stays in 0 to 1. Unchanged when the pass is not dithered. [`FinalPass::apply`] does not do this: a capture keeps its own bits.
    pub fn dither(&self, code: [f32; 3], x: u32, y: u32) -> [f32; 3] {
        if self.dither_levels <= 0.0 {
            return code;
        }
        let (x, y) = (x as f32, y as f32);
        let mut out = code;
        for (channel, value) in out.iter_mut().enumerate() {
            if *value <= 0.0 {
                continue;
            }
            let c = channel as f32;
            let a = dither_noise(x + 41.0 * c, y);
            let b = dither_noise(x, y + 73.0 + 29.0 * c);
            *value = (*value + (a + b - 1.0) / self.dither_levels).clamp(0.0, 1.0);
        }
        out
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn mul_vec(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}
