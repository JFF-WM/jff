//! H.264 Annex-B Access Unit helpers: ensures every keyframe starts with SPS + PPS + IDR so
//! `MediaCodec` (`video/avc`) can decode immediately from the first keyframe, and encodes the
//! 20-byte IPC packet header for framed streams.

use std::borrow::Cow;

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

/// Iterate over `(nal_type, nal_with_start_code)` slices in an Annex-B byte stream.
pub fn annexb_nals(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    let Some((mut pos, mut sc_len)) = find_start_code(data, 0) else {
        return out;
    };
    loop {
        let body_start = pos + sc_len;
        let next = find_start_code(data, body_start);
        let end = next.map_or(data.len(), |(n_pos, _)| n_pos);
        if body_start < end {
            let nal_type = data[body_start] & 0x1F;
            out.push((nal_type, &data[pos..end]));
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

/// Caches SPS and PPS NAL units (with 4-byte Annex-B start codes) so every keyframe Access Unit is
/// guaranteed to carry SPS + PPS + IDR.
#[derive(Default)]
pub struct HeaderCache {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl HeaderCache {
    /// Seed from codec `extradata` (Annex-B or AVCC `avcC`).
    pub fn seed_extradata(&mut self, extra: &[u8]) {
        if extra.is_empty() {
            return;
        }
        if !annexb_nals(extra).is_empty() {
            self.ingest_annexb(extra);
            return;
        }
        // AVCC (`avcC`) starts with version == 1.
        if extra.len() >= 7 && extra[0] == 1 {
            let num_sps = (extra[5] & 0x1F) as usize;
            let mut cursor = 6usize;
            for _ in 0..num_sps {
                if cursor + 2 > extra.len() {
                    return;
                }
                let len = u16::from_be_bytes([extra[cursor], extra[cursor + 1]]) as usize;
                cursor += 2;
                if cursor + len > extra.len() {
                    return;
                }
                let mut nal = Vec::with_capacity(4 + len);
                nal.extend_from_slice(&[0, 0, 0, 1]);
                nal.extend_from_slice(&extra[cursor..cursor + len]);
                self.sps = Some(nal);
                cursor += len;
            }
            if cursor >= extra.len() {
                return;
            }
            let num_pps = extra[cursor] as usize;
            cursor += 1;
            for _ in 0..num_pps {
                if cursor + 2 > extra.len() {
                    return;
                }
                let len = u16::from_be_bytes([extra[cursor], extra[cursor + 1]]) as usize;
                cursor += 2;
                if cursor + len > extra.len() {
                    return;
                }
                let mut nal = Vec::with_capacity(4 + len);
                nal.extend_from_slice(&[0, 0, 0, 1]);
                nal.extend_from_slice(&extra[cursor..cursor + len]);
                self.pps = Some(nal);
                cursor += len;
            }
        }
    }

    fn ingest_annexb(&mut self, data: &[u8]) -> (bool, bool, bool) {
        let mut has_sps = false;
        let mut has_pps = false;
        let mut has_idr = false;
        for (nal_type, slice) in annexb_nals(data) {
            match nal_type {
                NAL_SPS => {
                    has_sps = true;
                    let mut owned = Vec::with_capacity(4 + slice.len());
                    if slice.starts_with(&[0, 0, 0, 1]) {
                        owned.extend_from_slice(slice);
                    } else if slice.starts_with(&[0, 0, 1]) {
                        owned.push(0);
                        owned.extend_from_slice(slice);
                    } else {
                        owned.extend_from_slice(&[0, 0, 0, 1]);
                        owned.extend_from_slice(slice);
                    }
                    self.sps = Some(owned);
                }
                NAL_PPS => {
                    has_pps = true;
                    let mut owned = Vec::with_capacity(4 + slice.len());
                    if slice.starts_with(&[0, 0, 0, 1]) {
                        owned.extend_from_slice(slice);
                    } else if slice.starts_with(&[0, 0, 1]) {
                        owned.push(0);
                        owned.extend_from_slice(slice);
                    } else {
                        owned.extend_from_slice(&[0, 0, 0, 1]);
                        owned.extend_from_slice(slice);
                    }
                    self.pps = Some(owned);
                }
                NAL_IDR => has_idr = true,
                _ => {}
            }
        }
        (has_sps, has_pps, has_idr)
    }

    /// Normalize an Annex-B Access Unit, returning `(bytes, is_keyframe)` and ensuring keyframes
    /// start with SPS + PPS when cached.
    pub fn normalize<'a>(&mut self, data: &'a [u8], is_key_hint: bool) -> (Cow<'a, [u8]>, bool) {
        let (has_sps, has_pps, has_idr) = self.ingest_annexb(data);
        let is_key = is_key_hint || has_idr;
        if is_key && (!has_sps || !has_pps) {
            if let (Some(sps), Some(pps)) = (&self.sps, &self.pps) {
                let mut out = Vec::with_capacity(sps.len() + pps.len() + data.len());
                if !has_sps {
                    out.extend_from_slice(sps);
                }
                if !has_pps {
                    out.extend_from_slice(pps);
                }
                out.extend_from_slice(data);
                return (Cow::Owned(out), true);
            }
        }
        (Cow::Borrowed(data), is_key)
    }
}

/// A single encoded H.264 Annex-B Access Unit ready for WebSocket or IPC delivery.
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
