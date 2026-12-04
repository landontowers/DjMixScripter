#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use mix_analysis::PeakBucket;
use mix_dsl::song_edit::{self, SongPart};
use mix_dsl::{AstPatch, DslError};
use mix_engine::{
    EngineService, LibraryIndex, LibrarySnapshot, PreviewTransport, ProjectSnapshot, RenderOptions,
};
use mix_types::{AstOrigin, CompiledMix, TrackPlacement};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};

struct LibraryWorker {
    cache_dir: PathBuf,
    index: Mutex<LibraryIndex>,
    wake: Condvar,
    app: Mutex<Option<tauri::AppHandle>>,
}

impl LibraryWorker {
    fn new(cache_dir: PathBuf) -> Result<Arc<Self>, String> {
        let cache = mix_analysis::AnalysisCache::new(cache_dir.clone()).map_err(|e| e.to_string())?;
        let index_path = cache_dir.join("library").join("index.json");
        let index = LibraryIndex::load_or_new(index_path, &cache);
        Ok(Arc::new(Self {
            cache_dir,
            index: Mutex::new(index),
            wake: Condvar::new(),
            app: Mutex::new(None),
        }))
    }

    fn emit_snapshot(&self, snap: &LibrarySnapshot) {
        if let Ok(guard) = self.app.lock() {
            if let Some(app) = guard.as_ref() {
                let _ = app.emit("library-updated", snap);
            }
        }
    }

    fn start(self: &Arc<Self>, app_handle: tauri::AppHandle) {
        if let Ok(mut guard) = self.app.lock() {
            *guard = Some(app_handle);
        }
        let worker = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("mix-library-analyzer".into())
            .spawn(move || {
                let Ok(cache) = mix_analysis::AnalysisCache::new(worker.cache_dir.clone()) else {
                    return;
                };
                loop {
                    let (path, active_snap) = {
                        let Ok(mut guard) = worker.index.lock() else {
                            return;
                        };
                        let next = loop {
                            if let Some(p) = guard.next_pending() {
                                break p;
                            }
                            guard = match worker.wake.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        };
                        (next, guard.snapshot())
                    };
                    worker.emit_snapshot(&active_snap);

                    let result = cache.load_or_analyze("library".into(), Path::new(&path));
                    let done_snap = {
                        let Ok(mut guard) = worker.index.lock() else {
                            return;
                        };
                        match result {
                            Ok(analyzed) => guard.mark_ready(&path, &analyzed),
                            Err(e) => guard.mark_failed(&path, e.to_string()),
                        }
                        guard.snapshot()
                    };
                    worker.emit_snapshot(&done_snap);
                }
            });
    }

    fn snapshot(&self) -> Result<LibrarySnapshot, String> {
        let guard = self.index.lock().map_err(|e| e.to_string())?;
        Ok(guard.snapshot())
    }

    fn import_paths(&self, inputs: &[PathBuf]) -> Result<LibrarySnapshot, String> {
        let cache =
            mix_analysis::AnalysisCache::new(self.cache_dir.clone()).map_err(|e| e.to_string())?;
        let (queued, snap) = {
            let mut guard = self.index.lock().map_err(|e| e.to_string())?;
            let queued = guard.import_paths(&cache, inputs);
            (queued, guard.snapshot())
        };
        if queued > 0 {
            self.wake.notify_all();
        }
        self.emit_snapshot(&snap);
        Ok(snap)
    }

    fn remove_track(&self, path: &str) -> Result<LibrarySnapshot, String> {
        let snap = {
            let mut guard = self.index.lock().map_err(|e| e.to_string())?;
            guard.remove_track(path);
            guard.snapshot()
        };
        self.emit_snapshot(&snap);
        Ok(snap)
    }

    fn refresh_after_cache_clear(&self) {
        if let Ok(cache) = mix_analysis::AnalysisCache::new(self.cache_dir.clone()) {
            let (queued, snap) = {
                let Ok(mut guard) = self.index.lock() else {
                    return;
                };
                let queued = guard.refresh_cache_status(&cache);
                (queued, guard.snapshot())
            };
            if queued > 0 {
                self.wake.notify_all();
            }
            self.emit_snapshot(&snap);
        }
    }
}

struct AppState {
    engine: Arc<Mutex<EngineService>>,
    live_mix: Arc<std::sync::RwLock<(u64, CompiledMix)>>,
    transport: Arc<Mutex<Option<PreviewTransport>>>,
    playback_offset_sec: Arc<Mutex<f64>>,
    library: Arc<LibraryWorker>,
}

#[derive(Debug, Deserialize)]
struct RenderOptionsDto {
    block_size: usize,
    click_track: bool,
    solo_deck: Option<String>,
    #[serde(default)]
    muted_decks: Vec<String>,
}

