pub mod dsp;
pub mod sample_loader;
pub mod slicer;
pub mod state;
pub mod voice;

use dsp::{FilterType, InstrumentSample, SamplePlaybackMode};
use rtrb::{Consumer, Producer, RingBuffer};
use slicer::{DEFAULT_FLUX_ROOT_NOTE, FluxSlice, MAX_FLUX_SLICES, slice_by_grid};
use state::FluxPresetState;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use voice::{FluxVoice, MAX_VOICES, RenderParams};
use vst::api::{Events, Supported};
use vst::buffer::AudioBuffer;
use vst::event::Event;
use vst::plugin::{CanDo, Category, HostCallback, Info, Plugin, PluginParameters};
use vst::plugin_main;

/// Commands sent from the UI / host thread to the real-time audio thread over a
/// lock-free single-producer single-consumer ring buffer.
pub enum AudioCommand {
    SetSample(InstrumentSample),
    SetSlices(Arc<[FluxSlice]>),
    AuditionSlice { slice_index: usize, velocity: u8 },
}

/// Host-automatable parameter indices exposed to the DAW.
pub const PARAM_GAIN: i32 = 0;
pub const PARAM_GLOBAL_PITCH: i32 = 1;
pub const PARAM_FINE_TUNE: i32 = 2;
pub const PARAM_ATTACK_MS: i32 = 3;
pub const PARAM_RELEASE_MS: i32 = 4;
pub const PARAM_FILTER_ENABLED: i32 = 5;
pub const PARAM_FILTER_TYPE: i32 = 6;
pub const PARAM_FILTER_CUTOFF: i32 = 7;
pub const PARAM_FILTER_RESONANCE: i32 = 8;
pub const PARAM_ROOT_NOTE: i32 = 9;
pub const PARAM_PLAYBACK_MODE: i32 = 10;
pub const PARAM_CHOKE_MODE: i32 = 11;
pub const PARAM_REVERSE_GLOBAL: i32 = 12;
pub const PARAM_TEMPO_SYNC: i32 = 13;
pub const PARAM_ORIGINAL_BPM: i32 = 14;
pub const PARAM_COUNT: i32 = 15;

/// Lock-free atomic parameter store shared between the VST host and audio thread.
pub struct FluxParameters {
    gain: AtomicU32,
    global_pitch_semitones: AtomicU32,
    fine_tune_cents: AtomicU32,
    attack_ms: AtomicU32,
    release_ms: AtomicU32,
    filter_enabled: AtomicBool,
    filter_type: AtomicU8,
    filter_cutoff_hz: AtomicU32,
    filter_resonance: AtomicU32,
    root_note: AtomicU8,
    playback_mode: AtomicU8,
    choke_mode: AtomicBool,
    reverse_global: AtomicBool,
    tempo_sync: AtomicBool,
    original_bpm: AtomicU32,
}

impl Default for FluxParameters {
    fn default() -> Self {
        Self {
            gain: AtomicU32::new(1.0_f32.to_bits()),
            global_pitch_semitones: AtomicU32::new(0.0_f32.to_bits()),
            fine_tune_cents: AtomicU32::new(0.0_f32.to_bits()),
            attack_ms: AtomicU32::new(2.0_f32.to_bits()),
            release_ms: AtomicU32::new(25.0_f32.to_bits()),
            filter_enabled: AtomicBool::new(false),
            filter_type: AtomicU8::new(0),
            filter_cutoff_hz: AtomicU32::new(12_000.0_f32.to_bits()),
            filter_resonance: AtomicU32::new(0.1_f32.to_bits()),
            root_note: AtomicU8::new(DEFAULT_FLUX_ROOT_NOTE),
            playback_mode: AtomicU8::new(0),
            choke_mode: AtomicBool::new(true),
            reverse_global: AtomicBool::new(false),
            tempo_sync: AtomicBool::new(false),
            original_bpm: AtomicU32::new(120.0_f32.to_bits()),
        }
    }
}

impl FluxParameters {
    #[inline]
    fn get_f32(atom: &AtomicU32) -> f32 {
        f32::from_bits(atom.load(Ordering::Relaxed))
    }

    #[inline]
    fn set_f32(atom: &AtomicU32, value: f32) {
        atom.store(value.to_bits(), Ordering::Relaxed);
    }

    pub fn filter_type(&self) -> FilterType {
        if self.filter_type.load(Ordering::Relaxed) == 0 {
            FilterType::LowPass
        } else {
            FilterType::HighPass
        }
    }

