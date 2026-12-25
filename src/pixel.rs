//! Perceptual signatures for pixel data.
//!
//! A frame is converted to floating point sample values (modality LUT already
//! applied by the decoder), windowed to its 1st..99th percentile, and
//! normalised to 0..1. That makes the signature independent of the stored bit
//! depth (8, 12 or 16 bit) and of a global linear intensity change.
//! The signature is a 64-bit difference hash (dHash) plus a 16x16 thumbnail
//! used to confirm candidate matches.

use std::cmp::Ordering;

/// Side length of the confirmation thumbnail.
pub const THUMB: usize = 16;

/// Maximum mean absolute difference (0..1 scale) between two thumbnails for a
/// candidate hash match to be confirmed.
pub const CONFIRM_MAX_MAD: f32 = 0.10;

/// Fingerprint of one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelSig {
    pub hash: u64,
    pub thumb: Vec<u8>,
}

/// Why a frame could not be turned into a signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigError {
    /// Dimensions are zero or do not match the number of samples.
    BadShape,
    /// Contains NaN or infinite values.
    NonFinite,
    /// No dynamic range: every sample is (nearly) the same value.
    Flat,
}

impl std::fmt::Display for SigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SigError::BadShape => f.write_str("pixel buffer does not match image dimensions"),
            SigError::NonFinite => f.write_str("pixel data contains non-finite values"),
            SigError::Flat => f.write_str("image has no contrast; not hashed"),
        }
    }
}

/// Hamming distance between two hashes.
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Mean absolute difference between two thumbnails on a 0..1 scale.
pub fn thumb_mad(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return f32::MAX;
    }
    let sum: u32 = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as u32).sum();
    sum as f32 / (a.len() as f32 * 255.0)
}

/// Cheap pixel-level confirmation of a hash match.
pub fn confirm(a: &PixelSig, b: &PixelSig) -> bool {
    thumb_mad(&a.thumb, &b.thumb) <= CONFIRM_MAX_MAD
}

/// Averages `src` (`w` x `h`) down (or up) to `tw` x `th` with a box filter.
fn area_resize(src: &[f32], w: usize, h: usize, tw: usize, th: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(tw * th);
    for ty in 0..th {
        let y0 = ty * h / th;
        let y1 = ((ty + 1) * h).div_ceil(th).max(y0 + 1).min(h);
        for tx in 0..tw {
            let x0 = tx * w / tw;
            let x1 = ((tx + 1) * w).div_ceil(tw).max(x0 + 1).min(w);
            let mut sum = 0.0f32;
            for y in y0..y1 {
                for v in &src[y * w + x0..y * w + x1] {
                    sum += v;
                }
            }
            out.push(sum / ((y1 - y0) * (x1 - x0)) as f32);
        }
    }
    out
}

/// Window to the 1st..99th percentile and scale to 0..1.
fn normalise(samples: &[f32]) -> Result<Vec<f32>, SigError> {
    let mut sorted: Vec<f32> = samples.to_vec();
    sorted.sort_unstable_by(f32::total_cmp);
    let last = sorted.len() - 1;
    let mut lo = sorted[last / 100];
    let mut hi = sorted[last - last / 100];
    if hi - lo <= f32::EPSILON * hi.abs().max(1.0) {
        // Mostly constant (e.g. black background): fall back to the full range.
        lo = sorted[0];
        hi = sorted[last];
    }
    let range = hi - lo;
    if range <= f32::EPSILON * hi.abs().max(1.0) {
        return Err(SigError::Flat);
    }
    Ok(samples
        .iter()
        .map(|v| ((v - lo) / range).clamp(0.0, 1.0))
        .collect())
}