impl From<RenderOptionsDto> for RenderOptions {
    fn from(d: RenderOptionsDto) -> Self {
        Self {
            block_size: d.block_size,
            click_track: d.click_track,
            solo_deck: d.solo_deck,
            muted_decks: d.muted_decks,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
enum AstPatchDto {
    ReplaceSpan {
        byte_start: usize,
        byte_end: usize,
        replacement: String,
    },
    UpdateKeyframe {
        origin: AstOrigin,
        replacement: String,
    },
    DeleteKeyframe {
        origin: AstOrigin,
    },
    InsertRampPoint {
        stmt_id: u64,
        after_node_id: u64,
        replacement: String,
    },
    ConnectKeyframes {
        left: AstOrigin,
        right: AstOrigin,
    },
    ExtendFromPoint {
        anchor: AstOrigin,
        replacement: String,
        beat_is_after: bool,
    },
    DeleteStatements {
        ids: Vec<u64>,
    },
    UnrollTemplate {
        call_id: u64,
    },
}

impl From<AstPatchDto> for AstPatch {
    fn from(d: AstPatchDto) -> Self {
        match d {
            AstPatchDto::ReplaceSpan {
                byte_start,
                byte_end,
                replacement,
            } => AstPatch::ReplaceSpan {
                byte_start,
                byte_end,
                replacement,
            },
            AstPatchDto::UpdateKeyframe {
                origin,
                replacement,
            } => AstPatch::UpdateKeyframe {
                origin,
                replacement,
            },
            AstPatchDto::DeleteKeyframe { origin } => AstPatch::DeleteKeyframe { origin },
            AstPatchDto::InsertRampPoint {
                stmt_id,
                after_node_id,
                replacement,
            } => AstPatch::InsertRampPoint {
                stmt_id,
                after_node_id,
                replacement,
            },
            AstPatchDto::ConnectKeyframes { left, right } => {
                AstPatch::ConnectKeyframes { left, right }
            }
            AstPatchDto::ExtendFromPoint {
                anchor,
                replacement,
                beat_is_after,
            } => AstPatch::ExtendFromPoint {
                anchor,
                replacement,
                beat_is_after,
            },
            AstPatchDto::DeleteStatements { ids } => AstPatch::DeleteStatements { ids },
            AstPatchDto::UnrollTemplate { call_id } => AstPatch::UnrollTemplate { call_id },
        }
    }
}

#[derive(Debug, Serialize)]
struct PlaybackCursorDto {
    sample: usize,
    sec: f64,
    beat: f64,
    bpm: f64,
    is_playing: bool,
}

#[derive(Debug, Serialize)]
struct BeatPositionDto {
    sec: f64,
    bpm: f64,
}

fn last_project_file() -> PathBuf {
    default_cache_dir().join("last_project.txt")
}

fn save_last_project(path: &Path) {
    let file = last_project_file();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(file, path.to_string_lossy().as_bytes());
}

#[tauri::command]
fn open_project(state: State<'_, AppState>, path: String) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.load_script(Path::new(&path)).map_err(|e| e.to_string())?;
    save_last_project(Path::new(&path));
    Ok(snap)
}

#[tauri::command]
fn new_project(state: State<'_, AppState>, path: String) -> Result<ProjectSnapshot, String> {
    let starter = r#"set {
  sample_rate = 44100
  target_lufs = -14.0
  default_pitch_mode = key_lock
  initial_bpm = 128.0
  deck_count = 2
}

timeline {
}
"#;
    std::fs::write(&path, starter).map_err(|e| e.to_string())?;
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.load_script(Path::new(&path)).map_err(|e| e.to_string())?;
    save_last_project(Path::new(&path));
    Ok(snap)
}

#[tauri::command]
fn open_last_project(state: State<'_, AppState>) -> Result<Option<ProjectSnapshot>, String> {
    let Ok(raw) = std::fs::read_to_string(last_project_file()) else {
        return Ok(None);
    };
    let path_str = raw.trim();
    if path_str.is_empty() {
        return Ok(None);
    }
    let path = Path::new(path_str);
    if !path.exists() {
        return Ok(None);
    }
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    match eng.load_script(path) {
        Ok(snap) => Ok(Some(snap)),
        Err(_) => Ok(None),
    }
}

#[tauri::command]
fn set_echo_time(state: State<'_, AppState>, beats: f64) -> Result<ProjectSnapshot, String> {
    let beats = beats.clamp(0.0625, 4.0);
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let text = snap.script_text;

    let ast = mix_dsl::parse_script(&text).map_err(|e| e.to_string())?;
    let mut patched = None;
    for item in &ast.items {
        if let mix_dsl::ast::TopItem::Set(assigns) = &item.node {
            if let Some(et) = assigns.iter().find(|a| a.key == "echo_time") {
                patched = Some(AstPatch::ReplaceSpan {
                    byte_start: et.value.span.start,
                    byte_end: et.value.span.end,
                    replacement: format!("{beats:.4}b"),
                });
            } else {
                patched = Some(AstPatch::ReplaceSpan {
                    byte_start: item.span.end - 1,
                    byte_end: item.span.end - 1,
                    replacement: format!("  echo_time = {beats:.4}b\n"),
                });
            }
            break;
        }
    }

    let patch = patched.unwrap_or_else(|| AstPatch::ReplaceSpan {
        byte_start: 0,
        byte_end: 0,
        replacement: format!("set {{\n  echo_time = {beats:.4}b\n}}\n\n"),
    });
    eng.apply_ast_patch(patch).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_fx_default(
    state: State<'_, AppState>,
    key: String,
    value: f64,
) -> Result<ProjectSnapshot, String> {
    // (key, min, max, DSL suffix)
    const KEYS: &[(&str, f64, f64, &str)] = &[
        ("echo_time", 0.0625, 4.0, "b"),
        ("echo_feedback", 0.0, 0.95, ""),
        ("echo_damping", 0.0, 0.95, ""),
        ("reverb_size", 0.1, 0.96, ""),
        ("reverb_damping", 0.0, 0.95, ""),
        ("gate_rate", 0.0625, 4.0, ""),
        ("gate_duty", 0.1, 0.9, ""),
        ("roll_beats", 0.0625, 4.0, ""),
        ("crush_bits", 2.0, 24.0, ""),
        ("crush_downsample", 1.0, 32.0, ""),
        ("drive_amount", 1.0, 10.0, ""),
        ("flanger_rate", 0.05, 5.0, ""),
        ("flanger_feedback", -0.85, 0.85, ""),
        ("phaser_rate", 0.05, 5.0, ""),
        ("phaser_feedback", -0.85, 0.85, ""),
        ("chorus_rate", 0.05, 5.0, ""),
        ("chorus_depth", 0.5, 12.0, ""),
        ("duck_rate", 0.25, 4.0, ""),
        ("duck_release", 0.15, 0.95, ""),
        ("autopan_rate", 0.25, 8.0, ""),
        ("tremolo_rate", 0.125, 4.0, ""),
        ("shimmer_beats", 0.0625, 4.0, ""),
        ("shimmer_feedback", 0.0, 0.95, ""),
        ("riser_res", 0.5, 8.0, ""),
        ("lpf_res", 0.5, 8.0, ""),
        ("hpf_res", 0.5, 8.0, ""),
    ];
    let &(_, lo, hi, suffix) = KEYS
        .iter()
        .find(|(k, ..)| *k == key.as_str())
        .ok_or_else(|| format!("unknown effect setting '{key}'"))?;
    let v = value.clamp(lo, hi);

    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let text = snap.script_text;
    let ast = mix_dsl::parse_script(&text).map_err(|e| e.to_string())?;

    let rendered = format!("{v:.4}{suffix}");
    let mut patched = None;
    for item in &ast.items {
        if let mix_dsl::ast::TopItem::Set(assigns) = &item.node {
            if let Some(a) = assigns.iter().find(|a| a.key == key) {
                patched = Some(AstPatch::ReplaceSpan {
                    byte_start: a.value.span.start,
                    byte_end: a.value.span.end,
                    replacement: rendered.clone(),
                });
            } else {
                patched = Some(AstPatch::ReplaceSpan {
                    byte_start: item.span.end - 1,
                    byte_end: item.span.end - 1,
                    replacement: format!("  {key} = {rendered}\n"),
                });
            }
            break;
        }
    }
    let patch = patched.unwrap_or_else(|| AstPatch::ReplaceSpan {
        byte_start: 0,
        byte_end: 0,
        replacement: format!("set {{\n  {key} = {rendered}\n}}\n\n"),
    });
    eng.apply_ast_patch(patch).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_deck_count(state: State<'_, AppState>, count: usize) -> Result<ProjectSnapshot, String> {
    let count = count.clamp(1, 4);
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let text = snap.script_text;

    let ast = mix_dsl::parse_script(&text).map_err(|e| e.to_string())?;
    let mut patched = None;
    for item in &ast.items {
        if let mix_dsl::ast::TopItem::Set(assigns) = &item.node {
            if let Some(dc) = assigns.iter().find(|a| a.key == "deck_count") {
                patched = Some(AstPatch::ReplaceSpan {
                    byte_start: dc.value.span.start,
                    byte_end: dc.value.span.end,
                    replacement: count.to_string(),
                });
            } else {
                patched = Some(AstPatch::ReplaceSpan {
                    byte_start: item.span.end - 1,
                    byte_end: item.span.end - 1,
                    replacement: format!("  deck_count = {count}\n"),
                });
            }
            break;
        }
    }

    let patch = patched.unwrap_or_else(|| AstPatch::ReplaceSpan {
        byte_start: 0,
        byte_end: 0,
        replacement: format!("set {{\n  deck_count = {count}\n}}\n\n"),
    });
    eng.apply_ast_patch(patch).map_err(|e| e.to_string())
}

fn build_add_song_script(
    text: &str,
    snap: &CompiledMix,
    track_id: &str,
    script_path_text: &str,
    deck: &str,
    start_beat: Option<f64>,
    bpm: f64,
    downbeat: f64,
    dur_samples: u64,
    sample_rate: u32,
) -> Result<String, String> {
    let dur_sec = dur_samples as f64 / sample_rate.max(1) as f64;
    let downbeat_beats = (downbeat * bpm / 60.0).max(0.0);
    let dur_beats = ((dur_sec * bpm / 60.0).max(4.0)).round();

    let decks_empty = snap.placements.is_empty();
    let place_beat = match start_beat {
        Some(b) => (b - downbeat_beats).max(0.0),
        None => {
            // Place the song's first downbeat on the earliest measure boundary (>= min_start)
            // that leaves room before it for the track's pre-downbeat intro (`downbeat_beats`).
            let min_start = snap
                .placements
                .iter()
                .filter(|p| p.deck == deck)
                .map(|p| p.set_start_beat + p.duration_beats)
                .fold(0.0_f64, f64::max);
            let bars = if min_start <= 1e-4 && downbeat_beats <= 1e-4 {
                0.0
            } else {
                ((min_start + downbeat_beats - 1e-4) / 4.0).ceil()
            };
            let first_bar_beat = (bars * 4.0).max(0.0);
            (first_bar_beat - downbeat_beats).max(0.0)
        }
    };
    let cue_in_str = mix_dsl::song_edit::fmt_signed_beats(-downbeat_beats);
    let start_str = mix_dsl::song_edit::fmt_beats(place_beat);

    let escaped_path = script_path_text.replace('\\', "\\\\").replace('"', "\\\"");
    let track_decl = format!(
        "track {track_id} \"{escaped_path}\" {{\n  bpm = {bpm:.2}\n  downbeat = {downbeat:.3}s\n}}\n\n"
    );
    let play_decl = format!(
        "  play {track_id} on deck {deck} at {start_str} {{\n    cue_in = {cue_in_str}\n    duration = {dur_beats:.1}b\n    pitch_mode = key_lock\n  }}\n"
    );

    let ast = mix_dsl::parse_script(text).map_err(|e| e.to_string())?;
    let timeline_item = ast
        .items
        .iter()
        .find(|i| matches!(i.node, mix_dsl::ast::TopItem::Timeline(_)))
        .ok_or_else(|| "script has no timeline { } block".to_string())?;

    let t_start = timeline_item.span.start;
    let t_end_inner = timeline_item.span.end - 1;

    let mut edits: Vec<(usize, usize, String)> = vec![
        (t_start, t_start, track_decl),
        (t_end_inner, t_end_inner, play_decl),
    ];

    // If no tracks are currently placed on any deck, default master initial_bpm to this first song's BPM.
    if decks_empty {
        let mut found_set = false;
        for item in &ast.items {
            if let mix_dsl::ast::TopItem::Set(assigns) = &item.node {
                found_set = true;
                if let Some(ib) = assigns.iter().find(|a| a.key == "initial_bpm") {
                    edits.push((ib.value.span.start, ib.value.span.end, format!("{bpm:.2}")));
                } else {
                    edits.push((item.span.end - 1, item.span.end - 1, format!("  initial_bpm = {bpm:.2}\n")));
                }
                break;
            }
        }
        if !found_set {
            edits.push((0, 0, format!("set {{\n  initial_bpm = {bpm:.2}\n}}\n\n")));
        }
    }

    edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut updated = text.to_string();
    let mut limit = usize::MAX;
    for (s, e, rep) in edits {
        if s <= e && e <= limit && e <= updated.len() {
            updated.replace_range(s..e, &rep);
            limit = s;
        }
    }
    Ok(updated)
}

#[tauri::command]
async fn add_song_to_deck(
    state: State<'_, AppState>,
    flac_path: String,
    deck: String,
    start_beat: Option<f64>,
) -> Result<ProjectSnapshot, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || {
        let cache = mix_analysis::AnalysisCache::new(default_cache_dir())
            .map_err(|e| e.to_string())?;
        let analyzed = cache
            .load_or_analyze("tmp".into(), Path::new(&flac_path))
            .map_err(|e| e.to_string())?;
        let mut eng = engine.lock().map_err(|e| e.to_string())?;
        let snap = eng.snapshot().map_err(|e| e.to_string())?;

        let raw_stem = Path::new(&flac_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("song");
        let mut base_id: String = raw_stem
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
            .collect();
        if base_id.is_empty() || base_id.chars().next().is_some_and(|c| !c.is_ascii_alphabetic()) {
            base_id = format!("t_{base_id}");
        }
        let mut track_id = base_id.clone();
        let mut n = 2;
        while snap.compiled.tracks.contains_key(&track_id) {
            track_id = format!("{base_id}_{n}");
            n += 1;
        }

        // Relative to the script where possible, so the project also opens on the other machine.
        let script_path_text = match snap.script_path.as_deref().and_then(Path::parent) {
            Some(dir) => mix_engine::path_for_script(dir, Path::new(&flac_path))
                .to_string_lossy()
                .into_owned(),
            None => flac_path.clone(),
        };

        let updated = build_add_song_script(
            &snap.script_text,
            &snap.compiled,
            &track_id,
            &script_path_text,
            &deck,
            start_beat,
            analyzed.asset.beatgrid.bpm,
            analyzed.asset.beatgrid.first_downbeat_sec,
            analyzed.asset.duration_samples,
            analyzed.asset.sample_rate,
        )?;

        if let Some(p) = &snap.script_path {
            std::fs::write(p, &updated).map_err(|e| e.to_string())?;
        }
        eng.update_script_text(&updated).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Runs a script edit against the current script and compiled mix, then compiles and saves
/// the result.
fn edit_script(
    state: &State<'_, AppState>,
    edit: impl FnOnce(&str, &CompiledMix) -> Result<String, DslError>,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let updated = edit(&snap.script_text, &snap.compiled).map_err(|e| e.to_string())?;
    eng.commit_script_text(&updated).map_err(|e| e.to_string())
}

fn find_placement(mix: &CompiledMix, placement_id: u64) -> Result<&TrackPlacement, DslError> {
    mix.placements
        .iter()
        .find(|p| p.id == placement_id)
        .ok_or_else(|| DslError::Patch(format!("placement {placement_id} not found")))
}

/// The id of the `play` statement behind a song placement.
fn play_id(mix: &CompiledMix, placement_id: u64) -> Result<u64, DslError> {
    match &find_placement(mix, placement_id)?.origin {
        Some(o) if o.template_call_id.is_none() => Ok(o.stmt_id),
        _ => Err(DslError::Patch(
            "this song is played from a template: unroll the template first".into(),
        )),
    }
}

/// A song's effect statements that start in `[from, to)` (mix beats), in script order.
fn effects_starting_in(starts: &HashMap<u64, f64>, from: f64, to: f64) -> Vec<u64> {
    let mut ids: Vec<u64> = starts
        .iter()
        .filter(|(_, b)| from <= **b && **b < to)
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable();
    ids
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlacementMoveInput {
    placement_id: u64,
    new_deck: String,
    new_start_beat: f64,
}

#[tauri::command]
fn move_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
    new_deck: String,
    new_start_beat: f64,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        song_edit::move_song(src, mix, placement_id, &new_deck, new_start_beat.max(0.0))
    })
}

#[tauri::command]
fn move_song_placements(
    state: State<'_, AppState>,
    moves: Vec<PlacementMoveInput>,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        let mapped: Vec<song_edit::SongMove> = moves
            .iter()
            .map(|m| song_edit::SongMove {
                placement_id: m.placement_id,
                new_deck: m.new_deck.clone(),
                new_start: m.new_start_beat.max(0.0),
            })
            .collect();
        song_edit::move_songs(src, mix, &mapped)
    })
}

#[tauri::command]
fn set_track_bpm(
    state: State<'_, AppState>,
    track_id: String,
    bpm: f64,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        song_edit::set_track_bpm(src, mix, &track_id, bpm)
    })
}

