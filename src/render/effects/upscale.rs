//! FSR 1 and CAS for a window drawn at a render size and stretched to the monitor
//! (`scale-filter "fsr1"` and `"cas"`, see [`crate::primitives::view_scale`]).
//!
//! Both run on the frame after the window's picture is in it, as a framebuffer effect over the
//! picture's display rect (see `framebuffer_effect.rs`):
//!
//! - `Cas`: the picture is drawn with linear sampling, CAS sharpens it.
//! - `Fsr1`: the picture is drawn with nearest sampling, so every texel the window drew is a
//!   flat block of the capture. EASU reads the texels back from the middle of their blocks and
//!   makes the upscaled picture, RCAS sharpens that.
//!
//! The passes need the frame to be copied out (a blit), like the blur does.

use std::rc::Rc;

use anyhow::{ensure, Context as _};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{ffi, link_program, GlesError, GlesRenderer, GlesTexture};
use smithay::backend::renderer::{ContextId, Offscreen as _, Renderer as _, Texture as _};
use smithay::gpu_span_location;

use super::blur::{SavedGlState, QUAD};

/// What RCAS and CAS sharpen by when the rule does not say. RCAS is `exp2(-stops)`, AMD's
/// default is 0.2 stops, which is close to the sharpest. CAS takes 0 to 1.
const RCAS_STOPS: f32 = 0.2;
const CAS_SHARPNESS: f32 = 0.5;

/// Which upscaler the effect runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpscaleMode {
    Fsr1,
    Cas,
}

/// The captured part of a picture that reaches past the screen (`fill`): the whole picture's
/// size and where the capture starts in it, both in framebuffer pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UpscaleCrop {
    pub full: (f32, f32),
    pub offset: (f32, f32),
}

/// What the effect needs to know about the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UpscaleParams {
    pub mode: UpscaleMode,
    /// The size the window drew at, in texels.
    pub input: (f32, f32),
    /// 0 to 100, `None` for the default of the mode.
    pub sharpness: Option<u8>,
    /// Set by the framebuffer effect when the capture is only a part of the picture, which
    /// is what the screen's edge makes of a `fill` picture. `None` when it is all of it.
    pub crop: Option<UpscaleCrop>,
}

#[derive(Debug)]
struct Program {
    id: ffi::types::GLuint,
    tex: ffi::types::GLint,
    in_size: ffi::types::GLint,
    out_size: ffi::types::GLint,
    full_size: ffi::types::GLint,
    crop_off: ffi::types::GLint,
    texel: ffi::types::GLint,
    sharpness: ffi::types::GLint,
    vert: ffi::types::GLint,
}

#[derive(Debug)]
struct Programs {
    easu: Program,
    rcas: Program,
    cas: Program,
}

#[derive(Debug, Clone)]
struct UpscalePrograms(Rc<Programs>);

unsafe fn compile(gl: &ffi::Gles2, fragment: &str) -> Result<Program, GlesError> {
    crate::zone!("build shader");
    let id = unsafe { link_program(gl, include_str!("shaders/blur.vert"), fragment)? };
    let uniform = |name: &std::ffi::CStr| unsafe { gl.GetUniformLocation(id, name.as_ptr()) };
    Ok(Program {
        id,
        tex: uniform(c"tex"),
        in_size: uniform(c"in_size"),
        out_size: uniform(c"out_size"),
        full_size: uniform(c"full_size"),
        crop_off: uniform(c"crop_off"),
        texel: uniform(c"texel"),
        sharpness: uniform(c"sharpness"),
        vert: unsafe { gl.GetAttribLocation(id, c"vert".as_ptr()) },
    })
}

/// EGL-context user data: the programs, or `None` when the driver rejected them.
struct CachedPrograms(Option<UpscalePrograms>);

