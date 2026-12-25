//! The screen magnifier: the frame of a monitor is composited into a texture of its own, and the
//! part of it around the pointer is drawn enlarged over the whole monitor. Blur, rounded
//! corners and everything else are drawn at their normal size first, so they are only enlarged
//! with the rest. In band mode the monitor is drawn as it is, dimmed, with only a full-width strip
//! of it enlarged on top, plain or through a glass lens (`shaders/glass.frag`). An HDR monitor
//! does not need this, its frame is a texture already (see `HdrFrame::set_view`).

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::{Error as DamageError, OutputDamageTracker};
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, RenderElementStates};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName,
    UniformType,
};
use smithay::backend::renderer::utils::{
    CommitCounter, DamageBag, DamageSet, DamageSnapshot, OpaqueRegions,
};
use smithay::backend::renderer::{Bind, Offscreen};
use smithay::output::Output;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Rectangle, Scale, Size, Transform};

use super::hdr::oriented_size;
use crate::render::elements::JffElement;

/// The texture format of the frame the monitor is composited into.
const FORMAT: Fourcc = Fourcc::Abgr8888;

const GLASS_SHADER: &str = include_str!("shaders/glass.frag");
/// The room the glass has around it for its shadow, in logical pixels.
const GLASS_SHADOW: f64 = 28.0;

/// EGL-context user data: the glass program, or `None` if compiling failed (so a broken driver
/// isn't asked again every frame).
struct CachedGlass(Option<GlesTexProgram>);

/// The glass program of this renderer's GL context, compiled on first use. `None` if the driver
/// rejected it, the band is then drawn flat.
fn glass_program(renderer: &mut GlesRenderer) -> Option<GlesTexProgram> {
    if let Some(cached) = renderer.egl_context().user_data().get::<CachedGlass>() {
        return cached.0.clone();
    }
    crate::zone!("build shader");
    let compiled = renderer
        .compile_custom_texture_shader(
            GLASS_SHADER,
            &[
                UniformName::new("tex_size", UniformType::_2f),
                UniformName::new("src_loc", UniformType::_2f),
                UniformName::new("level", UniformType::_1f),
                UniformName::new("shape_min", UniformType::_2f),
                UniformName::new("shape_max", UniformType::_2f),
                UniformName::new("radius", UniformType::_1f),
                UniformName::new("pointer_tex", UniformType::_2f),
                UniformName::new("pointer_local", UniformType::_2f),
                UniformName::new("refraction", UniformType::_1f),
                UniformName::new("chroma", UniformType::_1f),
                UniformName::new("margin", UniformType::_1f),
                UniformName::new("px", UniformType::_1f),
            ],
        )
        .map_err(|err| tracing::warn!("error compiling the glass shader: {err:#}"))
        .ok();
    let stored = compiled.clone();
    renderer
        .egl_context()
        .user_data()
        .insert_if_missing(|| CachedGlass(stored));
    compiled
}

/// The look of the glass band, in the logical pixels of the monitor.
#[derive(Clone, Copy, Debug)]
pub struct Glass {
    pub radius: f64,
    /// How far the lens is kept in from the left and right edge of the monitor.
    pub inset: f64,
    /// How much the picture bends towards the lens's top and bottom edge, 0 to 1.
    pub refraction: f64,
    /// How far red and blue part there, 0 to 1.
    pub chroma: f64,
    /// Where the pointer is, from the monitor's top left.
    pub pointer: (f64, f64),
}

/// What the glass shader is given, in pixels of the monitor's frame and of the element. Two
/// equal ones draw the same picture.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GlassParams {
    tex_size: [f32; 2],
    shape_min: [f32; 2],
    shape_max: [f32; 2],
    radius: f32,
    pointer_tex: [f32; 2],
    pointer_local: [f32; 2],
    refraction: f32,
    chroma: f32,
    margin: f32,
    px: f32,
}

/// The strip of band mode, in the logical pixels of the monitor.
#[derive(Clone, Copy, Debug)]
pub struct BandView {
    /// Where the strip is on the screen.
    pub dst: Rectangle<f64, Logical>,
    /// The part of the monitor it shows.
    pub src: Rectangle<f64, Logical>,
    /// How dark the rest of the monitor is, 0 to 1.
    pub dim: f32,
    /// A glass loupe instead of a plain strip.
    pub glass: Option<Glass>,
}

/// What a frame draws: the part of the monitor around the pointer over all of it, or the whole
/// monitor dimmed with a strip of it enlarged.
#[derive(Clone, Copy, Debug)]
pub enum Shown {
    Full(Rectangle<f64, Logical>),
    Band(BandView),
}