    pub fn playback_mode(&self) -> SamplePlaybackMode {
        if self.playback_mode.load(Ordering::Relaxed) == 0 {
            SamplePlaybackMode::OneShot
        } else {
            SamplePlaybackMode::Gated
        }
    }

    pub fn to_preset_state(
        &self,
        sample_path: Option<String>,
        slices: &[FluxSlice],
    ) -> FluxPresetState {
        FluxPresetState {
            sample_path,
            slices: slices.to_vec(),
            root_note: self.root_note.load(Ordering::Relaxed),
            playback_mode: self.playback_mode(),
            choke_mode: self.choke_mode.load(Ordering::Relaxed),
            global_pitch_semitones: Self::get_f32(&self.global_pitch_semitones),
            fine_tune_cents: Self::get_f32(&self.fine_tune_cents),
            tempo_sync: self.tempo_sync.load(Ordering::Relaxed),
            original_bpm: f64::from(Self::get_f32(&self.original_bpm)),
            reverse_global: self.reverse_global.load(Ordering::Relaxed),
            attack_ms: Self::get_f32(&self.attack_ms),
            release_ms: Self::get_f32(&self.release_ms),
            filter_enabled: self.filter_enabled.load(Ordering::Relaxed),
            filter_type: self.filter_type(),
            filter_cutoff_hz: Self::get_f32(&self.filter_cutoff_hz),
            filter_resonance: Self::get_f32(&self.filter_resonance),
            gain: Self::get_f32(&self.gain),
        }
    }

    pub fn apply_preset_state(&self, state: &FluxPresetState) {
        self.root_note.store(state.root_note, Ordering::Relaxed);
        self.playback_mode.store(
            match state.playback_mode {
                SamplePlaybackMode::OneShot => 0,
                SamplePlaybackMode::Gated => 1,
            },
            Ordering::Relaxed,
        );
        self.choke_mode.store(state.choke_mode, Ordering::Relaxed);
        Self::set_f32(&self.global_pitch_semitones, state.global_pitch_semitones);
        Self::set_f32(&self.fine_tune_cents, state.fine_tune_cents);
        self.tempo_sync.store(state.tempo_sync, Ordering::Relaxed);
        Self::set_f32(&self.original_bpm, state.original_bpm as f32);
        self.reverse_global
            .store(state.reverse_global, Ordering::Relaxed);
        Self::set_f32(&self.attack_ms, state.attack_ms);
        Self::set_f32(&self.release_ms, state.release_ms);
        self.filter_enabled
            .store(state.filter_enabled, Ordering::Relaxed);
        self.filter_type.store(
            match state.filter_type {
                FilterType::LowPass => 0,
                FilterType::HighPass => 1,
            },
            Ordering::Relaxed,
        );
        Self::set_f32(&self.filter_cutoff_hz, state.filter_cutoff_hz);
        Self::set_f32(&self.filter_resonance, state.filter_resonance);
        Self::set_f32(&self.gain, state.gain);
    }
}

