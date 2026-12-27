//! Screenshots: three ways to take one, plus the area selection that sits on top of the
//! compositor while it's going on.
//!
//! Capture: `JffState::capture_output` and `JffState::capture_window` build the same element
//! list the frame loop draws, render it into an offscreen texture, and read the pixels back
//! (RGBA, top row first). The overview is never in a picture.
//!
//! A full-monitor screenshot of a monitor in HDR mode is the exception: it is drawn into the
//! same linear working space as the screen (`capture_output_hdr`) and saved as a 16-bit PQ PNG.
//! So is an area selection on such a monitor: the frozen frame is captured twice, as sRGB for
//! the screen and in the working space for the file. A window screenshot is HDR too
//! (`capture_window_hdr`), as a 16-bit RGBA PNG. `image_copy` still gets the sRGB picture.
//!
//! Saving: `save.rs` turns the pixels into a file, the clipboard, and a notification on a
//! worker thread. Capturing is synchronous, nothing else is.
//!
//! Area mode: the monitor under the pointer freezes into a picture first (so an open menu is
//! in it), then `ScreenshotUi` takes the pointer (`ScreenshotGrab`) and the keyboard
//! (`KeyboardFocus::Screenshot`). Clients see no motion, click, or key meanwhile. The selection
//! is cut out of the frozen pixels, no second render. Clicks come in through `input.rs`
//! (`JffState::screenshot_button`), keys through the `input_intercept` closure there
//! (`screenshot_key`).
//!
//! Drawing: `screenshot_elements` replaces everything but the cursor on the frozen monitor,
//! shared by the TTY and winit backends.

use std::path::PathBuf;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Fourcc};
use smithay::backend::input::InputTime;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement,
};
use smithay::backend::renderer::element::{
    AsRenderElements, Element, Id, Kind, RenderElement, RenderElementStates,
};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::{Bind, ExportMem, Offscreen, TextureMapping};
use smithay::desktop::{PopupManager, Window};
use smithay::input::keyboard::Keysym;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, Focus, GestureHoldBeginEvent,
    GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
    GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::input::SeatHandler;
use smithay::output::Output;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{
    Buffer as BufferCoords, Logical, Physical, Point, Rectangle, Scale, Serial, Size, Transform,
    SERIAL_COUNTER,
};

use crate::app::{Backend, BACKGROUND};
use crate::feature::outputs::{frame_size, output_rect};
use crate::feature::overview_mode::{overview_drag_elements, overview_elements};
use crate::feature::screenshot::area::{
    crop_channels, crop_rgba, flip_rows, physical_rect, screenshot_dir, Selector,
};
use crate::feature::screenshot::save::{notify, spawn_save, spawn_save_hdr, HdrSaveJob, SaveJob};
use crate::feature::stats;
use crate::feature::window_anim::OpenFrame;
use crate::input::BTN_LEFT;
use crate::primitives::hdr::OutputEotf;
use crate::primitives::hdr_output::FinalPass;
use crate::primitives::layout::{self, Rect};
use crate::protocol::color_management::{OutputColor, WorkingSpace};
use crate::protocol::layer_shell::{
    below_windows_elements, layer_elements, layer_popup_elements, layers_above, BELOW_WINDOWS,
};
use crate::protocol::session_lock::{lock_surface_elements, LOCKED_BACKGROUND};
use crate::render::cursor::{CursorLook, RenderCursor};
use crate::render::effects::background_effect::window_elements;
use crate::render::effects::border::BorderPaint;
use crate::render::effects::framebuffer_effect::WallpaperSnapshot;
use crate::render::effects::gamut;
use crate::render::effects::hdr as hdr_frame;
use crate::render::effects::rounded::is_flush;
use crate::render::elements::JffElement;
use crate::render::private::{self, Place, Private};
use crate::state::JffState;

/// White frame around the selection, in pixels of the picture.
const BORDER: i32 = 2;
const BORDER_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// Dims everything outside the selection (the whole monitor when there is none).
const DIM_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.5];
/// How far outside a monitor a cursor can still be partly visible (same as `tty.rs`).
const CURSOR_MARGIN: i32 = 256;

/// What a key does while the area selection is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenshotKey {
    /// Leave, don't save.
    Cancel,
    /// Save the selection (ignored when there is none).
    Confirm,
}

/// The key for `sym`, if it's one. Modifiers ignored.
pub fn screenshot_key(sym: Keysym) -> Option<ScreenshotKey> {
    if sym == Keysym::Escape {
        Some(ScreenshotKey::Cancel)
    } else if sym == Keysym::Return || sym == Keysym::KP_Enter || sym == Keysym::space {
        Some(ScreenshotKey::Confirm)
    } else {
        None
    }
}

/// Four rectangles that cover `full` except for `hole` (all `(x, y, w, h)`, `hole` inside
/// `full`): above, below, left, right. Some may be empty. Without a hole, the first is all of
/// `full`.
pub fn around(full: Rect, hole: Option<Rect>) -> [Rect; 4] {
    let (fx, fy, fw, fh) = full;
    let Some((hx, hy, hw, hh)) = hole else {
        return [full, (fx, fy, 0, 0), (fx, fy, 0, 0), (fx, fy, 0, 0)];
    };
    [
        (fx, fy, fw, hy - fy),
        (fx, hy + hh, fw, fy + fh - (hy + hh)),
        (fx, hy, hx - fx, hh),
        (hx + hw, hy, fx + fw - (hx + hw), hh),
    ]
}

/// Four bars of a frame `width` thick, drawn just outside `rect`: top, bottom, left, right.
pub fn frame_bars(rect: Rect, width: i32) -> [Rect; 4] {
    let (x, y, w, h) = rect;
    [
        (x - width, y - width, w + 2 * width, width),
        (x - width, y + h, w + 2 * width, width),
        (x - width, y, width, h),
        (x + w, y, width, h),
    ]
}

/// `rect` cut to what lies inside `bounds`. `None` if nothing is left.
pub fn clip(rect: Rect, bounds: Rect) -> Option<Rect> {
    let left = rect.0.max(bounds.0);
    let top = rect.1.max(bounds.1);
    let right = (rect.0 + rect.2).min(bounds.0 + bounds.2);
    let bottom = (rect.1 + rect.3).min(bounds.1 + bounds.3);
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

/// The area selection: a frozen picture of one monitor plus the rectangle drawn on it so far.
pub struct ScreenshotUi {
    output: Output,
    /// Where the monitor was and its scale, at freeze time.
    rect: Rect,
    scale: f64,
    /// Frozen frame, RGBA (`Abgr8888`), top row first, `width * height * 4` bytes.
    pixels: Vec<u8>,
    /// The same frame in the working space, for a monitor in HDR mode: what the file is cut from.
    hdr: Option<HdrCaptured>,
    width: u32,
    height: u32,
    buffer: MemoryRenderBuffer,
    selector: Selector,
    /// Serial of our pointer grab, so we can recognise it when ending.
    grab_serial: Serial,
    /// Stable ids of the eight quads (4 frame bars, 4 dim areas), so damage tracking sees them
    /// move instead of reappear.
    ids: [Id; 8],
}

impl ScreenshotUi {
    /// Whether the selection is on `output`.
    pub fn shows(&self, output: &Output) -> bool {
        self.output == *output
    }
}

/// A picture read back from the GPU.
pub struct Captured {
    /// Tightly packed RGBA, top row first.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// A picture of an HDR monitor read back from the working space: four half floats per pixel,
/// top row first, in linear BT.2020 where 1.0 is SDR white.
pub struct HdrCaptured {
    pub half_rgba: Vec<u16>,
    pub width: u32,
    pub height: u32,
    /// What the monitor's final pass is, to turn the working space into the picture's PQ codes.
    pub pass: FinalPass,
    /// `Some` for a window: the picture is premultiplied with an alpha channel, and its corners
    /// are rounded by this many pixels. `None` for an opaque picture of a monitor.
    pub corner_radius: Option<u32>,
}

/// Everything a picture of a window as it looks on screen draws, ready to render.
struct ShownFrame {
    elements: Vec<JffElement>,
    /// Pixel size of the monitor the elements are drawn for.
    monitor: (i32, i32),
    scale: f64,
    /// The window's rectangle in the monitor's pixels.
    area: Rect,
    /// Pixel size the window has when it is whole.
    size: Size<i32, Physical>,
    /// Radius of its rounded corners in pixels, 0 for none.
    corner_radius: i32,
    /// Keeps the colors the elements were built for active until the picture is rendered.
    _color_scope: gamut::Scope,
}

/// Everything a capture of a monitor draws, ready to render.
/// One monitor's picture placed in a picture of the whole desktop: cut to the monitor's box,
/// then moved to its place.
type DesktopElement = RelocateRenderElement<CropRenderElement<JffElement>>;

/// The id of the backdrop that is drawn under a monitor in a picture of the whole desktop. It
/// lives on the `Output` so that it is the same from frame to frame: a new id every time would
/// make every frame all damage.
struct DesktopBackdrop(Id);

/// Gamut scopes of the monitors of a desktop picture. They put back what was active before them
/// when they are dropped, so they have to go in the order opposite to the one they came in.
struct ScopeStack(Vec<gamut::Scope>);

impl Drop for ScopeStack {
    fn drop(&mut self) {
        while let Some(scope) = self.0.pop() {
            drop(scope);
        }
    }
}

pub(crate) struct OutputFrame {
    pub(crate) elements: Vec<JffElement>,
    pub(crate) size: (i32, i32),
    pub(crate) scale: f64,
    /// Keeps the colors the elements were built for active until the picture is rendered.
    _color_scope: gamut::Scope,
}

/// More damage boxes than this are sent as the one box around all of them.
const MAX_DAMAGE_RECTS: usize = 16;

/// What changed in a monitor's picture since the last frame a capture session (or a client of
/// `wlr-screencopy`) was given, worked out from the render elements and not from pixels.
///
/// It holds an `OutputDamageTracker` that is only ever asked for damage, never drawn with: each
/// ask compares the elements with the ones of the ask before, so a frame that is skipped (the
/// client was not waiting) does not lose damage. The first ask, a new size or scale, and an ask
/// after `reset` give the whole picture.
#[derive(Default)]
pub struct DamageTrack {
    tracker: Option<(Size<i32, Physical>, f64, OutputDamageTracker)>,
}

impl DamageTrack {
    /// Forget what was seen: the next ask gives the whole picture. For when a frame was given
    /// by some other way, or did not get through.
    pub fn reset(&mut self) {
        self.tracker = None;
    }

    /// The boxes (pixels of the picture, at most `MAX_DAMAGE_RECTS`) where `elements` differ
    /// from the last ask. Empty when nothing does.
    pub(crate) fn advance<E: Element>(
        &mut self,
        size: (i32, i32),
        scale: f64,
        elements: &[E],
    ) -> Vec<Rectangle<i32, BufferCoords>> {
        let physical: Size<i32, Physical> = size.into();
        let whole = || vec![Rectangle::<i32, BufferCoords>::from_size(size.into())];
        let fresh = !matches!(
            &self.tracker,
            Some((s, sc, _)) if *s == physical && *sc == scale
        );
        if fresh {
            self.tracker = Some((
                physical,
                scale,
                OutputDamageTracker::new(physical, scale, Transform::Normal),
            ));
        }
        let Some((_, _, tracker)) = self.tracker.as_mut() else {
            return whole();
        };
        // age 1: compared with the ask before, whatever buffer the picture goes into
        let asked = match tracker.damage_output(1, elements) {
            Ok((damage, _states)) => Ok(damage.map(|d| clamp_damage(d, size)).unwrap_or_default()),
            Err(_) => Err(()),
        };
        match asked {
            // nothing was there to compare with: the first picture is all of it
            Ok(_) if fresh => whole(),
            Ok(damage) => damage,
            Err(()) => {
                self.tracker = None;
                whole()
            }
        }
    }
}

/// `rects` cut to a picture of `size`, as one box when there are too many.
fn clamp_damage(
    rects: &[Rectangle<i32, Physical>],
    size: (i32, i32),
) -> Vec<Rectangle<i32, BufferCoords>> {
    let mut out: Vec<Rectangle<i32, BufferCoords>> = Vec::new();
    for rect in rects {
        let x0 = rect.loc.x.max(0);
        let y0 = rect.loc.y.max(0);
        let x1 = (rect.loc.x + rect.size.w).min(size.0);
        let y1 = (rect.loc.y + rect.size.h).min(size.1);
        if x1 > x0 && y1 > y0 {
            out.push(Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into()));
        }
    }
    if out.len() > MAX_DAMAGE_RECTS {
        let x0 = out.iter().map(|r| r.loc.x).min().unwrap_or(0);
        let y0 = out.iter().map(|r| r.loc.y).min().unwrap_or(0);
        let x1 = out.iter().map(|r| r.loc.x + r.size.w).max().unwrap_or(0);
        let y1 = out.iter().map(|r| r.loc.y + r.size.h).max().unwrap_or(0);
        out = vec![Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into())];
    }
    out
}

