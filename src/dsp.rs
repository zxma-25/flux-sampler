use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FilterType {
    #[default]
    LowPass,
    HighPass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SamplePlaybackMode {
    #[default]
    OneShot,
    Gated,
}

/// Immutable stereo-interleaved audio buffer suitable for lock-free sharing
/// with the real-time audio thread.
#[derive(Debug, Clone)]
pub struct InstrumentSample {
    pub id: u64,
    pub name: String,
    pub path: Option<String>,
    pub sample_rate: u32,
    /// Interleaved stereo samples `[L0, R0, L1, R1, ...]`.
    pub samples: Arc<[f32]>,
}

impl InstrumentSample {
    pub fn total_frames(&self) -> usize {
        self.samples.len() / 2
    }
}

/// Stereo Chamberlin-style State Variable Filter (SVF) with zero allocations.
#[derive(Debug, Clone, Copy, Default)]
pub struct SvfFilterState {
    low_l: f32,
    band_l: f32,
    low_r: f32,
    band_r: f32,
}

impl SvfFilterState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    #[inline]
    pub fn process(
        &mut self,
        in_l: f32,
        in_r: f32,
        cutoff_hz: f32,
        resonance: f32,
        filter_type: FilterType,
        sample_rate: f32,
    ) -> (f32, f32) {
        let sr = sample_rate.max(1000.0);
        let cutoff = cutoff_hz.clamp(20.0, sr * 0.45);
        let f = (2.0 * (PI * cutoff / sr).sin()).min(0.99);
        let q = (1.0 - resonance.clamp(0.0, 0.98)).max(0.05);

        // Left channel
        self.low_l += f * self.band_l;
        let high_l = in_l - self.low_l - q * self.band_l;
        self.band_l += f * high_l;

        // Right channel
        self.low_r += f * self.band_r;
        let high_r = in_r - self.low_r - q * self.band_r;
        self.band_r += f * high_r;

        match filter_type {
            FilterType::LowPass => (self.low_l, self.low_r),
            FilterType::HighPass => (high_l, high_r),
        }
    }
}