impl PluginParameters for FluxParameters {
    fn get_parameter(&self, index: i32) -> f32 {
        match index {
            PARAM_GAIN => (Self::get_f32(&self.gain) / 2.0).clamp(0.0, 1.0),
            PARAM_GLOBAL_PITCH => {
                ((Self::get_f32(&self.global_pitch_semitones) + 24.0) / 48.0).clamp(0.0, 1.0)
            }
            PARAM_FINE_TUNE => {
                ((Self::get_f32(&self.fine_tune_cents) + 100.0) / 200.0).clamp(0.0, 1.0)
            }
            PARAM_ATTACK_MS => (Self::get_f32(&self.attack_ms) / 500.0).clamp(0.0, 1.0),
            PARAM_RELEASE_MS => (Self::get_f32(&self.release_ms) / 2000.0).clamp(0.0, 1.0),
            PARAM_FILTER_ENABLED => {
                if self.filter_enabled.load(Ordering::Relaxed) {
                    1.0
                } else {
                    0.0
                }
            }
            PARAM_FILTER_TYPE => self.filter_type.load(Ordering::Relaxed) as f32,
            PARAM_FILTER_CUTOFF => {
                ((Self::get_f32(&self.filter_cutoff_hz) - 20.0) / 19_980.0).clamp(0.0, 1.0)
            }
            PARAM_FILTER_RESONANCE => Self::get_f32(&self.filter_resonance).clamp(0.0, 1.0),
            PARAM_ROOT_NOTE => f32::from(self.root_note.load(Ordering::Relaxed)) / 127.0,
            PARAM_PLAYBACK_MODE => self.playback_mode.load(Ordering::Relaxed) as f32,
            PARAM_CHOKE_MODE => {
                if self.choke_mode.load(Ordering::Relaxed) {
                    1.0
                } else {
                    0.0
                }
            }
            PARAM_REVERSE_GLOBAL => {
                if self.reverse_global.load(Ordering::Relaxed) {
                    1.0
                } else {
                    0.0
                }
            }
            PARAM_TEMPO_SYNC => {
                if self.tempo_sync.load(Ordering::Relaxed) {
                    1.0
                } else {
                    0.0
                }
            }
            PARAM_ORIGINAL_BPM => {
                ((Self::get_f32(&self.original_bpm) - 40.0) / 200.0).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    fn set_parameter(&self, index: i32, value: f32) {
        let v = value.clamp(0.0, 1.0);
        match index {
            PARAM_GAIN => Self::set_f32(&self.gain, v * 2.0),
            PARAM_GLOBAL_PITCH => Self::set_f32(&self.global_pitch_semitones, v * 48.0 - 24.0),
            PARAM_FINE_TUNE => Self::set_f32(&self.fine_tune_cents, v * 200.0 - 100.0),
            PARAM_ATTACK_MS => Self::set_f32(&self.attack_ms, v * 500.0),
            PARAM_RELEASE_MS => Self::set_f32(&self.release_ms, v * 2000.0),
            PARAM_FILTER_ENABLED => self.filter_enabled.store(v >= 0.5, Ordering::Relaxed),
            PARAM_FILTER_TYPE => self
                .filter_type
                .store(if v >= 0.5 { 1 } else { 0 }, Ordering::Relaxed),
            PARAM_FILTER_CUTOFF => Self::set_f32(&self.filter_cutoff_hz, 20.0 + v * 19_980.0),
            PARAM_FILTER_RESONANCE => Self::set_f32(&self.filter_resonance, v * 0.98),
            PARAM_ROOT_NOTE => self
                .root_note
                .store((v * 127.0).round() as u8, Ordering::Relaxed),
            PARAM_PLAYBACK_MODE => self
                .playback_mode
                .store(if v >= 0.5 { 1 } else { 0 }, Ordering::Relaxed),
            PARAM_CHOKE_MODE => self.choke_mode.store(v >= 0.5, Ordering::Relaxed),
            PARAM_REVERSE_GLOBAL => self.reverse_global.store(v >= 0.5, Ordering::Relaxed),
            PARAM_TEMPO_SYNC => self.tempo_sync.store(v >= 0.5, Ordering::Relaxed),
            PARAM_ORIGINAL_BPM => Self::set_f32(&self.original_bpm, 40.0 + v * 200.0),
            _ => {}
        }
    }

    fn get_parameter_name(&self, index: i32) -> String {
        match index {
            PARAM_GAIN => "Gain",
            PARAM_GLOBAL_PITCH => "Pitch",
            PARAM_FINE_TUNE => "Fine Tune",
            PARAM_ATTACK_MS => "Attack",
            PARAM_RELEASE_MS => "Release",
            PARAM_FILTER_ENABLED => "Filter On",
            PARAM_FILTER_TYPE => "Filter Type",
            PARAM_FILTER_CUTOFF => "Cutoff",
            PARAM_FILTER_RESONANCE => "Resonance",
            PARAM_ROOT_NOTE => "Root Note",
            PARAM_PLAYBACK_MODE => "Playback Mode",
            PARAM_CHOKE_MODE => "Choke",
            PARAM_REVERSE_GLOBAL => "Reverse",
            PARAM_TEMPO_SYNC => "Tempo Sync",
            PARAM_ORIGINAL_BPM => "Original BPM",
            _ => "",
        }
        .to_string()
    }

    fn get_parameter_text(&self, index: i32) -> String {
        match index {
            PARAM_GAIN => format!("{:.2}", Self::get_f32(&self.gain)),
            PARAM_GLOBAL_PITCH => format!("{:+.1} st", Self::get_f32(&self.global_pitch_semitones)),
            PARAM_FINE_TUNE => format!("{:+.0} ct", Self::get_f32(&self.fine_tune_cents)),
            PARAM_ATTACK_MS => format!("{:.1} ms", Self::get_f32(&self.attack_ms)),
            PARAM_RELEASE_MS => format!("{:.1} ms", Self::get_f32(&self.release_ms)),
            PARAM_FILTER_ENABLED => {
                if self.filter_enabled.load(Ordering::Relaxed) {
                    "On".into()
                } else {
                    "Off".into()
                }
            }
            PARAM_FILTER_TYPE => match self.filter_type() {
                FilterType::LowPass => "Low-Pass".into(),
                FilterType::HighPass => "High-Pass".into(),
            },
            PARAM_FILTER_CUTOFF => format!("{:.0} Hz", Self::get_f32(&self.filter_cutoff_hz)),
            PARAM_FILTER_RESONANCE => format!("{:.2}", Self::get_f32(&self.filter_resonance)),
            PARAM_ROOT_NOTE => slicer::midi_note_name(self.root_note.load(Ordering::Relaxed)),
            PARAM_PLAYBACK_MODE => match self.playback_mode() {
                SamplePlaybackMode::OneShot => "One-Shot".into(),
                SamplePlaybackMode::Gated => "Gated".into(),
            },
            PARAM_CHOKE_MODE => {
                if self.choke_mode.load(Ordering::Relaxed) {
                    "On".into()
                } else {
                    "Off".into()
                }
            }
            PARAM_REVERSE_GLOBAL => {
                if self.reverse_global.load(Ordering::Relaxed) {
                    "On".into()
                } else {
                    "Off".into()
                }
            }
            PARAM_TEMPO_SYNC => {
                if self.tempo_sync.load(Ordering::Relaxed) {
                    "On".into()
                } else {
                    "Off".into()
                }
            }
            PARAM_ORIGINAL_BPM => format!("{:.1} BPM", Self::get_f32(&self.original_bpm)),
            _ => String::new(),
        }
    }

    fn get_preset_data(&self) -> Vec<u8> {
        let state = self.to_preset_state(None, &[]);
        serde_json::to_vec(&state).unwrap_or_default()
    }

    fn load_preset_data(&self, data: &[u8]) {
        if let Ok(state) = serde_json::from_slice::<FluxPresetState>(data) {
            self.apply_preset_state(&state);
        }
    }

    fn get_bank_data(&self) -> Vec<u8> {
        self.get_preset_data()
    }

    fn load_bank_data(&self, data: &[u8]) {
        self.load_preset_data(data);
    }
}

/// Standalone VST plugin implementation for **Flux (Sampler)**.
pub struct FluxSamplerPlugin {
    params: Arc<FluxParameters>,
    sample_rate: f32,
    sample: Option<InstrumentSample>,
    slices: Arc<[FluxSlice]>,
    voices: [FluxVoice; MAX_VOICES],
    next_voice: usize,
    cmd_tx: Producer<AudioCommand>,
    cmd_rx: Consumer<AudioCommand>,
}

impl Default for FluxSamplerPlugin {
    fn default() -> Self {
        let (cmd_tx, cmd_rx) = RingBuffer::new(64);
        Self {
            params: Arc::new(FluxParameters::default()),
            sample_rate: 44_100.0,
            sample: None,
            slices: Arc::from(Vec::new()),
            voices: [FluxVoice::default(); MAX_VOICES],
            next_voice: 0,
            cmd_tx,
            cmd_rx,
        }
    }
}

impl FluxSamplerPlugin {
    pub fn command_producer(&mut self) -> &mut Producer<AudioCommand> {
        &mut self.cmd_tx
    }

    pub fn parameters(&self) -> &Arc<FluxParameters> {
        &self.params
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                AudioCommand::SetSample(sample) => {
                    let total = sample.total_frames();
                    self.sample = Some(sample);
                    if total > 0 && self.slices.is_empty() {
                        self.slices = Arc::from(slice_by_grid(total, 8.min(total)));
                    }
                }
                AudioCommand::SetSlices(slices) => {
                    self.slices = slices;
                }
                AudioCommand::AuditionSlice {
                    slice_index,
                    velocity,
                } => {
                    let root = self.params.root_note.load(Ordering::Relaxed);
                    let note = root.saturating_add(slice_index.min(MAX_FLUX_SLICES) as u8);
                    self.trigger_slice(note, slice_index, velocity);
                }
            }
        }
    }

    fn trigger_note_on(&mut self, note: u8, velocity: u8) {
        if velocity == 0 {
            self.trigger_note_off(note);
            return;
        }
        let root = self.params.root_note.load(Ordering::Relaxed);
        let idx = i32::from(note) - i32::from(root);
        if idx >= 0 && (idx as usize) < self.slices.len() {
            self.trigger_slice(note, idx as usize, velocity);
        }
    }

    fn trigger_slice(&mut self, note: u8, slice_index: usize, velocity: u8) {
        let Some(sample) = &self.sample else {
            return;
        };
        let Some(&slice) = self.slices.get(slice_index) else {
            return;
        };

        if self.params.choke_mode.load(Ordering::Relaxed) {
            for voice in &mut self.voices {
                if voice.active {
                    voice.trigger_release();
                }
            }
        }

        let voice_idx = self.next_voice % MAX_VOICES;
        self.next_voice = self.next_voice.wrapping_add(1);
        let _ = self.voices[voice_idx].start(
            note,
            slice_index,
            slice,
            sample,
            velocity,
            FluxParameters::get_f32(&self.params.global_pitch_semitones),
            FluxParameters::get_f32(&self.params.fine_tune_cents),
            self.params.reverse_global.load(Ordering::Relaxed),
            self.sample_rate,
        );
    }

    fn trigger_note_off(&mut self, note: u8) {
        if self.params.playback_mode() != SamplePlaybackMode::Gated {
            return;
        }
        for voice in &mut self.voices {
            if voice.active && voice.note == note {
                voice.trigger_release();
            }
        }
    }

    fn render_params(&self) -> RenderParams {
        RenderParams {
            sample_rate: self.sample_rate,
            bpm: 120.0,
            tempo_sync: self.params.tempo_sync.load(Ordering::Relaxed),
            original_bpm: f64::from(FluxParameters::get_f32(&self.params.original_bpm)),
            attack_ms: FluxParameters::get_f32(&self.params.attack_ms),
            release_ms: FluxParameters::get_f32(&self.params.release_ms),
            filter_enabled: self.params.filter_enabled.load(Ordering::Relaxed),
            filter_type: self.params.filter_type(),
            filter_cutoff_hz: FluxParameters::get_f32(&self.params.filter_cutoff_hz),
            filter_resonance: FluxParameters::get_f32(&self.params.filter_resonance),
            gain: FluxParameters::get_f32(&self.params.gain),
        }
    }
}

impl Plugin for FluxSamplerPlugin {
    fn new(_host: HostCallback) -> Self {
        Self::default()
    }

