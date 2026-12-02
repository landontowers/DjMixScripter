# DJ Set Mixing Scripter — Backend Architecture & Design Document

> **Status:** Proposed Design (Backend MVP Focus)  
> **Scope:** Rust backend engine, custom DSL + bidirectional AST, DSP pipeline, FLAC I/O, beatgrid analysis, CLI, and transport-agnostic API for the future GUI.  
> **Related:** [FEASIBILITY.md](file:///home/latowers/Documents/Repos/DjMixScripter/docs/FEASIBILITY.md) | [GUI_DESIGN.md](file:///home/latowers/Documents/Repos/DjMixScripter/docs/GUI_DESIGN.md)

---

## 1. Design Goals & Architectural Principles

1. **Single-Engine Reuse (v1 Offline → v1 Preview → v3 Live):** All audio processing runs through a pull-based, fixed-block `AudioGraph` (`process_block`). Offline rendering calls it in a tight loop; live preview and v3 live mixing call it from a `cpal` audio callback.
2. **Release-Grade Studio Quality:** Internal `f64` DSP states and summing, zero-delay-feedback (ZDF) filters with per-sample parameter smoothing, `librubberband` R3 pitch-locked time-stretching, `rubato` vinyl-style pitch-warping, automatic EBU R128 loudness leveling, and lookahead true-peak limiting.
3. **N-Deck / N-Bus Extensibility:** v1 exposes 2 decks (`A`, `B`) by default, but the mixer graph, DSL, and Timeline IR model decks and FX buses as dynamic named channels.
4. **Bidirectional DSL ↔ GUI Truth:** The `.mix` DSL file is the persistent source of truth. It parses into a **span-preserving AST**, compiles into a **Timeline IR**, and supports targeted AST patching from GUI slider/keyframe edits without destroying comments, formatting, or templates.
5. **Transport-Agnostic Backend API:** `mix-engine` exposes an async `EngineService` trait + event stream. `mix-cli` calls it directly; the future Tauri GUI (`mix-tauri`) wraps it in IPC commands.

---

## 2. Cargo Workspace Structure

```text
DjMixScripter/
├── Cargo.toml                  # Workspace manifest (GPLv3)
├── crates/
│   ├── mix-types/              # Pure data types: Timeline IR, DTOs, errors, IPC structs
│   ├── mix-analysis/           # FLAC decoding, beatgrid/downbeat/key analysis, waveform peaks, cache
│   ├── mix-dsp/                # AudioGraph, 64-bit DSP nodes, RubberBand FFI, Rubato, LUFS, Limiter
│   ├── mix-dsl/                # Lexer, span-preserving AST, template expander, IR compiler, AST patcher
│   ├── mix-engine/             # TempoMap, streaming track loader, render/preview/export, EngineService
│   └── mix-cli/                # CLI binary (`djmix render|preview|analyze|check|export-meta`)
└── docs/
    ├── FEASIBILITY.md
    ├── BACKEND_DESIGN.md
    └── GUI_DESIGN.md
```

**Dependency Direction:**
`mix-cli` → `mix-engine` → { `mix-dsl`, `mix-dsp`, `mix-analysis`, `mix-types` }  
`mix-types` has zero heavy audio/FFI dependencies so any frontend or tool crate can depend on it cheaply.

---

## 3. Core Data Model & Timeline IR (`mix-types`)

The **Timeline IR** (`CompiledMix`) is the flattened, sample-accurate representation consumed by `mix-engine`. Every IR node retains an optional `AstOrigin` (`node_id`, `SourceSpan`, `template_call_id`) so GUI interactions can trace back to the exact DSL source.

### 3.1 Key Structures

```rust
pub struct CompiledMix {
    pub sample_rate: u32,               // Default: 48_000
    pub target_lufs: f64,               // Default: -14.0 LUFS
    pub true_peak_ceiling_db: f64,      // Default: -1.0 dBTP
    pub decks: Vec<DeckId>,             // e.g. ["A", "B"] in v1; N-deck ready
    pub fx_buses: Vec<BusId>,           // e.g. ["echo", "reverb"]
    pub tracks: HashMap<TrackId, TrackAsset>,
    pub tempo_map: TempoMap,            // Global set tempo & smooth ramps
    pub placements: Vec<TrackPlacement>,
    pub automations: Vec<AutomationTrack>,
    pub markers: Vec<TracklistMarker>,  // For .cue / tracklist export
}

pub struct TrackAsset {
    pub id: TrackId,
    pub path: PathBuf,
    pub duration_samples: u64,
    pub sample_rate: u32,
    pub integrated_lufs: f64,
    pub beatgrid: BeatGrid,
}

pub struct BeatGrid {
    pub bpm: f64,
    pub first_downbeat_sec: f64,        // Exact anchor for Bar 1, Beat 1
    pub time_signature: (u8, u8),       // Default (4, 4)
    pub key: Option<String>,            // e.g. "8A" (Camelot)
    pub custom_beats_sec: Option<Vec<f64>>, // Optional dynamic/manual grid
}

pub struct TrackPlacement {
    pub id: PlacementId,
    pub track_id: TrackId,
    pub deck: DeckId,
    pub set_start_beat: f64,            // Where on the set timeline it begins
    pub track_cue_in_beat: f64,         // Where inside the source track to start
    pub duration_beats: f64,            // Length on timeline
    pub pitch_mode: PitchMode,          // KeyLock (RubberBand) | VinylWarp (Rubato)
    pub sync_mode: SyncMode,            // Beatmatched | FreeRun
    pub gain_trim_db: f64,              // Manual override on top of LUFS match
    pub origin: Option<AstOrigin>,
}
```

### 3.2 Timecoded Automation Curves

Every mixer slider, EQ knob, filter cutoff, and FX parameter is driven by an `AutomationTrack`:

```rust
pub enum ParamTarget {
    DeckGain { deck: DeckId },
    DeckFader { deck: DeckId },
    DeckEq { deck: DeckId, band: EqBand },         // Low | Mid | High | (MidLow/MidHigh)
    DeckFilter { deck: DeckId, param: FilterParam }, // CutoffHz | ResonanceQ | Mix | Mode
    DeckSend { deck: DeckId, bus: BusId },
    DeckInsertFx { deck: DeckId, fx_id: String, param: String },
    Crossfader { position: () },                   // -1.0 (A) .. +1.0 (B)
    BusParam { bus: BusId, param: String },
    MasterTempoBpm,
}

pub struct AutomationTrack {
    pub target: ParamTarget,
    pub keyframes: Vec<Keyframe>,
}

pub struct Keyframe {
    pub time: TimelineTime,             // Resolved to exact sample/beat at compile time
    pub value: f64,                     // Normalized or physical unit
    pub curve: CurveType,               // Segment leading INTO next keyframe
    pub origin: Option<AstOrigin>,
}

pub enum CurveType {
    Linear,
    SCurve,                             // Cosine / smoothstep
    Exponential { tension: f64 },
    Logarithmic { tension: f64 },
    Step,
}
```

---

## 4. Tempo Map & Sample-Accurate Beatmatching

Supporting **smooth tempo ramps** (e.g., 124 BPM → 128 BPM over 16 bars) without two beatmatched tracks drifting apart requires integrating the tempo curve rather than multiplying `60.0 / bpm`.

### 4.1 `TempoMap` Math
- The `TempoMap` consists of ordered `TempoSegment`s over set beats $[b_0, b_1]$:
  - **Constant:** $B(b) = B_0 \implies \Delta t = \frac{b - b_0}{B_0 / 60}$
  - **Linear Ramp:** $B(b) = B_0 + m (b - b_0)$ where $m = \frac{B_1 - B_0}{b_1 - b_0}$:
    $$\Delta t(b) = 60 \int_{b_0}^{b} \frac{du}{B_0 + m(u - b_0)} = \frac{60}{m} \ln\left(\frac{B(b)}{B_0}\right)$$
  - **S-Curve Ramp:** Evaluated via fine piecewise-linear subdivision (e.g., 64 sub-steps per beat) with precomputed cumulative time lookup table for $O(\log N)$ bidirectional `beat_to_sample(b)` and `sample_to_beat(s)` conversion.
- **Per-Block Stretcher Ratio:**
  - At block start sample $s$, the engine queries $b_{\text{start}} = \text{sample\_to\_beat}(s)$ and $b_{\text{end}} = \text{sample\_to\_beat}(s + N)$.
  - For a beatmatched track with native $\text{BPM}_{\text{src}}$:
    - $\text{source\_beats\_needed} = b_{\text{end}} - b_{\text{start}}$
    - $\text{source\_samples\_needed} = \text{source\_beats\_needed} \times \frac{60 \cdot f_s}{\text{BPM}_{\text{src}}}$
    - Instantaneous time-stretch ratio for the block: $\text{ratio} = \frac{N}{\text{source\_samples\_needed}}$.
  - Because `beat_to_sample` is exact and cumulative, **two tracks locked to the same `TempoMap` stay phase-aligned to within < 1 sample across arbitrary tempo ramps**.

---

## 5. Custom DSL & Bidirectional Sync (`mix-dsl`)

### 5.1 DSL Syntax Design
Declarative, block-structured `.mix` format with first-class musical time, presets, templates, and explicit curves:

```hcl
set {
  sample_rate = 48000
  target_lufs = -14.0
  default_pitch_mode = key_lock
  initial_bpm = 124.0
}

# Track declarations (auto-analyzed on first load, overridable here)
track t1 "music/track_one.flac" {
  bpm = 124.0
  downbeat = 0:00.412s
  gain_trim = -0.5dB
}

track t2 "music/track_two.flac" {
  bpm = 126.0
  downbeat = 0:01.105s
}

# Reusable filter/FX preset
preset warm_hpf : filter {
  mode = hpf
  resonance = 0.35
}

# Reusable transition template (expands into automation curves)
template bass_swap(from_deck, to_deck, bars = 16, curve = s_curve) {
  ramp deck[to_deck].fader   from 0%   at +0b          to 100% at +bars*0.5b curve curve
  ramp deck[from_deck].eq.low from 100% at +bars*0.5b-1b to 0%  at +bars*0.5b+1b curve linear
  ramp deck[to_deck].eq.low  from 0%   at +bars*0.5b-1b to 100% at +bars*0.5b+1b curve linear
  ramp deck[from_deck].fader from 100% at +bars*0.5b    to 0%   at +bars*1b   curve curve
}

timeline {
  # Place Track 1 on Deck A at Bar 1, Beat 1
  play t1 on deck A at bar 1.1 {
    cue_in = bar 1.1
    duration = 64b
  }

  # Place Track 2 on Deck B starting at Bar 49.1
  play t2 on deck B at bar 49.1 {
    cue_in = bar 9.1
    duration = 72b
    pitch_mode = key_lock
  }

  # Apply transition template at Bar 49.1
  at bar 49.1 {
    apply bass_swap(from_deck = A, to_deck = B, bars = 16)
    ramp tempo from 124.0 at +0b to 126.0 at +16b curve s_curve
  }

  # Explicit manual timecoded slider override (example)
  at bar 65.1 {
    use preset warm_hpf on deck B
    ramp deck[B].filter.cutoff from 20Hz at 03:10.000s to 800Hz at 03:18.000s curve exp
  }
}
```

### 5.2 Musical Time Resolution
Supported time literals:
- **Absolute musical:** `bar 32` or `bar 32.1` (1-indexed bar and beat, fractional beats like `32.25` supported).
- **Relative musical:** `+16b` or `-2b` (resolved relative to the enclosing `at <time>` block).
- **Wall-clock fallback:** `03:10.000s` or `190.5s` (converted to beats via `TempoMap` or kept as exact sample time for non-beatmatched events).

### 5.3 Bidirectional AST Patching
- **Parser:** Built with `rowan` (lossless Concrete Syntax Tree—the same tech used by `rust-analyzer`) or `winnow` with byte-span tracking.
- **Zero-Loss Edits:** Every `Keyframe`, `TrackPlacement`, and `TemplateCall` in the Timeline IR stores its `AstNodeId` / `ByteSpan`.
- **Supported GUI → DSL Mutations:**
  1. `UpdateKeyframe { node_id, new_time, new_value, new_curve }` → rewrites only that keyframe's tokens in the CST.
  2. `InsertKeyframe` / `DeleteKeyframe` → inserts/removes a `ramp` point inside the owning `at` or `deck` block.
  3. `UpdateTemplateArg { call_id, arg_name, new_val }` → updates the parameter passed to `apply bass_swap(...)`.
  4. `UnrollTemplate { call_id }` → replaces `apply bass_swap(...)` in the `.mix` file with its expanded `ramp` statements so the user can hand-edit individual curves.

---

## 6. Audio Graph & DSP Pipeline (`mix-dsp`)

### 6.1 Block-Based Graph Topology
Internal processing runs in fixed blocks (default `512` frames, `48_000 Hz`, stereo `f64` internal precision).

```text
[Deck N]
  ├── Streaming FLAC Reader (background decode ringbuf)
  ├── Time-Stretcher (RubberBand R3 FFI | Rubato Sinc)
  ├── Looper / Beat-Repeat (beat-synced ring buffer)
  ├── Auto-LUFS Gain + Manual Trim
  ├── 3-Band / 4-Band Isolator EQ (Linkwitz-Riley 24dB/oct) OR Standard DJ EQ
  ├── ZDF State-Variable Filter (LPF / HPF / BPF, resonant, 2x oversampled)
  ├── Insert FX Chain (Phaser, Flanger, Bitcrusher, Tremolo/Gate)
  ├── Channel Fader + Crossfader Assign (A / Thru / B)
  └── Post-Fader Aux Sends ──► [FX Bus 1: Tempo-Synced Ping-Pong Echo] ──┐
                           └──► [FX Bus 2: Algorithmic / Convolution Reverb] ─┼──► [Master Bus]
                                                                                     ├── Master Sum (f64)
                                                                                     ├── Bus Glue Compressor (optional)
                                                                                     └── Lookahead True-Peak Limiter (-1.0 dBTP)
                                                                                           └──► [FLAC Encoder | cpal Output]
```

### 6.2 Release-Grade DSP Requirements
- **Zero Zipper Noise:** All continuous parameters (fader, EQ gain, filter cutoff, resonance, send level) pass through a per-sample `OnePole` / linear ramp smoother over the block.
- **True-Kill Isolator EQ:** 4th-order Linkwitz-Riley (`LR4`) crossover network splits signal into Low / Mid / High bands that sum flat (`0 dB` phase-coherent) when all knobs are at 12 o'clock, and attenuate cleanly to $-\infty$ dB at 0%.
- **Post-Fader FX Sends:** Echo and Reverb buses sit *after* the channel fader. Pulling a deck's fader to 0% cuts the dry signal while letting the delay/reverb tail ring out naturally.
- **V3 Live Readiness:**
  - `AudioGraph` owns pre-allocated scratch buffers (zero heap allocations inside `process_block`).
  - Live mode (v3) feeds parameter updates via a lock-free SPSC ring buffer (`rtrb`), while offline/preview mode evaluates `AutomationTrack`s at the current block sample index.

---

## 7. Analysis, Streaming I/O, Previewing & Exports

### 7.1 Track Analysis & Caching (`mix-analysis`)
- **Analyzers:**
  - `beat-this-rs` (ONNX) for high-accuracy beat & downbeat ("bar 1") timestamps.
  - `stratum-dsp` for BPM cross-check, Chroma/Camelot key detection, and drift diagnostics.
  - `ebur128` for integrated LUFS and true-peak measurement.
  - Peak-pyramid generator (multi-resolution min/max/RMS buckets for fast GUI waveform rendering).
- **Cache:** Stored per file hash (BLAKE3 of path + size + mtime or audio header) in `~/.cache/djmixscripter/` as fast binary/JSON so re-opening a project is instant.

### 7.2 Streaming FLAC Reader & Writer (`mix-engine`)
- **Reader:** `symphonia` decodes only tracks active within `[cursor - 2s, cursor + 10s]` on a dedicated worker thread, keeping memory bounded (< 150 MB even for 3-hour sets).
- **Writer:** `flacenc` (24-bit FLAC output by default, configurable compression level).

### 7.3 Debugging, Previewing & Metadata Export
- **Transition / Range Export:** `render_range(start, end, output_path)` renders any time window or named transition (with configurable pre-roll/post-roll, e.g., ±4 bars) to FLAC in seconds.
- **Direct Playback:** `play_range(start, end)` streams `AudioGraph` directly to the OS audio device via `cpal` with live pause/seek/loop-transition support.
- **Click-Track Verification Mode:** Optional `--click-track` flag mixes a subtle metronome click on beat 1/2/3/4 per deck so users can verify beatgrids by ear in seconds.
- **Metadata Export:**
  - `.cue` sheet (standard `FILE "..." FLAC`, `TRACK 01 AUDIO`, `TITLE`, `PERFORMER`, `INDEX 01 MM:SS:FF`).
  - `.txt` / `.json` tracklist with exact rendered timestamps and transition durations.

---

## 8. Backend Service API (`EngineService`)

The backend exposes a clean async Rust API (`mix-engine::EngineService`) that `mix-cli` uses directly and `mix-tauri` wraps 1:1 in Tauri commands/events:

| Category | Methods / Events |
| :--- | :--- |
| **Project & DSL** | `load_script(path)` → `ProjectSnapshot` (IR + diagnostics + AST map)<br>`update_script_text(text)` → re-parse & re-compile<br>`apply_ast_patch(patch)` → patches `.mix` file + returns updated IR |
| **Analysis** | `analyze_track(path)` → `TrackAnalysis` (BPM, downbeat, key, LUFS)<br>`get_waveform_peaks(track_id, start, end, buckets)` |
| **Preview / Transport** | `play_range(start, end, options)` / `pause()` / `seek(time)` / `stop()`<br>`set_solo_deck(deck_id)` / `toggle_click_track(bool)` |
| **Rendering & Export** | `render_full(output_flac_path)`<br>`render_range(start, end, output_flac_path)`<br>`export_metadata(cue_path, json_path)` |
| **Event Stream** | `Progress { job_id, percent, eta }`, `PlaybackCursor { sample, beat }`, `ClipWarning { sample, db }`, `Diagnostics(Vec<DslError>)` |

---

## 9. Backend MVP Milestones & Verification

1. **M1 — DSP & Tempo Core:** `mix-types` + `mix-dsp` (`RubberBand` FFI, `rubato`, LR4 isolator EQ, ZDF-SVF filter, `ebur128`, true-peak limiter) + `TempoMap` math.
   - *Verify:* Unit tests for `beat_to_sample` / `sample_to_beat` round-trips across ramps; null-test LR4 crossover unity sum; verify 0 dBTP ceiling on limiter.
2. **M2 — Analysis & Streaming FLAC:** `mix-analysis` (`beat-this-rs`, `stratum-dsp`, cache) + streaming `symphonia` reader + `flacenc` writer.
   - *Verify:* Analyze test FLACs, render 2-track beatmatched blend with tempo ramp, verify with `--click-track`.
3. **M3 — Custom DSL & Bidirectional AST:** `mix-dsl` parser, template/preset expander, IR compiler, and CST patcher.
   - *Verify:* Golden tests for DSL → IR compilation; round-trip tests ensuring `apply_ast_patch` preserves comments and formatting.
4. **M4 — `EngineService` & `mix-cli`:** Full CLI (`render`, `preview`, `analyze`, `check`, `export-meta`) + `cpal` playback + `.cue` export.
   - *Verify:* End-to-end 10-minute test mix rendered to 24-bit FLAC + `.cue` sheet + live transition preview via CLI.