/// Make the corners of a `width` by `height` premultiplied RGBA picture transparent, with a
/// quarter circle of `radius` pixels and a soft edge.
fn round_corners(rgba: &mut [u8], width: i32, height: i32, radius: i32) {
    let radius = radius.min(width / 2).min(height / 2);
    if radius <= 0 || rgba.len() < (width as usize) * (height as usize) * 4 {
        return;
    }
    let r = f64::from(radius);
    for y in 0..radius {
        for x in 0..radius {
            // Distance of the pixel's centre from the corner circle's centre.
            let (dx, dy) = (r - (f64::from(x) + 0.5), r - (f64::from(y) + 0.5));
            let coverage = (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            if coverage >= 1.0 {
                continue;
            }
            for (cx, cy) in [
                (x, y),
                (width - 1 - x, y),
                (x, height - 1 - y),
                (width - 1 - x, height - 1 - y),
            ] {
                let at = (cy as usize * width as usize + cx as usize) * 4;
                for byte in &mut rgba[at..at + 4] {
                    *byte = (f64::from(*byte) * coverage).round() as u8;
                }
            }
        }
    }
}

/// Render `elements` (front to back, in picture pixels) into an offscreen texture of `size` and
/// read it back into `rgba` (reusing its allocation).
pub(crate) fn render_to_rgba_into<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    size: (i32, i32),
    scale: f64,
    elements: &[E],
    clear: [f32; 4],
    rgba: &mut Vec<u8>,
) -> Result<(), String> {
    if size.0 <= 0 || size.1 <= 0 {
        return Err("nothing to capture: the picture would be empty".to_string());
    }
    let buffer_size: Size<i32, BufferCoords> = size.into();
    let physical: Size<i32, Physical> = size.into();

    let mut texture: GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, buffer_size)
        .map_err(|err| format!("could not create an offscreen buffer: {err:?}"))?;
    let mut target = renderer
        .bind(&mut texture)
        .map_err(|err| format!("could not draw into the offscreen buffer: {err:?}"))?;

    let mut tracker = OutputDamageTracker::new(physical, scale, Transform::Normal);
    let result = tracker
        .render_output(renderer, &mut target, 0, elements, clear)
        .map_err(|err| format!("could not render the picture: {err:?}"))?;
    // We read the pixels right away, so wait for the GPU first.
    let _ = result.sync.wait();

    let mapping = renderer
        .copy_framebuffer(&target, Rectangle::from_size(buffer_size), Fourcc::Abgr8888)
        .map_err(|err| format!("could not read the picture back: {err:?}"))?;
    let flipped = mapping.flipped();
    let data = renderer
        .map_texture(&mapping)
        .map_err(|err| format!("could not map the picture: {err:?}"))?;

    let (width, height) = (size.0 as usize, size.1 as usize);
    if data.len() != width * height * 4 {
        return Err(format!(
            "the GPU gave {} bytes for a {width}x{height} picture",
            data.len()
        ));
    }
    rgba.clear();
    rgba.extend_from_slice(data);
    // Seen on a real run: rows come out upside down exactly when flipped() says false, so the
    // check is inverted. If a picture ever comes out upside down again, this is the line.
    if !flipped {
        flip_rows(rgba, width * 4);
    }
    Ok(())
}

/// Render `elements` (front to back, in picture pixels) into an offscreen texture of `size` and
/// read it back.
pub(crate) fn render_to_rgba<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    size: (i32, i32),
    scale: f64,
    elements: &[E],
    clear: [f32; 4],
) -> Result<Captured, String> {
    let mut rgba = Vec::new();
    render_to_rgba_into(renderer, size, scale, elements, clear, &mut rgba)?;
    Ok(Captured {
        rgba,
        width: size.0 as u32,
        height: size.1 as u32,
    })
}

/// Render `elements` (front to back, in picture pixels) into a new texture of `size`, for the
/// same renderer to draw from. Nothing is read back and the CPU waits for nothing.
fn render_to_texture<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    size: (i32, i32),
    scale: f64,
    elements: &[E],
    clear: [f32; 4],
) -> Result<GlesTexture, String> {
    if size.0 <= 0 || size.1 <= 0 {
        return Err("nothing to capture: the picture would be empty".to_string());
    }
    let mut texture: GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, size.into())
        .map_err(|err| format!("could not create an offscreen buffer: {err:?}"))?;
    let mut target = renderer
        .bind(&mut texture)
        .map_err(|err| format!("could not draw into the offscreen buffer: {err:?}"))?;
    let physical: Size<i32, Physical> = size.into();
    OutputDamageTracker::new(physical, scale, Transform::Normal)
        .render_output(renderer, &mut target, 0, elements, clear)
        .map_err(|err| format!("could not render the picture: {err:?}"))?;
    drop(target);
    Ok(texture)
}

/// Render `elements` (front to back, in picture pixels) straight into `dmabuf`, a buffer a
/// client made for a capture. Nothing is read back to the CPU.
pub(crate) fn render_to_dmabuf<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    dmabuf: &mut Dmabuf,
    size: (i32, i32),
    scale: f64,
    elements: &[E],
    clear: [f32; 4],
) -> Result<(), String> {
    if size.0 <= 0 || size.1 <= 0 {
        return Err("nothing to capture: the picture would be empty".to_string());
    }
    let physical: Size<i32, Physical> = size.into();
    let mut target = renderer
        .bind(dmabuf)
        .map_err(|err| format!("could not draw into the client's buffer: {err:?}"))?;
    let mut tracker = OutputDamageTracker::new(physical, scale, Transform::Normal);
    let result = tracker
        .render_output(renderer, &mut target, 0, elements, clear)
        .map_err(|err| format!("could not render the picture: {err:?}"))?;
    // The client is told the picture is ready as soon as this returns, so the GPU has to be done
    // with it. This is the wait that is left: no readback, no copy.
    let _ = result.sync.wait();
    Ok(())
}

/// How the frame of an HDR monitor on another GPU is drawn, see [`JffState::draw_output_for_scanout`].
pub struct CrossHdr<'a> {
    pub space: WorkingSpace,
    /// The settings of the monitor, without the content peak that the frame works out.
    pub pass: FinalPass,
    /// The roll-off is fitted to the peak the visible surfaces state.
    pub content_metadata: bool,
    /// The texture that is composited into, made again when it no longer fits the monitor.
    pub frame: &'a mut Option<hdr_frame::HdrFrame>,
}

/// The HDR part of [`JffState::draw_output_for_scanout`]: composite `frame` in the working space,
/// then draw the final pass over it into `dmabuf`. `tracker` only decides what changed in the
/// buffer, the damage of the composite is what the final pass element carries.
#[allow(clippy::too_many_arguments)]
fn draw_hdr_for_scanout(
    renderer: &mut GlesRenderer,
    output: &Output,
    dmabuf: &mut Dmabuf,
    tracker: &mut OutputDamageTracker,
    age: usize,
    frame: OutputFrame,
    hdr: CrossHdr<'_>,
    background: [f32; 4],
) -> Result<(bool, RenderElementStates), String> {
    let CrossHdr {
        space,
        pass,
        frame: slot,
        ..
    } = hdr;
    let linear = hdr_frame::linearize(&mut *renderer, frame.elements, space);
    let lights = gamut::take_content_light();
    if !slot.as_ref().is_some_and(|f| f.fits(output, &pass)) {
        *slot = Some(hdr_frame::HdrFrame::new(&mut *renderer, output, pass)?);
    }
    let clear = hdr_frame::clear_color(space, background);
    let rendered = slot
        .as_mut()
        .map(|f| f.render(&mut *renderer, &linear, clear, &lights));
    let (element, states) = match rendered {
        Some(Ok(done)) => done,
        Some(Err(err)) => {
            *slot = None;
            return Err(format!("could not draw the HDR frame: {err:?}"));
        }
        None => return Err("no HDR frame to draw into".to_string()),
    };
    let mut target = renderer
        .bind(dmabuf)
        .map_err(|err| format!("could not draw into the buffer: {err:?}"))?;
    let result = tracker
        .render_output(renderer, &mut target, age, &[element], [0.0; 4])
        .map_err(|err| format!("could not render the frame: {err:?}"))?;
    let changed = result.damage.is_some_and(|damage| !damage.is_empty());
    if changed {
        // the other GPU reads this next: it has to be done
        let _ = result.sync.wait();
    }
    Ok((changed, states))
}

/// Render `elements` (already in the working space) into a new float texture of `size` and
/// hand the texture over, for a final pass to draw from.
fn render_to_working_texture(
    renderer: &mut GlesRenderer,
    size: (i32, i32),
    scale: f64,
    elements: &[JffElement],
    clear: [f32; 4],
) -> Result<GlesTexture, String> {
    if size.0 <= 0 || size.1 <= 0 {
        return Err("nothing to capture: the picture would be empty".to_string());
    }
    let buffer_size: Size<i32, BufferCoords> = size.into();
    let physical: Size<i32, Physical> = size.into();
    let mut texture: GlesTexture = renderer
        .create_buffer(hdr_frame::WORKING_FORMAT, buffer_size)
        .map_err(|err| format!("could not create a float buffer: {err:?}"))?;
    {
        let mut target = renderer
            .bind(&mut texture)
            .map_err(|err| format!("could not draw into the float buffer: {err:?}"))?;
        let mut tracker = OutputDamageTracker::new(physical, scale, Transform::Normal);
        // Blur and the like pick their texture format by this, as in the frame loop.
        let _drawing = gamut::begin_hdr_draw();
        let result = tracker
            .render_output(renderer, &mut target, 0, elements, clear)
            .map_err(|err| format!("could not render the picture: {err:?}"))?;
        let _ = result.sync.wait();
    }
    Ok(texture)
}

