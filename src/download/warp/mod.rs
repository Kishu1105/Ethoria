//! Test-only Warp protocol and lease model. No transport, file or database I/O.
mod plan;
mod probe;
mod tests;

const MAX_LENGTH: u64 = i64::MAX as u64;
const MIN_WARP: u64 = 32 * 1024 * 1024;

/// The exclusive end must also fit in a Windows/SQLite signed file length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: u64,
    end: u64,
}

impl Span {
    fn new(start: u64, end: u64) -> Option<Self> {
        (start < end && end <= MAX_LENGTH).then_some(Self { start, end })
    }

    fn from_len(start: u64, len: u64) -> Option<Self> {
        Self::new(start, start.checked_add(len)?)
    }

    fn len(self) -> u64 {
        self.end - self.start
    }
}
