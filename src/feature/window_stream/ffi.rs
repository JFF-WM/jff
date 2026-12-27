//! Rust FFI wrapper around `encode.c` (`libavcodec`/`libavfilter`/`libswscale`).

#[cfg(have_ffmpeg)]
mod inner {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_void};
    use std::os::unix::io::RawFd;
    use std::slice;

    use super::super::VideoFormat;

    #[repr(C)]
    pub struct JffStreamEnc {
        _private: [u8; 0],
    }

    type JffPacketCb = unsafe extern "C" fn(*mut c_void, *const u8, usize, c_int, i64);

    extern "C" {
        fn jff_stream_enc_open_vaapi(
            device: *const c_char,
            video: c_int,
            hdr_peak: c_int,
            src_w: c_int,
            src_h: c_int,
            out_w: c_int,
            out_h: c_int,
            fourcc: u32,
            fps: c_int,
            bitrate_kbps: c_int,
            qp: c_int,
            err: *mut c_char,
            err_cap: usize,
        ) -> *mut JffStreamEnc;

        fn jff_stream_enc_push_dmabuf(
            e: *mut JffStreamEnc,
            fd: c_int,
            size: u64,
            nplanes: u32,
            offsets: *const u32,
            pitches: *const u32,
            fourcc: u32,
            modifier: u64,
            pts_us: i64,
            force_idr: c_int,
            cb: JffPacketCb,
            user: *mut c_void,
            err: *mut c_char,
            err_cap: usize,
        ) -> c_int;

        fn jff_stream_enc_open_x264(
            src_w: c_int,
            src_h: c_int,
            out_w: c_int,
            out_h: c_int,
            fps: c_int,
            bitrate_kbps: c_int,
            qp: c_int,
            err: *mut c_char,
            err_cap: usize,
        ) -> *mut JffStreamEnc;

        fn jff_stream_enc_push_rgba(
            e: *mut JffStreamEnc,
            rgba: *const u8,
            stride: c_int,
            pts_us: i64,
            force_idr: c_int,
            cb: JffPacketCb,
            user: *mut c_void,
            err: *mut c_char,
            err_cap: usize,
        ) -> c_int;

        fn jff_stream_enc_name(e: *const JffStreamEnc) -> *const c_char;

        fn jff_stream_enc_extradata(e: *const JffStreamEnc, data: *mut *const u8, len: *mut usize);

        fn jff_stream_enc_set_bitrate(
            e: *mut JffStreamEnc,
            bitrate_kbps: c_int,
            err: *mut c_char,
            err_cap: usize,
        ) -> c_int;

        fn jff_stream_enc_close(e: *mut JffStreamEnc);
    }

    pub struct Encoder {
        raw: *mut JffStreamEnc,
        is_vaapi: bool,
        codec_name: String,
        video: VideoFormat,
    }

    // SAFETY: `JffStreamEnc` is exclusively owned by a single `Encoder` instance and has no
    // thread-local state, moving it to the background encoder thread is safe.
    unsafe impl Send for Encoder {}

    impl Drop for Encoder {
        fn drop(&mut self) {
            // SAFETY: `self.raw` was created by `jff_stream_enc_open_*` and has not been freed.
            unsafe { jff_stream_enc_close(self.raw) };
        }
    }

    fn err_string(buf: &[u8]) -> String {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..len]).into_owned()
    }

    struct CallbackBox<'a> {
        cb: &'a mut dyn FnMut(&[u8], bool, i64),
    }

    unsafe extern "C" fn trampoline(
        user: *mut c_void,
        data: *const u8,
        len: usize,
        is_key: c_int,
        pts_us: i64,
    ) {
        // SAFETY: `user` points to a valid `CallbackBox` on the stack of `push_*`.
        let holder = unsafe { &mut *(user as *mut CallbackBox<'_>) };
        // SAFETY: `data` is valid for `len` bytes during this callback invocation.
        let slice = if len == 0 || data.is_null() {
            &[]
        } else {
            unsafe { slice::from_raw_parts(data, len) }
        };
        (holder.cb)(slice, is_key != 0, pts_us);
    }

    impl Encoder {
        /// `hdr_peak`: the pictures are PQ in BT.2020 up to that many cd/m², `None` for SDR.
        #[allow(clippy::too_many_arguments)]
        pub fn open_vaapi(
            device: &str,
            video: VideoFormat,
            hdr_peak: Option<u32>,
            src_w: i32,
            src_h: i32,
            out_w: i32,
            out_h: i32,
            fourcc: u32,
            fps: i32,
            bitrate_kbps: i32,
            qp: i32,
        ) -> Result<Self, String> {
            let c_dev =
                CString::new(device).map_err(|_| "invalid render device path".to_string())?;
            let mut err = [0u8; 512];
            // SAFETY: pointers are valid for the duration of the call.
            let raw = unsafe {
                jff_stream_enc_open_vaapi(
                    c_dev.as_ptr(),
                    video as c_int,
                    hdr_peak.map_or(0, |peak| peak as c_int),
                    src_w,
                    src_h,
                    out_w,
                    out_h,
                    fourcc,
                    fps,
                    bitrate_kbps,
                    qp,
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            };
            if raw.is_null() {
                return Err(err_string(&err));
            }
            // SAFETY: `raw` is non-null and initialized.
            let name_ptr = unsafe { jff_stream_enc_name(raw) };
            let codec_name = if name_ptr.is_null() {
                "h264_vaapi".to_string()
            } else {
                // SAFETY: `jff_stream_enc_name` returns a NUL-terminated static/owned buffer.
                unsafe { CStr::from_ptr(name_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            Ok(Self {
                raw,
                is_vaapi: true,
                codec_name,
                video,
            })
        }

        pub fn open_x264(
            src_w: i32,
            src_h: i32,
            out_w: i32,
            out_h: i32,
            fps: i32,
            bitrate_kbps: i32,
            qp: i32,
        ) -> Result<Self, String> {
            let mut err = [0u8; 512];
            // SAFETY: pointers are valid for the duration of the call.
            let raw = unsafe {
                jff_stream_enc_open_x264(
                    src_w,
                    src_h,
                    out_w,
                    out_h,
                    fps,
                    bitrate_kbps,
                    qp,
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            };
            if raw.is_null() {
                return Err(err_string(&err));
            }
            // SAFETY: `raw` is non-null and initialized.
            let name_ptr = unsafe { jff_stream_enc_name(raw) };
            let codec_name = if name_ptr.is_null() {
                "libx264".to_string()
            } else {
                // SAFETY: `jff_stream_enc_name` returns a NUL-terminated buffer.
                unsafe { CStr::from_ptr(name_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            Ok(Self {
                raw,
                is_vaapi: false,
                codec_name,
                video: VideoFormat::H264,
            })
        }

        pub fn is_vaapi(&self) -> bool {
            self.is_vaapi
        }

        /// Encode at another bitrate from the next frame on. On an error nothing changed.
        pub fn set_bitrate(&mut self, kbps: i32) -> Result<(), String> {
            let mut err = [0u8; 512];
            // SAFETY: `self.raw` is valid and `err` outlives the call.
            let r = unsafe {
                jff_stream_enc_set_bitrate(
                    self.raw,
                    kbps,
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            };
            if r < 0 {
                Err(err_string(&err))
            } else {
                Ok(())
            }
        }

        pub fn codec_name(&self) -> &str {
            &self.codec_name
        }

        pub fn video(&self) -> VideoFormat {
            self.video
        }

        pub fn extradata(&self) -> &[u8] {
            let mut ptr: *const u8 = std::ptr::null();
            let mut len: usize = 0;
            // SAFETY: `self.raw` is valid.
            unsafe { jff_stream_enc_extradata(self.raw, &mut ptr, &mut len) };
            if ptr.is_null() || len == 0 {
                &[]
            } else {
                // SAFETY: `ptr` belongs to `AVCodecContext::extradata` which lives as long as `self`.
                unsafe { slice::from_raw_parts(ptr, len) }
            }
        }

        #[allow(clippy::too_many_arguments)]
        pub fn push_dmabuf(
            &mut self,
            fd: RawFd,
            size: u64,
            nplanes: u32,
            offsets: &[u32; 4],
            pitches: &[u32; 4],
            fourcc: u32,
            modifier: u64,
            pts_us: i64,
            force_idr: bool,
            on_packet: &mut dyn FnMut(&[u8], bool, i64),
        ) -> Result<(), String> {
            let mut err = [0u8; 512];
            let mut holder = CallbackBox { cb: on_packet };
            // SAFETY: pointers and slices remain valid during this synchronous C call.
            let r = unsafe {
                jff_stream_enc_push_dmabuf(
                    self.raw,
                    fd,
                    size,
                    nplanes,
                    offsets.as_ptr(),
                    pitches.as_ptr(),
                    fourcc,
                    modifier,
                    pts_us,
                    c_int::from(force_idr),
                    trampoline,
                    (&mut holder as *mut CallbackBox<'_>).cast::<c_void>(),
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            };
            if r < 0 {
                Err(err_string(&err))
            } else {
                Ok(())
            }
        }

        pub fn push_rgba(
            &mut self,
            rgba: &[u8],
            stride: i32,
            pts_us: i64,
            force_idr: bool,
            on_packet: &mut dyn FnMut(&[u8], bool, i64),
        ) -> Result<(), String> {
            let mut err = [0u8; 512];
            let mut holder = CallbackBox { cb: on_packet };
            // SAFETY: `rgba` is valid for the duration of this synchronous C call.
            let r = unsafe {
                jff_stream_enc_push_rgba(
                    self.raw,
                    rgba.as_ptr(),
                    stride,
                    pts_us,
                    c_int::from(force_idr),
                    trampoline,
                    (&mut holder as *mut CallbackBox<'_>).cast::<c_void>(),
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            };
            if r < 0 {
                Err(err_string(&err))
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(not(have_ffmpeg))]
mod inner {
    use std::os::unix::io::RawFd;

    use super::super::VideoFormat;

    pub struct Encoder;

    impl Encoder {
        fn missing() -> String {
            "window-stream requires FFmpeg development headers (libavcodec, libavfilter, libavutil, libswscale) at build time".to_string()
        }

        #[allow(clippy::too_many_arguments)]
        pub fn open_vaapi(
            _device: &str,
            _video: VideoFormat,
            _hdr_peak: Option<u32>,
            _src_w: i32,
            _src_h: i32,
            _out_w: i32,
            _out_h: i32,
            _fourcc: u32,
            _fps: i32,
            _bitrate_kbps: i32,
            _qp: i32,
        ) -> Result<Self, String> {
            Err(Self::missing())
        }

        pub fn open_x264(
            _src_w: i32,
            _src_h: i32,
            _out_w: i32,
            _out_h: i32,
            _fps: i32,
            _bitrate_kbps: i32,
            _qp: i32,
        ) -> Result<Self, String> {
            Err(Self::missing())
        }

        pub fn is_vaapi(&self) -> bool {
            false
        }

        pub fn set_bitrate(&mut self, _kbps: i32) -> Result<(), String> {
            Err(Self::missing())
        }

        pub fn codec_name(&self) -> &str {
            ""
        }

        pub fn video(&self) -> VideoFormat {
            VideoFormat::H264
        }

        pub fn extradata(&self) -> &[u8] {
            &[]
        }

        #[allow(clippy::too_many_arguments)]
        pub fn push_dmabuf(
            &mut self,
            _fd: RawFd,
            _size: u64,
            _nplanes: u32,
            _offsets: &[u32; 4],
            _pitches: &[u32; 4],
            _fourcc: u32,
            _modifier: u64,
            _pts_us: i64,
            _force_idr: bool,
            _on_packet: &mut dyn FnMut(&[u8], bool, i64),
        ) -> Result<(), String> {
            Err(Self::missing())
        }

        pub fn push_rgba(
            &mut self,
            _rgba: &[u8],
            _stride: i32,
            _pts_us: i64,
            _force_idr: bool,
            _on_packet: &mut dyn FnMut(&[u8], bool, i64),
        ) -> Result<(), String> {
            Err(Self::missing())
        }
    }
}

pub use inner::Encoder;