impl UpscalePrograms {
    fn get_or_compile(renderer: &mut GlesRenderer) -> Option<Self> {
        if let Some(cached) = renderer.egl_context().user_data().get::<CachedPrograms>() {
            return cached.0.clone();
        }
        let compiled = Self::compile(renderer)
            .map_err(|err| tracing::warn!("error compiling the upscale shaders: {err:#}"))
            .ok();
        let stored = compiled.clone();
        renderer
            .egl_context()
            .user_data()
            .insert_if_missing(|| CachedPrograms(stored));
        compiled
    }

    fn compile(renderer: &mut GlesRenderer) -> anyhow::Result<Self> {
        renderer
            .with_context(|gl| unsafe {
                let easu = compile(gl, include_str!("shaders/easu.frag"))
                    .context("error compiling the EASU shader")?;
                let rcas = compile(gl, include_str!("shaders/rcas.frag"))
                    .context("error compiling the RCAS shader")?;
                let cas = compile(gl, include_str!("shaders/cas.frag"))
                    .context("error compiling the CAS shader")?;
                Ok(Self(Rc::new(Programs { easu, rcas, cas })))
            })
            .context("error making the GL context current")?
    }
}

/// The passes and textures of one upscaled window. The textures stay between frames while the
/// size does.
#[derive(Debug)]
pub struct Upscaler {
    programs: UpscalePrograms,
    context_id: ContextId<GlesTexture>,
    /// The pass results, the last one is what is drawn.
    textures: Vec<GlesTexture>,
}

impl Upscaler {
    /// `None` when the shaders did not compile: the picture is left as it is.
    pub fn new(renderer: &mut GlesRenderer) -> Option<Self> {
        Some(Self {
            programs: UpscalePrograms::get_or_compile(renderer)?,
            context_id: renderer.context_id(),
            textures: Vec::new(),
        })
    }

    /// Run the passes of `params` over `source` (the picture of the window, copied out of the
    /// frame) and return the result, a texture of the same size.
    pub fn render(
        &mut self,
        renderer: &mut GlesRenderer,
        source: &GlesTexture,
        params: UpscaleParams,
    ) -> anyhow::Result<GlesTexture> {
        crate::zone!("upscale");
        ensure!(
            renderer.context_id() == self.context_id,
            "upscale used with a different renderer than the one that made it"
        );
        let size = source.size();
        let format = source.format().unwrap_or(Fourcc::Abgr8888);
        let count = match params.mode {
            UpscaleMode::Fsr1 => 2,
            UpscaleMode::Cas => 1,
        };
        // Last frame's result may still be held by a clone, which must not be drawn into.
        let stale = self.textures.len() != count
            || self.textures.iter_mut().any(|t| {
                t.size() != size || t.format() != Some(format) || !t.is_unique_reference()
            });
        if stale {
            self.textures.clear();
            for _ in 0..count {
                let texture: GlesTexture = renderer
                    .create_buffer(format, size)
                    .context("error creating an upscale texture")?;
                self.textures.push(texture);
            }
        }

        let programs = &self.programs.0;
        let textures = &self.textures;
        let input = [params.input.0.max(1.0), params.input.1.max(1.0)];
        let output = [size.w as f32, size.h as f32];
        let texel = [1.0 / output[0], 1.0 / output[1]];

        let gl_error = renderer.with_profiled_context(
            gpu_span_location!("Upscaler::render"),
            |gl| unsafe {
                while gl.GetError() != ffi::NO_ERROR {}
                let saved = SavedGlState::capture(gl);
                gl.Disable(ffi::BLEND);
                gl.Disable(ffi::SCISSOR_TEST);
                gl.ActiveTexture(ffi::TEXTURE0);

                let mut fbo = 0;
                gl.GenFramebuffers(1, &mut fbo);
                gl.BindFramebuffer(ffi::FRAMEBUFFER, fbo);

                match params.mode {
                    UpscaleMode::Fsr1 => {
                        pass(gl, &programs.easu, source, &textures[0], |gl, p| {
                            gl.Uniform2f(p.in_size, input[0], input[1]);
                            gl.Uniform2f(p.out_size, output[0], output[1]);
                            // The capture is all of the picture unless the screen cut it.
                            let (full, off) = params.crop.map_or((output, [0.0, 0.0]), |c| {
                                ([c.full.0, c.full.1], [c.offset.0, c.offset.1])
                            });
                            gl.Uniform2f(p.full_size, full[0], full[1]);
                            gl.Uniform2f(p.crop_off, off[0], off[1]);
                        });
                        // 100 is no stops (the sharpest), 0 is two, which is none.
                        let stops = params
                            .sharpness
                            .map_or(RCAS_STOPS, |p| (1.0 - f32::from(p) / 100.0) * 2.0);
                        let sharpness = (-stops).exp2();
                        pass(gl, &programs.rcas, &textures[0], &textures[1], |gl, p| {
                            gl.Uniform2f(p.texel, texel[0], texel[1]);
                            gl.Uniform1f(p.sharpness, sharpness);
                        });
                    }
                    UpscaleMode::Cas => {
                        pass(gl, &programs.cas, source, &textures[0], |gl, p| {
                            gl.Uniform2f(p.texel, texel[0], texel[1]);
                            gl.Uniform1f(
                                p.sharpness,
                                params
                                    .sharpness
                                    .map_or(CAS_SHARPNESS, |p| f32::from(p) / 100.0),
                            );
                        });
                    }
                }

                gl.DeleteFramebuffers(1, &fbo);
                let error = gl.GetError();
                saved.restore(gl);
                error
            },
        )?;
        ensure!(
            gl_error == ffi::NO_ERROR,
            "GL error 0x{gl_error:x} while upscaling"
        );
        Ok(self.textures[count - 1].clone())
    }
}