/// Render `elements` (already in the working space) into a float texture of `size` and read it
/// back as the bits of half floats, four per pixel, top row first.
fn render_to_working(
    renderer: &mut GlesRenderer,
    size: (i32, i32),
    scale: f64,
    elements: &[JffElement],
    clear: [f32; 4],
) -> Result<Vec<u16>, String> {
    if size.0 <= 0 || size.1 <= 0 {
        return Err("nothing to capture: the picture would be empty".to_string());
    }
    let buffer_size: Size<i32, BufferCoords> = size.into();
    let physical: Size<i32, Physical> = size.into();

    let mut texture: GlesTexture = renderer
        .create_buffer(hdr_frame::WORKING_FORMAT, buffer_size)
        .map_err(|err| format!("could not create a float buffer: {err:?}"))?;
    let mut target = renderer
        .bind(&mut texture)
        .map_err(|err| format!("could not draw into the float buffer: {err:?}"))?;

    let mut tracker = OutputDamageTracker::new(physical, scale, Transform::Normal);
    let result = {
        // Blur and the like pick their texture format by this, as in the frame loop.
        let _drawing = gamut::begin_hdr_draw();
        tracker
            .render_output(renderer, &mut target, 0, elements, clear)
            .map_err(|err| format!("could not render the picture: {err:?}"))?
    };
    let _ = result.sync.wait();

    let mapping = renderer
        .copy_framebuffer(
            &target,
            Rectangle::from_size(buffer_size),
            hdr_frame::WORKING_FORMAT,
        )
        .map_err(|err| format!("could not read the float picture back: {err:?}"))?;
    let flipped = mapping.flipped();
    let data = renderer
        .map_texture(&mapping)
        .map_err(|err| format!("could not map the picture: {err:?}"))?;

    let (width, height) = (size.0 as usize, size.1 as usize);
    // 8 bytes a pixel: four halves
    if data.len() != width * height * 8 {
        return Err(format!(
            "the GPU gave {} bytes for a {width}x{height} float picture",
            data.len()
        ));
    }
    let mut bytes = data.to_vec();
    // same inverted check as in `render_to_rgba`
    if !flipped {
        flip_rows(&mut bytes, width * 8);
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|b| u16::from_ne_bytes([b[0], b[1]]))
        .collect())
}

/// The cursor as render elements. `pointer` and `origin` in the shared space. Same as the frame
/// loop in `tty.rs`.
fn cursor_elements(
    renderer: &mut GlesRenderer,
    cursor: RenderCursor,
    pointer: Point<f64, Logical>,
    origin: Point<i32, Logical>,
    scale: Scale<f64>,
    millis: u32,
) -> Vec<JffElement> {
    let mut elements: Vec<JffElement> = Vec::new();
    match cursor {
        RenderCursor::Hidden => {}
        RenderCursor::Surface { hotspot, surface } => {
            let loc: Point<i32, Physical> =
                (pointer.to_i32_round() - hotspot - origin).to_physical_precise_round(scale);
            let surfaces: Vec<JffElement> = render_elements_from_surface_tree(
                &mut *renderer,
                &surface,
                loc,
                scale,
                1.0,
                Kind::Cursor,
            );
            elements.extend(surfaces);
        }
        RenderCursor::Named(cursor) => {
            let frame = cursor.frame(millis);
            let loc: Point<f64, Physical> =
                (pointer - origin.to_f64() - frame.hotspot.to_f64()).to_physical(scale);
            match MemoryRenderBufferRenderElement::from_buffer(
                &mut *renderer,
                loc,
                &frame.buffer,
                None,
                None,
                None,
                Kind::Cursor,
            ) {
                Ok(element) => elements.push(JffElement::Memory(element)),
                Err(err) => tracing::warn!("error importing the cursor image: {err:?}"),
            }
        }
    }
    elements
}

impl JffState {
    /// A picture of `output` as it is on screen, without the overview. The cursor is only in it
    /// on the TTY backend (winit leaves it to the host).
    pub(crate) fn capture_output(
        &mut self,
        output: &Output,
        with_cursor: bool,
    ) -> Result<Captured, String> {
        crate::zone!("capture_output");
        let frame = self.output_frame(output, with_cursor, None, false, false)?;
        render_to_rgba(
            self.backend.renderer(),
            frame.size,
            frame.scale,
            &frame.elements,
            BACKGROUND,
        )
    }

    pub(crate) fn capture_output_overview(
        &mut self,
        output: &Output,
        with_cursor: bool,
    ) -> Result<Captured, String> {
        let frame = self.output_frame(output, with_cursor, None, false, true)?;
        render_to_rgba(
            self.backend.renderer(),
            frame.size,
            frame.scale,
            &frame.elements,
            BACKGROUND,
        )
    }

    /// What `capture_output_overview` draws, for a caller that draws it itself. For `hdr` the
    /// elements still have to go through `linearize`.
    pub(crate) fn output_live_frame(
        &mut self,
        output: &Output,
        with_cursor: bool,
        hdr: Option<WorkingSpace>,
    ) -> Result<OutputFrame, String> {
        self.output_frame(output, with_cursor, hdr, false, true)
    }

    /// A picture of `output` as `capture_output_overview` makes it, drawn straight into the client's
    /// `dmabuf` instead of being read back. The buffer must be exactly the size of the picture.
    /// Gives the size of the picture.
    pub(crate) fn capture_output_into(
        &mut self,
        output: &Output,
        with_cursor: bool,
        dmabuf: &mut Dmabuf,
    ) -> Result<Size<i32, BufferCoords>, String> {
        let frame = self.output_frame(output, with_cursor, None, false, true)?;
        let size = dmabuf.size();
        if (size.w, size.h) != frame.size {
            return Err(format!(
                "the buffer is {}x{}, the picture {}x{}",
                size.w, size.h, frame.size.0, frame.size.1
            ));
        }
        render_to_dmabuf(
            self.backend.renderer(),
            dmabuf,
            frame.size,
            frame.scale,
            &frame.elements,
            BACKGROUND,
        )?;
        Ok(size)
    }

    /// [`JffState::capture_output_overview`], but only when `track` says the picture changed since the
    /// last time it was asked: then the picture and the boxes that changed. `None` when nothing
    /// did, and then nothing is drawn or read back.
    pub(crate) fn capture_output_tracked(
        &mut self,
        output: &Output,
        with_cursor: bool,
        track: &mut DamageTrack,
    ) -> Result<Option<(Captured, Vec<Rectangle<i32, BufferCoords>>)>, String> {
        let frame = self.output_frame(output, with_cursor, None, false, true)?;
        let damage = track.advance(frame.size, frame.scale, &frame.elements);
        if damage.is_empty() {
            return Ok(None);
        }
        let drawn = render_to_rgba(
            self.backend.renderer(),
            frame.size,
            frame.scale,
            &frame.elements,
            BACKGROUND,
        );
        match drawn {
            Ok(picture) => Ok(Some((picture, damage))),
            Err(why) => {
                // the client did not get this picture: the next one has to be whole
                track.reset();
                Err(why)
            }
        }
    }

    /// [`JffState::capture_output_into`], but only when `track` says the picture changed since
    /// the last time it was asked: then the boxes that changed (the whole buffer is drawn, a
    /// client's buffers are not all the same one). `None` when nothing changed, and then
    /// nothing is drawn.
    pub(crate) fn capture_output_into_tracked(
        &mut self,
        output: &Output,
        with_cursor: bool,
        dmabuf: &mut Dmabuf,
        track: &mut DamageTrack,
    ) -> Result<Option<Vec<Rectangle<i32, BufferCoords>>>, String> {
        let frame = self.output_frame(output, with_cursor, None, false, true)?;
        let size = dmabuf.size();
        if (size.w, size.h) != frame.size {
            return Err(format!(
                "the buffer is {}x{}, the picture {}x{}",
                size.w, size.h, frame.size.0, frame.size.1
            ));
        }
        let damage = track.advance(frame.size, frame.scale, &frame.elements);
        if damage.is_empty() {
            return Ok(None);
        }
        if let Err(why) = render_to_dmabuf(
            self.backend.renderer(),
            dmabuf,
            frame.size,
            frame.scale,
            &frame.elements,
            BACKGROUND,
        ) {
            track.reset();
            return Err(why);
        }
        Ok(Some(damage))
    }

    /// A picture of the whole desktop drawn straight into the client's `dmabuf`: every monitor
    /// that is on, at its place (`placed`: the box of each monitor in picture pixels, see
    /// `DesktopLayout::place`) in a picture of `size` pixels at `scale`. Nothing is read back and
    /// nothing is copied on the CPU. The monitors are drawn as `capture_output_overview` draws
    /// them, with a backdrop under each one, what no monitor covers is transparent black.
    ///
    /// Like [`JffState::capture_output_into_tracked`], it only draws when `track` says the picture
    /// changed since the last ask: then the boxes that changed (the whole buffer is drawn, a
    /// client's buffers are not all the same one). `None` when nothing changed.
    pub(crate) fn capture_desktop_into_tracked(
        &mut self,
        placed: &[(Output, Rect)],
        size: (i32, i32),
        scale: f64,
        with_cursor: bool,
        dmabuf: &mut Dmabuf,
        track: &mut DamageTrack,
    ) -> Result<Option<Vec<Rectangle<i32, BufferCoords>>>, String> {
        let buffer = dmabuf.size();
        if (buffer.w, buffer.h) != size {
            return Err(format!(
                "the buffer is {}x{}, the picture {}x{}",
                buffer.w, buffer.h, size.0, size.1
            ));
        }
        // Each monitor's elements are in logical pixels of that monitor, so drawing them at the
        // scale of the picture is what stretches a monitor of a lower scale: sharper than
        // stretching its pixels. The scopes stay alive until the picture is drawn.
        let mut scopes = ScopeStack(Vec::with_capacity(placed.len()));
        let mut elements: Vec<DesktopElement> = Vec::new();
        for (output, (x, y, w, h)) in placed {
            let frame = self.output_frame(output, with_cursor, None, false, true)?;
            scopes.0.push(frame._color_scope);
            let mut local = frame.elements;
            output
                .user_data()
                .insert_if_missing_threadsafe(|| DesktopBackdrop(Id::new()));
            if let Some(backdrop) = output.user_data().get::<DesktopBackdrop>() {
                local.push(JffElement::Solid(SolidColorRenderElement::new(
                    backdrop.0.clone(),
                    Rectangle::<i32, Physical>::new((0, 0).into(), (*w, *h).into()),
                    CommitCounter::default(),
                    BACKGROUND,
                    Kind::Unspecified,
                )));
            }
            let monitor = Rectangle::<i32, Physical>::new((0, 0).into(), (*w, *h).into());
            let offset: Point<i32, Physical> = (*x, *y).into();
            for element in local {
                if let Some(cut) = CropRenderElement::from_element(element, scale, monitor) {
                    elements.push(RelocateRenderElement::from_element(
                        cut,
                        offset,
                        Relocate::Relative,
                    ));
                }
            }
        }
        let damage = track.advance(size, scale, &elements);
        if damage.is_empty() {
            return Ok(None);
        }
        if let Err(why) = render_to_dmabuf(
            self.backend.renderer(),
            dmabuf,
            size,
            scale,
            &elements,
            [0.0; 4],
        ) {
            track.reset();
            return Err(why);
        }
        Ok(Some(damage))
    }

