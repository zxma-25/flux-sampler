use crate::dsp::InstrumentSample;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Load a WAV or MP3 audio file into a stereo-interleaved `InstrumentSample`.
/// Must only be called off the real-time audio thread.
pub fn load_audio_file(path: impl AsRef<Path>, id: u64) -> Result<InstrumentSample, String> {
    let path = path.as_ref();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Sample")
        .to_string();
    let path_str = Some(path.to_string_lossy().into_owned());

    let (sample_rate, samples) = match ext.as_str() {
        "wav" => decode_wav(path)?,
        "mp3" => decode_mp3(path)?,
        other => return Err(format!("Unsupported audio format: .{other} (expected .wav or .mp3)")),
    };

    Ok(InstrumentSample {
        id,
        name,
        path: path_str,
        sample_rate,
        samples: Arc::from(samples),
    })
}

fn decode_wav(path: &Path) -> Result<(u32, Vec<f32>), String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| format!("WAV open failed: {e}"))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    if channels == 0 {
        return Err("WAV file has 0 channels".into());
    }

    let mono_or_interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("WAV float decode failed: {e}"))?,
        hound::SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample.saturating_sub(1))) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / max_val.max(1.0)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("WAV int decode failed: {e}"))?
        }
    };

    let frames = mono_or_interleaved.len() / channels;
    let mut stereo = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let base = f * channels;
        let l = mono_or_interleaved[base];
        let r = if channels >= 2 {
            mono_or_interleaved[base + 1]
        } else {
            l
        };
        stereo.push(l);
        stereo.push(r);
    }

    Ok((spec.sample_rate, stereo))
}

fn decode_mp3(path: &Path) -> Result<(u32, Vec<f32>), String> {
    let file = File::open(path).map_err(|e| format!("MP3 open failed: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    hint.with_extension("mp3");

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("MP3 probe failed: {e}"))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "MP3 file has no supported audio track".to_string())?;

    let track_id = track.id;
    let sample_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| "MP3 track missing sample rate".to_string())?;
    let channels = track
        .codec_params
        .channels
        .map(|c| c.count())
        .unwrap_or(2)
        .max(1);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("MP3 decoder init failed: {e}"))?;

    let mut stereo = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(format!("MP3 read error: {e}")),
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(format!("MP3 decode error: {e}")),
        };

        let spec = *decoded.spec();
        let buf = sample_buf.get_or_insert_with(|| {
            SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)
        });
        buf.copy_interleaved_ref(decoded);
        let data = buf.samples();
        let ch = spec.channels.count().max(channels).max(1);
        let frames = data.len() / ch;
        for f in 0..frames {
            let base = f * ch;
            let l = data[base];
            let r = if ch >= 2 { data[base + 1] } else { l };
            stereo.push(l);
            stereo.push(r);
        }
    }

    Ok((sample_rate, stereo))
}
