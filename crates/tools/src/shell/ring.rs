//! Rolling in-memory window over recent PTY output.

use std::collections::VecDeque;

/// Capacity of the per-session ring buffer (1 MiB).
pub(crate) const RING_CAPACITY: usize = 1024 * 1024;

/// A bounded FIFO of bytes that always retains the most recent 1 MiB.
///
/// `total` counts every byte ever pushed, which lets callers take a cursor
/// before an operation and later fetch exactly the bytes written since then
/// (as long as fewer than [`RING_CAPACITY`] bytes arrived in the meantime).
pub(crate) struct RingBuffer {
    bytes: VecDeque<u8>,
    total: u64,
}

impl RingBuffer {
    pub(crate) fn new() -> Self {
        Self {
            bytes: VecDeque::with_capacity(RING_CAPACITY),
            total: 0,
        }
    }

    /// Appends `data`, evicting the oldest bytes once the ring is full.
    pub(crate) fn push(&mut self, data: &[u8]) {
        self.total = self.total.saturating_add(data.len() as u64);

        if data.len() >= RING_CAPACITY {
            self.bytes.clear();
            let start = data.len() - RING_CAPACITY;
            self.bytes.extend(data[start..].iter().copied());
            return;
        }

        let overflow = (self.bytes.len() + data.len()).saturating_sub(RING_CAPACITY);
        if overflow > 0 {
            self.bytes.drain(..overflow);
        }
        self.bytes.extend(data.iter().copied());
    }

    /// Total number of bytes ever pushed, including bytes already evicted.
    pub(crate) fn total_bytes(&self) -> u64 {
        self.total
    }

    /// Returns every retained byte written at or after absolute byte `cursor`.
    ///
    /// Returns `None` when `cursor` predates the retained window or lies in
    /// the future.
    pub(crate) fn read_since(&self, cursor: u64) -> Option<Vec<u8>> {
        let start = self.total.saturating_sub(self.bytes.len() as u64);
        if cursor < start || cursor > self.total {
            return None;
        }
        let skip = (cursor - start) as usize;
        Some(self.bytes.iter().skip(skip).copied().collect())
    }
}
