//! Makes every keyframe start with what a decoder needs first, so it can begin at any of them:
//! SPS + PPS for H.264, VPS + SPS + PPS for H.265 (both Annex-B), the sequence header for AV1.
//! Also the 20-byte IPC packet header for framed streams.

use std::borrow::Cow;

use super::VideoFormat;

pub const NAL_IDR: u8 = 5;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;

/// IPC framed mode header size in bytes:
/// `[u32 BE len][u32 BE flags][u16 BE width][u16 BE height][u64 BE pts_us]`.
pub const IPC_HEADER_LEN: usize = 20;
pub const FLAG_KEYFRAME: u32 = 1 << 0;
pub const FLAG_EOS: u32 = 1 << 1;

/// Find the byte offset and start-code length (3 or 4) of the next Annex-B start code at or after
/// `from`.
fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    if data.len().saturating_sub(from) < 3 {
        return None;
    }
    let mut i = from;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                if i > from && data[i - 1] == 0 {
                    return Some((i - 1, 4));
                }
                return Some((i, 3));
            }
            if i + 3 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

/// Iterate over `(nal_type, nal_with_start_code)` slices in an H.264 Annex-B byte stream.
pub fn annexb_nals(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut nals = split_annexb(data);
    nals.iter_mut().for_each(|(first, _)| *first &= 0x1F);
    nals
}

/// The NAL units of an Annex-B byte stream with their first byte.
fn split_annexb(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    let Some((mut pos, mut sc_len)) = find_start_code(data, 0) else {
        return out;
    };
    loop {
        let body_start = pos + sc_len;
        let next = find_start_code(data, body_start);
        let end = next.map_or(data.len(), |(n_pos, _)| n_pos);
        if body_start < end {
            out.push((data[body_start], &data[pos..end]));
        }
        match next {
            Some((n_pos, n_sc)) => {
                pos = n_pos;
                sc_len = n_sc;
            }
            None => break,
        }
    }
    out
}

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;

/// `(type, whole unit)` of the OBUs in a low-overhead AV1 stream. Stops at anything malformed.
fn split_obus(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&head) = data.get(at) {
        let mut body = at + 1 + usize::from(head & 0x04 != 0);
        let mut len = data.len().saturating_sub(body);
        if head & 0x02 != 0 {
            len = 0;
            for shift in (0..).step_by(7).take(5) {
                let Some(&byte) = data.get(body) else {
                    return out;
                };
                body += 1;
                len |= usize::from(byte & 0x7F) << shift;
                if byte & 0x80 == 0 {
                    break;
                }
            }
        }
        let Some(unit) = data.get(at..body.saturating_add(len)) else {
            return out;
        };
        out.push((head >> 3 & 0x0F, unit));
        at = body + len;
    }
    out
}

/// Remembers the headers of a stream (Annex-B ones with a 4-byte start code), to put them before
/// a keyframe that came without.
#[derive(Default)]
pub struct HeaderCache {
    video: VideoFormat,
    /// By type, in the order they go out.
    headers: Vec<(u8, Vec<u8>)>,
}

impl HeaderCache {
    pub fn new(video: VideoFormat) -> Self {
        Self {
            video,
            headers: Vec::new(),
        }
    }