#[tauri::command]
fn reset_track_bpm(state: State<'_, AppState>, track_id: String) -> Result<ProjectSnapshot, String> {
    let detected = {
        let eng = state.engine.lock().map_err(|e| e.to_string())?;
        eng.detected_track_bpm(&track_id).map_err(|e| e.to_string())?
    };
    edit_script(&state, |src, mix| {
        song_edit::set_track_bpm(src, mix, &track_id, detected)
    })
}

fn update_set_tempo(
    state: &State<'_, AppState>,
    mode_str: Option<&str>,
    bpm_val: Option<f64>,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let text = snap.script_text;
    let ast = mix_dsl::parse_script(&text).map_err(|e| e.to_string())?;

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut found_set = false;

    for item in &ast.items {
        if let mix_dsl::ast::TopItem::Set(assigns) = &item.node {
            found_set = true;
            if let Some(m) = mode_str {
                if let Some(tm) = assigns.iter().find(|a| a.key == "tempo_mode") {
                    edits.push((tm.value.span.start, tm.value.span.end, m.to_string()));
                } else {
                    edits.push((
                        item.span.end - 1,
                        item.span.end - 1,
                        format!("  tempo_mode = {m}\n"),
                    ));
                }
            }
            if let Some(bpm) = bpm_val {
                let clamped = bpm.clamp(40.0, 240.0);
                if let Some(ib) = assigns.iter().find(|a| a.key == "initial_bpm") {
                    edits.push((ib.value.span.start, ib.value.span.end, format!("{clamped:.2}")));
                } else {
                    edits.push((
                        item.span.end - 1,
                        item.span.end - 1,
                        format!("  initial_bpm = {clamped:.2}\n"),
                    ));
                }
            }
            break;
        }
    }

    let mut updated = text.clone();
    if !found_set {
        let mut lines = String::new();
        if let Some(m) = mode_str {
            lines.push_str(&format!("  tempo_mode = {m}\n"));
        }
        if let Some(bpm) = bpm_val {
            lines.push_str(&format!("  initial_bpm = {:.2}\n", bpm.clamp(40.0, 240.0)));
        }
        if !lines.is_empty() {
            updated.insert_str(0, &format!("set {{\n{lines}}}\n\n"));
        }
    } else {
        edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let mut last_start = usize::MAX;
        for (s, e, rep) in edits {
            if e <= last_start && s <= e && e <= updated.len() {
                updated.replace_range(s..e, &rep);
                last_start = s;
            }
        }
    }

    if let Some(p) = &snap.script_path {
        std::fs::write(p, &updated).map_err(|e| e.to_string())?;
    }
    eng.update_script_text(&updated).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_tempo_mode(
    state: State<'_, AppState>,
    manual_bpm: Option<f64>,
) -> Result<ProjectSnapshot, String> {
    let mode_str = if manual_bpm.is_some() {
        "manual"
    } else {
        "auto_crossfade"
    };
    update_set_tempo(&state, Some(mode_str), manual_bpm)
}

#[tauri::command]
fn set_master_bpm(state: State<'_, AppState>, bpm: f64) -> Result<ProjectSnapshot, String> {
    update_set_tempo(&state, None, Some(bpm))
}

#[tauri::command]
fn set_placement_target_bpm(
    state: State<'_, AppState>,
    placement_id: u64,
    target_bpm: Option<f64>,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        song_edit::set_song_target_bpm(src, play_id(mix, placement_id)?, target_bpm)
    })
}

