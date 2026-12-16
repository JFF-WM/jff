//! Tests for `jff_wm::primitives::cast_frame`.

use jff_wm::primitives::cast_frame::{
    FrameError, FrameSplitter, FLAG_AUDIO, FLAG_END, FLAG_KEYFRAME, HEADER_LEN, MAX_AUDIO_LEN,
};

fn frame(flags: u32, w: u16, h: u16, pts: u64, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER_LEN + data.len());
    v.extend_from_slice(&(data.len() as u32).to_be_bytes());
    v.extend_from_slice(&flags.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&pts.to_be_bytes());
    v.extend_from_slice(data);
    v
}

#[test]
fn a_video_frame_is_split_across_any_chunk_boundary() {
    let bytes = frame(FLAG_KEYFRAME, 1080, 1920, 42, &[0, 0, 1, 0x67, 1, 2, 3]);
    let mut s = FrameSplitter::new();
    let mut got = Vec::new();
    for b in &bytes {
        got.extend(s.push(&[*b]).unwrap());
    }
    assert_eq!(got.len(), 1);
    assert!(got[0].is_key());
    assert!(!got[0].is_audio());
    assert_eq!(
        (got[0].width, got[0].height, got[0].pts_us),
        (1080, 1920, 42)
    );
}

#[test]
fn a_video_frame_still_needs_a_sane_size() {
    let mut s = FrameSplitter::new();
    assert_eq!(
        s.push(&frame(0, 0, 0, 0, &[1, 2, 3])),
        Err(FrameError::BadSize(0, 0))
    );
}

#[test]
fn a_chunk_of_sound_needs_no_picture_size() {
    let pcm = vec![0u8; 3840];
    let mut s = FrameSplitter::new();
    let got = s.push(&frame(FLAG_AUDIO, 0, 0, 7, &pcm)).unwrap();
    assert_eq!(got.len(), 1);
    assert!(got[0].is_audio());
    assert!(!got[0].is_key());
    assert_eq!(got[0].data.len(), 3840);
}

#[test]
fn sound_and_pictures_interleave() {
    let mut bytes = frame(FLAG_AUDIO, 0, 0, 1, &[0; 8]);
    bytes.extend(frame(0, 640, 480, 2, &[9; 5]));
    bytes.extend(frame(FLAG_AUDIO, 0, 0, 3, &[0; 4]));
    let mut s = FrameSplitter::new();
    let got = s.push(&bytes).unwrap();
    let kinds: Vec<bool> = got.iter().map(|f| f.is_audio()).collect();
    assert_eq!(kinds, [true, false, true]);
}

#[test]
fn bad_sound_lengths_end_the_cast() {
    let mut s = FrameSplitter::new();
    // not a whole number of stereo sample pairs
    assert_eq!(
        s.push(&frame(FLAG_AUDIO, 0, 0, 0, &[0; 6])),
        Err(FrameError::BadLength(6))
    );
    let mut s = FrameSplitter::new();
    assert_eq!(
        s.push(&frame(FLAG_AUDIO, 0, 0, 0, &[])),
        Err(FrameError::BadLength(0))
    );
    let mut s = FrameSplitter::new();
    let len = MAX_AUDIO_LEN + 4;
    // only the header: the length is refused before the body arrives
    let header = &frame(FLAG_AUDIO, 0, 0, 0, &vec![0; len])[..HEADER_LEN];
    assert_eq!(s.push(header), Err(FrameError::BadLength(len as u32)));
}

#[test]
fn the_end_flag_wins_over_the_sound_flag() {
    let mut s = FrameSplitter::new();
    let got = s.push(&frame(FLAG_END | FLAG_AUDIO, 0, 0, 0, &[])).unwrap();
    assert_eq!(got.len(), 1);
    assert!(got[0].is_end());
    assert!(!got[0].is_audio());
}