    /// The picture of `cursor` that `look` describes, alone on a transparent background with its
    /// top-left corner at (0, 0), drawn at `scale`. Pixels are premultiplied, like
    /// `capture_window`. For a cursor capture session: the picture is the cursor as a client
    /// should composite it, so there is no color conversion.
    pub(crate) fn capture_cursor_image(
        &mut self,
        cursor: RenderCursor,
        look: &CursorLook,
        scale: f64,
        millis: u32,
    ) -> Result<Captured, String> {
        // `cursor_elements` puts the picture at pointer - hotspot, so with the pointer on the
        // hotspot (and no origin) it lands on (0, 0).
        let pointer: Point<f64, Logical> = match &cursor {
            RenderCursor::Hidden => return Err("there is no cursor picture".to_string()),
            RenderCursor::Named(themed) => themed.frame(millis).hotspot.to_f64(),
            // A client's surface is drawn at its own origin: shift it by what sticks out
            // above and left of it (a subsurface), so the picture starts at (0, 0).
            RenderCursor::Surface { hotspot, surface } => {
                let bbox = smithay::desktop::utils::bbox_from_surface_tree(surface, (0, 0));
                (*hotspot - bbox.loc).to_f64()
            }
        };
        let _frame_scale = crate::render::effects::frame_scale::enter(scale);
        let elements = cursor_elements(
            self.backend.renderer(),
            cursor,
            pointer,
            (0, 0).into(),
            Scale::from(scale),
            millis,
        );
        render_to_rgba(
            self.backend.renderer(),
            look.size,
            scale,
            &elements,
            [0.0; 4],
        )
    }

    /// The stats overlay of a monitor drawn here: on another GPU, or in a live capture. `None` when it is off, follows a window of another monitor, or the picture under it is not the window's (the lock screen, the overview, a frozen screenshot).
    fn stats_overlay_for(&mut self, output: &Output, locked: bool) -> Option<JffElement> {
        if locked || !self.stats.active() {
            return None;
        }
        let rect = output_rect(output);
        let (surface, win) =
            stats::followed_window(self.focused_window.as_ref(), &self.desk, rect)?;
        self.stats
            .follow(surface.id().protocol_id(), &output.name());
        let covered = self.screenshot.as_ref().is_some_and(|ui| ui.shows(output))
            || self
                .overview
                .as_ref()
                .is_some_and(|ov| ov.output == *output);
        if covered || !self.stats.drawn() {
            return None;
        }
        let inset = stats::overlay_inset(output, &win, rect);
        let fonts = self.osd.shared_fonts();
        let scale = output.current_scale().fractional_scale();
        self.stats
            .element(self.backend.renderer(), &fonts, inset, scale)
    }

    /// The stats overlay for a picture of `window` alone: at its top right corner, when it is the
    /// window the overlay is shown for. `at` is where the window is in what is drawn.
    fn stats_on_window(
        &mut self,
        window: &Window,
        at: (i32, i32),
        scale: f64,
    ) -> Option<JffElement> {
        if !self.stats.drawn() || self.focused_window.as_ref() != Some(window) {
            return None;
        }
        let inset = (at.0, at.1, window.geometry().size.w);
        let fonts = self.osd.shared_fonts();
        self.stats
            .element(self.backend.renderer(), &fonts, inset, scale)
    }

    /// Draw `output` as its monitor shows it into `dmabuf`, for a monitor on a GPU that only scans out.
    /// `hdr` is how, when that monitor is HDR: the frame is then composited in the working space and
    /// what lands in `dmabuf` is the PQ signal, as the screen of a monitor on the primary gets.
    pub(crate) fn draw_output_for_scanout(
        &mut self,
        output: &Output,
        dmabuf: &mut Dmabuf,
        tracker: &mut OutputDamageTracker,
        age: usize,
        hdr: Option<CrossHdr<'_>>,
    ) -> Result<(bool, RenderElementStates), String> {
        let locked = self.session_lock.is_locked();
        let space = hdr.as_ref().map(|hdr| hdr.space);
        // The surfaces drawn below say how bright their content gets, for the final pass.
        let _light_scope =
            gamut::collect_content_light(hdr.as_ref().is_some_and(|hdr| hdr.content_metadata));
        let pointer: Point<f64, Logical> = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        let mut frame = if locked {
            // the lock screen and the cursor, as `render_crtc` draws a locked monitor
            let size = frame_size(output).ok_or("the monitor has no mode (it is off)")?;
            let scale_factor = output.current_scale().fractional_scale();
            let scale = Scale::from(scale_factor);
            let rect = output_rect(output);
            let origin: Point<i32, Logical> = (rect.0, rect.1).into();
            let color = crate::protocol::color_management::output_color(
                &self.config,
                &self.color_management,
                &output.name(),
            );
            let color = match space {
                Some(space) => Some(crate::protocol::color_management::hdr_color(color, space)),
                None => color,
            };
            let color_scope = gamut::enter(color);
            let near = layout::contains(layout::grow(rect, CURSOR_MARGIN), (pointer.x, pointer.y));
            let cursor = near.then(|| self.cursor.render_cursor());
            let millis = self.start_time.elapsed().as_millis() as u32;
            let renderer = self.backend.renderer();
            let mut elements: Vec<JffElement> = Vec::new();
            if let Some(cursor) = cursor {
                elements.extend(cursor_elements(
                    &mut *renderer,
                    cursor,
                    pointer,
                    origin,
                    scale,
                    millis,
                ));
            }
            elements.extend(lock_surface_elements(
                &mut *renderer,
                &self.session_lock,
                output,
                scale,
            ));
            OutputFrame {
                elements,
                size,
                scale: scale_factor,
                _color_scope: color_scope,
            }
        } else {
            self.output_frame(output, true, space, true, true)?
        };
        if !locked && !self.osd.is_empty() {
            let mut toasts = Vec::new();
            self.osd
                .elements(self.backend.renderer(), output, pointer, &mut toasts);
            frame.elements.splice(0..0, toasts);
        }
        // The stats overlay, above the toasts. `render_secondary_crtc` keeps its numbers.
        if let Some(element) = self.stats_overlay_for(output, locked) {
            frame.elements.insert(0, element);
        }
        if self.damage_view.on() && !locked {
            let marks = self.damage_view.look(output, &frame.elements, 0);
            frame.elements.splice(0..0, marks);
            self.arm_damage_view_timer();
        }

        let size = dmabuf.size();
        if (size.w, size.h) != frame.size {
            return Err(format!(
                "the buffer is {}x{}, the frame {}x{}",
                size.w, size.h, frame.size.0, frame.size.1
            ));
        }
        let clear = if locked {
            LOCKED_BACKGROUND
        } else {
            BACKGROUND
        };
        let renderer = self.backend.renderer();
        if let Some(hdr) = hdr {
            return draw_hdr_for_scanout(renderer, output, dmabuf, tracker, age, frame, hdr, clear);
        }
        let mut target = renderer
            .bind(dmabuf)
            .map_err(|err| format!("could not draw into the buffer: {err:?}"))?;
        let result = tracker
            .render_output(renderer, &mut target, age, &frame.elements, clear)
            .map_err(|err| format!("could not render the frame: {err:?}"))?;
        let changed = result.damage.is_some_and(|damage| !damage.is_empty());
        if changed {
            // the other GPU reads this next: it has to be done
            let _ = result.sync.wait();
        }
        Ok((changed, result.states))
    }

    /// The working space and final pass of `output` while it is shown as HDR, `None` when it is
    /// not. On winit it is the simulation (`hdr` on the `jff-winit` output).
    pub(crate) fn hdr_capture(&self, output: &Output) -> Option<(WorkingSpace, FinalPass)> {
        if let Some(hdr) = self.transient_outputs.hdr_capture(output) {
            return Some(hdr);
        }
        match &self.backend {
            Backend::Tty(tty) => tty.hdr_capture(output),
            Backend::Winit(_) => self.winit_hdr_capture(output),
        }
    }

    /// A picture of `output` in the linear working space it is composited in, for a monitor in HDR mode, without the overview.
    pub(crate) fn capture_output_hdr(
        &mut self,
        output: &Output,
        with_cursor: bool,
    ) -> Result<HdrCaptured, String> {
        self.capture_output_hdr_with(output, with_cursor, false)
    }

    /// [`JffState::capture_output_hdr`], with the overview drawn the way the monitor shows it, for a live capture.
    pub(crate) fn capture_output_hdr_overview(
        &mut self,
        output: &Output,
        with_cursor: bool,
    ) -> Result<HdrCaptured, String> {
        self.capture_output_hdr_with(output, with_cursor, true)
    }

    fn capture_output_hdr_with(
        &mut self,
        output: &Output,
        with_cursor: bool,
        show_overview: bool,
    ) -> Result<HdrCaptured, String> {
        let (space, pass) = self
            .hdr_capture(output)
            .ok_or("the monitor is not shown as HDR")?;
        let frame = self.output_frame(output, with_cursor, Some(space), false, show_overview)?;
        let renderer = self.backend.renderer();
        let elements = hdr_frame::linearize(&mut *renderer, frame.elements, space);
        let half_rgba = render_to_working(
            renderer,
            frame.size,
            frame.scale,
            &elements,
            hdr_frame::clear_color(space, BACKGROUND),
        )?;
        Ok(HdrCaptured {
            half_rgba,
            width: frame.size.0 as u32,
            height: frame.size.1 as u32,
            pass,
            corner_radius: None,
        })
    }

    /// A picture of `output` in HDR mode as `capture_output_hdr` makes it, but coded as PQ by
    /// the final pass on the GPU and drawn straight into the client's 10-bit `dmabuf`. The buffer
    /// must be exactly the size of the picture. Gives the size of the picture.
    pub(crate) fn capture_output_hdr_into(
        &mut self,
        output: &Output,
        with_cursor: bool,
        dmabuf: &mut Dmabuf,
    ) -> Result<Size<i32, BufferCoords>, String> {
        let (space, pass) = self
            .hdr_capture(output)
            .ok_or("the monitor is not shown as HDR")?;
        let frame = self.output_frame(output, with_cursor, Some(space), false, true)?;
        let size = dmabuf.size();
        if (size.w, size.h) != frame.size {
            return Err(format!(
                "the buffer is {}x{}, the picture {}x{}",
                size.w, size.h, frame.size.0, frame.size.1
            ));
        }
        let renderer = self.backend.renderer();
        let elements = hdr_frame::linearize(&mut *renderer, frame.elements, space);
        let texture = render_to_working_texture(
            renderer,
            frame.size,
            frame.scale,
            &elements,
            hdr_frame::clear_color(space, BACKGROUND),
        )?;
        // Same as a screenshot file: always PQ whatever the monitor is sent, and no dithering,
        // the buffer has 10 bits.
        let pass = pass.with_eotf(OutputEotf::Pq).with_dither(None);
        let element =
            hdr_frame::HdrFrameElement::for_capture(renderer, texture, frame.size.into(), pass)?;
        render_to_dmabuf(renderer, dmabuf, frame.size, 1.0, &[element], [0.0; 4])?;
        Ok(size)
    }

    /// Nothing on screen may be read while the session is locked, windows included.
    fn refuse_when_locked(&self) -> Result<(), String> {
        if self.session_locked() {
            return Err("the session is locked".to_string());
        }
        Ok(())
    }

