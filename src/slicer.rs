use serde::{Deserialize, Serialize};

pub const MAX_FLUX_SLICES: usize = 32;
pub const DEFAULT_FLUX_ROOT_NOTE: u8 = 48; // C3

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FluxSlice {
    pub start_frame: usize,
    pub end_frame: usize,
    #[serde(default)]
    pub reverse: bool,
    #[serde(default)]
    pub pitch_semitones: f32,
    #[serde(default = "default_slice_gain")]
    pub gain: f32,
}

fn default_slice_gain() -> f32 {
    1.0
}

impl FluxSlice {
    pub fn new(start_frame: usize, end_frame: usize) -> Self {
        Self {
            start_frame,
            end_frame: end_frame.max(start_frame),
            reverse: false,
            pitch_semitones: 0.0,
            gain: 1.0,
        }
    }

    pub fn len_frames(self) -> usize {
        self.end_frame.saturating_sub(self.start_frame)
    }
}

/// Divide `0..total_frames` evenly into `slice_count` contiguous slices.
pub fn slice_by_grid(total_frames: usize, slice_count: usize) -> Vec<FluxSlice> {
    if total_frames == 0 {
        return Vec::new();
    }
    let count = slice_count.clamp(1, MAX_FLUX_SLICES).min(total_frames);
    let mut slices = Vec::with_capacity(count);
    for i in 0..count {
        let start = (i * total_frames) / count;
        let end = ((i + 1) * total_frames) / count;
        if end > start {
            slices.push(FluxSlice::new(start, end));
        }
    }
    slices
}

/// Detect transient peaks in stereo interleaved `samples` and create contiguous slices.
pub fn slice_by_transients(
    samples: &[f32],
    sample_rate: u32,
    sensitivity: f32,
    max_slices: usize,
) -> Vec<FluxSlice> {
    let total_frames = samples.len() / 2;
    if total_frames == 0 {
        return Vec::new();
    }
    let max_slices = max_slices.clamp(1, MAX_FLUX_SLICES);
    let sr = sample_rate.max(1) as usize;
    let hop_frames = (sr / 100).max(64);
    let min_gap_frames = (sr / 16).max(hop_frames * 2);

    if total_frames <= min_gap_frames * 2 {
        return vec![FluxSlice::new(0, total_frames)];
    }

    let mut energies = Vec::with_capacity(total_frames / hop_frames + 1);
    let mut frame = 0;
    while frame < total_frames {
        let end = (frame + hop_frames).min(total_frames);
        let mut sum_sq = 0.0f32;
        for f in frame..end {
            let l = samples[f * 2];
            let r = samples[f * 2 + 1];
            let mono = (l + r) * 0.5;
            sum_sq += mono * mono;
        }
        let rms = (sum_sq / (end - frame).max(1) as f32).sqrt();
        energies.push((frame, rms));
        frame = end;
    }

    if energies.len() < 3 {
        return vec![FluxSlice::new(0, total_frames)];
    }

    let avg_energy =
        energies.iter().map(|(_, e)| *e).sum::<f32>() / energies.len().max(1) as f32;
    let sens = sensitivity.clamp(0.0, 1.0);
    let ratio_threshold = 2.6 - sens * 1.45;
    let min_floor = avg_energy * (0.45 - sens * 0.35).max(0.03);

    let mut markers = vec![0usize];
    let mut last_marker = 0usize;

    for i in 1..energies.len() {
        let (pos, curr) = energies[i];
        let prev = energies[i - 1].1;
        if pos.saturating_sub(last_marker) < min_gap_frames {
            continue;
        }
        if total_frames.saturating_sub(pos) < min_gap_frames {
            continue;
        }
        if curr > min_floor && curr > prev * ratio_threshold {
            markers.push(pos);
            last_marker = pos;
            if markers.len() >= max_slices {
                break;
            }
        }
    }

    build_slices_from_markers(&markers, total_frames)
}

/// Insert a slice boundary at `frame`, splitting the containing slice.
pub fn add_slice_at_frame(
    slices: &[FluxSlice],
    frame: usize,
    total_frames: usize,
) -> Vec<FluxSlice> {
    if total_frames < 2 {
        return slices.to_vec();
    }
    let frame = frame.clamp(1, total_frames - 1);
    if slices.is_empty() {
        return vec![
            FluxSlice::new(0, frame),
            FluxSlice::new(frame, total_frames),
        ];
    }
    if slices.len() >= MAX_FLUX_SLICES {
        return slices.to_vec();
    }
    let mut out = Vec::with_capacity(slices.len() + 1);
    let mut inserted = false;
    for &slice in slices {
        if !inserted && frame > slice.start_frame && frame < slice.end_frame {
            let mut left = slice;
            left.end_frame = frame;
            let mut right = slice;
            right.start_frame = frame;
            out.push(left);
            out.push(right);
            inserted = true;
        } else {
            out.push(slice);
        }
    }
    if !inserted && !out.iter().any(|s| s.start_frame == frame) {
        out.push(FluxSlice::new(frame, total_frames));
        out.sort_by_key(|s| s.start_frame);
    }
    out
}

/// Remove slice at `index`, merging its span into an adjacent slice when possible.
pub fn remove_slice(slices: &[FluxSlice], index: usize, total_frames: usize) -> Vec<FluxSlice> {
    if slices.len() <= 1 || index >= slices.len() {
        return if total_frames > 0 {
            vec![FluxSlice::new(0, total_frames)]
        } else {
            Vec::new()
        };
    }
    let mut out = slices.to_vec();
    let removed = out.remove(index);
    if index > 0 {
        out[index - 1].end_frame = out[index - 1].end_frame.max(removed.end_frame);
    } else if let Some(first) = out.first_mut() {
        first.start_frame = first.start_frame.min(removed.start_frame);
    }
    out
}

pub fn clear_slices(total_frames: usize) -> Vec<FluxSlice> {
    if total_frames > 0 {
        vec![FluxSlice::new(0, total_frames)]
    } else {
        Vec::new()
    }
}

fn build_slices_from_markers(markers: &[usize], total_frames: usize) -> Vec<FluxSlice> {
    let mut sorted = markers.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.first().copied() != Some(0) {
        sorted.insert(0, 0);
    }
    let mut slices = Vec::with_capacity(sorted.len());
    for (idx, &start) in sorted.iter().enumerate() {
        let end = sorted.get(idx + 1).copied().unwrap_or(total_frames);
        if end > start {
            slices.push(FluxSlice::new(start, end));
        }
    }
    slices
}

pub fn midi_note_name(note: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let name = NAMES[(note % 12) as usize];
    let octave = (note as i32 / 12) - 1;
    format!("{name}{octave}")
}
