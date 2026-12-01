//! Audio Scale Conversion between Normalized Float and Internal 16-bit Scale.
//!
//! Public API I/O operates on normalized float `[-1.0, 1.0]`.
//! Internal DSP pipeline (including RNNoise inference) operates on `[-32768.0, 32768.0]`.

/// Scaling factor between normalized float [-1.0, 1.0] and 16-bit float [-32768.0, 32768.0].
pub const SCALE: f32 = 32768.0;
pub const INV_SCALE: f32 = 1.0 / SCALE;

/// Converts a single normalized float sample [-1.0, 1.0] to internal scale [-32768.0, 32768.0].
#[inline(always)]
pub fn to_internal(sample: f32) -> f32 {
    sample * SCALE
}

/// Converts a single internal scale sample [-32768.0, 32768.0] to normalized float [-1.0, 1.0].
#[inline(always)]
pub fn to_public(sample: f32) -> f32 {
    sample * INV_SCALE
}

/// Converts an in-place slice of normalized float samples to internal scale.
#[inline(always)]
pub fn slice_to_internal(buf: &mut [f32]) {
    for s in buf.iter_mut() {
        *s *= SCALE;
    }
}

/// Converts an in-place slice of internal scale samples to normalized float.
#[inline(always)]
pub fn slice_to_public(buf: &mut [f32]) {
    for s in buf.iter_mut() {
        *s *= INV_SCALE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scale_constants() {
        assert_eq!(SCALE, 32768.0);
        assert!((INV_SCALE - (1.0 / 32768.0)).abs() < 1e-10);
    }

    #[test]
    fn test_single_sample_conversion() {
        assert_eq!(to_internal(0.0), 0.0);
        assert_eq!(to_internal(1.0), 32768.0);
        assert_eq!(to_internal(-1.0), -32768.0);
        assert_eq!(to_internal(0.5), 16384.0);
        assert_eq!(to_internal(-0.5), -16384.0);

        assert_eq!(to_public(0.0), 0.0);
        assert_eq!(to_public(32768.0), 1.0);
        assert_eq!(to_public(-32768.0), -1.0);
        assert_eq!(to_public(16384.0), 0.5);
    }

    #[test]
    fn test_slice_roundtrip() {
        let original = vec![-1.0, -0.75, -0.5, 0.0, 0.25, 0.5, 0.999];
        let mut buffer = original.clone();

        slice_to_internal(&mut buffer);
        for (orig, internal) in original.iter().zip(buffer.iter()) {
            assert!((internal - (orig * 32768.0)).abs() < 1e-4);
        }

        slice_to_public(&mut buffer);
        for (orig, pub_val) in original.iter().zip(buffer.iter()) {
            assert!((pub_val - orig).abs() < 1e-6);
        }
    }
}