#[tauri::command]
fn remove_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
) -> Result<ProjectSnapshot, String> {
    // The song's own effects go with it.
    edit_script(&state, |src, mix| {
        song_edit::delete_statements(src, &[play_id(mix, placement_id)?])
    })
}

#[tauri::command]
fn remove_song_placements(
    state: State<'_, AppState>,
    placement_ids: Vec<u64>,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        let mut ids = Vec::with_capacity(placement_ids.len());
        for pid in &placement_ids {
            let id = play_id(mix, *pid)?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        song_edit::delete_statements(src, &ids)
    })
}

#[tauri::command]
fn trim_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
    new_start_beat: f64,
    new_cue_in_beat: f64,
    new_duration_beats: f64,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        let p = find_placement(mix, placement_id)?;
        let min_cue_in = mix
            .tracks
            .get(&p.track_id)
            .map(|a| -(a.beatgrid.first_downbeat_sec * a.beatgrid.bpm / 60.0).max(0.0))
            .unwrap_or(0.0);
        song_edit::set_song_bounds(
            src,
            play_id(mix, placement_id)?,
            new_start_beat.max(0.0),
            new_cue_in_beat.max(min_cue_in),
            new_duration_beats,
        )
    })
}

#[tauri::command]
fn split_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
    split_beat: f64,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        let p = find_placement(mix, placement_id)?;
        let left_dur = split_beat - p.set_start_beat;
        let right_dur = (p.set_start_beat + p.duration_beats) - split_beat;
        if left_dur < 0.0625 || right_dur < 0.0625 {
            return Err(DslError::Patch(
                "split point must be at least 0.0625 beats from both edges".into(),
            ));
        }
        // Effects starting after the cut go with the right half.
        let starts = song_edit::song_effect_starts(src, mix, placement_id)?;
        let parts = [
            SongPart {
                start: p.set_start_beat,
                cue_in: p.track_cue_in_beat,
                duration: left_dur,
                effects: Vec::new(),
            },
            SongPart {
                start: split_beat,
                cue_in: p.track_cue_in_beat + left_dur,
                duration: right_dur,
                effects: effects_starting_in(&starts, split_beat, f64::INFINITY),
            },
        ];
        song_edit::split_song(src, play_id(mix, placement_id)?, &parts)
    })
}

