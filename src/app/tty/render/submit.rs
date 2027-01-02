//! Giving a frame to the output's compositor, and queueing it for the vblank.

use super::super::*;
use crate::render::hwga_gpu;

/// The blocking wait for the GPU was logged already: once per run is enough.
static FENCE_WAIT_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What came of submitting the frame.
#[derive(Default)]
pub(super) struct Submitted {
    /// The frame was queued for the next vblank.
    pub queued: bool,
    /// Whether the cursor went to the cursor plane in the frame just built, `None` when no
    /// frame was built.
    pub cursor_on_plane: Option<bool>,
    /// How long the CPU waited for the GPU to finish the frame, if it did.
    pub gpu_wait: Option<Duration>,
    /// Signalled when the GPU is done with the frame, for `late-render`.
    pub fence: Option<std::os::fd::OwnedFd>,
    /// The window did not reach the plane: draw the frame again through the HDR path.
    pub retry: bool,
}

/// How the frame is shown, as `frame_policy` decided.
pub(super) struct Show {
    pub flags: FrameFlags,
    pub presentation: PresentationMode,
    /// A window is on the primary plane (direct scanout, or tried on an HDR monitor).
    pub scanout: bool,
    /// The window on the plane is a scaled one: the plane has to scale it too.
    pub plane_scaled: bool,
    pub locked: bool,
    /// Whether `Submitted::fence` is wanted.
    pub fence: bool,
}

/// Render `elements` through the monitor's compositor and queue the frame. A window tried on
/// the primary plane that did not get there sets `retry`, and the caller draws the frame
/// again.
pub(super) fn submit_plain(
    renderer: &mut GlesRenderer,
    lit: &mut TtyOutput,
    session_lock: &mut crate::protocol::session_lock::SessionLock,
    desk: &Desk<Window>,
    elements: &[JffElement],
    hdr_states: Option<&RenderElementStates>,
    hdr_scanout_try: Option<Tried>,
    show: Show,
) -> Submitted {
    crate::zone!("submit_plain");
    let Show {
        flags: frame_flags,
        presentation,
        scanout,
        plane_scaled,
        locked,
        fence,
    } = show;
    let async_flip = matches!(presentation, PresentationMode::Async);
    let mut out = Submitted::default();
    let timer = hwga_gpu::begin(renderer);
    match lit.compositor.render_frame(
        &mut *renderer,
        elements,
        if locked || scanout {
            LOCKED_BACKGROUND
        } else {
            BACKGROUND
        },
        frame_flags,
        presentation,
    ) {
        Ok(res) => {
            out.cursor_on_plane = Some(res.cursor_element.is_some());
            // The window was tried on the plane and the compositor put it in a copy: that
            // copy is not PQ-encoded for the panel, so it is dropped and the frame is
            // drawn through the HDR path.
            let declined = hdr_scanout_try.is_some()
                && !matches!(res.primary_element, PrimaryPlaneElement::Element(_));
            let is_empty = res.is_empty || declined;
            if declined {
                out.retry = true;
                if let Some(key) = hdr_scanout_try {
                    if lit.hdr_scanout.declined != Some(key) {
                        lit.hdr_scanout.declined = Some(key);
                        tracing::info!(
                            "monitor {}: a PQ window is not scanned out while HDR: the buffer did not reach the primary plane",
                            lit.output.name()
                        );
                    }
                }
            }
            // debug log for direct scanout changes
            let on_plane = matches!(res.primary_element, PrimaryPlaneElement::Element(_));
            if on_plane != lit.scanning_out {
                lit.scanning_out = on_plane;
                tracing::debug!(
                    "monitor {}: primary plane now shows {} (fullscreen cover: {scanout})",
                    lit.output.name(),
                    if on_plane {
                        "the client's buffer (direct scanout)"
                    } else {
                        "the composited frame"
                    },
                );
            }
            // A scaled window was left to the primary plane (`scale-resolution`, `nested-x`)
            // and the compositor drew it itself: the plane did not take the scaling. Said once
            // per spell, so the log shows why the window costs more than a plain scanout.
            if plane_scaled && !on_plane {
                if !lit.plane_scale_declined {
                    lit.plane_scale_declined = true;
                    tracing::info!(
                        "monitor {}: a scaled fullscreen window is composited, the primary plane did not take its scaling (it stays on the shader path)",
                        lit.output.name()
                    );
                }
            } else if on_plane || !plane_scaled {
                lit.plane_scale_declined = false;
            }
            if fence && !is_empty {
                if let PrimaryPlaneElement::Swapchain(element) = &res.primary_element {
                    out.fence = element.sync.export();
                }
            }
            if !declined && res.needs_sync() {
                if let PrimaryPlaneElement::Swapchain(element) = res.primary_element {
                    // Smithay hands the GPU fence to the kernel (IN_FENCE_FD) when it can, so
                    // reaching this wait means the driver can't, and the loop stalls on the GPU.
                    if !FENCE_WAIT_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        tracing::info!(
                            "monitor {}: the driver cannot fence the frame, the event loop waits for the GPU (see gpu_wait in stats)",
                            lit.output.name()
                        );
                    }
                    let waited = std::time::Instant::now();
                    if let Err(err) = element.sync.wait() {
                        tracing::warn!("error waiting for frame completion: {err:?}");
                    }
                    out.gpu_wait = Some(waited.elapsed());
                }
            }
            // Nothing new to show while locked: the screen already is the lock.
            if is_empty && locked && !declined {
                session_lock.presented_locked(&lit.output);
            }
            if !is_empty {
                if let Some(dmabuf_feedback) = &lit.dmabuf_feedback {
                    send_surface_feedback(
                        desk,
                        &lit.output,
                        hdr_states.unwrap_or(&res.states),
                        Some(dmabuf_feedback),
                        scanout,
                    );
                }
                let feedback = crate::protocol::presentation::take_feedback(
                    desk,
                    &lit.output,
                    hdr_states.unwrap_or(&res.states),
                );
                match lit.compositor.queue_frame(feedback) {
                    Ok(()) => {
                        out.queued = true;
                        lit.refused.taken();
                        lit.async_flip = async_flip;
                        lit.locked_frame = locked;
                    }
                    Err(err) => {
                        lit.refused.refused();
                        tracing::warn!("error queueing frame: {err}");
                    }
                }
            }
        }
        Err(err) => {
            lit.refused.refused();
            tracing::warn!("error rendering frame: {err}");
        }
    }
    hwga_gpu::finish_frame(renderer, timer, out.queued);
    out
}
