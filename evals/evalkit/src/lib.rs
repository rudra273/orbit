//! Shared pieces of Orbit's evaluations.
//!
//! - [`Rng`]: a seeded random source whose output never changes between versions, so a corpus
//!   generated from a seed today is byte-identical next year.
//! - [`stats`]: means with bootstrap intervals, and latency percentiles.

pub mod stats;

/// SplitMix64 (Steele, Lea and Flood, 2014). Small, fast and fully specified here, unlike a
/// library generator whose stream may change with an upgrade.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// An independent stream for a named part, so adding draws in one part leaves the others unchanged.
    pub fn fork(&self, label: &str) -> Self {
        let mut h = self.0 ^ 0x9e37_79b9_7f4a_7c15;
        for b in label.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        Self(h)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (n > 0).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    /// Uniform in `lo..=hi`.
    pub fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + self.below((hi - lo + 1) as usize) as u32
    }

    pub fn chance(&mut self, p: f64) -> bool {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64 <= p
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stream_is_fixed() {
        // Reference values for seed 1; a change here would silently change every corpus.
        let mut r = Rng::new(1);
        assert_eq!(
            [r.next_u64(), r.next_u64()],
            [0x910a_2dec_8902_5cc1, 0xbeeb_8da1_658e_ec67]
        );
    }

    #[test]
    fn forks_are_independent_and_repeatable() {
        let base = Rng::new(7);
        assert_eq!(base.fork("a").next_u64(), base.fork("a").next_u64());
        assert_ne!(base.fork("a").next_u64(), base.fork("b").next_u64());
    }
}