#[tauri::command]
fn loop_song_region(
    state: State<'_, AppState>,
    placement_id: u64,
    loop_start_beat: f64,
    loop_end_beat: f64,
    loop_count: usize,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        let p = find_placement(mix, placement_id)?;
        let p_start = p.set_start_beat;
        let p_end = p.set_start_beat + p.duration_beats;
        let a = loop_start_beat.max(p_start);
        let b = loop_end_beat.min(p_end);
        let loop_dur = b - a;
        if loop_dur < 0.0625 {
            return Err(DslError::Patch("loop region must be at least 0.0625 beats".into()));
        }
        let count = loop_count.clamp(2, 64);
        let starts = song_edit::song_effect_starts(src, mix, placement_id)?;

        let mut parts = Vec::new();
        let before_dur = a - p_start;
        if before_dur >= 0.0625 {
            parts.push(SongPart {
                start: p_start,
                cue_in: p.track_cue_in_beat,
                duration: before_dur,
                effects: Vec::new(),
            });
        }
        let first_pass = parts.len();
        let loop_cue = p.track_cue_in_beat + before_dur;
        for k in 0..count {
            parts.push(SongPart {
                start: a + (k as f64) * loop_dur,
                cue_in: loop_cue,
                duration: loop_dur,
                effects: Vec::new(),
            });
        }
        // Effects inside the looped region play once, on its first pass (the first part keeps
        // whatever no part lists). Effects after it move later with the rest of the song.
        if first_pass > 0 {
            parts[first_pass].effects = effects_starting_in(&starts, a, b);
        }
        let later = effects_starting_in(&starts, b, f64::INFINITY);
        let after_dur = p_end - b;
        if after_dur >= 0.0625 {
            parts.push(SongPart {
                start: a + (count as f64) * loop_dur,
                cue_in: p.track_cue_in_beat + (b - p_start),
                duration: after_dur,
                effects: later,
            });
        } else if let Some(last) = parts.last_mut() {
            last.effects.extend(later);
        }
        song_edit::split_song(src, play_id(mix, placement_id)?, &parts)
    })
}