/// The frame of one monitor while it is zoomed: the texture the monitor is composited into,
/// and what is needed to repaint only what changed.
pub struct MagnifierFrame {
    texture: GlesTexture,
    tracker: OutputDamageTracker,
    damage: DamageBag<i32, Physical>,
    id: Id,
    /// Band mode: the strip's own element, and the darkening between it and the monitor.
    band_damage: DamageBag<i32, Physical>,
    band_id: Id,
    dim_id: Id,
    dim_commit: CommitCounter,
    dim: f32,
    band: Option<(
        Rectangle<f64, Buffer>,
        Rectangle<i32, Physical>,
        Option<GlassParams>,
    )>,
    size: Size<i32, Physical>,
    /// The scale of the output the tracker draws for.
    scale: f64,
    /// 0 until the texture holds a whole frame.
    age: usize,
    /// The part of the texture the last frame showed.
    view: Option<Rectangle<f64, Buffer>>,
}

impl MagnifierFrame {
    /// A frame for `output` at its current mode and orientation. `Err` says why it could not be
    /// made.
    pub fn new(renderer: &mut GlesRenderer, output: &Output) -> Result<Self, String> {
        let size = oriented_size(output).ok_or("the output has no mode")?;
        let scale = output.current_scale().fractional_scale();
        let texture = renderer
            .create_buffer(FORMAT, (size.w, size.h).into())
            .map_err(|err| format!("no render target: {err:?}"))?;
        Ok(Self {
            texture,
            // The frame stays in the output's orientation, the compositor that shows it applies
            // the transform.
            tracker: OutputDamageTracker::new(size, Scale::from(scale), Transform::Normal),
            damage: DamageBag::default(),
            id: Id::new(),
            band_damage: DamageBag::default(),
            band_id: Id::new(),
            dim_id: Id::new(),
            dim_commit: CommitCounter::default(),
            dim: 0.0,
            band: None,
            size,
            scale,
            age: 0,
            view: None,
        })
    }

    /// Whether this frame still fits the output's mode, orientation and scale.
    pub fn fits(&self, output: &Output) -> bool {
        oriented_size(output) == Some(self.size)
            && output.current_scale().fractional_scale() == self.scale
    }

    /// Composite `elements` and give back the elements that draw `shown` (front to back), with
    /// the states of the composited elements for presentation feedback.
    pub fn render(
        &mut self,
        renderer: &mut GlesRenderer,
        elements: &[JffElement],
        clear: [f32; 4],
        shown: Shown,
    ) -> Result<(Vec<JffElement>, RenderElementStates), DamageError<GlesError>> {
        crate::zone!("magnifier_render");
        let (damage, states) = {
            let mut target = renderer
                .bind(&mut self.texture)
                .map_err(DamageError::Rendering)?;
            let result =
                self.tracker
                    .render_output(renderer, &mut target, self.age, elements, clear)?;
            (result.damage.cloned(), result.states)
        };
        self.age = 1;
        let whole = Rectangle::from_size(self.size);
        let changed = damage.is_some_and(|damage| !damage.is_empty());
        let scale = self.scale;
        let to_buffer = |r: Rectangle<f64, Logical>| -> Rectangle<f64, Buffer> {
            Rectangle::new(
                (r.loc.x * scale, r.loc.y * scale).into(),
                (r.size.w * scale, r.size.h * scale).into(),
            )
        };
        let mut out = Vec::with_capacity(3);
        // The output is drawn from part of the texture, so any change in it or in what part is
        // shown moves every pixel.
        let src = match shown {
            Shown::Full(view) => to_buffer(view),
            Shown::Band(_) => {
                Rectangle::from_size((f64::from(self.size.w), f64::from(self.size.h)).into())
            }
        };
        if changed || self.view != Some(src) {
            self.damage.add([whole]);
        }
        self.view = Some(src);

        if let Shown::Band(band) = shown {
            let strip = {
                let y = (band.dst.loc.y * scale).round() as i32;
                let h = (band.dst.size.h * scale).round() as i32;
                let y = y.clamp(0, self.size.h);
                let h = h.clamp(0, self.size.h - y);
                Rectangle::new((0, y).into(), (self.size.w, h).into())
            };
            let strip_src = to_buffer(band.src);
            let program = band.glass.and_then(|_| glass_program(renderer));
            let (band_dst, band_src, params) = match (band.glass, program.as_ref()) {
                (Some(glass), Some(_)) => {
                    // The element is the strip with room for the shadow above and below it, and
                    // draws the same part of the monitor in it, so the strip itself does not
                    // move.
                    let margin = (GLASS_SHADOW * scale).round() as i32;
                    let top = (strip.loc.y - margin).max(0);
                    let bottom = (strip.loc.y + strip.size.h + margin).min(self.size.h);
                    let dst = Rectangle::new((0, top).into(), (self.size.w, bottom - top).into());
                    let level = f64::from(strip.size.w) / strip_src.size.w.max(f64::EPSILON);
                    let src = Rectangle::new(
                        (
                            strip_src.loc.x,
                            strip_src.loc.y - f64::from(strip.loc.y - top) / level,
                        )
                            .into(),
                        (f64::from(dst.size.w) / level, f64::from(dst.size.h) / level).into(),
                    );
                    let width = f64::from(self.size.w);
                    let inset = glass.inset * scale;
                    let radius = glass.radius * scale;
                    // With no inset the lens runs off the screen, so its corners are not seen
                    // cut by the edge of it.
                    let reach = if inset < 0.5 { radius } else { 0.0 };
                    let top = f64::from(top);
                    let params = GlassParams {
                        tex_size: [self.size.w as f32, self.size.h as f32],
                        shape_min: [
                            (inset - reach) as f32,
                            (f64::from(strip.loc.y) - top) as f32,
                        ],
                        shape_max: [
                            (width - inset + reach) as f32,
                            (f64::from(strip.loc.y + strip.size.h) - top) as f32,
                        ],
                        radius: radius as f32,
                        pointer_tex: [
                            (glass.pointer.0 * scale) as f32,
                            (glass.pointer.1 * scale) as f32,
                        ],
                        pointer_local: [
                            (glass.pointer.0 * scale) as f32,
                            (glass.pointer.1 * scale - top) as f32,
                        ],
                        // A lens that bends the picture while there is nothing enlarged would
                        // jump in, so it grows with the zoom.
                        refraction: (glass.refraction * ((level - 1.0) * 2.0).clamp(0.0, 1.0))
                            as f32,
                        chroma: glass.chroma as f32,
                        margin: margin as f32,
                        px: scale as f32,
                    };
                    (dst, src, Some(params))
                }
                _ => (strip, strip_src, None),
            };
            if changed || self.band != Some((band_src, band_dst, params)) {
                self.band_damage.add([Rectangle::from_size(band_dst.size)]);
            }
            self.band = Some((band_src, band_dst, params));
            out.push(JffElement::Magnified(MagnifiedElement {
                texture: self.texture.clone(),
                id: self.band_id.clone(),
                dst: band_dst,
                damage: self.band_damage.snapshot(),
                src: band_src,
                glass: program.zip(params),
            }));
            if band.dim > 0.0 {
                if (band.dim - self.dim).abs() > f32::EPSILON {
                    self.dim_commit.increment();
                    self.dim = band.dim;
                }
                out.push(JffElement::Solid(SolidColorRenderElement::new(
                    self.dim_id.clone(),
                    whole,
                    self.dim_commit,
                    // Solid colours are premultiplied: black at `dim` is just the alpha.
                    [0.0, 0.0, 0.0, band.dim],
                    Kind::Unspecified,
                )));
            }
        } else {
            self.band = None;
        }

        out.push(JffElement::Magnified(MagnifiedElement {
            texture: self.texture.clone(),
            id: self.id.clone(),
            dst: whole,
            damage: self.damage.snapshot(),
            src,
            glass: None,
        }));
        Ok((out, states))
    }
}

