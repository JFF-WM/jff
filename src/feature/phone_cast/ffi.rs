//! Rust FFI wrapper around `decode.c` (`libavcodec` and `libswscale`, decoder side).
//!
//! Same pattern as `window_stream/ffi.rs`: with FFmpeg at build time (`cfg(have_ffmpeg)`) the
//! real thing, without it a stub whose `open` fails, so `phone-cast` answers with an error.

/// Where decoded pictures go. `acquire` hands out memory for one BGRA picture, `present` says
/// it is complete.
pub trait PictureSink {
    /// Memory of `stride * height` bytes for a `width` x `height` picture, and its row length
    /// in bytes. `None` drops the picture (no buffer is free).
    fn acquire(&mut self, width: i32, height: i32) -> Option<(*mut u8, usize)>;
    /// The picture of the last `acquire` is complete.
    fn present(&mut self, pts_us: i64);
}

#[cfg(have_ffmpeg)]
mod inner {
    use super::PictureSink;
    use std::ffi::CStr;
    use std::os::raw::{c_char, c_int, c_void};

    #[repr(C)]
    pub struct JffCastDec {
        _private: [u8; 0],
    }

    type AcquireCb = unsafe extern "C" fn(*mut c_void, c_int, c_int, *mut c_int) -> *mut u8;
    type PresentCb = unsafe extern "C" fn(*mut c_void, i64);

    extern "C" {
        fn jff_cast_dec_open(err: *mut c_char, cap: usize) -> *mut JffCastDec;
        fn jff_cast_dec_name(d: *const JffCastDec) -> *const c_char;
        fn jff_cast_dec_flush(d: *mut JffCastDec);
        fn jff_cast_dec_close(d: *mut JffCastDec);
        #[allow(clippy::too_many_arguments)]
        fn jff_cast_dec_push(
            d: *mut JffCastDec,
            data: *const u8,
            len: usize,
            pts_us: i64,
            acquire: AcquireCb,
            present: PresentCb,
            user: *mut c_void,
            err: *mut c_char,
            cap: usize,
        ) -> c_int;
    }

    pub struct Decoder {
        raw: *mut JffCastDec,
        name: String,
    }

    // SAFETY: the decoder is owned by one `Decoder` and has no thread-local state, so moving it
    // to the cast thread is fine.
    unsafe impl Send for Decoder {}

    impl Drop for Decoder {
        fn drop(&mut self) {
            // SAFETY: `raw` came from `jff_cast_dec_open` and is freed once, here.
            unsafe { jff_cast_dec_close(self.raw) };
        }
    }

    fn err_string(buf: &[u8]) -> String {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..len]).into_owned()
    }

    struct Holder<'a> {
        sink: &'a mut dyn PictureSink,
    }

    unsafe extern "C" fn acquire_tramp(
        user: *mut c_void,
        w: c_int,
        h: c_int,
        stride: *mut c_int,
    ) -> *mut u8 {
        // SAFETY: `user` is the `Holder` on the stack of `Decoder::push`, alive during the call.
        let holder = unsafe { &mut *(user as *mut Holder<'_>) };
        match holder.sink.acquire(w, h) {
            Some((ptr, row)) => {
                // SAFETY: `stride` is a valid pointer given by the C side.
                unsafe { *stride = row as c_int };
                ptr
            }
            None => std::ptr::null_mut(),
        }
    }

    unsafe extern "C" fn present_tramp(user: *mut c_void, pts_us: i64) {
        // SAFETY: same as `acquire_tramp`.
        let holder = unsafe { &mut *(user as *mut Holder<'_>) };
        holder.sink.present(pts_us);
    }

    impl Decoder {
        pub fn open() -> Result<Self, String> {
            let mut err = [0u8; 256];
            // SAFETY: the buffer is valid for the call.
            let raw = unsafe { jff_cast_dec_open(err.as_mut_ptr().cast::<c_char>(), err.len()) };
            if raw.is_null() {
                return Err(err_string(&err));
            }
            // SAFETY: `raw` is valid, the name is a NUL-terminated string inside it.
            let name = unsafe { CStr::from_ptr(jff_cast_dec_name(raw)) }
                .to_string_lossy()
                .into_owned();
            Ok(Self { raw, name })
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        /// Forget everything up to the next keyframe.
        pub fn flush(&mut self) {
            // SAFETY: `raw` is valid.
            unsafe { jff_cast_dec_flush(self.raw) };
        }

        /// Decode one access unit, the pictures go to `sink`. Returns how many came out.
        pub fn push(
            &mut self,
            data: &[u8],
            pts_us: i64,
            sink: &mut dyn PictureSink,
        ) -> Result<u32, String> {
            let mut err = [0u8; 256];
            let mut holder = Holder { sink };
            // SAFETY: all pointers stay valid during this synchronous call.
            let r = unsafe {
                jff_cast_dec_push(
                    self.raw,
                    data.as_ptr(),
                    data.len(),
                    pts_us,
                    acquire_tramp,
                    present_tramp,
                    (&mut holder as *mut Holder<'_>).cast::<c_void>(),
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            };
            if r < 0 {
                Err(err_string(&err))
            } else {
                Ok(r as u32)
            }
        }
    }
}

#[cfg(not(have_ffmpeg))]
mod inner {
    use super::PictureSink;

    pub struct Decoder;

    impl Decoder {
        pub fn open() -> Result<Self, String> {
            Err(
                "phone-cast needs FFmpeg: jff was built without libavcodec and libswscale"
                    .to_string(),
            )
        }

        pub fn name(&self) -> &str {
            ""
        }

        pub fn flush(&mut self) {}

        pub fn push(
            &mut self,
            _data: &[u8],
            _pts_us: i64,
            _sink: &mut dyn PictureSink,
        ) -> Result<u32, String> {
            Err("phone-cast needs FFmpeg".to_string())
        }
    }
}

pub use inner::Decoder;

/// Whether this build can decode at all, so `phone-cast` can refuse before it opens a window.
pub const AVAILABLE: bool = cfg!(have_ffmpeg);