#[tauri::command]
fn set_placement_pitch_mode(
    state: State<'_, AppState>,
    placement_id: u64,
    pitch_mode: String,
) -> Result<ProjectSnapshot, String> {
    let pitch_str = if pitch_mode == "VinylWarp" || pitch_mode == "vinyl_warp" {
        "vinyl_warp"
    } else {
        "key_lock"
    };
    edit_script(&state, |src, mix| {
        song_edit::set_song_props(src, play_id(mix, placement_id)?, &[("pitch_mode", pitch_str.to_string())])
    })
}

/// Adds an effect keyframe at `beat` on `deck`, into the song there (see
/// `song_edit::add_effect_keyframe`). `path` is a deck parameter (`eq.low`) or `tempo`.
#[tauri::command]
fn add_effect_keyframe(
    state: State<'_, AppState>,
    deck: String,
    beat: f64,
    path: String,
    value: String,
    connected: Option<bool>,
) -> Result<ProjectSnapshot, String> {
    edit_script(&state, |src, mix| {
        song_edit::add_effect_keyframe_with_mode(
            src,
            mix,
            &deck,
            beat.max(0.0),
            &path,
            &value,
            connected.unwrap_or(true),
        )
    })
}

#[tauri::command]
fn clear_analysis_cache(state: State<'_, AppState>) -> Result<usize, String> {
    let cleared = {
        let eng = state.engine.lock().map_err(|e| e.to_string())?;
        eng.clear_analysis_cache().map_err(|e| e.to_string())?
    };
    state.library.refresh_after_cache_clear();
    Ok(cleared)
}

#[tauri::command]
fn get_library(state: State<'_, AppState>) -> Result<LibrarySnapshot, String> {
    state.library.snapshot()
}