    /// The types of the units a decoder needs first, in order.
    fn needed(&self) -> &'static [u8] {
        match self.video {
            VideoFormat::H264 => &[NAL_SPS, NAL_PPS],
            VideoFormat::Hevc => &[32, 33, 34],
            VideoFormat::Av1 => &[OBU_SEQUENCE_HEADER],
        }
    }

    fn units<'a>(&self, data: &'a [u8]) -> Vec<(u8, &'a [u8])> {
        match self.video {
            VideoFormat::H264 => annexb_nals(data),
            VideoFormat::Hevc => {
                let mut nals = split_annexb(data);
                nals.iter_mut()
                    .for_each(|(first, _)| *first = *first >> 1 & 0x3F);
                nals
            }
            VideoFormat::Av1 => split_obus(data),
        }
    }

    fn keep(&mut self, kind: u8, unit: &[u8]) {
        let mut owned = Vec::with_capacity(1 + unit.len());
        if self.video != VideoFormat::Av1 && unit.starts_with(&[0, 0, 1]) {
            owned.push(0);
        }
        owned.extend_from_slice(unit);
        self.headers.retain(|(old, _)| *old != kind);
        self.headers.push((kind, owned));
        self.headers.sort_by_key(|(kind, _)| *kind);
    }

    /// Seed from codec `extradata` (Annex-B or AVCC `avcC`, for AV1 OBUs or `av1C`).
    pub fn seed_extradata(&mut self, extra: &[u8]) {
        let extra = match self.video {
            VideoFormat::Av1 if extra.first() == Some(&0x81) => extra.get(4..).unwrap_or_default(),
            _ => extra,
        };
        if !self.units(extra).is_empty() {
            self.ingest(extra);
            return;
        }
        // AVCC (`avcC`) starts with version == 1.
        if self.video != VideoFormat::H264 || extra.len() < 7 || extra[0] != 1 {
            return;
        }
        if let Some(rest) = self.keep_avcc(NAL_SPS, extra[5] & 0x1F, &extra[6..]) {
            if let Some((&count, rest)) = rest.split_first() {
                self.keep_avcc(NAL_PPS, count, rest);
            }
        }
    }

    /// Keep `count` units, each after its length in two bytes. Returns what follows them.
    fn keep_avcc<'a>(&mut self, kind: u8, count: u8, mut data: &'a [u8]) -> Option<&'a [u8]> {
        for _ in 0..count {
            let len = usize::from(u16::from_be_bytes([*data.first()?, *data.get(1)?]));
            self.keep(kind, &[&[0, 0, 0, 1], data.get(2..2 + len)?].concat());
            data = &data[2 + len..];
        }
        Some(data)
    }

    /// Remember the headers in `data`. Returns their types, and whether it holds a keyframe as far
    /// as its unit types tell.
    fn ingest(&mut self, data: &[u8]) -> (Vec<u8>, bool) {
        let mut seen = Vec::new();
        let mut key = false;
        for (kind, unit) in self.units(data) {
            if self.needed().contains(&kind) {
                self.keep(kind, unit);
                seen.push(kind);
            }
            key |= match self.video {
                VideoFormat::H264 => kind == NAL_IDR,
                VideoFormat::Hevc => (16..=21).contains(&kind),
                VideoFormat::Av1 => false,
            };
        }
        (seen, key)
    }

    /// The access unit as `(bytes, is_keyframe)`: a keyframe gets the headers it lacks.
    pub fn normalize<'a>(&mut self, data: &'a [u8], is_key_hint: bool) -> (Cow<'a, [u8]>, bool) {
        let (seen, has_key) = self.ingest(data);
        let is_key = is_key_hint || has_key;
        let complete = seen.len() >= self.needed().len();
        if !is_key || complete || self.headers.len() < self.needed().len() {
            return (Cow::Borrowed(data), is_key);
        }
        // a temporal delimiter stays the first of its unit
        let start = match self.units(data).first() {
            Some((OBU_TEMPORAL_DELIMITER, unit)) if self.video == VideoFormat::Av1 => unit.len(),
            _ => 0,
        };
        let mut out = data[..start].to_vec();
        for (kind, header) in &self.headers {
            if !seen.contains(kind) {
                out.extend_from_slice(header);
            }
        }
        out.extend_from_slice(&data[start..]);
        (Cow::Owned(out), true)
    }
}

/// A single encoded Access Unit ready for WebSocket or IPC delivery.
pub struct EncodedAu {
    pub data: Vec<u8>,
    pub is_key: bool,
    pub width: u16,
    pub height: u16,
    pub pts_us: u64,
}

/// Encode the 20-byte IPC binary frame header.
pub fn encode_ipc_header(
    payload_len: u32,
    flags: u32,
    width: u16,
    height: u16,
    pts_us: u64,
) -> [u8; IPC_HEADER_LEN] {
    let mut hdr = [0u8; IPC_HEADER_LEN];
    hdr[0..4].copy_from_slice(&payload_len.to_be_bytes());
    hdr[4..8].copy_from_slice(&flags.to_be_bytes());
    hdr[8..10].copy_from_slice(&width.to_be_bytes());
    hdr[10..12].copy_from_slice(&height.to_be_bytes());
    hdr[12..20].copy_from_slice(&pts_us.to_be_bytes());
    hdr
}