    /// What `hide-from-capture` leaves out now. Asked for each picture: a title can change.
    pub(crate) fn private_now(&self) -> Private {
        let mut private = Private::default();
        if self.config.hides_windows() {
            let windows = || self.desk.all_top_down();
            for entry in windows() {
                let hidden = self.with_facts(&entry.window, |f| self.config.hides_window(f));
                if let (Some(true), Some(toplevel)) = (hidden, entry.window.toplevel()) {
                    private.surfaces.insert(toplevel.wl_surface().clone());
                }
            }
            // A dialog shows what its window is about, and may have dialogs of its own.
            loop {
                let before = private.surfaces.len();
                for toplevel in windows().filter_map(|entry| entry.window.toplevel()) {
                    let parent = toplevel.parent();
                    if parent.is_some_and(|parent| private.surfaces.contains(&parent)) {
                        private.surfaces.insert(toplevel.wl_surface().clone());
                    }
                }
                if private.surfaces.len() == before {
                    break;
                }
            }
            private.containers = windows()
                .filter(|entry| {
                    let toplevel = entry.window.toplevel();
                    toplevel.is_some_and(|t| private.surfaces.contains(t.wl_surface()))
                })
                .filter_map(|entry| entry.container)
                .collect();
        }
        if self.config.hides_layers() {
            for output in &self.outputs {
                let map = smithay::desktop::layer_map_for_output(output);
                let hidden = map
                    .layers()
                    .filter(|layer| self.config.hides_layer(layer.namespace()));
                private
                    .surfaces
                    .extend(hidden.map(|layer| layer.wl_surface().clone()));
            }
        }
        private
    }

    /// Whether the keyboard is on something private: what is offered while typing tells what.
    fn typing_in_private(&self) -> bool {
        use smithay::wayland::seat::WaylandFocus;
        self.seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .and_then(|focus| focus.wl_surface().map(|surface| surface.into_owned()))
            .is_some_and(|surface| private::hides(&surface))
    }

    /// Build what a picture of `output` draws. `hdr` is the working space of a monitor in HDR
    /// mode: the elements are then converted to it, and a picture in the sRGB of a file is not
    /// what comes out. `screen` converts to the colors of the monitor instead of sRGB.
    fn output_frame(
        &mut self,
        output: &Output,
        with_cursor: bool,
        hdr: Option<WorkingSpace>,
        screen: bool,
        show_overview: bool,
    ) -> Result<OutputFrame, String> {
        self.refuse_when_locked()?;
        let size = frame_size(output).ok_or("the monitor has no mode (it is off)")?;
        let scale_factor = output.current_scale().fractional_scale();
        let scale = Scale::from(scale_factor);
        let _frame_scale = crate::render::effects::frame_scale::enter(scale_factor);
        let rect = output_rect(output);
        let origin: Point<i32, Logical> = (rect.0, rect.1).into();
        let pointer: Point<f64, Logical> = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        let millis = self.start_time.elapsed().as_millis() as u32;
        let fullscreen = self.fullscreen_rects();
        // A monitor on another GPU is drawn here, so it shows what `render_crtc` shows: the
        // overview, the animations and everything that floats above the windows. A picture in a
        // file is the desktop as it is, without them. May end the overview, so before anything borrows.
        let overview = if show_overview {
            self.overview_plan()
        } else {
            None
        };
        let overview_here = overview.as_ref().filter(|plan| plan.output == *output);
        // A picture in a file is sRGB: everything drawn below, layers and menus included, is
        // converted to that, not to the panel. An HDR picture is the working space instead.
        let color = if screen {
            crate::protocol::color_management::output_color(
                &self.config,
                &self.color_management,
                &output.name(),
            )
        } else {
            crate::protocol::color_management::capture_color(&self.config)
        };
        let color = match hdr {
            Some(space) => Some(crate::protocol::color_management::hdr_color(color, space)),
            None => color,
        };
        let color_scope = gamut::enter(color);
        // Only a live capture is for someone else, a screenshot file is the user's own.
        let live = show_overview && !screen;
        let _private = live.then(|| private::enter(self.private_now()));
        let typing_hidden = live && self.typing_in_private();

        // Same order as `render_crtc`: cursor first, when asked for and drawn by jff at all.
        let cursor_near =
            layout::contains(layout::grow(rect, CURSOR_MARGIN), (pointer.x, pointer.y));
        let cursor = (with_cursor && self.backend.is_tty() && cursor_near)
            .then(|| self.cursor.render_cursor());

        let renderer = self.backend.renderer();
        let mut elements: Vec<JffElement> = Vec::new();
        if let Some(cursor) = cursor {
            elements.extend(cursor_elements(
                &mut *renderer,
                cursor,
                pointer,
                origin,
                scale,
                millis,
            ));
        }
        if screen {
            // a dragged item sits under the cursor, above everything else
            if cursor_near {
                let loc: Point<i32, Physical> =
                    (pointer.to_i32_round() - origin).to_physical_precise_round(scale);
                elements.extend(crate::feature::dnd::icon_elements(
                    self.dnd_icon.as_ref(),
                    &mut *renderer,
                    loc,
                    scale,
                ));
            }
            elements.extend(crate::feature::containers::tile_carry_elements(
                self.tile_carry.as_ref(),
                pointer,
                self.config.radius(),
                &mut *renderer,
                origin,
                rect,
            ));
        }
        // input method candidates sit above windows and panels, in every picture: a recording
        // of the screen shows what the person typing sees
        if !typing_hidden {
            let input_popups = crate::protocol::text_input::place_input_popups(
                &self.text_input,
                &self.desk,
                &self.outputs,
            );
            elements.extend(crate::protocol::text_input::input_popup_elements(
                &mut *renderer,
                &input_popups,
                rect,
                scale,
            ));
        }
        if screen {
            // while an area screenshot is open here, the frozen frame replaces layers and windows
            if let Some(ui) = self.screenshot.as_ref().filter(|ui| ui.shows(output)) {
                elements.extend(screenshot_elements(&mut *renderer, ui));
                return Ok(OutputFrame {
                    elements,
                    size,
                    scale: scale_factor,
                    _color_scope: color_scope,
                });
            }
        }
        // the accent, suggestion and emoji popup, drawn by jff itself, goes with the screen
        if self.key_popup.is_open() && !typing_hidden {
            let fonts = self.osd.fonts();
            self.key_popup
                .elements(&mut *renderer, output, fonts, &mut elements);
        }
        // The same pieces in the same order as `render_crtc`, so the picture has what the screen
        // has: blur behind translucent windows and panels, rounded corners, borders.
        let blur_config = (!self.config.blur().off).then(|| self.config.blur());
        let wallpaper = blur_config
            .filter(|b| b.needs_wallpaper_copy())
            .map(|_| match screen {
                true => WallpaperSnapshot::for_output(&output.name()),
                false => WallpaperSnapshot::for_picture(&output.name()),
            });
        let snapshot = wallpaper
            .clone()
            .filter(|_| !self.config.blur().behind_windows);
        let layer_snapshot = wallpaper
            .clone()
            .filter(|_| self.config.blur().layers_wallpaper_only);
        // a thumbnail dragged onto another monitor stays on top there
        if overview_here.is_none() {
            if let Some(plan) = &overview {
                elements.extend(overview_drag_elements(
                    &mut *renderer,
                    plan,
                    origin,
                    rect,
                    blur_config,
                    snapshot.as_ref(),
                ));
            }
        }
        let above = layers_above(&fullscreen, rect, overview_here.is_some());
        elements.extend(layer_elements(
            &mut *renderer,
            output,
            above,
            blur_config,
            self.config.blur_layers(),
            self.config.popup_radius(),
            layer_snapshot.as_ref(),
        ));
        elements.extend(layer_popup_elements(
            &mut *renderer,
            output,
            &BELOW_WINDOWS,
            blur_config,
            self.config.blur_layers(),
            self.config.popup_radius(),
            layer_snapshot.as_ref(),
        ));
        let radius = self.config.radius();
        let popup_radius = self.config.popup_radius();
        let border = self.config.border();
        // Animations are only for the screen: a picture of a window is it as it is now. The
        // clock is the moment of drawing, not of the flip, which is within a frame of it.
        let animate = screen && self.config.window_animations();
        let (open_time, close_time) = self.config.window_animation_times();
        let open_style = self.config.window_open_style();
        let now = std::time::Instant::now();
        if let Some(plan) = overview_here {
            // the monitor showing the overview draws thumbnails instead of windows
            elements.extend(overview_elements(
                &mut *renderer,
                plan,
                origin,
                blur_config,
                snapshot.as_ref(),
            ));
        } else {
            if screen {
                // windows that were just closed, fading out, are on top
                crate::feature::window_anim::ghost_elements(
                    &mut *renderer,
                    &mut self.closing,
                    self.desk.current_on(&output.name()),
                    origin,
                    close_time,
                    now,
                    &mut elements,
                );
            }
            let mut backdrop = crate::feature::containers::Backdrop::of_focused(
                &self.config,
                &self.desk,
                self.focused_window.as_ref(),
            );
            for entry in self.desk.top_down() {
                if self.desk.inactive_tab(entry) {
                    continue;
                }
                let geo = entry.window.geometry();
                // Where the screen draws it: a member of a container stays in its area.
                let drawn = crate::feature::containers::drawn_pos(&self.desk, entry);
                if let Some(backdrop) = backdrop.as_mut() {
                    if backdrop.hides(entry, drawn, (geo.size.w, geo.size.h)) {
                        continue;
                    }
                }
                let window_origin: Point<i32, Logical> = Point::from(drawn) - geo.loc;
                let bbox = entry.window.bbox();
                let area = (
                    window_origin.x + bbox.loc.x,
                    window_origin.y + bbox.loc.y,
                    bbox.size.w,
                    bbox.size.h,
                );
                // Windows on other monitors don't belong here.
                if !layout::intersects(area, rect) {
                    continue;
                }
                // A fullscreen window with a `scale-resolution` is drawn like the screen draws
                // it: stretched, with bars.
                if let Some(display) = entry.view_display(rect) {
                    let relative = |(x, y, w, h): (i32, i32, i32, i32)| {
                        smithay::utils::Rectangle::<i32, Logical>::new(
                            (x - origin.x, y - origin.y).into(),
                            (w, h).into(),
                        )
                    };
                    let filter = entry
                        .view
                        .map_or(crate::primitives::view_scale::Filter::Linear, |v| v.filter);
                    // The next frame of the monitor sets it again for what it draws.
                    crate::render::effects::background_effect::set_view_filter(
                        &mut *renderer,
                        Some(filter),
                    );
                    crate::render::effects::background_effect::view_window_elements(
                        &mut *renderer,
                        &entry.window,
                        relative(rect),
                        relative(display),
                        entry.opacity,
                        filter,
                        entry.view.and_then(|v| v.sharpness),
                        &mut elements,
                    );
                    continue;
                }
                self.xdg_overlays.elements(
                    &mut *renderer,
                    &entry.window,
                    Point::from(drawn) - origin,
                    scale,
                    entry.opacity,
                    &mut elements,
                );
                window_elements(
                    &mut *renderer,
                    &entry.window,
                    window_origin - origin,
                    self.config.blur_for_window(
                        blur_config,
                        &crate::feature::overview_mode::app_id_of(&entry.window),
                    ),
                    snapshot.as_ref(),
                    radius,
                    popup_radius,
                    color,
                    BorderPaint::of(border, &entry.window, self.focused_window.as_ref()),
                    (if animate {
                        crate::feature::window_anim::open_frame(
                            open_style,
                            entry.shown,
                            now,
                            open_time,
                        )
                    } else {
                        OpenFrame::DONE
                    })
                    .with_opacity(entry.opacity)
                    .with_csd(entry.csd),
                    &mut elements,
                );
                // The strip of a tabbed container goes right behind its shown window, and the
                // pictures of the windows under its tabs in front of it, as on the screen.
                if let Some(container) = entry.container {
                    crate::feature::tabs::thumb_elements_of(
                        &mut *renderer,
                        &self.desk,
                        container,
                        origin,
                        self.config.tabs().radius,
                        self.tab_strips.carried(),
                        &mut elements,
                    );
                    self.tab_strips.elements(
                        &mut *renderer,
                        container,
                        origin,
                        scale_factor,
                        self.config.tabs().radius,
                        blur_config,
                        snapshot.as_ref(),
                        &mut elements,
                    );
                }
            }
        }
        // The wallpaper copy the window blurs read sits between the bottom and background layers.
        elements.extend(below_windows_elements(
            &mut *renderer,
            output,
            blur_config,
            self.config.blur_layers(),
            wallpaper.as_ref().map(|s| (s, (rect.2, rect.3).into())),
            true,
        ));

        let mut frame = OutputFrame {
            elements,
            size,
            scale: scale_factor,
            _color_scope: color_scope,
        };
        // The stats overlay is there to be shown to others, so it is in screenshots and recordings.
        // The screen path adds its own.
        if !screen {
            if let Some(element) = self.stats_overlay_for(output, false) {
                frame.elements.insert(0, element);
            }
            frame
                .elements
                .splice(0..0, self.damage_view.marks_of(output));
        }
        Ok(frame)
    }

