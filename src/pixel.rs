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
pub const CONFIRM_MAX_MAD: f32 = 0.05;

/// Fingerprint of one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelSig {
    pub hash: u64,
    pub thumb: Vec<u8>,
    /// With `--orientation-tolerant`: the dHash of this image after each of
    /// the 7 non-identity [`Orientation`]s, in [`Orientation::OTHERS`] order.
    /// Empty otherwise.
    pub variants: Vec<u64>,
}

/// The eight symmetries of a square (rotations by multiples of 90 degrees,
/// with and without mirroring) applied to an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Orientation {
    Identity,
    Rot90,
    Rot180,
    Rot270,
    FlipH,
    FlipV,
    Transpose,
    AntiTranspose,
}

impl Orientation {
    /// Every orientation except the identity.
    pub const OTHERS: [Orientation; 7] = [
        Orientation::Rot90,
        Orientation::Rot180,
        Orientation::Rot270,
        Orientation::FlipH,
        Orientation::FlipV,
        Orientation::Transpose,
        Orientation::AntiTranspose,
    ];

    /// Describes the relation between two images when one is this transform of
    /// the other. A transform and its inverse (90 and 270 degrees) share a
    /// label, because a pair of files has no inherent direction.
    pub fn label(self) -> &'static str {
        match self {
            Orientation::Identity => "unchanged",
            Orientation::Rot90 | Orientation::Rot270 => "rotated by 90 degrees",
            Orientation::Rot180 => "rotated by 180 degrees",
            Orientation::FlipH => "mirrored horizontally",
            Orientation::FlipV => "mirrored vertically",
            Orientation::Transpose => "transposed",
            Orientation::AntiTranspose => "anti-transposed",
        }
    }

    /// Applies the transform to a row-major `w` x `h` buffer and returns the
    /// result with its new width and height. `Rot90` is clockwise.
    pub fn apply<T: Copy>(self, src: &[T], w: usize, h: usize) -> (Vec<T>, usize, usize) {
        let (ow, oh) = match self {
            Orientation::Rot90
            | Orientation::Rot270
            | Orientation::Transpose
            | Orientation::AntiTranspose => (h, w),
            _ => (w, h),
        };
        let mut out = Vec::with_capacity(src.len());
        for y in 0..oh {
            for x in 0..ow {
                let (sx, sy) = match self {
                    Orientation::Identity => (x, y),
                    Orientation::Rot90 => (y, h - 1 - x),
                    Orientation::Rot180 => (w - 1 - x, h - 1 - y),
                    Orientation::Rot270 => (w - 1 - y, x),
                    Orientation::FlipH => (w - 1 - x, y),
                    Orientation::FlipV => (x, h - 1 - y),
                    Orientation::Transpose => (y, x),
                    Orientation::AntiTranspose => (w - 1 - y, h - 1 - x),
                };
                out.push(src[sy * w + sx]);
            }
        }
        (out, ow, oh)
    }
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

