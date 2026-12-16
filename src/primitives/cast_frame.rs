//! The framing of `phone-cast`: splitting the phone's byte stream into access units, and the
//! little geometry that goes with showing them.
//!
//! Wire format of one frame, all big endian (the same 20 bytes `window-stream format=framed`
//! writes, `feature/window_stream/h264.rs`): `[u32 len][u32 flags][u16 w][u16 h][u64 pts_us]`
//! and then `len` bytes of one H.264 Annex-B access unit. Flag 1 is a keyframe, 2 the end of
//! the stream, flag 4 a chunk of sound (below), other bits are reserved and ignored.
//!
//! Sound travels in the same frames: flag 4, `len` bytes of raw PCM (48 kHz, signed 16 bit little
//! endian, stereo, so a multiple of 4 bytes, `MAX_AUDIO_LEN` at most). The width and height of
//! such a frame mean nothing and are ignored. Flag 2 (the end) wins over flag 4.
//!
//! Pure: no allocation beyond the frame being built, no clock, no I/O.

/// Bytes of a frame header.
pub const HEADER_LEN: usize = 20;
/// The most a frame may carry. A bigger `len` ends the cast.
pub const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;
/// Smallest and largest width or height of the picture.
pub const MIN_DIMENSION: u16 = 16;
pub const MAX_DIMENSION: u16 = 8192;

pub const FLAG_KEYFRAME: u32 = 1;
pub const FLAG_END: u32 = 2;
pub const FLAG_AUDIO: u32 = 4;

/// Bytes of one stereo sample pair of sound (two channels of 16 bits).
pub const AUDIO_FRAME_BYTES: usize = 4;
/// The most one chunk of sound may carry: 340 ms of 48 kHz stereo. A bigger `len` ends the cast.
pub const MAX_AUDIO_LEN: usize = 64 * 1024;

/// One access unit, as the phone sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastFrame {
    pub flags: u32,
    pub width: u16,
    pub height: u16,
    pub pts_us: u64,
    pub data: Vec<u8>,
}

impl CastFrame {
    pub fn is_key(&self) -> bool {
        self.flags & FLAG_KEYFRAME != 0
    }

    pub fn is_end(&self) -> bool {
        self.flags & FLAG_END != 0
    }

    /// A chunk of sound, not a picture. The end marker is never sound.
    pub fn is_audio(&self) -> bool {
        self.flags & FLAG_AUDIO != 0 && !self.is_end()
    }
}

/// Why the stream can't go on. The cast ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// `len` is zero (for a frame that is not the end marker), above `MAX_FRAME_LEN`, or for
    /// sound above `MAX_AUDIO_LEN` or not a whole number of sample pairs.
    BadLength(u32),
    /// Width or height outside `MIN_DIMENSION..=MAX_DIMENSION`.
    BadSize(u16, u16),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadLength(len) => write!(f, "bad frame length {len}"),
            Self::BadSize(w, h) => write!(f, "bad picture size {w}x{h}"),
        }
    }
}

/// Collects bytes as they arrive and hands out the frames that are complete.
#[derive(Default)]
pub struct FrameSplitter {
    buf: Vec<u8>,
}

impl FrameSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes held back, waiting for the rest of a frame.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Add `bytes`, the frames they complete come back in order. The header is checked as soon
    /// as its 20 bytes are there, so a lying `len` never makes this buffer more than one frame.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<CastFrame>, FrameError> {
        self.buf.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut at = 0;
        loop {
            let rest = &self.buf[at..];
            if rest.len() < HEADER_LEN {
                break;
            }
            let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
            let flags = u32::from_be_bytes([rest[4], rest[5], rest[6], rest[7]]);
            let width = u16::from_be_bytes([rest[8], rest[9]]);
            let height = u16::from_be_bytes([rest[10], rest[11]]);
            let mut pts = [0u8; 8];
            pts.copy_from_slice(&rest[12..20]);
            let pts_us = u64::from_be_bytes(pts);

            let end = flags & FLAG_END != 0;
            if flags & FLAG_AUDIO != 0 && !end {
                // Sound has no picture size, but its length is checked the same way.
                let n = len as usize;
                if n == 0 || n > MAX_AUDIO_LEN || n % AUDIO_FRAME_BYTES != 0 {
                    return Err(FrameError::BadLength(len));
                }
            } else {
                if len as usize > MAX_FRAME_LEN || (len == 0 && !end) {
                    return Err(FrameError::BadLength(len));
                }
                let sized = (MIN_DIMENSION..=MAX_DIMENSION).contains(&width)
                    && (MIN_DIMENSION..=MAX_DIMENSION).contains(&height);
                if !end && !sized {
                    return Err(FrameError::BadSize(width, height));
                }
            }
            let total = HEADER_LEN + len as usize;
            if rest.len() < total {
                break;
            }
            frames.push(CastFrame {
                flags,
                width,
                height,
                pts_us,
                data: rest[HEADER_LEN..total].to_vec(),
            });
            at += total;
        }
        self.buf.drain(..at);
        Ok(frames)
    }
}

/// Whether `data` (Annex-B) holds an SPS NAL unit (type 7), with a 3 or a 4 byte start code.
/// Stops at the first picture NAL: parameter sets come first, so a keyframe without one
/// there has none.
pub fn has_sps(data: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            match data[i + 3] & 0x1F {
                7 => return true,
                1 | 5 => return false,
                _ => {}
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

/// The largest rectangle of the aspect ratio of `src` that fits in `dst`, centred in it:
/// `(x, y, w, h)`. A zero size on either side gives an empty rectangle.
pub fn fit(src: (i32, i32), dst: (i32, i32)) -> (i32, i32, i32, i32) {
    let (sw, sh) = (i64::from(src.0), i64::from(src.1));
    let (dw, dh) = (i64::from(dst.0), i64::from(dst.1));
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
        return (0, 0, 0, 0);
    }
    // Compare sw/sh with dw/dh without dividing: sw*dh against dw*sh.
    let (w, h) = if sw * dh >= dw * sh {
        (dw, (dw * sh / sw).max(1))
    } else {
        ((dh * sw / sh).max(1), dh)
    };
    (
        ((dw - w) / 2) as i32,
        ((dh - h) / 2) as i32,
        w as i32,
        h as i32,
    )
}