    /// Scale of the monitor `window` is on and the pixel size of a picture of it.
    pub(crate) fn window_capture_size(
        &self,
        window: &Window,
    ) -> Result<(f64, Size<i32, Physical>), String> {
        let geo = window.geometry();
        if geo.size.w <= 0 || geo.size.h <= 0 {
            return Err("the window has nothing on screen yet".to_string());
        }
        // Scale of the monitor the window is on.
        let pos = self
            .desk
            .pos_of(|w| w == window)
            .ok_or("the window is gone")?;
        let on = self.rect_for_window(pos, (geo.size.w, geo.size.h));
        let scale_factor = self
            .outputs
            .iter()
            .find(|output| output_rect(output) == on)
            .map_or(1.0, |output| output.current_scale().fractional_scale());
        let size: Size<i32, Physical> = geo
            .size
            .to_f64()
            .to_physical(Scale::from(scale_factor))
            .to_i32_round();
        Ok((scale_factor, size))
    }

    /// What the monitor `window` is on shows, `None` when there is no such monitor or it is not
    /// color managed.
    pub(crate) fn window_output_color(&self, window: &Window) -> Option<OutputColor> {
        let geo = window.geometry();
        let pos = self.desk.pos_of(|w| w == window)?;
        let on = self.rect_for_window(pos, (geo.size.w, geo.size.h));
        let output = self
            .outputs
            .iter()
            .find(|output| output_rect(output) == on)?;
        crate::protocol::color_management::output_color(
            &self.config,
            &self.color_management,
            &output.name(),
        )
    }

    /// A picture of `window` alone (its geometry, with its menus) on a transparent background.
    /// Pixels are premultiplied.
    pub(crate) fn capture_window(&mut self, window: &Window) -> Result<Captured, String> {
        crate::zone!("capture_window");
        // A picture in a file (or a stream) is sRGB.
        let color = crate::protocol::color_management::capture_color(&self.config);
        let (mut elements, scale_factor, size) =
            self.window_surface_elements(window, color, 1.0)?;
        if let Some(overlay) = self.stats_on_window(window, (0, 0), scale_factor) {
            elements.insert(0, overlay);
        }
        render_to_rgba(
            self.backend.renderer(),
            (size.w, size.h),
            scale_factor,
            &elements,
            [0.0; 4],
        )
    }

    /// A picture of `window` that fits in `max_w` by `max_h` pixels (never enlarged), drawn at
    /// that size. A window that is a member of a container is pictured as the whole container
    /// (all its members, in their tiles), so every member of a container has the same thumbnail,
    /// unless `own` asks for the window alone (a panel listing every window wants that: the tabs
    /// of a tabbed container are not the same picture).
    /// Pixels are premultiplied, like `capture_window`.
    pub(crate) fn capture_window_thumbnail(
        &mut self,
        window: &Window,
        max_w: u32,
        max_h: u32,
        own: bool,
    ) -> Result<Captured, String> {
        let color = crate::protocol::color_management::capture_color(&self.config);
        // A window in a container is shown as the whole container, however many windows it has.
        if let Some(container) = self.desk.container_of(|w| w == window).filter(|_| !own) {
            let (_, _, full) = self.container_capture_geometry(container)?;
            let shrink = thumbnail_shrink(full, max_w, max_h);
            let (elements, scale_factor, size) =
                self.container_surface_elements(container, color, shrink)?;
            return render_to_rgba(
                self.backend.renderer(),
                (size.w, size.h),
                scale_factor,
                &elements,
                [0.0; 4],
            );
        }
        let (_, full) = self.window_capture_size(window)?;
        let shrink = thumbnail_shrink(full, max_w, max_h);
        let (elements, scale_factor, size) = self.window_surface_elements(window, color, shrink)?;
        render_to_rgba(
            self.backend.renderer(),
            (size.w, size.h),
            scale_factor,
            &elements,
            [0.0; 4],
        )
    }

    /// The picture of [`JffState::capture_window`] as a texture, for the animation of a window
    /// that closes or minimizes. It is made in the colors of its monitor, so it can be drawn there
    /// as it is.
    pub(crate) fn window_texture(&mut self, window: &Window) -> Result<GlesTexture, String> {
        crate::zone!("window_texture");
        let color = self.window_output_color(window);
        let (elements, scale_factor, size) = self.window_surface_elements(window, color, 1.0)?;
        render_to_texture(
            self.backend.renderer(),
            (size.w, size.h),
            scale_factor,
            &elements,
            [0.0; 4],
        )
    }

    /// A picture of `window` (as [`JffState::capture_window`] makes it) drawn straight into the
    /// client's `dmabuf`: nothing is read back and nothing is copied on the CPU. Pixels are
    /// premultiplied and the background is transparent.
    ///
    /// Like [`JffState::capture_desktop_into_tracked`], it only draws when `track` says the
    /// picture changed since the last ask, and then returns the boxes that changed (the whole
    /// buffer is drawn, a client's buffers are not all the same one). `None` when nothing
    /// changed. Moving the window changes nothing: its elements are drawn with the geometry corner
    /// at (0, 0).
    pub(crate) fn capture_window_into_tracked(
        &mut self,
        window: &Window,
        dmabuf: &mut Dmabuf,
        track: &mut DamageTrack,
    ) -> Result<Option<Vec<Rectangle<i32, BufferCoords>>>, String> {
        // A picture in a stream is sRGB.
        let color = crate::protocol::color_management::capture_color(&self.config);
        let (mut elements, scale, size) = self.window_surface_elements(window, color, 1.0)?;
        if let Some(overlay) = self.stats_on_window(window, (0, 0), scale) {
            elements.insert(0, overlay);
        }
        let size = (size.w, size.h);
        let buffer = dmabuf.size();
        if (buffer.w, buffer.h) != size {
            return Err(format!(
                "the buffer is {}x{}, the picture {}x{}",
                buffer.w, buffer.h, size.0, size.1
            ));
        }
        let damage = track.advance(size, scale, &elements);
        if damage.is_empty() {
            return Ok(None);
        }
        if let Err(why) = render_to_dmabuf(
            self.backend.renderer(),
            dmabuf,
            size,
            scale,
            &elements,
            [0.0; 4],
        ) {
            track.reset();
            return Err(why);
        }
        Ok(Some(damage))
    }

    /// The surfaces of `window` and its menus, drawn with its geometry corner at (0, 0) and
    /// converted to `color`, with the scale and pixel size of the picture they make.
    ///
    /// `shrink` (1.0 for full size) draws the window smaller: the scale and the picture size are
    /// both multiplied by it, so the picture is made at its final size, not scaled afterwards.
    pub(crate) fn window_surface_elements(
        &mut self,
        window: &Window,
        color: Option<OutputColor>,
        shrink: f64,
    ) -> Result<(Vec<JffElement>, f64, Size<i32, Physical>), String> {
        self.refuse_when_locked()?;
        let geo = window.geometry();
        let (scale_factor, size) = self.window_capture_size(window)?;
        let (scale_factor, size) = if shrink < 1.0 {
            let small: Size<i32, Physical> = (
                ((f64::from(size.w) * shrink).round() as i32).max(1),
                ((f64::from(size.h) * shrink).round() as i32).max(1),
            )
                .into();
            (scale_factor * shrink, small)
        } else {
            (scale_factor, size)
        };
        let scale = Scale::from(scale_factor);
        // Draw the window with its geometry corner at (0, 0).
        let loc: Point<i32, Physical> =
            Point::<i32, Logical>::from((-geo.loc.x, -geo.loc.y)).to_physical_precise_round(scale);
        let elements = self.window_elements_at(window, color, scale, loc);
        Ok((elements, scale_factor, size))
    }

    /// The surfaces of `window` and its menus, with the window's own origin (the corner of its
    /// buffer geometry minus `geometry().loc`) at `loc`, converted to `color`.
    fn window_elements_at(
        &mut self,
        window: &Window,
        color: Option<OutputColor>,
        scale: Scale<f64>,
        loc: Point<i32, Physical>,
    ) -> Vec<JffElement> {
        if private::hides_window(window) {
            let geo = window.geometry();
            let _frame_scale = crate::render::effects::frame_scale::enter(scale.x);
            let corner = loc.to_f64().to_logical(scale).to_i32_round() + geo.loc;
            let rect = Rectangle::new(corner, geo.size);
            return private::black_box(window, rect, Place::Desk)
                .into_iter()
                .collect();
        }
        // The window's own surfaces and those of its menus, each needing its own conversion.
        let mut conversions = Vec::new();
        if let (Some(toplevel), Some(color)) = (window.toplevel(), color) {
            conversions.extend(gamut::conversions(toplevel.wl_surface(), &color));
            for (popup, _) in PopupManager::popups_for_surface(toplevel.wl_surface()) {
                conversions.extend(gamut::conversions(popup.wl_surface(), &color));
            }
        }
        // Straight or optical alpha is converted whether the picture is color managed or not.
        let mut alpha_modes = Vec::new();
        if let Some(toplevel) = window.toplevel() {
            alpha_modes.extend(crate::render::effects::pixel_alpha::modes(
                toplevel.wl_surface(),
            ));
            for (popup, _) in PopupManager::popups_for_surface(toplevel.wl_surface()) {
                alpha_modes.extend(crate::render::effects::pixel_alpha::modes(
                    popup.wl_surface(),
                ));
            }
        }
        let renderer = self.backend.renderer();
        // A client's fade (wp_alpha_modifier_v1) is applied per surface on top of the 1.0, so
        // the picture shows the window as it looks on screen, translucent where it is faded.
        // The closing fade starts from this picture, so it carries on from what was shown.
        let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            window.render_elements(&mut *renderer, loc, scale, 1.0);
        let mut elements: Vec<JffElement> = Vec::new();
        for surface in surfaces {
            let conversion = gamut::find(&conversions, surface.id());
            let alpha_mode = crate::render::effects::pixel_alpha::find(&alpha_modes, surface.id());
            match gamut::masked(&mut *renderer, None, conversion, alpha_mode) {
                Some(mask) => elements.push(mask.wrap(surface)),
                None => elements.push(JffElement::from(surface)),
            }
        }
        elements
    }