/// Confirms that `b` looks like `a` after applying `t`. The 16x16 thumbnail is
/// square, so transforming it is exact and needs no extra stored data.
pub fn confirm_oriented(a: &PixelSig, b: &PixelSig, t: Orientation) -> bool {
    let (moved, _, _) = t.apply(&a.thumb, THUMB, THUMB);
    thumb_mad(&moved, &b.thumb) <= CONFIRM_MAX_MAD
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

/// dHash: 9 columns x 8 rows, one bit per horizontal neighbour pair.
fn dhash(norm: &[f32], w: usize, h: usize) -> u64 {
    let grid = area_resize(norm, w, h, 9, 8);
    let mut hash = 0u64;
    for row in 0..8 {
        for col in 0..8 {
            hash <<= 1;
            if grid[row * 9 + col].total_cmp(&grid[row * 9 + col + 1]) == Ordering::Greater {
                hash |= 1;
            }
        }
    }
    hash
}

/// Computes the signature of a single-channel frame of `w` x `h` samples.
pub fn signature(samples: &[f32], w: usize, h: usize) -> Result<PixelSig, SigError> {
    signature_with(samples, w, h, false)
}

/// Like [`signature`]; with `orientation_tolerant` it also hashes the seven
/// rotated and mirrored versions of the image.
///
/// Design: a dihedral copy of an image has an unrelated dHash, and the dHash
/// is not equivariant (it compares horizontal neighbours only). Taking the
/// minimum hash over the 8 variants as a canonical form would be fragile,
/// because tiny noise changes which variant is the minimum. So the index
/// holds only the direct hash of every image (size and build time unchanged),
/// and each image additionally stores the hashes of its 7 variants, computed
/// from the actually transformed pixels, which are used as queries only.
/// If B is a transform of A, then the matching variant of B equals the hash of
/// A up to the usual copy noise. Cost: 56 more bytes per image and 7 extra
/// resize passes at scan time, which is why this is opt-in.
pub fn signature_with(
    samples: &[f32],
    w: usize,
    h: usize,
    orientation_tolerant: bool,
) -> Result<PixelSig, SigError> {
    if w == 0 || h == 0 || w.checked_mul(h) != Some(samples.len()) {
        return Err(SigError::BadShape);
    }
    if samples.iter().any(|v| !v.is_finite()) {
        return Err(SigError::NonFinite);
    }
    let norm = normalise(samples)?;
    let hash = dhash(&norm, w, h);
    let variants = if orientation_tolerant {
        Orientation::OTHERS
            .iter()
            .map(|t| {
                let (moved, mw, mh) = t.apply(&norm, w, h);
                dhash(&moved, mw, mh)
            })
            .collect()
    } else {
        Vec::new()
    };
    let thumb = area_resize(&norm, w, h, THUMB, THUMB)
        .into_iter()
        .map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
        .collect();
    Ok(PixelSig {
        hash,
        thumb,
        variants,
    })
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

    fn all_transforms(w: usize, h: usize, seed: u32) -> Vec<(Orientation, Vec<f32>, usize, usize)> {
        Orientation::OTHERS
            .iter()
            .map(|t| {
                let (v, tw, th) = t.apply(&blobs(w, h, seed), w, h);
                (*t, v, tw, th)
            })
            .collect()
    }

    #[test]
    fn transforms_are_correct_on_a_small_grid() {
        let src = [1, 2, 3, 4, 5, 6]; // 3 wide, 2 tall
        let r = |t: Orientation| t.apply(&src, 3, 2);
        assert_eq!(r(Orientation::Rot90), (vec![4, 1, 5, 2, 6, 3], 2, 3));
        assert_eq!(r(Orientation::Rot180), (vec![6, 5, 4, 3, 2, 1], 3, 2));
        assert_eq!(r(Orientation::Rot270), (vec![3, 6, 2, 5, 1, 4], 2, 3));
        assert_eq!(r(Orientation::FlipH), (vec![3, 2, 1, 6, 5, 4], 3, 2));
        assert_eq!(r(Orientation::FlipV), (vec![4, 5, 6, 1, 2, 3], 3, 2));
        assert_eq!(r(Orientation::Transpose), (vec![1, 4, 2, 5, 3, 6], 2, 3));
        assert_eq!(
            r(Orientation::AntiTranspose),
            (vec![6, 3, 5, 2, 4, 1], 2, 3)
        );
    }

    #[test]
    fn transformed_copies_match_only_through_variants() {
        for (w, h) in [(64, 64), (96, 64)] {
            let a = signature_with(&blobs(w, h, 5), w, h, true).unwrap();
            assert_eq!(a.variants.len(), 7);
            for (t, v, tw, th) in all_transforms(w, h, 5) {
                let b = signature_with(&v, tw, th, true).unwrap();
                // Some variant of the copy hashes (almost) like the original,
                // and the thumbnails agree under that transform.
                let hit = Orientation::OTHERS.iter().enumerate().any(|(k, u)| {
                    hamming(b.variants[k], a.hash) <= 4 && confirm_oriented(&b, &a, *u)
                });
                assert!(hit, "{t:?} {w}x{h}");
                // The copy is pixel-exact, so one variant reproduces the hash.
                assert!(b.variants.contains(&a.hash), "{t:?} {w}x{h}");
            }
        }
    }

    #[test]
    fn variants_are_empty_by_default_and_deterministic() {
        let a = signature(&blobs(64, 64, 1), 64, 64).unwrap();
        assert!(a.variants.is_empty());
        let x = signature_with(&blobs(64, 64, 1), 64, 64, true).unwrap();
        let y = signature_with(&blobs(64, 64, 1), 64, 64, true).unwrap();
        assert_eq!(x, y);
        assert_eq!(x.hash, a.hash);
        assert_eq!(x.thumb, a.thumb);
    }

    #[test]
    fn unrelated_images_do_not_match_under_any_transform() {
        let a = signature_with(&blobs(64, 64, 1), 64, 64, true).unwrap();
        let b = signature_with(&blobs(64, 64, 2), 64, 64, true).unwrap();
        for (k, u) in Orientation::OTHERS.iter().enumerate() {
            assert!(
                !(hamming(b.variants[k], a.hash) <= 4 && confirm_oriented(&b, &a, *u)),
                "{u:?}"
            );
        }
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
