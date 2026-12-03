use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::automation::AutomationTrack;
use crate::tempo::TempoMap;

pub type TrackId = String;
pub type DeckId = String;
pub type BusId = String;
pub type PlacementId = u64;

/// Traces an IR node back to its source in the `.mix` DSL for bidirectional GUI patching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstOrigin {
    pub node_id: u64,
    pub byte_start: usize,
    pub byte_end: usize,
    pub template_call_id: Option<u64>,
}

/// Time-stretching mode for a placed track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PitchMode {
    /// Pitch-preserving time stretch (Master Tempo via Rubber Band R3).
    #[default]
    KeyLock,
    /// Vinyl-style speed/pitch coupled resampling (via Rubato).
    VinylWarp,
}

/// Whether a placement locks to the global `TempoMap` or plays at native speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SyncMode {
    #[default]
    Beatmatched,
    FreeRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EqBand {
    Low,
    Mid,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum FilterMode {
    #[default]
    Bypass,
    LowPass,
    HighPass,
    BandPass,
    Notch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FilterParam {
    CutoffHz,
    ResonanceQ,
    Mix,
}

/// Target parameter controlled by a timecoded `AutomationTrack`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ParamTarget {
    DeckGain { deck: DeckId },
    DeckFader { deck: DeckId },
    DeckEq { deck: DeckId, band: EqBand },
    DeckFilter { deck: DeckId, param: FilterParam },
    DeckFilterMode { deck: DeckId },
    DeckSend { deck: DeckId, bus: BusId },
    DeckInsertFx { deck: DeckId, fx_id: String, param: String },
    Crossfader,
    BusParam { bus: BusId, param: String },
    MasterTempoBpm,
}

/// Musical beatgrid and harmonic metadata for a source audio track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatGrid {
    pub bpm: f64,
    pub first_downbeat_sec: f64,
    pub time_signature: (u8, u8),
    pub key: Option<String>,
    pub custom_beats_sec: Option<Vec<f64>>,
}

/// Analyzed audio asset metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackAsset {
    pub id: TrackId,
    pub path: PathBuf,
    pub duration_samples: u64,
    pub sample_rate: u32,
    pub integrated_lufs: f64,
    pub beatgrid: BeatGrid,
}

/// A track scheduled onto a deck along the set timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackPlacement {
    pub id: PlacementId,
    pub track_id: TrackId,
    pub deck: DeckId,
    pub set_start_beat: f64,
    pub track_cue_in_beat: f64,
    pub duration_beats: f64,
    pub pitch_mode: PitchMode,
    pub sync_mode: SyncMode,
    pub gain_trim_db: f64,
    pub origin: Option<AstOrigin>,
}

/// Tracklist / `.cue` marker generated from placements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TracklistMarker {
    pub title: String,
    pub performer: Option<String>,
    pub start_beat: f64,
    pub start_sec: f64,
}

/// Whether set tempo automatically crossfades between overlapping songs or uses a manual override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TempoMode {
    #[default]
    AutoCrossfade,
    Manual,
}

/// Flattened, sample-accurate Timeline IR consumed by `mix-engine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledMix {
    pub sample_rate: u32,
    pub target_lufs: f64,
    pub true_peak_ceiling_db: f64,
    pub tempo_mode: TempoMode,
    pub decks: Vec<DeckId>,
    pub fx_buses: Vec<BusId>,
    pub tracks: HashMap<TrackId, TrackAsset>,
    pub tempo_map: TempoMap,
    pub placements: Vec<TrackPlacement>,
    pub automations: Vec<AutomationTrack>,
    pub markers: Vec<TracklistMarker>,
}

impl Default for CompiledMix {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            target_lufs: -14.0,
            true_peak_ceiling_db: -1.0,
            tempo_mode: TempoMode::AutoCrossfade,
            decks: vec!["A".to_string(), "B".to_string()],
            fx_buses: vec!["echo".to_string(), "reverb".to_string()],
            tracks: HashMap::new(),
            tempo_map: TempoMap::constant(124.0),
            placements: Vec::new(),
            automations: Vec::new(),
            markers: Vec::new(),
        }
    }
}