    /// What a picture of a whole container covers: its rectangle (its area and every member's
    /// tile, where a member sticks out of it), the scale of the monitor it is on, and the pixel
    /// size of the picture.
    fn container_capture_geometry(
        &self,
        id: crate::desk::ContainerId,
    ) -> Result<(Rect, f64, Size<i32, Physical>), String> {
        let container = self.desk.container(id).ok_or("the container is gone")?;
        let mut rects: Vec<Rect> = container.area().into_iter().collect();
        for entry in self.desk.members(id) {
            let geo = entry.window.geometry();
            if geo.size.w <= 0 || geo.size.h <= 0 {
                continue;
            }
            let pos = crate::feature::containers::drawn_pos(&self.desk, entry);
            rects.push((pos.0, pos.1, geo.size.w, geo.size.h));
        }
        if rects.is_empty() {
            return Err("the container has nothing on screen yet".to_string());
        }
        let rect = layout::bounds(&rects);
        if rect.2 <= 0 || rect.3 <= 0 {
            return Err("the container has nothing on screen yet".to_string());
        }
        // Scale of the monitor the container is on.
        let on = self.rect_for_window((rect.0, rect.1), (rect.2, rect.3));
        let scale_factor = self
            .outputs
            .iter()
            .find(|output| output_rect(output) == on)
            .map_or(1.0, |output| output.current_scale().fractional_scale());
        let size: Size<i32, Physical> = Size::<i32, Logical>::from((rect.2, rect.3))
            .to_f64()
            .to_physical(Scale::from(scale_factor))
            .to_i32_round();
        Ok((rect, scale_factor, size))
    }

    /// The surfaces of every member of container `id` (and their menus) and its tab strip, drawn
    /// where they are in the container, with the corner of its rectangle at (0, 0), converted to `color`.
    /// `shrink` works as in [`JffState::window_surface_elements`]. A maximized member covers the
    /// others, so it is all that is drawn then.
    fn container_surface_elements(
        &mut self,
        id: crate::desk::ContainerId,
        color: Option<OutputColor>,
        shrink: f64,
    ) -> Result<(Vec<JffElement>, f64, Size<i32, Physical>), String> {
        self.refuse_when_locked()?;
        let (rect, scale_factor, size) = self.container_capture_geometry(id)?;
        let (scale_factor, size) = if shrink < 1.0 {
            let small: Size<i32, Physical> = (
                ((f64::from(size.w) * shrink).round() as i32).max(1),
                ((f64::from(size.h) * shrink).round() as i32).max(1),
            )
                .into();
            (scale_factor * shrink, small)
        } else {
            (scale_factor, size)
        };
        let scale = Scale::from(scale_factor);
        let shown = self.desk.container(id);
        // Members topmost first, with where each window's own origin goes in the picture.
        let members: Vec<(Window, Point<i32, Logical>)> = self
            .desk
            .all_top_down()
            .filter(|entry| entry.container == Some(id))
            .filter(|entry| shown.map_or(true, |c| c.shows(entry.id)))
            .filter_map(|entry| {
                let geo = entry.window.geometry();
                if geo.size.w <= 0 || geo.size.h <= 0 {
                    return None;
                }
                let pos = crate::feature::containers::drawn_pos(&self.desk, entry);
                let origin: Point<i32, Logical> =
                    Point::from((pos.0 - rect.0 - geo.loc.x, pos.1 - rect.1 - geo.loc.y));
                Some((entry.window.clone(), origin))
            })
            .collect();
        let mut elements: Vec<JffElement> = Vec::new();
        for (window, origin) in members {
            let loc: Point<i32, Physical> = origin.to_physical_precise_round(scale);
            elements.extend(self.window_elements_at(&window, color, scale, loc));
        }
        // The tab strip and the pictures under its tabs, behind the shown window as on screen.
        let _frame_scale = crate::render::effects::frame_scale::enter(scale_factor);
        let _colors = gamut::enter(color);
        let origin: Point<i32, Logical> = (rect.0, rect.1).into();
        let renderer = self.backend.renderer();
        crate::feature::tabs::thumb_elements_of(
            &mut *renderer,
            &self.desk,
            id,
            origin,
            self.config.tabs().radius,
            self.tab_strips.carried(),
            &mut elements,
        );
        self.tab_strips
            .picture_elements(&mut *renderer, id, origin, scale_factor, &mut elements);
        Ok((elements, scale_factor, size))
    }

    /// The monitor `window` is on.
    pub(crate) fn window_monitor(&self, window: &Window) -> Option<Output> {
        let geo = window.geometry();
        let pos = self.desk.pos_of(|w| w == window)?;
        let on = self.rect_for_window(pos, (geo.size.w, geo.size.h));
        self.outputs
            .iter()
            .find(|output| output_rect(output) == on)
            .cloned()
    }

    /// A picture of `window` as it looks on screen: with the blurred wallpaper behind it where
    /// it is translucent, rounded corners cut out. Other windows are left out. Pixels are
    /// premultiplied. Without blur it is `capture_window`: there is nothing behind to show.
    pub(crate) fn capture_window_as_shown(&mut self, window: &Window) -> Result<Captured, String> {
        if self.config.blur().off {
            return self.capture_window(window);
        }
        let frame = self.shown_frame(window, None)?;
        let monitor = render_to_rgba(
            self.backend.renderer(),
            frame.monitor,
            frame.scale,
            &frame.elements,
            BACKGROUND,
        )?;

        // Cut the window out of the monitor's picture.
        let (mut rgba, width, height) = crop_rgba(
            &monitor.rgba,
            monitor.width as i32,
            monitor.height as i32,
            frame.area,
        )
        .ok_or("the window is outside the monitor")?;
        // Square corners, wallpaper in them, is not the window: cut them like the screen does.
        if (width, height) == (frame.size.w, frame.size.h) {
            round_corners(&mut rgba, width, height, frame.corner_radius);
        }
        Ok(Captured {
            rgba,
            width: width as u32,
            height: height as u32,
        })
    }

    /// What a picture of `window` as it looks on screen draws: the window and the wallpaper
    /// under it, with `hdr` the working space of a monitor in HDR mode.
    fn shown_frame(
        &mut self,
        window: &Window,
        hdr: Option<WorkingSpace>,
    ) -> Result<ShownFrame, String> {
        self.refuse_when_locked()?;
        let geo = window.geometry();
        let (scale_factor, size) = self.window_capture_size(window)?;
        let _frame_scale = crate::render::effects::frame_scale::enter(scale_factor);
        let pos = self
            .desk
            .pos_of(|w| w == window)
            .ok_or("the window is gone")?;
        let output = self
            .window_monitor(window)
            .ok_or("the window is on no monitor")?;
        let on = output_rect(&output);
        let monitor = frame_size(&output).ok_or("the monitor has no mode (it is off)")?;
        let origin: Point<i32, Logical> = (on.0, on.1).into();
        let window_origin: Point<i32, Logical> = Point::from(pos) - geo.loc;

        // The window and the wallpaper under it, drawn like `render_crtc` draws them: the window
        // blur reads a copy of the frame taken once the background layers are in.
        let blur = self.config.blur();
        let snapshot =
            (!blur.behind_windows).then(|| WallpaperSnapshot::for_output(&output.name()));
        let radius = self.config.radius();
        let popup_radius = self.config.popup_radius();
        let color = crate::protocol::color_management::capture_color(&self.config);
        let color = match hdr {
            Some(space) => Some(crate::protocol::color_management::hdr_color(color, space)),
            None => color,
        };
        let color_scope = gamut::enter(color);
        let renderer = self.backend.renderer();
        let mut elements: Vec<JffElement> = Vec::new();
        window_elements(
            &mut *renderer,
            window,
            window_origin - origin,
            self.config.blur_for_window(
                Some(blur),
                &crate::feature::overview_mode::app_id_of(window),
            ),
            snapshot.as_ref(),
            radius,
            popup_radius,
            color,
            None,
            OpenFrame::DONE,
            &mut elements,
        );
        elements.extend(below_windows_elements(
            &mut *renderer,
            &output,
            None,
            &Default::default(),
            snapshot.as_ref().map(|s| (s, (on.2, on.3).into())),
            true,
        ));
        let at = (pos.0 - on.0, pos.1 - on.1);
        if let Some(overlay) = self.stats_on_window(window, at, scale_factor) {
            elements.insert(0, overlay);
        }

        Ok(ShownFrame {
            elements,
            monitor,
            scale: scale_factor,
            area: physical_rect(
                (pos.0, pos.1, geo.size.w, geo.size.h),
                (on.0, on.1),
                scale_factor,
            ),
            size,
            // A fullscreen window has square corners.
            corner_radius: if is_flush(window) {
                0
            } else {
                (f64::from(radius) * scale_factor).round() as i32
            },
            _color_scope: color_scope,
        })
    }

    /// A picture of `window` as it looks on screen, in the linear working space of the monitor
    /// it is on, which is shown as HDR. Premultiplied, with an alpha channel like the sRGB one
    /// of [`JffState::capture_window_as_shown`].
    pub(crate) fn capture_window_hdr(&mut self, window: &Window) -> Result<HdrCaptured, String> {
        let output = self
            .window_monitor(window)
            .ok_or("the window is on no monitor")?;
        let (space, pass) = self
            .hdr_capture(&output)
            .ok_or("the monitor of the window is not shown as HDR")?;

        if self.config.blur().off {
            // Nothing behind the window to show: its own surfaces on a transparent background.
            let color = crate::protocol::color_management::capture_color(&self.config);
            let color = Some(crate::protocol::color_management::hdr_color(color, space));
            let (mut elements, scale_factor, size) =
                self.window_surface_elements(window, color, 1.0)?;
            if let Some(overlay) = self.stats_on_window(window, (0, 0), scale_factor) {
                elements.insert(0, overlay);
            }
            let renderer = self.backend.renderer();
            let linear = hdr_frame::linearize(&mut *renderer, elements, space);
            let half_rgba = render_to_working(
                renderer,
                (size.w, size.h),
                scale_factor,
                &linear,
                hdr_frame::clear_color(space, [0.0; 4]),
            )?;
            return Ok(HdrCaptured {
                half_rgba,
                width: size.w as u32,
                height: size.h as u32,
                pass,
                corner_radius: Some(0),
            });
        }

        let frame = self.shown_frame(window, Some(space))?;
        let renderer = self.backend.renderer();
        let linear = hdr_frame::linearize(&mut *renderer, frame.elements, space);
        let monitor = render_to_working(
            renderer,
            frame.monitor,
            frame.scale,
            &linear,
            hdr_frame::clear_color(space, BACKGROUND),
        )?;
        let (half_rgba, width, height) =
            crop_channels(&monitor, frame.monitor.0, frame.monitor.1, frame.area, 4)
                .ok_or("the window is outside the monitor")?;
        // The monitor was drawn opaque, the corners are cut when the picture is converted.
        let corner_radius = if (width, height) == (frame.size.w, frame.size.h) {
            frame.corner_radius.max(0) as u32
        } else {
            0
        };
        Ok(HdrCaptured {
            half_rgba,
            width: width as u32,
            height: height as u32,
            pass,
            corner_radius: Some(corner_radius),
        })
    }

    /// Hand a finished picture to the worker thread that writes it.
    fn queue_save(&self, picture: Captured, unpremultiply: bool) {
        let config = self.config.screenshot();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let pictures = std::env::var("XDG_PICTURES_DIR").ok();
        let dir = screenshot_dir(config.path.as_deref(), pictures.as_deref(), home.as_deref());
        spawn_save(SaveJob {
            rgba: picture.rgba,
            width: picture.width,
            height: picture.height,
            unpremultiply,
            dir,
            copy_to_clipboard: config.copy_to_clipboard,
        });
    }

