//! Texture streaming: mip-level selection and residency hints based on
//! screen-space size and view distance.

/// Describes a texture's streaming state for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamState {
    /// Texture width in texels (base mip).
    pub width: u32,
    /// Texture height in texels (base mip).
    pub height: u32,
    /// Screen-space width the texture occupies (pixels).
    pub screen_width: u32,
    /// Screen-space height (pixels).
    pub screen_height: u32,
    /// Selected mip level to keep resident.
    pub resident_mip: u32,
    /// Total mip count.
    pub total_mips: u32,
}

impl StreamState {
    /// Compute the mip level whose texel density best matches screen space.
    /// Aims for ~1 texel per screen pixel at the target mip.
    pub fn compute(width: u32, height: u32, screen_w: u32, screen_h: u32, total_mips: u32) -> Self {
        let screen = screen_w.max(screen_h);
        let _texel = width.max(height);
        let mut mip: u32 = 0;
        let mut dw = width;
        let mut dh = height;
        while mip + 1 < total_mips && (dw >> 1) > screen && (dh >> 1) > screen {
            dw >>= 1;
            dh >>= 1;
            mip += 1;
        }
        // Never go below mip 0; never above total_mips - 1.
        let mip = mip.min(total_mips.saturating_sub(1));
        Self {
            width,
            height,
            screen_width: screen_w,
            screen_height: screen_h,
            resident_mip: mip,
            total_mips,
        }
    }

    /// Fraction of the base texture resident (1.0 / 4^resident_mip approx).
    pub fn resident_fraction(&self) -> f64 {
        if self.resident_mip == 0 {
            1.0
        } else {
            1.0 / (4u64.pow(self.resident_mip) as f64)
        }
    }

    /// Whether streaming would save memory (resident mip > 0).
    pub fn is_streaming(&self) -> bool {
        self.resident_mip > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_screen_uses_higher_mip() {
        let s = StreamState::compute(4096, 4096, 128, 128, 12);
        assert!(s.resident_mip > 0);
        assert!(s.resident_fraction() < 1.0);
    }

    #[test]
    fn large_screen_uses_base_mip() {
        let s = StreamState::compute(1024, 1024, 2048, 2048, 12);
        assert_eq!(s.resident_mip, 0);
        assert_eq!(s.resident_fraction(), 1.0);
    }

    #[test]
    fn mip_clamped_to_max() {
        let s = StreamState::compute(16, 16, 1, 1, 4);
        assert_eq!(s.resident_mip, 3);
    }
}
