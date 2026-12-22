# Flux (Sampler)

Standalone VST plugin recreation of **Flux (Sampler)** from Oxide/RustyDAW, featuring a fast Serato Sample-style sample chopping and editing workflow.

## Features

- **Sample Loading (WAV & MP3):** Decodes stereo/mono WAV (`hound`) and MP3 (`symphonia`) audio off the audio thread and swaps immutable `Arc<[f32]>` buffers lock-free.
- **Chopping & Slice Markers:**
  - Grid slicing (even divisions up to 32 slices).
  - Transient slicing with configurable sensitivity and max slice count.
  - Manual cue/slice editing (add boundary, adjust start/end, remove, clear).
  - Sequential MIDI mapping starting from a configurable root note (default `C3` / MIDI 48).
- **Sample & Slice Editing:**
  - Per-slice and global reverse toggle, slice gain, and pitch (semitones).
  - Global pitch semitones, fine tune (cents), tempo sync with original BPM.
  - One-shot vs. gated playback and monophonic choke mode.
  - Attack/Release amplitude envelope with micro-fades to avoid clicks.
  - State-variable filter (Low-Pass / High-Pass) with cutoff and resonance.
  - Output gain and direct pad/slice auditioning.
- **Host Automation & State Persistence:**
  - Exposes key parameters as host-automatable VST parameters.
  - Implements `get_preset_data` / `load_preset_data` and `get_bank_data` / `load_bank_data` using JSON serialization so sample paths, slice markers, pitch/tempo/stretch settings, and edit parameters persist in DAW projects.
- **Real-Time Audio Safety:**
  - Zero heap allocations, zero mutex locks, and zero blocking I/O inside `process()`.
  - Lock-free parameter updates via `AtomicF32` / `AtomicU8` / `AtomicBool` and SPSC command ring buffer (`rtrb`).

## Build & Test

```bash
cargo check
cargo test
cargo build --release
```

The compiled VST plugin shared library is located at:
- Linux: `target/release/libflux_sampler.so`
- macOS: `target/release/libflux_sampler.dylib`
- Windows: `target/release/flux_sampler.dll`