    /// Hand a finished HDR picture to the worker thread that converts and writes it.
    fn queue_save_hdr(&self, picture: HdrCaptured) {
        let config = self.config.screenshot();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let pictures = std::env::var("XDG_PICTURES_DIR").ok();
        let dir = screenshot_dir(config.path.as_deref(), pictures.as_deref(), home.as_deref());
        spawn_save_hdr(HdrSaveJob {
            half_rgba: picture.half_rgba,
            width: picture.width,
            height: picture.height,
            pass: picture.pass,
            corner_radius: picture.corner_radius,
            dir,
            wants_clipboard: config.copy_to_clipboard,
        });
    }

    /// Save a picture of the whole monitor under the pointer. A monitor in HDR mode gives an HDR
    /// picture, and an sRGB one if that cannot be made.
    pub fn screenshot_fullscreen(&mut self) -> Result<(), String> {
        let output = self.output_at_pointer().ok_or("there is no monitor")?;
        if self.hdr_capture(&output).is_some() {
            let include_cursor = self.config.screenshot().include_cursor;
            match self.capture_output_hdr(&output, include_cursor) {
                Ok(picture) => {
                    self.queue_save_hdr(picture);
                    return Ok(());
                }
                Err(why) => {
                    tracing::warn!("no HDR screenshot, taking an sRGB one instead: {why}");
                }
            }
        }
        let include_cursor = self.config.screenshot().include_cursor;
        let picture = self.capture_output(&output, include_cursor)?;
        self.queue_save(picture, false);
        Ok(())
    }

    /// Save a picture of `window`, or of the one the user works in.
    pub fn screenshot_window(&mut self, window: Option<Window>) -> Result<(), String> {
        let window = window
            .or_else(|| self.focused_window.clone())
            .or_else(|| {
                self.desk
                    .top_down()
                    .next()
                    .map(|entry| entry.window.clone())
            })
            .ok_or("there is no window to take a picture of")?;
        let monitor_is_hdr = self
            .window_monitor(&window)
            .is_some_and(|output| self.hdr_capture(&output).is_some());
        if monitor_is_hdr {
            match self.capture_window_hdr(&window) {
                Ok(picture) => {
                    self.queue_save_hdr(picture);
                    return Ok(());
                }
                Err(why) => {
                    tracing::warn!("no HDR screenshot, taking an sRGB one instead: {why}");
                }
            }
        }
        let picture = self.capture_window_as_shown(&window)?;
        self.queue_save(picture, true);
        Ok(())
    }

    /// Freeze the monitor under the pointer and let the user draw a rectangle on it.
    pub fn start_screenshot_area(&mut self) -> Result<(), String> {
        if self.screenshot.is_some() || self.resize.is_some() {
            return Ok(());
        }
        // Overview and selection never open together.
        if self.overview.is_some() {
            self.abort_overview();
        }
        let output = self.output_at_pointer().ok_or("there is no monitor")?;
        let rect = output_rect(&output);
        let scale = output.current_scale().fractional_scale();

        // Freeze first, so an open menu is in the picture, and no cursor.
        let picture = self.capture_output(&output, false)?;
        // A monitor in HDR mode is frozen a second time for the file, still before the popups go.
        let hdr = if self.hdr_capture(&output).is_some() {
            self.capture_output_hdr(&output, false)
                .map_err(|why| {
                    tracing::warn!("no HDR frame for the selection, it will be sRGB: {why}");
                })
                .ok()
        } else {
            None
        };
        // Then dismiss popups: with a grab they'd hold the pointer.
        self.dismiss_popups();

        let pointer = self.seat.get_pointer().ok_or("there is no pointer")?;
        if pointer.is_grabbed() {
            return Err("a move or resize has the pointer".to_string());
        }

        let buffer = MemoryRenderBuffer::from_slice(
            &picture.rgba,
            Fourcc::Abgr8888,
            (picture.width as i32, picture.height as i32),
            1,
            Transform::Normal,
            None,
        );
        let grab_serial = SERIAL_COUNTER.next_serial();
        self.screenshot = Some(ScreenshotUi {
            output,
            rect,
            scale,
            pixels: picture.rgba,
            hdr,
            width: picture.width,
            height: picture.height,
            buffer,
            selector: Selector::new(rect),
            grab_serial,
            ids: std::array::from_fn(|_| Id::new()),
        });

        // Tell the client under the pointer the pointer left, then take it.
        let at = pointer.current_location();
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: at,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );
        pointer.frame(self);
        let start_data = GrabStartData {
            focus: None,
            button: 0,
            location: at,
        };
        pointer.set_grab(
            self,
            ScreenshotGrab { start_data },
            grab_serial,
            Focus::Clear,
        );
        self.cursor
            .set_status(CursorImageStatus::Named(CursorIcon::Crosshair));
        // Nobody has the keyboard while the selection is open.
        self.update_keyboard_focus();
        Ok(())
    }

    /// Leave the area selection without saving. Safe when there is none.
    ///
    /// Must not be called from inside a method of `ScreenshotGrab` (the pointer is locked there).
    pub fn cancel_screenshot(&mut self) {
        let Some(ui) = self.screenshot.take() else {
            return;
        };
        if let Some(pointer) = self.seat.get_pointer() {
            if pointer.has_grab(ui.grab_serial) {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
            }
        }
        self.cursor.set_status(CursorImageStatus::default_named());
        // Keyboard focus is derived, it goes back where it belongs by itself.
        self.update_keyboard_focus();
        self.refresh_pointer_focus();
    }

    /// A key of the area selection (see `screenshot_key`).
    pub fn handle_screenshot_key(&mut self, key: ScreenshotKey) {
        match key {
            ScreenshotKey::Cancel => self.cancel_screenshot(),
            ScreenshotKey::Confirm => self.confirm_screenshot(),
        }
    }

    /// Save the selected part of the frozen picture and leave. No selection, nothing happens.
    fn confirm_screenshot(&mut self) {
        let Some(ui) = self.screenshot.as_ref() else {
            return;
        };
        let Some(selection) = ui.selector.rect() else {
            return;
        };
        let wanted = physical_rect(selection, (ui.rect.0, ui.rect.1), ui.scale);
        let cropped = crop_rgba(&ui.pixels, ui.width as i32, ui.height as i32, wanted);
        // Same rectangle out of the HDR frame, which has the size of the other one.
        let cropped_hdr = ui.hdr.as_ref().map(|frame| {
            let cut = crop_channels(
                &frame.half_rgba,
                frame.width as i32,
                frame.height as i32,
                wanted,
                4,
            );
            (cut, frame.pass)
        });
        self.cancel_screenshot();
        if let Some((cut, pass)) = cropped_hdr {
            match cut {
                Some((half_rgba, width, height)) => self.queue_save_hdr(HdrCaptured {
                    half_rgba,
                    width: width as u32,
                    height: height as u32,
                    pass,
                    corner_radius: None,
                }),
                None => report_failure("the selection is empty"),
            }
            return;
        }
        match cropped {
            Some((rgba, width, height)) => self.queue_save(
                Captured {
                    rgba,
                    width: width as u32,
                    height: height as u32,
                },
                false,
            ),
            None => report_failure("the selection is empty"),
        }
    }

    /// Mouse button while the area selection is open. Only the left one draws.
    pub fn screenshot_button(&mut self, button: u32, state: smithay::backend::input::ButtonState) {
        if button != BTN_LEFT {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let at = pointer.current_location();
        let Some(ui) = self.screenshot.as_mut() else {
            return;
        };
        match state {
            smithay::backend::input::ButtonState::Pressed => ui.selector.press((at.x, at.y)),
            smithay::backend::input::ButtonState::Released => ui.selector.release((at.x, at.y)),
        }
    }

    /// Pointer moved while the area selection is open.
    pub fn screenshot_motion(&mut self, at: Point<f64, Logical>) {
        if let Some(ui) = self.screenshot.as_mut() {
            ui.selector.motion((at.x, at.y));
        }
    }
}

/// Report that a screenshot did not work, in the log and as a notification.
pub fn report_failure(why: &str) {
    tracing::warn!("screenshot failed: {why}");
    notify("Screenshot failed", why);
}

/// The area selection as render elements, front to back: frame around the selection, dimmed
/// rest, frozen monitor. They stand in for everything but the cursor on the frozen monitor.
pub fn screenshot_elements(renderer: &mut GlesRenderer, ui: &ScreenshotUi) -> Vec<JffElement> {
    let mut out: Vec<JffElement> = Vec::new();
    let origin = (ui.rect.0, ui.rect.1);
    let full: Rect = (0, 0, ui.width as i32, ui.height as i32);
    // Selection in picture pixels, kept inside the picture.
    let selection = ui
        .selector
        .rect()
        .map(|rect| physical_rect(rect, origin, ui.scale))
        .and_then(|rect| clip(rect, full));

    let mut push = |id: &Id, (x, y, w, h): Rect, color: [f32; 4]| {
        if w > 0 && h > 0 {
            out.push(JffElement::Solid(SolidColorRenderElement::new(
                id.clone(),
                Rectangle::<i32, Physical>::new((x, y).into(), (w, h).into()),
                CommitCounter::default(),
                color,
                Kind::Unspecified,
            )));
        }
    };
    if let Some(selection) = selection {
        for (id, bar) in ui.ids[..4].iter().zip(frame_bars(selection, BORDER)) {
            push(id, bar, BORDER_COLOR);
        }
    }
    for (id, area) in ui.ids[4..].iter().zip(around(full, selection)) {
        push(id, area, DIM_COLOR);
    }

    let logical: Size<i32, Logical> = (ui.rect.2, ui.rect.3).into();
    match MemoryRenderBufferRenderElement::from_buffer(
        &mut *renderer,
        (0.0, 0.0),
        &ui.buffer,
        None,
        None,
        Some(logical),
        Kind::Unspecified,
    ) {
        Ok(element) => out.push(JffElement::Memory(element)),
        Err(err) => tracing::warn!("error importing the frozen picture: {err:?}"),
    }
    out
}

/// Owns the pointer while the area selection is open: nobody but the selection sees it.
pub struct ScreenshotGrab {
    start_data: GrabStartData<JffState>,
}

impl PointerGrab<JffState> for ScreenshotGrab {
    fn motion(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        _focus: Option<(<JffState as SeatHandler>::PointerFocus, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        data.screenshot_motion(event.location);
    }

    fn relative_motion(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        _focus: Option<(<JffState as SeatHandler>::PointerFocus, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, None, event);
    }

    // Buttons are handled in `input.rs` before they reach the pointer. Anything that still gets
    // here has no focus to go to.
    fn button(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
    }

    fn axis(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut JffState, handle: &mut PointerInnerHandle<'_, JffState>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }
    fn gesture_swipe_update(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }
    fn gesture_swipe_end(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }
    fn gesture_pinch_begin(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }
    fn gesture_pinch_update(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }
    fn gesture_pinch_end(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }
    fn gesture_hold_begin(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }
    fn gesture_hold_end(
        &mut self,
        data: &mut JffState,
        handle: &mut PointerInnerHandle<'_, JffState>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &GrabStartData<JffState> {
        &self.start_data
    }

    fn unset(&mut self, _data: &mut JffState) {}
}

/// How much to shrink a picture of `full` pixels to fit `max_w` by `max_h` (never enlarged).
fn thumbnail_shrink(full: Size<i32, Physical>, max_w: u32, max_h: u32) -> f64 {
    (f64::from(max_w) / f64::from(full.w))
        .min(f64::from(max_h) / f64::from(full.h))
        .min(1.0)
}
