//! Hamming-distance similarity search over 64-bit hashes.
//!
//! The index uses multi-index hashing: with threshold `t`, the 64 bits are cut
//! into `t + 1` chunks. Two hashes within distance `t` must agree exactly on at
//! least one chunk (pigeonhole), so only hashes sharing a chunk bucket are
//! compared. This avoids the all-pairs scan on the normal path.

use std::collections::HashMap;

use crate::pixel::hamming;

/// Largest supported threshold; beyond this the chunks are too narrow for the
/// buckets to be selective.
pub const MAX_THRESHOLD: u32 = 32;

/// Returns all index pairs `(i, j)` with `i < j` whose hashes differ in at most
/// `threshold` bits, sorted. Thresholds above [`MAX_THRESHOLD`] are clamped.
pub fn near_pairs(hashes: &[u64], threshold: u32) -> Vec<(usize, usize)> {
    let t = threshold.min(MAX_THRESHOLD);
    let buckets = build_buckets(hashes, t);
    let mut pairs = Vec::new();
    for members in buckets.values() {
        for (k, &i) in members.iter().enumerate() {
            for &j in &members[k + 1..] {
                if hamming(hashes[i], hashes[j]) <= t {
                    pairs.push((i.min(j), i.max(j)));
                }
            }
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

fn build_buckets(hashes: &[u64], t: u32) -> HashMap<(u32, u64), Vec<usize>> {
    let chunks = t + 1;
    let mut buckets: HashMap<(u32, u64), Vec<usize>> = HashMap::new();
    for (i, &h) in hashes.iter().enumerate() {
        for c in 0..chunks {
            buckets.entry((c, chunk(h, c, chunks))).or_default().push(i);
        }
    }
    buckets
}

/// Query-only variant search: `variants[i]` are extra hashes of item `i`
/// (for example of its rotated copies). Returns `(i, j, k)` for every item
/// `j != i` whose hash is within `threshold` of `variants[i][k]`, sorted. The
/// index holds only `hashes`, so its size does not grow with the variants.
pub fn near_variant_pairs(
    hashes: &[u64],
    variants: &[&[u64]],
    threshold: u32,
) -> Vec<(usize, usize, usize)> {
    let t = threshold.min(MAX_THRESHOLD);
    let chunks = t + 1;
    let buckets = build_buckets(hashes, t);
    let mut out = Vec::new();
    for (i, vs) in variants.iter().enumerate() {
        for (k, &q) in vs.iter().enumerate() {
            for c in 0..chunks {
                let Some(members) = buckets.get(&(c, chunk(q, c, chunks))) else {
                    continue;
                };
                for &j in members {
                    if j != i && hamming(q, hashes[j]) <= t {
                        out.push((i, j, k));
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Quadratic reference implementation, kept as a test oracle.
#[cfg(test)]
pub fn brute_force_pairs(hashes: &[u64], threshold: u32) -> Vec<(usize, usize)> {
    let t = threshold.min(MAX_THRESHOLD);
    let mut pairs = Vec::new();
    for i in 0..hashes.len() {
        for j in i + 1..hashes.len() {
            if hamming(hashes[i], hashes[j]) <= t {
                pairs.push((i, j));
            }
        }
    }
    pairs
}

/// Bits of `h` belonging to chunk `c` of `chunks` (chunk boundaries at `c*64/chunks`).
fn chunk(h: u64, c: u32, chunks: u32) -> u64 {
    let lo = c * 64 / chunks;
    let hi = (c + 1) * 64 / chunks;
    let width = hi - lo;
    let shifted = h >> lo;
    if width >= 64 {
        shifted
    } else {
        shifted & ((1u64 << width) - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn empty_and_single() {
        assert!(near_pairs(&[], 8).is_empty());
        assert!(near_pairs(&[42], 8).is_empty());
    }

    #[test]
    fn exact_duplicates_found_at_threshold_zero() {
        assert_eq!(near_pairs(&[5, 9, 5], 0), vec![(0, 2)]);
    }

    #[test]
    fn boundary_distance_equal_and_plus_one() {
        let base = 0u64;
        let at = (1u64 << 8) - 1; // distance 8
        let over = (1u64 << 9) - 1; // distance 9
        assert_eq!(near_pairs(&[base, at], 8), vec![(0, 1)]);
        assert!(near_pairs(&[base, over], 8).is_empty());
    }

    #[test]
    fn chunks_cover_all_bits_exactly_once() {
        for chunks in 1..=33u32 {
            let mut covered = 0u64;
            for c in 0..chunks {
                let lo = c * 64 / chunks;
                let hi = (c + 1) * 64 / chunks;
                for b in lo..hi {
                    assert_eq!(covered & (1 << b), 0);
                    covered |= 1 << b;
                }
            }
            assert_eq!(covered, u64::MAX, "chunks={chunks}");
        }
    }

    #[test]
    fn threshold_is_clamped() {
        // Distance 44 exceeds the clamped threshold of 32.
        assert!(near_pairs(&[0, u64::MAX >> 20], 1000).is_empty());
        assert_eq!(near_pairs(&[0, u64::MAX >> 32], 1000), vec![(0, 1)]);
    }

    #[test]
    fn variant_queries_find_other_items_only() {
        let hashes = [0b1111u64, 0, u64::MAX];
        // Item 1 queried with a variant equal to item 0's hash.
        let v: [&[u64]; 3] = [&[], &[0b1111], &[]];
        assert_eq!(near_variant_pairs(&hashes, &v, 0), vec![(1, 0, 0)]);
        // A variant equal to the item's own hash is not a self match.
        let own: [&[u64]; 3] = [&[0b1111], &[], &[]];
        assert!(near_variant_pairs(&hashes, &own, 0).is_empty());
    }

    proptest! {
        #[test]
        fn variant_search_matches_brute_force(
            hashes in proptest::collection::vec(any::<u64>(), 0..30),
            vs in proptest::collection::vec(proptest::collection::vec(any::<u64>(), 0..4), 0..30),
            t in 0u32..=16,
        ) {
            let n = hashes.len().min(vs.len());
            let hashes = &hashes[..n];
            let refs: Vec<&[u64]> = vs[..n].iter().map(|v| v.as_slice()).collect();
            let mut want = Vec::new();
            for (i, v) in refs.iter().enumerate() {
                for (k, &q) in v.iter().enumerate() {
                    for (j, &h) in hashes.iter().enumerate() {
                        if i != j && hamming(q, h) <= t {
                            want.push((i, j, k));
                        }
                    }
                }
            }
            want.sort_unstable();
            want.dedup();
            prop_assert_eq!(near_variant_pairs(hashes, &refs, t), want);
        }

        #[test]
        fn matches_brute_force_on_random_data(
            hashes in proptest::collection::vec(any::<u64>(), 0..60),
            t in 0u32..=32,
        ) {
            prop_assert_eq!(near_pairs(&hashes, t), brute_force_pairs(&hashes, t));
        }

        #[test]
        fn matches_brute_force_on_clustered_data(
            seeds in proptest::collection::vec(any::<u64>(), 1..6),
            flips in proptest::collection::vec((0usize..6, any::<u64>()), 0..50),
            t in 0u32..=16,
        ) {
            // Hashes derived from a few seeds with random sparse bit flips,
            // so that genuine near matches exist.
            let hashes: Vec<u64> = flips
                .iter()
                .map(|(s, mask)| seeds[s % seeds.len()] ^ (mask & mask.rotate_left(7) & mask.rotate_left(19)))
                .collect();
            prop_assert_eq!(near_pairs(&hashes, t), brute_force_pairs(&hashes, t));
        }
    }
}