/// Draw `from` into `to` with `program`, covering all of `to`. `set` sets the uniforms that
/// are the program's own.
unsafe fn pass(
    gl: &ffi::Gles2,
    program: &Program,
    from: &GlesTexture,
    to: &GlesTexture,
    set: impl FnOnce(&ffi::Gles2, &Program),
) {
    let to_size = to.size();
    unsafe {
        gl.UseProgram(program.id);
        gl.Uniform1i(program.tex, 0);
        set(gl, program);

        gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
        gl.EnableVertexAttribArray(program.vert as u32);
        gl.VertexAttribPointer(
            program.vert as u32,
            2,
            ffi::FLOAT,
            ffi::FALSE,
            0,
            QUAD.as_ptr().cast(),
        );

        gl.Viewport(0, 0, to_size.w, to_size.h);
        gl.FramebufferTexture2D(
            ffi::FRAMEBUFFER,
            ffi::COLOR_ATTACHMENT0,
            ffi::TEXTURE_2D,
            to.tex_id(),
            0,
        );

        // Every read is at a texel's middle, so nearest gives the texel itself.
        gl.BindTexture(ffi::TEXTURE_2D, from.tex_id());
        gl.TexParameteri(
            ffi::TEXTURE_2D,
            ffi::TEXTURE_MIN_FILTER,
            ffi::NEAREST as i32,
        );
        gl.TexParameteri(
            ffi::TEXTURE_2D,
            ffi::TEXTURE_MAG_FILTER,
            ffi::NEAREST as i32,
        );
        gl.TexParameteri(
            ffi::TEXTURE_2D,
            ffi::TEXTURE_WRAP_S,
            ffi::CLAMP_TO_EDGE as i32,
        );
        gl.TexParameteri(
            ffi::TEXTURE_2D,
            ffi::TEXTURE_WRAP_T,
            ffi::CLAMP_TO_EDGE as i32,
        );

        gl.DrawArrays(ffi::TRIANGLE_STRIP, 0, 4);
        gl.DisableVertexAttribArray(program.vert as u32);
    }
}
