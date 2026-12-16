//! The sound of a phone cast that waits for the player (`feature/phone_cast/audio.rs`).
//!
//! Chunks of PCM go in at the pace the phone sends them and come out at the pace the player
//! takes them. When the network stalls and then delivers everything at once, or the player
//! falls behind, the **oldest** sound is thrown away: late sound is worse than a gap.
//!
//! The player drains in real time, so a backlog that is merely cut to its limit would stay that
//! long for the rest of the cast, as a permanent delay behind the picture. Going over the limit
//! therefore cuts down to a third of it: one short glitch, and the sound is back in step.
//!
//! Pure: no threads, no clock, no I/O. The caller adds the locking.

use std::collections::VecDeque;

use crate::primitives::cast_frame::AUDIO_FRAME_BYTES;

/// Sample rate of the sound of a phone cast, in Hz.
pub const RATE: u32 = 48_000;
/// Most sound kept waiting, in milliseconds. Past this the backlog is cut to a third of it.
pub const MAX_BACKLOG_MS: usize = 60;
/// The same, in bytes.
pub const MAX_BACKLOG_BYTES: usize = RATE as usize * AUDIO_FRAME_BYTES * MAX_BACKLOG_MS / 1000;

/// Milliseconds of sound in `bytes`.
pub fn millis(bytes: usize) -> u64 {
    (bytes / AUDIO_FRAME_BYTES) as u64 * 1000 / u64::from(RATE)
}

/// Chunks waiting, oldest first, never more than `limit` bytes together.
pub struct Backlog {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    limit: usize,
    /// What an overflow cuts down to.
    target: usize,
}

impl Backlog {
    /// A backlog of at most `limit` bytes (rounded down to whole sample pairs, at least one).
    pub fn new(limit: usize) -> Self {
        let limit = (limit - limit % AUDIO_FRAME_BYTES).max(AUDIO_FRAME_BYTES);
        Self {
            chunks: VecDeque::new(),
            bytes: 0,
            limit,
            target: (limit / 3) - (limit / 3) % AUDIO_FRAME_BYTES,
        }
    }

    /// Bytes waiting.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Add `chunk` (a whole number of sample pairs). Returns how many bytes were thrown away.
    /// Over the limit, the oldest chunks go until a third of the limit is left (the newest
    /// chunk always stays), from a chunk that alone is bigger than the limit, its oldest part.
    pub fn push(&mut self, mut chunk: Vec<u8>) -> usize {
        let mut dropped = 0;
        if chunk.len() > self.limit {
            let cut = chunk.len() - self.limit;
            chunk.drain(..cut);
            dropped += cut;
        }
        self.bytes += chunk.len();
        self.chunks.push_back(chunk);
        if self.bytes > self.limit {
            while self.bytes > self.target && self.chunks.len() > 1 {
                let Some(old) = self.chunks.pop_front() else {
                    break;
                };
                self.bytes -= old.len();
                dropped += old.len();
            }
        }
        dropped
    }

    /// The oldest chunk.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        let chunk = self.chunks.pop_front()?;
        self.bytes -= chunk.len();
        Some(chunk)
    }
}