/// Computes the signature of a single-channel frame of `w` x `h` samples.
pub fn signature(samples: &[f32], w: usize, h: usize) -> Result<PixelSig, SigError> {
    if w == 0 || h == 0 || w.checked_mul(h) != Some(samples.len()) {
        return Err(SigError::BadShape);
    }
    if samples.iter().any(|v| !v.is_finite()) {
        return Err(SigError::NonFinite);
    }
    let norm = normalise(samples)?;

    // dHash: 9 columns x 8 rows, one bit per horizontal neighbour pair.
    let grid = area_resize(&norm, w, h, 9, 8);
    let mut hash = 0u64;
    for row in 0..8 {
        for col in 0..8 {
            hash <<= 1;
            if grid[row * 9 + col].total_cmp(&grid[row * 9 + col + 1]) == Ordering::Greater {
                hash |= 1;
            }
        }
    }
    let thumb = area_resize(&norm, w, h, THUMB, THUMB)
        .into_iter()
        .map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
        .collect();
    Ok(PixelSig { hash, thumb })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic structured test image: a few gaussian-ish blobs.
    pub(crate) fn blobs(w: usize, h: usize, seed: u32) -> Vec<f32> {
        let mut s = seed.wrapping_mul(2654435761).wrapping_add(12345);
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s % 1000) as f32 / 1000.0
        };
        let blobs: Vec<(f32, f32, f32, f32)> = (0..6)
            .map(|_| (next(), next(), 0.05 + next() * 0.15, 0.5 + next()))
            .collect();
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                let v: f32 = blobs
                    .iter()
                    .map(|(cx, cy, r, a)| {
                        let d2 = (fx - cx).powi(2) + (fy - cy).powi(2);
                        a * (-d2 / (2.0 * r * r)).exp()
                    })
                    .sum();
                out.push(v);
            }
        }
        out
    }

    #[test]
    fn identical_images_have_identical_signatures() {
        let a = signature(&blobs(64, 64, 1), 64, 64).unwrap();
        let b = signature(&blobs(64, 64, 1), 64, 64).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn unrelated_images_are_far_apart() {
        let a = signature(&blobs(64, 64, 1), 64, 64).unwrap();
        let b = signature(&blobs(64, 64, 2), 64, 64).unwrap();
        assert!(hamming(a.hash, b.hash) > 8, "{}", hamming(a.hash, b.hash));
        assert!(!confirm(&a, &b));
    }

    #[test]
    fn resized_copy_stays_close() {
        let a = signature(&blobs(128, 128, 7), 128, 128).unwrap();
        let b = signature(&blobs(96, 96, 7), 96, 96).unwrap();
        assert!(hamming(a.hash, b.hash) <= 6, "{}", hamming(a.hash, b.hash));
        assert!(confirm(&a, &b));
    }

    #[test]
    fn invariant_to_bit_depth_scaling() {
        let base = blobs(64, 64, 3);
        let as8: Vec<f32> = base.iter().map(|v| (v * 100.0).round()).collect();
        let as12: Vec<f32> = base.iter().map(|v| (v * 1600.0).round()).collect();
        let as16: Vec<f32> = base
            .iter()
            .map(|v| (v * 25600.0).round() + 1000.0)
            .collect();
        let s8 = signature(&as8, 64, 64).unwrap();
        let s12 = signature(&as12, 64, 64).unwrap();
        let s16 = signature(&as16, 64, 64).unwrap();
        assert!(hamming(s8.hash, s12.hash) <= 3);
        assert!(hamming(s12.hash, s16.hash) <= 3);
    }

    #[test]
    fn flat_image_is_rejected() {
        assert_eq!(signature(&vec![5.0; 64], 8, 8), Err(SigError::Flat));
    }

    #[test]
    fn bad_shapes_are_rejected() {
        assert_eq!(signature(&[1.0; 10], 3, 3), Err(SigError::BadShape));
        assert_eq!(signature(&[], 0, 0), Err(SigError::BadShape));
    }

    #[test]
    fn non_finite_is_rejected() {
        let mut v = blobs(8, 8, 1);
        v[3] = f32::NAN;
        assert_eq!(signature(&v, 8, 8), Err(SigError::NonFinite));
    }

    #[test]
    fn tiny_images_do_not_panic() {
        let v = vec![0.0, 1.0, 2.0, 3.0];
        assert!(signature(&v, 2, 2).is_ok());
        assert!(signature(&[0.0, 1.0], 1, 2).is_ok());
    }

    #[test]
    fn hamming_basics() {
        assert_eq!(hamming(0, 0), 0);
        assert_eq!(hamming(0, u64::MAX), 64);
        assert_eq!(hamming(0b1010, 0b0110), 2);
    }

    #[test]
    fn thumb_mad_handles_mismatch() {
        assert_eq!(thumb_mad(&[0, 0], &[255, 255]), 1.0);
        assert_eq!(thumb_mad(&[0], &[0, 0]), f32::MAX);
    }
}
