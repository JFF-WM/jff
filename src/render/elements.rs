//! The element type everything is drawn with: cursor, windows, overview thumbnails, solid rects
//! and blurred backgrounds. GLES only, because the blur element needs `GlesRenderer`.

use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::render_elements;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::{
    CropRenderElement, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::element::PixelShaderElement;
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Rectangle, Scale, Transform};

use crate::render::effects::border::BorderElement;
use crate::render::effects::framebuffer_effect::FramebufferEffectElement;
use crate::render::effects::hdr::HdrFrameElement;
use crate::render::effects::magnifier::MagnifiedElement;
use crate::render::effects::rounded::{
    RoundedMemoryElement, RoundedScaledMemoryElement, RoundedSurfaceElement, RoundedThumbElement,
};

render_elements! {
    /// Everything drawn (TTY and winit): the cursor, then windows.
    pub JffElement<=GlesRenderer>;
    Surface = WaylandSurfaceRenderElement<GlesRenderer>,
    Memory = MemoryRenderBufferRenderElement<GlesRenderer>,
    /// A painted picture (an overview app icon) drawn at another size than it was painted at.
    ScaledMemory = RescaleRenderElement<MemoryRenderBufferRenderElement<GlesRenderer>>,
    /// A window shrunk and moved into its slot in the overview.
    Thumb = RelocateRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>,
    /// A plain colored rectangle (the overview's highlight).
    Solid = SolidColorRenderElement,
    /// Blurred background behind a surface (GLES only, see `render/effects`).
    Effect = FramebufferEffectElement,
    /// A window surface with rounded corners (the `radius` setting).
    Rounded = RoundedSurfaceElement,
    /// An overview thumbnail with rounded corners.
    RoundedThumb = RoundedThumbElement,
    /// The rounded outline around the selected overview thumbnail, and the ripples at a monitor's
    /// corner when the overview opens.
    Ring = PixelShaderElement,
    /// A window's border: a ring that keeps its id while it changes colour or turns.
    Border = BorderElement,
    LinearMemory = RoundedMemoryElement,
    LinearScaledMemory = RoundedScaledMemoryElement,
    /// The working-space texture of an HDR output, drawn through the final pass.
    Hdr = HdrFrameElement,
    /// Part of the monitor's own frame, enlarged to fill it (the screen zoom).
    Magnified = MagnifiedElement,
    /// An element of an output view, cut to the view and put in its place in the monitor's frame.
    View = ViewPiece,
}

/// An element of the frame, boxed so a [`ViewPiece`] can hold one (`JffElement` holds the piece).
pub struct Boxed(pub Box<JffElement>);

/// What an output view puts in its monitor's frame: an element of the view's own picture, cut to
/// the view, scaled to its size and moved to its place. The element keeps its id and commit
/// counter, so damage stays as narrow as it is in the view's own picture.
pub type ViewPiece = RelocateRenderElement<RescaleRenderElement<CropRenderElement<Boxed>>>;

impl Element for Boxed {
    fn id(&self) -> &Id {
        self.0.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.0.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.0.src()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.0.geometry(scale)
    }

    fn transform(&self) -> Transform {
        self.0.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.0.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.0.opaque_regions(scale)
    }

    fn alpha(&self) -> f32 {
        self.0.alpha()
    }

    fn kind(&self) -> Kind {
        self.0.kind()
    }
}

impl RenderElement<GlesRenderer> for Boxed {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        RenderElement::<GlesRenderer>::draw(
            &*self.0,
            frame,
            src,
            dst,
            damage,
            opaque_regions,
            cache,
        )
    }

    /// Without this the view's pieces would never name a buffer, and a window filling a view
    /// that fills the monitor could not go to the primary plane (the crop, rescale and
    /// relocate wrappers around `Boxed` all forward it).
    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        RenderElement::<GlesRenderer>::underlying_storage(&*self.0, renderer)
    }
}
