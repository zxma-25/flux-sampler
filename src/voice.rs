use crate::dsp::{FilterType, InstrumentSample, SvfFilterState};
use crate::slicer::FluxSlice;

/// Fixed-capacity voice pool for zero-allocation real-time playback.
pub const MAX_VOICES: usize = 16;

/// Lock-free, `Copy` per-voice playback state for Flux (Sampler).
#[derive(Clone, Copy, Default)]
pub struct FluxVoice {
    pub active: bool,
    pub note: u8,
    pub slice_index: usize,
    pub start_frame: usize,
    pub end_frame: usize,
    pub position: f64,
    pub reverse: bool,
    pub playback_rate_base: f64,
    pub slice_gain: f32,
    pub velocity_gain: f32,
    pub elapsed_seconds: f64,
    pub released: bool,
    pub release_elapsed_seconds: f64,
    pub release_start_amp: f32,
    pub last_amp: f32,
    pub filter: SvfFilterState,
}

#[derive(Clone, Copy)]
pub struct RenderParams {
    pub sample_rate: f32,
    pub bpm: f64,
    pub tempo_sync: bool,
    pub original_bpm: f64,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub filter_enabled: bool,
    pub filter_type: FilterType,
    pub filter_cutoff_hz: f32,
    pub filter_resonance: f32,
    pub gain: f32,
}

impl FluxVoice {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        note: u8,
        slice_index: usize,
        slice: FluxSlice,
        sample: &InstrumentSample,
        velocity: u8,
        global_pitch_semitones: f32,
        fine_tune_cents: f32,
        reverse_global: bool,
        engine_sample_rate: f32,
    ) -> bool {
        let total_frames = sample.total_frames();
        if total_frames == 0 || sample.sample_rate == 0 {
            self.active = false;
            return false;
        }

        let start_frame = slice.start_frame.min(total_frames - 1);
        let end_frame = slice.end_frame.clamp(start_frame + 1, total_frames);
        let reverse = reverse_global ^ slice.reverse;
        let total_semitones = f64::from(global_pitch_semitones)
            + f64::from(slice.pitch_semitones)
            + f64::from(fine_tune_cents) / 100.0;
        let pitch_mult = 2.0_f64.powf(total_semitones / 12.0);
        let playback_rate_base =
            (f64::from(sample.sample_rate) / f64::from(engine_sample_rate.max(1.0))) * pitch_mult;

        *self = Self {
            active: true,
            note,
            slice_index,
            start_frame,
            end_frame,
            position: if reverse {
                (end_frame - 1) as f64
            } else {
                start_frame as f64
            },
            reverse,
            playback_rate_base,
            slice_gain: slice.gain.clamp(0.0, 2.0),
            velocity_gain: (f32::from(velocity) / 127.0).clamp(0.0, 1.0),
            elapsed_seconds: 0.0,
            released: false,
            release_elapsed_seconds: 0.0,
            release_start_amp: 0.0,
            last_amp: 0.0,
            filter: SvfFilterState::default(),
        };
        true
    }

    #[inline]
    pub fn trigger_release(&mut self) {
        if self.active && !self.released {
            self.released = true;
            self.release_elapsed_seconds = 0.0;
            self.release_start_amp = self.last_amp.max(0.0001);
        }
    }

    #[inline]
    pub fn render_frame(&mut self, sample: &InstrumentSample, params: &RenderParams) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }

        let total_frames = sample.total_frames();
        if total_frames == 0 || self.end_frame > total_frames || self.start_frame >= self.end_frame
        {
            self.active = false;
            return (0.0, 0.0);
        }

        if (!self.reverse && self.position >= self.end_frame as f64)
            || (self.reverse && self.position < self.start_frame as f64)
        {
            self.active = false;
            return (0.0, 0.0);
        }

        let source_frame = (self.position.floor() as isize)
            .clamp(self.start_frame as isize, (self.end_frame - 1) as isize)
            as usize;
        let next_frame = if self.reverse {
            source_frame.saturating_sub(1).max(self.start_frame)
        } else {
            (source_frame + 1).min(self.end_frame - 1)
        };
        let fraction = if self.reverse {
            (source_frame as f64 - self.position).clamp(0.0, 1.0) as f32
        } else {
            (self.position - source_frame as f64).clamp(0.0, 1.0) as f32
        };

        let left_idx = source_frame * 2;
        let next_idx = next_frame * 2;
        let samples = &sample.samples;
        let mut sig_l = samples[left_idx] + (samples[next_idx] - samples[left_idx]) * fraction;
        let mut sig_r =
            samples[left_idx + 1] + (samples[next_idx + 1] - samples[left_idx + 1]) * fraction;

        if params.filter_enabled {
            let (flt_l, flt_r) = self.filter.process(
                sig_l,
                sig_r,
                params.filter_cutoff_hz,
                params.filter_resonance,
                params.filter_type,
                params.sample_rate.max(1000.0),
            );
            sig_l = flt_l;
            sig_r = flt_r;
        }

        let dt = 1.0 / f64::from(params.sample_rate.max(1.0));
        let attack_sec = f64::from(params.attack_ms.max(0.5)) / 1000.0;
        let attack_env = (self.elapsed_seconds / attack_sec).clamp(0.0, 1.0) as f32;

        // Micro-fade at the slice boundary to prevent clicks at non-zero crossings.
        let fade_frames = (params.sample_rate * 0.002).max(8.0) as f64;
        let dist_to_end = if self.reverse {
            (self.position - self.start_frame as f64).max(0.0)
        } else {
            (self.end_frame as f64 - self.position).max(0.0)
        };
        let end_fade = (dist_to_end / fade_frames).clamp(0.0, 1.0) as f32;

        let env = if self.released {
            let release_sec = f64::from(params.release_ms.max(2.0)) / 1000.0;
            let rel_progress = (self.release_elapsed_seconds / release_sec).clamp(0.0, 1.0) as f32;
            self.release_elapsed_seconds += dt;
            if rel_progress >= 1.0 {
                self.active = false;
                return (0.0, 0.0);
            }
            self.release_start_amp * (1.0 - rel_progress) * end_fade
        } else {
            attack_env * end_fade
        };

        self.last_amp = env;
        self.elapsed_seconds += dt;

        let tempo_mult = if params.tempo_sync && params.original_bpm > 0.0 {
            (params.bpm / params.original_bpm).clamp(0.25, 4.0)
        } else {
            1.0
        };
        let step = self.playback_rate_base * tempo_mult;
        if self.reverse {
            self.position -= step;
        } else {
            self.position += step;
        }

        let gain = self.velocity_gain * self.slice_gain * params.gain.clamp(0.0, 2.0) * env;
        (sig_l * gain, sig_r * gain)
    }
}