/// Part of the monitor's own texture, drawn enlarged over `dst`: the whole monitor, or the strip
/// of band mode.
#[derive(Debug)]
pub struct MagnifiedElement {
    texture: GlesTexture,
    id: Id,
    dst: Rectangle<i32, Physical>,
    damage: DamageSnapshot<i32, Physical>,
    src: Rectangle<f64, Buffer>,
    /// Drawn through the glass shader, with what it is given.
    glass: Option<(GlesTexProgram, GlassParams)>,
}

impl Element for MagnifiedElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.damage.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.src
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }

    fn transform(&self) -> Transform {
        Transform::Normal
    }

    fn damage_since(
        &self,
        _scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.damage
            .damage_since(commit)
            .unwrap_or_else(|| DamageSet::from_slice(&[Rectangle::from_size(self.dst.size)]))
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        // The glass has rounded corners and a shadow around it.
        if self.glass.is_some() {
            return OpaqueRegions::default();
        }
        OpaqueRegions::from_slice(&[Rectangle::from_size(self.dst.size)])
    }

    fn alpha(&self) -> f32 {
        1.0
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for MagnifiedElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        crate::zone!("magnifier_draw");
        if let Some((program, p)) = &self.glass {
            let level = f64::from(dst.size.w) / src.size.w.max(f64::EPSILON);
            let uniforms = [
                Uniform::new("tex_size", p.tex_size),
                Uniform::new("src_loc", [src.loc.x as f32, src.loc.y as f32]),
                Uniform::new("level", level as f32),
                Uniform::new("shape_min", p.shape_min),
                Uniform::new("shape_max", p.shape_max),
                Uniform::new("radius", p.radius),
                Uniform::new("pointer_tex", p.pointer_tex),
                Uniform::new("pointer_local", p.pointer_local),
                Uniform::new("refraction", p.refraction),
                Uniform::new("chroma", p.chroma),
                Uniform::new("margin", p.margin),
                Uniform::new("px", p.px),
            ];
            return frame.render_texture_from_to(
                &self.texture,
                src,
                dst,
                damage,
                opaque_regions,
                Transform::Normal,
                1.0,
                Some(program),
                &uniforms,
            );
        }
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            1.0,
            None,
            &[],
        )
    }
}
