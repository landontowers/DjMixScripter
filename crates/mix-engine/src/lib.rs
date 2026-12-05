pub mod library;
pub mod locate;
pub mod metadata;
pub mod player;
pub mod renderer;
pub mod service;

pub use library::{
    LibraryEntry, LibraryIndex, LibrarySnapshot, LibraryTrackStatus, StemStatus, collect_flac_files,
};
pub use metadata::{
    export_metadata, format_cue_sheet, format_cue_timestamp, format_hms_timestamp,
    format_tracklist_json, format_tracklist_txt,
};
pub use player::{PreviewTransport, play_audio_blocking};
pub use renderer::{
    DecodedTrackStems, MixPlaybackEngine, RenderOptions, RenderedAudio, decode_mix_tracks,
    render_mix_range, render_mix_range_with_stems, render_placements_aligned, total_mix_beats,
};
pub use locate::TrackLocator;
pub use service::{EngineService, MissingTrack, ProjectSnapshot, path_for_script};
