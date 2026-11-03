//! Splitting `[0, size)` into segments. Pure logic, no I/O.

use serde::{Deserialize, Serialize};

/// A half-open byte range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end: u64) -> Self {
        debug_assert!(start <= end);
        Self { start, end }
    }

    pub fn len(&self) -> u64 {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

/// Splits `[0, size)` into at most `max_segments` contiguous segments.
///
/// Every segment is at least `min_size` bytes, except when the whole file is
/// smaller than that, in which case there is exactly one segment. Lengths
/// differ by at most one byte. A zero-size file yields no segments.
pub fn plan(size: u64, max_segments: usize, min_size: u64) -> Vec<ByteRange> {
    if size == 0 {
        return Vec::new();
    }
    let min_size = min_size.max(1);
    let by_size = (size / min_size).max(1);
    let n = (max_segments.max(1) as u64).min(by_size);
    let base = size / n;
    let extra = size % n;
    let mut out = Vec::with_capacity(n as usize);
    let mut start = 0;
    for i in 0..n {
        let len = base + u64::from(i < extra);
        out.push(ByteRange::new(start, start + len));
        start += len;
    }
    debug_assert_eq!(start, size);
    out
}

/// Splits `[0, size)` into fixed-size chunks, front to back. Used for
/// sequential mode, where workers always take the lowest unfinished chunk.
pub fn plan_fixed(size: u64, chunk: u64) -> Vec<ByteRange> {
    let chunk = chunk.max(1);
    let mut out = Vec::new();
    let mut start = 0;
    while start < size {
        let end = start.saturating_add(chunk).min(size);
        out.push(ByteRange::new(start, end));
        start = end;
    }
    out
}

/// Splits the remaining part of a segment in half for work stealing.
///
/// Returns `(kept, stolen)`, or `None` when either half would be smaller than
/// `min_size`.
pub fn split(remaining: ByteRange, min_size: u64) -> Option<(ByteRange, ByteRange)> {
    let min_size = min_size.max(1);
    if remaining.len() < min_size.saturating_mul(2) {
        return None;
    }
    let mid = remaining.start + remaining.len() / 2;
    Some((
        ByteRange::new(remaining.start, mid),
        ByteRange::new(mid, remaining.end),
    ))
}

/// Checks that `segments` cover `[0, size)` exactly with no gaps or overlaps.
pub fn covers_exactly(segments: &[ByteRange], size: u64) -> bool {
    let mut sorted: Vec<_> = segments.to_vec();
    sorted.sort_by_key(|r| r.start);
    let mut pos = 0;
    for r in sorted {
        if r.start != pos || r.end <= r.start {
            return false;
        }
        pos = r.end;
    }
    pos == size
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn small_files_use_one_segment() {
        assert_eq!(plan(10, 4, 1 << 20), vec![ByteRange::new(0, 10)]);
        assert!(plan(0, 4, 1 << 20).is_empty());
    }

    #[test]
    fn four_segments_for_big_files() {
        let p = plan(100 << 20, 4, 1 << 20);
        assert_eq!(p.len(), 4);
        assert!(covers_exactly(&p, 100 << 20));
    }

    #[test]
    fn split_respects_minimum() {
        assert_eq!(split(ByteRange::new(0, 3), 2), None);
        assert_eq!(
            split(ByteRange::new(10, 20), 5),
            Some((ByteRange::new(10, 15), ByteRange::new(15, 20)))
        );
    }

    proptest! {
        #[test]
        fn plan_covers_exactly_and_respects_min(
            size in 0u64..(1u64 << 40),
            max_segments in 0usize..64,
            min_size in 0u64..(1u64 << 24),
        ) {
            let p = plan(size, max_segments, min_size);
            prop_assert!(covers_exactly(&p, size));
            prop_assert!(p.len() <= max_segments.max(1));
            if size == 0 {
                prop_assert!(p.is_empty());
            } else if p.len() > 1 {
                for r in &p {
                    prop_assert!(r.len() >= min_size);
                }
            }
            // Contiguous in order, so no overlaps.
            for w in p.windows(2) {
                prop_assert_eq!(w[0].end, w[1].start);
            }
            if let (Some(lo), Some(hi)) = (p.iter().map(|r| r.len()).min(), p.iter().map(|r| r.len()).max()) {
                prop_assert!(hi - lo <= 1);
            }
        }

        #[test]
        fn plan_fixed_covers_exactly(size in 0u64..(1u64 << 32), chunk in 0u64..(1u64 << 22)) {
            let p = plan_fixed(size, chunk);
            prop_assert!(covers_exactly(&p, size));
            for r in &p[..p.len().saturating_sub(1)] {
                prop_assert_eq!(r.len(), chunk.max(1));
            }
        }

        #[test]
        fn repeated_splits_keep_coverage(
            size in 1u64..(1u64 << 32),
            min_size in 1u64..(1u64 << 20),
            picks in proptest::collection::vec(any::<prop::sample::Index>(), 0..64),
        ) {
            let mut segs = plan(size, 4, min_size);
            for pick in picks {
                let i = pick.index(segs.len());
                if let Some((a, b)) = split(segs[i], min_size) {
                    prop_assert!(a.len() >= min_size && b.len() >= min_size);
                    segs[i] = a;
                    segs.push(b);
                }
            }
            prop_assert!(covers_exactly(&segs, size));
        }
    }
}