#[tauri::command]
async fn import_library_paths(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<LibrarySnapshot, String> {
    let lib = Arc::clone(&state.library);
    tauri::async_runtime::spawn_blocking(move || {
        let inputs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        lib.import_paths(&inputs)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn remove_library_track(state: State<'_, AppState>, path: String) -> Result<LibrarySnapshot, String> {
    state.library.remove_track(&path)
}

#[tauri::command]
fn update_script_text(
    state: State<'_, AppState>,
    text: String,
    save: bool,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.update_script_text(&text).map_err(|e| e.to_string())?;
    if save {
        if let Some(p) = &snap.script_path {
            std::fs::write(p, &text).map_err(|e| e.to_string())?;
        }
    }
    Ok(snap)
}

#[tauri::command]
fn apply_ast_patch(
    state: State<'_, AppState>,
    patch: AstPatchDto,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    eng.apply_ast_patch(patch.into()).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_waveform_peaks(
    state: State<'_, AppState>,
    track_id: String,
    start_sample: u64,
    end_sample: u64,
    buckets: usize,
) -> Result<Vec<PeakBucket>, String> {
    let eng = state.engine.lock().map_err(|e| e.to_string())?;
    eng.get_waveform_peaks(&track_id, start_sample, end_sample, buckets)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn play_range(
    state: State<'_, AppState>,
    start_sec: f64,
    end_sec: Option<f64>,
    loop_range: bool,
    options: RenderOptionsDto,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    let transport = Arc::clone(&state.transport);
    let offset_lock = Arc::clone(&state.playback_offset_sec);

    tauri::async_runtime::spawn_blocking(move || {
        let live_engine = {
            let mut eng = engine.lock().map_err(|e| e.to_string())?;
            eng.create_live_engine(start_sec, end_sec, options.into())
                .map_err(|e| e.to_string())?
        };

        let mut tp_guard = transport.lock().map_err(|e| e.to_string())?;
        if let Some(prev) = tp_guard.take() {
            prev.stop();
        }
        let tp = PreviewTransport::start_live(live_engine, loop_range).map_err(|e| e.to_string())?;
        *tp_guard = Some(tp);
        *offset_lock.lock().map_err(|e| e.to_string())? = start_sec;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn pause_playback(state: State<'_, AppState>, paused: bool) -> Result<(), String> {
    let tp_guard = state.transport.lock().map_err(|e| e.to_string())?;
    if let Some(tp) = tp_guard.as_ref() {
        tp.set_paused(paused);
    }
    Ok(())
}

#[tauri::command]
fn stop_playback(state: State<'_, AppState>) -> Result<(), String> {
    let mut tp_guard = state.transport.lock().map_err(|e| e.to_string())?;
    if let Some(tp) = tp_guard.take() {
        tp.stop();
    }
    Ok(())
}

#[tauri::command]
fn beat_to_seconds(state: State<'_, AppState>, beat: f64) -> Result<BeatPositionDto, String> {
    let eng = state.engine.lock().map_err(|e| e.to_string())?;
    let mix = eng.compiled().map_err(|e| e.to_string())?;
    Ok(BeatPositionDto {
        sec: mix.tempo_map.beat_to_seconds(beat),
        bpm: mix.tempo_map.bpm_at_beat(beat),
    })
}

#[tauri::command]
fn get_cursor(state: State<'_, AppState>) -> Result<PlaybackCursorDto, String> {
    let tp_guard = state.transport.lock().map_err(|e| e.to_string())?;
    let offset = *state.playback_offset_sec.lock().map_err(|e| e.to_string())?;
    let (sec, sample, is_playing) = if let Some(tp) = tp_guard.as_ref() {
        let smp = tp.cursor_sample();
        (
            offset + (smp as f64 / tp.sample_rate().max(1) as f64),
            smp,
            tp.is_playing(),
        )
    } else {
        (offset, 0, false)
    };
    drop(tp_guard);

    let (beat, bpm) = state
        .live_mix
        .read()
        .ok()
        .map(|g| {
            let b = g.1.tempo_map.seconds_to_beat(sec);
            (b, g.1.tempo_map.bpm_at_beat(b))
        })
        .unwrap_or((0.0, 124.0));

    Ok(PlaybackCursorDto {
        sample,
        sec,
        beat,
        bpm,
        is_playing,
    })
}

#[tauri::command]
fn render_bundle(
    state: State<'_, AppState>,
    name: String,
    from_sec: Option<f64>,
    to_sec: Option<f64>,
    options: RenderOptionsDto,
    export_cue: bool,
) -> Result<String, String> {
    let eng = state.engine.lock().map_err(|e| e.to_string())?;
    let safe_name = if name.trim().is_empty() {
        "mix_export".to_string()
    } else {
        name.trim().to_string()
    };
    let dir = PathBuf::from("exports").join(&safe_name);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let flac_path = dir.join(format!("{safe_name}.flac"));
    let opts: RenderOptions = options.into();
    match (from_sec, to_sec) {
        (Some(s), Some(e)) => eng
            .render_range(s, e, &flac_path, &opts)
            .map_err(|err| err.to_string())?,
        _ => eng
            .render_full(&flac_path, &opts, None)
            .map_err(|err| err.to_string())?,
    }

    let snap = eng.compiled().map_err(|e| e.to_string())?;
    let _ = snap;
    if export_cue {
        let cue_path = dir.join(format!("{safe_name}.cue"));
        let flac_name = format!("{safe_name}.flac");
        eng.export_metadata(&flac_name, Some(&cue_path), None, None)
            .map_err(|e| e.to_string())?;
    }

    Ok(dir.display().to_string())
}

fn default_cache_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache")
        .join("djmixscripter")
}

fn main() {
    let cache_dir = default_cache_dir();
    let engine = EngineService::new(cache_dir.clone()).expect("init EngineService");
    let live_mix = engine.live_mix_handle();
    let library = LibraryWorker::new(cache_dir).expect("init LibraryWorker");
    let lib_for_setup = Arc::clone(&library);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            lib_for_setup.start(app.handle().clone());
            Ok(())
        })
        .manage(AppState {
            engine: Arc::new(Mutex::new(engine)),
            live_mix,
            transport: Arc::new(Mutex::new(None)),
            playback_offset_sec: Arc::new(Mutex::new(0.0)),
            library,
        })
        .invoke_handler(tauri::generate_handler![
            open_project,
            new_project,
            open_last_project,
            set_deck_count,
            set_echo_time,
            set_fx_default,
            add_song_to_deck,
            get_library,
            import_library_paths,
            remove_library_track,
            move_song_placement,
            move_song_placements,
            remove_song_placement,
            remove_song_placements,
            trim_song_placement,
            split_song_placement,
            loop_song_region,
            set_placement_pitch_mode,
            add_effect_keyframe,
            set_track_bpm,
            reset_track_bpm,
            set_master_bpm,
            set_placement_target_bpm,
            set_tempo_mode,
            clear_analysis_cache,
            update_script_text,
            apply_ast_patch,
            get_waveform_peaks,
            play_range,
            pause_playback,
            stop_playback,
            beat_to_seconds,
            get_cursor,
            render_bundle,
        ])
        .run(tauri::generate_context!())
        .expect("error while running DjMixScripter GUI");
}

#[cfg(test)]
mod tests {
    use super::*;
    use mix_types::{AstOrigin, PitchMode, SyncMode};

    #[test]
    fn helpers_find_placements_and_filter_song_effects() {
        let mut mix = CompiledMix::default();
        mix.placements.push(TrackPlacement {
            id: 10,
            track_id: "t1".into(),
            deck: "A".into(),
            set_start_beat: 0.0,
            track_cue_in_beat: 0.0,
            duration_beats: 32.0,
            target_bpm: None,
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: Some(AstOrigin {
                node_id: 1,
                byte_start: 0,
                byte_end: 10,
                template_call_id: None,
                stmt_id: 42,
                song: None,
            }),
        });
        mix.placements.push(TrackPlacement {
            id: 11,
            track_id: "t2".into(),
            deck: "B".into(),
            set_start_beat: 32.0,
            track_cue_in_beat: 0.0,
            duration_beats: 32.0,
            target_bpm: None,
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: Some(AstOrigin {
                node_id: 2,
                byte_start: 11,
                byte_end: 20,
                template_call_id: Some(7),
                stmt_id: 99,
                song: None,
            }),
        });

        assert_eq!(play_id(&mix, 10).unwrap(), 42);
        assert!(play_id(&mix, 11).is_err(), "template placement must require unrolling");
        assert!(find_placement(&mix, 999).is_err());

        let mut starts = HashMap::new();
        starts.insert(30, 8.0);
        starts.insert(10, 12.0);
        starts.insert(20, 16.0);
        starts.insert(5, 4.0);
        assert_eq!(effects_starting_in(&starts, 8.0, 16.0), vec![10, 30]);
    }

    #[test]
    fn adding_first_song_on_empty_decks_sets_master_initial_bpm() {
        let empty_src = "set {\n  tempo_mode = manual\n  initial_bpm = 128.0\n}\n\ntimeline {\n}\n";
        let empty_mix = mix_dsl::compile_script(
            &mix_dsl::parse_script(empty_src).unwrap(),
            &HashMap::new(),
        )
        .unwrap();

        let updated = build_add_song_script(
            empty_src,
            &empty_mix,
            "first_song",
            "first.flac",
            "A",
            None,
            140.5,
            0.5,
            48_000 * 60 + 24_000,
            48_000,
        )
        .unwrap();
        let compiled1 = mix_dsl::compile_script(
            &mix_dsl::parse_script(&updated).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(
            (compiled1.tempo_map.bpm_at_beat(0.0) - 140.5).abs() < 1e-3,
            "first song should default master initial_bpm to 140.5, got {}",
            compiled1.tempo_map.bpm_at_beat(0.0)
        );
        // Full file kept (60.5s * 140.5 / 60 = 141.67 -> 142b), with 1.1708b pre-downbeat intro:
        // first measure with room before bar 1 is mix beat 4.0 (clip starts at 4.0 - 1.1708 = 2.8292b).
        let p0 = &compiled1.placements[0];
        let downbeat_beats = 0.5 * 140.5 / 60.0;
        assert!((p0.duration_beats - 142.0).abs() < 1e-6);
        assert!((p0.track_cue_in_beat + downbeat_beats).abs() < 1e-3, "cue_in={}", p0.track_cue_in_beat);
        assert!(
            ((p0.set_start_beat - p0.track_cue_in_beat) - 4.0).abs() < 1e-3,
            "first downbeat should land at measure 2 (4.0b), start={} cue={}",
            p0.set_start_beat,
            p0.track_cue_in_beat
        );

        // Adding a song with a >4b pre-downbeat intro on empty Deck B advances its first measure to 8.0b
        let updated_long_intro = build_add_song_script(
            &updated,
            &compiled1,
            "long_intro",
            "long.flac",
            "B",
            None,
            120.0,
            2.6, // 5.2 beats before first bar downbeat -> measure 3 (8.0b)
            48_000 * 30,
            48_000,
        )
        .unwrap();
        let compiled_long = mix_dsl::compile_script(
            &mix_dsl::parse_script(&updated_long_intro).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        let pb = &compiled_long.placements[1];
        assert!((pb.track_cue_in_beat + 5.2).abs() < 1e-3);
        assert!((pb.set_start_beat - 2.8).abs() < 1e-3);
        assert!(((pb.set_start_beat - pb.track_cue_in_beat) - 8.0).abs() < 1e-3);

        // Adding a second song when decks are NOT empty keeps the existing master initial_bpm
        let updated2 = build_add_song_script(
            &updated,
            &compiled1,
            "second_song",
            "second.flac",
            "B",
            Some(0.0),
            122.0,
            0.0,
            48_000 * 60,
            48_000,
        )
        .unwrap();
        let compiled2 = mix_dsl::compile_script(
            &mix_dsl::parse_script(&updated2).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert!((compiled2.tempo_map.bpm_at_beat(0.0) - 140.5).abs() < 1e-3);
    }
}
