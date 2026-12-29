//! How long the GPU works on a step, for `jff msg hwga` (`primitives/hwga.rs`). The GPU notes
//! the time before and after the step (`GL_EXT_disjoint_timer_query`), and the answers are read
//! by a later step, so nothing waits. While hwga is off nothing is sent to the GPU.

use std::cell::RefCell;
use std::collections::VecDeque;

use smithay::backend::renderer::gles::{ffi, GlesRenderer};

use crate::primitives::hwga::{is_on, Probe};

/// More than this unread: the driver does not answer, stop asking.
const MOST: usize = 512;

/// The whole frame of a monitor, as the GPU draws it.
static FRAME: Probe = Probe::new("gpu: frame");
pub static HDR: Probe = Probe::new("gpu: hdr scene");
pub static BLUR: Probe = Probe::new("gpu: blur");

#[derive(Default)]
struct Timers {
    /// Whether the driver has them, asked once.
    work: Option<bool>,
    free: Vec<u32>,
    waiting: VecDeque<(&'static Probe, u32, u32)>,
}

thread_local! {
    static TIMERS: RefCell<Timers> = RefCell::default();
}

/// A step that started. [`end`] takes it.
pub struct Started(u32);

/// The step starts here. `None` while hwga is off and when the driver has no timers. Only for
/// the renderer that draws the monitors: a query belongs to its GL context.
pub fn start(gl: &ffi::Gles2) -> Option<Started> {
    if !is_on() {
        return None;
    }
    TIMERS.with_borrow_mut(|timers| {
        if !*timers.work.get_or_insert_with(|| has_timers(gl)) {
            return None;
        }
        timers.read(gl);
        if timers.waiting.len() >= MOST {
            return None;
        }
        Some(Started(timers.stamp(gl)))
    })
}

/// [`start`] for a step of the renderer itself.
pub fn begin(renderer: &mut GlesRenderer) -> Option<Started> {
    if !is_on() {
        return None;
    }
    renderer.with_context(start).ok().flatten()
}

/// [`end`] for a step of the renderer itself.
pub fn finish(
    renderer: &mut GlesRenderer,
    started: Option<Started>,
    probe: Option<&'static Probe>,
) {
    if started.is_some() {
        let _ = renderer.with_context(|gl| end(gl, started, probe));
    }
}

/// [`finish`] for a whole frame, `drawn` when it went to the monitor. The frame was sent to the GPU
/// before this, so without the flush the end would wait for the next frame, and count the time
/// up to it.
pub fn finish_frame(renderer: &mut GlesRenderer, started: Option<Started>, drawn: bool) {
    if started.is_none() {
        return;
    }
    let _ = renderer.with_context(|gl| {
        end(gl, started, drawn.then_some(&FRAME));
        // SAFETY: the context of `gl` is current.
        unsafe { gl.Flush() };
    });
}

/// The step that `started` ends here. Counted for `probe`, or for nothing when nothing was drawn.
pub fn end(gl: &ffi::Gles2, started: Option<Started>, probe: Option<&'static Probe>) {
    let Some(Started(from)) = started else {
        return;
    };
    TIMERS.with_borrow_mut(|timers| match probe {
        Some(probe) => {
            let to = timers.stamp(gl);
            timers.waiting.push_back((probe, from, to));
        }
        None => timers.free.push(from),
    });
}

impl Timers {
    /// Have the GPU note the time when it gets here.
    fn stamp(&mut self, gl: &ffi::Gles2) -> u32 {
        let query = self.free.pop().unwrap_or_else(|| {
            let mut query = 0;
            // SAFETY: the context of `gl` is current, and one name is written.
            unsafe { gl.GenQueriesEXT(1, &mut query) };
            query
        });
        // SAFETY: `query` is a name of this context that no one reads any more.
        unsafe { gl.QueryCounterEXT(query, ffi::TIMESTAMP_EXT) };
        query
    }

    /// Count the steps the GPU is done with.
    fn read(&mut self, gl: &ffi::Gles2) {
        while let Some(&(probe, from, to)) = self.waiting.front() {
            let mut done = 0;
            let (mut start, mut end) = (0u64, 0u64);
            // SAFETY: both are queries of this context that were given a target.
            unsafe {
                gl.GetQueryObjectuivEXT(to, ffi::QUERY_RESULT_AVAILABLE_EXT, &mut done);
                if done == 0 {
                    return;
                }
                gl.GetQueryObjectui64vEXT(from, ffi::QUERY_RESULT_EXT, &mut start);
                gl.GetQueryObjectui64vEXT(to, ffi::QUERY_RESULT_EXT, &mut end);
            }
            self.waiting.pop_front();
            self.free.extend([from, to]);
            // Not in order when the GPU changed its clock in between.
            if end >= start && start != 0 {
                probe.record(end - start, 0);
            }
        }
    }
}

fn has_timers(gl: &ffi::Gles2) -> bool {
    // SAFETY: a string of the driver that lives as long as the context, or null.
    let extensions = unsafe {
        let text = gl.GetString(ffi::EXTENSIONS);
        if text.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(text.cast())
    };
    let has = extensions
        .to_string_lossy()
        .split(' ')
        .any(|name| name == "GL_EXT_disjoint_timer_query");
    if !has {
        tracing::info!("hwga: no GPU times, the driver has no GL_EXT_disjoint_timer_query");
    }
    has
}
