pub mod automation;
pub mod error;
pub mod ir;
pub mod tempo;

pub use automation::{AutomationTrack, CurveType, Keyframe, TimelineTime};
pub use error::MixError;
pub use ir::{
    AstOrigin, BeatGrid, BusId, CompiledMix, DeckId, EqBand, FilterMode, FilterParam, FxDefaults,
    ParamTarget, PitchMode, PlacementId, StemKind, SyncMode, TempoMode, TrackAsset, TrackId,
    TrackPlacement, TracklistMarker,
};
pub use tempo::{TempoCurveKind, TempoMap, TempoSegment};
