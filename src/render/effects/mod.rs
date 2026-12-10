//! Everything jff draws on top of plain surfaces, one module per effect. Most are opt-in and
//! cost nothing while their setting is off.
//!
//! * `blur`: the dual Kawase blur (texture chain + two small GL programs).
//! * `framebuffer_effect`: a render element that copies the pixels already drawn behind it,
//!   blurs them, and paints them back.
//! * `background_effect`: per-surface state that decides where the element goes.
//! * `border`: a rounded outline around windows (the `border` block), with a colour fade when
//!   focus moves. Also opt-in.
//! * `frame_scale`: the scale of the output a frame is built for, read by what is sized in frame
//!   pixels (corner radius, border width).
//! * `magnifier`: the screen zoom - the monitor's frame is composited into a texture and the part
//!   around the pointer is drawn enlarged over all of it. Nothing runs while the screen is not
//!   zoomed.
//! * `rounded`: rounded window corners (`radius` setting) - a texture shader masking the
//!   window's surface. Also opt-in: nothing runs with `radius 0`.
//!
//! * `ripple`: the ripples at the top-left corner of a monitor when the overview opens, like
//!   GNOME Shell's hot corner.
//! * `yuv`: which surfaces need their YUV colors fixed (`color-representation { yuv }`), applied
//!   by the same shader as `rounded`.
//! * `pixel_alpha`: which surfaces declared straight or optical alpha, converted by the same
//!   shader.
//! * `gamut`: which surfaces need their colors converted to the monitor's (wp-color-management):
//!   those a client tagged with other colors, and with `color-management { convert-srgb }` plain
//!   sRGB ones too, converted by the same shader. Nothing runs for a surface that needs nothing,
//!   or when `color-management` is off.
//!
//! * `hdr`: an output with `hdr` in its `output` block is composited in a linear fp16 texture
//!   (BT.2020, 1.0 at `sdr-white`), every surface converted into it by the same shader, and a final
//!   pass maps it to the monitor's peak (the EDID's or `hdr-peak`) and codes it as PQ. When a
//!   visible PQ surface states how bright its content gets (`max_cll`, else its mastering
//!   luminance), the pass is fitted to that peak instead of the configured tone curve, and a
//!   change of that peak repaints the whole output (`HdrFrame::render`). Blur,
//!   rounded corners, borders and the overview thumbnails are drawn into that texture like on any
//!   output, with their colors and the blurred copy in the working space. Outputs without `hdr`
//!   never touch it.
//!
//! Blur itself is opt-in: nothing runs unless the config has a `blur { … }` block - the
//! renderer hands these functions `None` otherwise (see `render_for_surface`).
//!
//! * `surface_alpha`: the opacity a client set with wp_alpha_modifier_v1. Blur and border fade
//!   with it, and a faded window is never scanned out directly.
//!
//! Needs Smithay's framebuffer-effect support (`RenderElement::capture_framebuffer`).

pub mod background_effect;
pub mod blur;
pub mod border;
pub mod frame_scale;
pub mod framebuffer_effect;
pub mod gamut;
pub mod hdr;
pub mod magnifier;
pub mod pixel_alpha;
pub mod ripple;
pub mod rounded;
pub mod surface_alpha;
pub mod upscale;
pub mod yuv;
