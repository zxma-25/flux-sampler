use crate::dsp::{FilterType, SamplePlaybackMode};
use crate::slicer::{DEFAULT_FLUX_ROOT_NOTE, FluxSlice};
use serde::{Deserialize, Serialize};

/// Serializable plugin state persisted by the DAW host via chunk/preset data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FluxPresetState {
    pub sample_path: Option<String>,
    pub slices: Vec<FluxSlice>,
    pub root_note: u8,
    pub playback_mode: SamplePlaybackMode,
    pub choke_mode: bool,
    pub global_pitch_semitones: f32,
    pub fine_tune_cents: f32,
    pub tempo_sync: bool,
    pub original_bpm: f64,
    pub reverse_global: bool,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub filter_enabled: bool,
    pub filter_type: FilterType,
    pub filter_cutoff_hz: f32,
    pub filter_resonance: f32,
    pub gain: f32,
}

impl Default for FluxPresetState {
    fn default() -> Self {
        Self {
            sample_path: None,
            slices: Vec::new(),
            root_note: DEFAULT_FLUX_ROOT_NOTE,
            playback_mode: SamplePlaybackMode::OneShot,
            choke_mode: true,
            global_pitch_semitones: 0.0,
            fine_tune_cents: 0.0,
            tempo_sync: false,
            original_bpm: 120.0,
            reverse_global: false,
            attack_ms: 2.0,
            release_ms: 25.0,
            filter_enabled: false,
            filter_type: FilterType::LowPass,
            filter_cutoff_hz: 12_000.0,
            filter_resonance: 0.1,
            gain: 1.0,
        }
    }
}