    fn get_info(&self) -> Info {
        Info {
            name: "Flux (Sampler)".to_string(),
            vendor: "Oxide Audio".to_string(),
            unique_id: 0x464C_5853, // "FLXS"
            category: Category::Synth,
            inputs: 0,
            outputs: 2,
            parameters: PARAM_COUNT,
            initial_delay: 0,
            ..Default::default()
        }
    }

    fn set_sample_rate(&mut self, rate: f32) {
        self.sample_rate = rate.max(1000.0);
    }

    fn get_parameter_object(&mut self) -> Arc<dyn PluginParameters> {
        Arc::clone(&self.params) as Arc<dyn PluginParameters>
    }

    fn can_do(&self, can_do: CanDo) -> Supported {
        match can_do {
            CanDo::ReceiveMidiEvent | CanDo::ReceiveEvents => Supported::Yes,
            _ => Supported::Maybe,
        }
    }

    fn process_events(&mut self, events: &Events) {
        self.drain_commands();
        for event in events.events() {
            if let Event::Midi(midi) = event {
                let status = midi.data[0] & 0xF0;
                let data1 = midi.data[1];
                let data2 = midi.data[2];
                match status {
                    0x90 => self.trigger_note_on(data1, data2),
                    0x80 => self.trigger_note_off(data1),
                    _ => {}
                }
            }
        }
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        self.drain_commands();
        let params = self.render_params();
        let samples_count = buffer.samples();
        let (_, outputs) = buffer.split();
        if outputs.len() < 2 {
            return;
        }
        let (mut left, mut right) = outputs.split_at_mut(1);
        let out_l = &mut left[0];
        let out_r = &mut right[0];

        let Some(sample) = &self.sample else {
            out_l[..samples_count].fill(0.0);
            out_r[..samples_count].fill(0.0);
            return;
        };

        for i in 0..samples_count {
            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;
            for voice in &mut self.voices {
                if voice.active {
                    let (vl, vr) = voice.render_frame(sample, &params);
                    sum_l += vl;
                    sum_r += vr;
                }
            }
            out_l[i] = sum_l;
            out_r[i] = sum_r;
        }
    }
}

plugin_main!(FluxSamplerPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use slicer::{add_slice_at_frame, clear_slices, remove_slice, slice_by_transients};

    #[test]
    fn grid_slicing_covers_entire_sample_contiguously() {
        let slices = slice_by_grid(1000, 8);
        assert_eq!(slices.len(), 8);
        assert_eq!(slices.first().unwrap().start_frame, 0);
        assert_eq!(slices.last().unwrap().end_frame, 1000);
        for pair in slices.windows(2) {
            assert_eq!(pair[0].end_frame, pair[1].start_frame);
        }
    }

    #[test]
    fn transient_slicing_detects_percussive_hits() {
        let sr = 44_100u32;
        let total_frames = sr as usize * 2;
        let mut samples = vec![0.0f32; total_frames * 2];
        for &hit_sec in &[0.0, 0.5, 1.0, 1.5] {
            let start = (hit_sec * sr as f64) as usize;
            for f in start..(start + 1500).min(total_frames) {
                samples[f * 2] = 0.9;
                samples[f * 2 + 1] = 0.9;
            }
        }
        let slices = slice_by_transients(&samples, sr, 0.6, 16);
        assert!(slices.len() >= 4, "expected >= 4 slices, got {}", slices.len());
        assert_eq!(slices.first().unwrap().start_frame, 0);
        assert_eq!(slices.last().unwrap().end_frame, total_frames);
    }

    #[test]
    fn manual_add_remove_clear_slice_round_trip() {
        let slices = slice_by_grid(1000, 2);
        let added = add_slice_at_frame(&slices, 250, 1000);
        assert_eq!(added.len(), 3);
        assert_eq!(added[0].end_frame, 250);
        assert_eq!(added[1].start_frame, 250);

        let removed = remove_slice(&added, 1, 1000);
        assert_eq!(removed.len(), 2);
        assert_eq!(removed[0].end_frame, 500);

        let cleared = clear_slices(1000);
        assert_eq!(cleared.len(), 1);
        assert_eq!(cleared[0].start_frame, 0);
        assert_eq!(cleared[0].end_frame, 1000);
    }

    #[test]
    fn preset_state_serialization_round_trip() {
        let params = FluxParameters::default();
        params.set_parameter(PARAM_GAIN, 0.75);
        params.set_parameter(PARAM_FILTER_ENABLED, 1.0);
        params.set_parameter(PARAM_TEMPO_SYNC, 1.0);

        let data = params.get_preset_data();
        let restored = FluxParameters::default();
        restored.load_preset_data(&data);

        assert!((restored.get_parameter(PARAM_GAIN) - 0.75).abs() < 1e-4);
        assert_eq!(restored.get_parameter(PARAM_FILTER_ENABLED), 1.0);
        assert_eq!(restored.get_parameter(PARAM_TEMPO_SYNC), 1.0);
    }

    #[test]
    fn voice_renders_reverse_chop() {
        let sr = 44_100u32;
        let frames = 2000usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let v = (i as f32) / frames as f32;
            samples.push(v);
            samples.push(-v);
        }
        let sample = InstrumentSample {
            id: 1,
            name: "Ramp".into(),
            path: None,
            sample_rate: sr,
            samples: Arc::from(samples),
        };
        let slice = FluxSlice {
            start_frame: 1000,
            end_frame: 2000,
            reverse: true,
            pitch_semitones: 0.0,
            gain: 1.0,
        };
        let params = RenderParams {
            sample_rate: sr as f32,
            bpm: 120.0,
            tempo_sync: false,
            original_bpm: 120.0,
            attack_ms: 0.5,
            release_ms: 25.0,
            filter_enabled: false,
            filter_type: FilterType::LowPass,
            filter_cutoff_hz: 12_000.0,
            filter_resonance: 0.1,
            gain: 1.0,
        };

        let mut voice = FluxVoice::default();
        assert!(voice.start(49, 1, slice, &sample, 127, 0.0, 0.0, false, sr as f32));
        for _ in 0..50 {
            voice.render_frame(&sample, &params);
        }
        let (l1, _) = voice.render_frame(&sample, &params);
        for _ in 0..100 {
            voice.render_frame(&sample, &params);
        }
        let (l2, _) = voice.render_frame(&sample, &params);
        assert!(l1 > l2, "expected reverse slice to decrease: l1={l1}, l2={l2}");
    }
}
