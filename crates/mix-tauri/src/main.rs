#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mix_analysis::PeakBucket;
use mix_dsl::AstPatch;
use mix_engine::{EngineService, PreviewTransport, ProjectSnapshot, RenderOptions};
use mix_types::AstOrigin;
use serde::{Deserialize, Serialize};
use tauri::State;

struct AppState {
    engine: Arc<Mutex<EngineService>>,
    transport: Arc<Mutex<Option<PreviewTransport>>>,
    playback_offset_sec: Arc<Mutex<f64>>,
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
        let text = snap.script_text;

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

        let bpm = analyzed.asset.beatgrid.bpm;
        let downbeat = analyzed.asset.beatgrid.first_downbeat_sec;
        let dur_sec = analyzed.asset.duration_samples as f64 / analyzed.asset.sample_rate.max(1) as f64;
        let dur_beats = ((dur_sec * bpm / 60.0).max(4.0)).round();

        let place_beat = start_beat.unwrap_or_else(|| {
            snap.compiled
                .placements
                .iter()
                .filter(|p| p.deck == deck)
                .map(|p| p.set_start_beat + p.duration_beats)
                .fold(0.0_f64, f64::max)
        });

        let escaped_path = flac_path.replace('\\', "\\\\").replace('"', "\\\"");
        let track_decl = format!(
            "track {track_id} \"{escaped_path}\" {{\n  bpm = {bpm:.2}\n  downbeat = {downbeat:.3}s\n}}\n\n"
        );
        let play_decl = format!(
            "  play {track_id} on deck {deck} at {place_beat:.2}b {{\n    cue_in = bar 1.1\n    duration = {dur_beats:.1}b\n    pitch_mode = key_lock\n  }}\n"
        );

        let ast = mix_dsl::parse_script(&text).map_err(|e| e.to_string())?;
        let timeline_item = ast
            .items
            .iter()
            .find(|i| matches!(i.node, mix_dsl::ast::TopItem::Timeline(_)))
            .ok_or_else(|| "script has no timeline { } block".to_string())?;

        // Insert play_decl at the end of timeline, and track_decl right before timeline
        let t_start = timeline_item.span.start;
        let t_end_inner = timeline_item.span.end - 1;
        let mut updated = String::with_capacity(text.len() + track_decl.len() + play_decl.len());
        updated.push_str(&text[..t_start]);
        updated.push_str(&track_decl);
        updated.push_str(&text[t_start..t_end_inner]);
        updated.push_str(&play_decl);
        updated.push_str(&text[t_end_inner..]);

        if let Some(p) = &snap.script_path {
            std::fs::write(p, &updated).map_err(|e| e.to_string())?;
        }
        eng.update_script_text(&updated).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn move_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
    new_deck: String,
    new_start_beat: f64,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let placement = snap
        .compiled
        .placements
        .iter()
        .find(|p| p.id == placement_id)
        .ok_or_else(|| format!("placement {placement_id} not found"))?;
    let origin = placement
        .origin
        .as_ref()
        .ok_or_else(|| "placement has no AST origin".to_string())?;

    let old_deck = placement.deck.clone();
    let old_start = placement.set_start_beat;
    let old_end = old_start + placement.duration_beats;
    let delta_beat = new_start_beat.max(0.0) - old_start;

    let text = &snap.script_text;
    let stmt_slice = &text[origin.byte_start..origin.byte_end];
    let brace_pos = stmt_slice.find('{').unwrap_or(stmt_slice.len());
    let header = &stmt_slice[..brace_pos];
    let on_pos = header
        .find("on deck ")
        .ok_or_else(|| "could not locate 'on deck' in play statement".to_string())?;

    // Collect non-overlapping byte-span edits, applied in reverse byte order so spans stay valid
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    edits.push((
        origin.byte_start + on_pos,
        origin.byte_start + brace_pos,
        format!("on deck {new_deck} at {:.4}b ", new_start_beat.max(0.0)),
    ));

    // Carry song-associated keyframes (fader, EQ, filters, FX, tempo) with the song
    if delta_beat.abs() > 1e-6 || old_deck != new_deck {
        for auto in &snap.compiled.automations {
            let matches_deck = match &auto.target {
                mix_types::ParamTarget::DeckGain { deck }
                | mix_types::ParamTarget::DeckFader { deck }
                | mix_types::ParamTarget::DeckEq { deck, .. }
                | mix_types::ParamTarget::DeckFilter { deck, .. }
                | mix_types::ParamTarget::DeckFilterMode { deck }
                | mix_types::ParamTarget::DeckSend { deck, .. }
                | mix_types::ParamTarget::DeckInsertFx { deck, .. } => deck == &old_deck,
                mix_types::ParamTarget::MasterTempoBpm => true,
                _ => false,
            };
            if !matches_deck {
                continue;
            }
            for kf in &auto.keyframes {
                if kf.time.beat < old_start - 0.01 || kf.time.beat > old_end + 0.01 {
                    continue;
                }
                let Some(ko) = &kf.origin else { continue };
                if ko.template_call_id.is_some() {
                    continue;
                }
                if ko.byte_start >= ko.byte_end || ko.byte_end > text.len() {
                    continue;
                }
                // Shift timestamp in the keyframe span if it has an explicit `at <beat>`
                let raw_kf = &text[ko.byte_start..ko.byte_end];
                if let Some(at_idx) = raw_kf.find(" at ") {
                    let time_part = raw_kf[at_idx + 4..].trim();
                    if !time_part.starts_with('+') && !time_part.starts_with('-') {
                        let new_b = (kf.time.beat + delta_beat).max(0.0);
                        let val_part = &raw_kf[..at_idx];
                        edits.push((
                            ko.byte_start,
                            ko.byte_end,
                            format!("{val_part} at {new_b:.3}b"),
                        ));
                    }
                }
                // If moved to a different deck, update `deck[old_deck]` on the same line
                if old_deck != new_deck {
                    let line_start = text[..ko.byte_start].rfind('\n').map(|i| i + 1).unwrap_or(0);
                    let line = &text[line_start..ko.byte_start];
                    let needle = format!("deck[{old_deck}]");
                    if let Some(rel) = line.find(&needle) {
                        edits.push((
                            line_start + rel,
                            line_start + rel + needle.len(),
                            format!("deck[{new_deck}]"),
                        ));
                    }
                }
            }
        }
    }

    edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut updated = text.clone();
    let mut last_start = usize::MAX;
    for (s, e, rep) in edits {
        if e <= last_start && s <= e && e <= updated.len() {
            updated.replace_range(s..e, &rep);
            last_start = s;
        }
    }

    if let Some(p) = &snap.script_path {
        std::fs::write(p, &updated).map_err(|e| e.to_string())?;
    }
    eng.update_script_text(&updated).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_track_bpm(
    state: State<'_, AppState>,
    track_id: String,
    bpm: f64,
) -> Result<ProjectSnapshot, String> {
    let bpm = bpm.clamp(40.0, 240.0);
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let text = snap.script_text;
    let ast = mix_dsl::parse_script(&text).map_err(|e| e.to_string())?;

    let mut patch = None;
    for item in &ast.items {
        if let mix_dsl::ast::TopItem::Track(t) = &item.node {
            if t.id == track_id {
                if let Some(b_assign) = t.props.iter().find(|a| a.key == "bpm") {
                    patch = Some(AstPatch::ReplaceSpan {
                        byte_start: b_assign.value.span.start,
                        byte_end: b_assign.value.span.end,
                        replacement: format!("{bpm:.2}"),
                    });
                } else {
                    patch = Some(AstPatch::ReplaceSpan {
                        byte_start: item.span.end - 1,
                        byte_end: item.span.end - 1,
                        replacement: format!("  bpm = {bpm:.2}\n"),
                    });
                }
                break;
            }
        }
    }

    let patch = patch.ok_or_else(|| format!("track '{track_id}' not found"))?;
    eng.apply_ast_patch(patch).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_tempo_mode(
    state: State<'_, AppState>,
    manual_bpm: Option<f64>,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let text = snap.script_text;
    let ast = mix_dsl::parse_script(&text).map_err(|e| e.to_string())?;

    let mode_str = if manual_bpm.is_some() {
        "manual"
    } else {
        "auto_crossfade"
    };
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut found_set = false;

    for item in &ast.items {
        if let mix_dsl::ast::TopItem::Set(assigns) = &item.node {
            found_set = true;
            if let Some(tm) = assigns.iter().find(|a| a.key == "tempo_mode") {
                edits.push((
                    tm.value.span.start,
                    tm.value.span.end,
                    mode_str.to_string(),
                ));
            } else {
                edits.push((
                    item.span.end - 1,
                    item.span.end - 1,
                    format!("  tempo_mode = {mode_str}\n"),
                ));
            }
            if let Some(bpm) = manual_bpm {
                let bpm = bpm.clamp(40.0, 240.0);
                if let Some(ib) = assigns.iter().find(|a| a.key == "initial_bpm") {
                    edits.push((
                        ib.value.span.start,
                        ib.value.span.end,
                        format!("{bpm:.1}"),
                    ));
                } else {
                    edits.push((
                        item.span.end - 1,
                        item.span.end - 1,
                        format!("  initial_bpm = {bpm:.1}\n"),
                    ));
                }
            }
            break;
        }
    }

    let mut updated = text.clone();
    if !found_set {
        let extra = match manual_bpm {
            Some(b) => format!("set {{\n  tempo_mode = manual\n  initial_bpm = {:.1}\n}}\n\n", b.clamp(40.0, 240.0)),
            None => "set {\n  tempo_mode = auto_crossfade\n}\n\n".to_string(),
        };
        updated.insert_str(0, &extra);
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
fn remove_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let placement = snap
        .compiled
        .placements
        .iter()
        .find(|p| p.id == placement_id)
        .ok_or_else(|| format!("placement {placement_id} not found"))?;
    let origin = placement
        .origin
        .as_ref()
        .ok_or_else(|| "placement has no AST origin".to_string())?;

    let patch = AstPatch::DeleteKeyframe {
        origin: mix_types::AstOrigin {
            node_id: origin.node_id,
            byte_start: origin.byte_start,
            byte_end: origin.byte_end,
            template_call_id: None,
        },
    };
    let text = &snap.script_text;
    let line_start = text[..origin.byte_start]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let line_end = text[origin.byte_end..]
        .find('\n')
        .map(|i| origin.byte_end + i + 1)
        .unwrap_or(text.len());
    let _ = patch;
    let mut updated = String::with_capacity(text.len());
    updated.push_str(&text[..line_start]);
    updated.push_str(&text[line_end..]);

    if let Some(p) = &snap.script_path {
        std::fs::write(p, &updated).map_err(|e| e.to_string())?;
    }
    eng.update_script_text(&updated).map_err(|e| e.to_string())
}

#[tauri::command]
fn trim_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
    new_start_beat: f64,
    new_cue_in_beat: f64,
    new_duration_beats: f64,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let placement = snap
        .compiled
        .placements
        .iter()
        .find(|p| p.id == placement_id)
        .ok_or_else(|| format!("placement {placement_id} not found"))?;
    let origin = placement
        .origin
        .as_ref()
        .ok_or_else(|| "placement has no AST origin".to_string())?;

    let deck = &placement.deck;
    let track_id = &placement.track_id;
    let pitch_str = match placement.pitch_mode {
        mix_types::PitchMode::KeyLock => "key_lock",
        mix_types::PitchMode::VinylWarp => "vinyl_warp",
    };
    let replacement = format!(
        "play {track_id} on deck {deck} at {:.4}b {{\n    cue_in = {:.4}b\n    duration = {:.4}b\n    pitch_mode = {pitch_str}\n  }}",
        new_start_beat.max(0.0),
        new_cue_in_beat.max(0.0),
        new_duration_beats.max(0.0625),
    );

    eng.apply_ast_patch(AstPatch::ReplaceSpan {
        byte_start: origin.byte_start,
        byte_end: origin.byte_end,
        replacement,
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn split_song_placement(
    state: State<'_, AppState>,
    placement_id: u64,
    split_beat: f64,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let placement = snap
        .compiled
        .placements
        .iter()
        .find(|p| p.id == placement_id)
        .ok_or_else(|| format!("placement {placement_id} not found"))?;
    let origin = placement
        .origin
        .as_ref()
        .ok_or_else(|| "placement has no AST origin".to_string())?;

    let left_dur = split_beat - placement.set_start_beat;
    let right_dur = (placement.set_start_beat + placement.duration_beats) - split_beat;
    if left_dur < 0.0625 || right_dur < 0.0625 {
        return Err("split point must be at least 0.0625 beats from both edges".into());
    }

    let deck = &placement.deck;
    let track_id = &placement.track_id;
    let pitch_str = match placement.pitch_mode {
        mix_types::PitchMode::KeyLock => "key_lock",
        mix_types::PitchMode::VinylWarp => "vinyl_warp",
    };
    let right_cue = placement.track_cue_in_beat + left_dur;

    let replacement = format!(
        "play {track_id} on deck {deck} at {:.4}b {{\n    cue_in = {:.4}b\n    duration = {:.4}b\n    pitch_mode = {pitch_str}\n  }}\n  play {track_id} on deck {deck} at {:.4}b {{\n    cue_in = {:.4}b\n    duration = {:.4}b\n    pitch_mode = {pitch_str}\n  }}",
        placement.set_start_beat,
        placement.track_cue_in_beat,
        left_dur,
        split_beat,
        right_cue,
        right_dur,
    );

    eng.apply_ast_patch(AstPatch::ReplaceSpan {
        byte_start: origin.byte_start,
        byte_end: origin.byte_end,
        replacement,
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn loop_song_region(
    state: State<'_, AppState>,
    placement_id: u64,
    loop_start_beat: f64,
    loop_end_beat: f64,
    loop_count: usize,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let placement = snap
        .compiled
        .placements
        .iter()
        .find(|p| p.id == placement_id)
        .ok_or_else(|| format!("placement {placement_id} not found"))?;
    let origin = placement
        .origin
        .as_ref()
        .ok_or_else(|| "placement has no AST origin".to_string())?;

    let p_start = placement.set_start_beat;
    let p_end = placement.set_start_beat + placement.duration_beats;
    let a = loop_start_beat.max(p_start);
    let b = loop_end_beat.min(p_end);
    let loop_dur = b - a;
    if loop_dur < 0.0625 {
        return Err("loop region must be at least 0.0625 beats".into());
    }
    let count = loop_count.clamp(2, 64);

    let deck = &placement.deck;
    let track_id = &placement.track_id;
    let pitch_str = match placement.pitch_mode {
        mix_types::PitchMode::KeyLock => "key_lock",
        mix_types::PitchMode::VinylWarp => "vinyl_warp",
    };

    let format_play = |start: f64, cue: f64, dur: f64| {
        format!(
            "play {track_id} on deck {deck} at {start:.4}b {{\n    cue_in = {cue:.4}b\n    duration = {dur:.4}b\n    pitch_mode = {pitch_str}\n  }}"
        )
    };

    let mut parts: Vec<String> = Vec::new();
    let before_dur = a - p_start;
    if before_dur >= 0.0625 {
        parts.push(format_play(p_start, placement.track_cue_in_beat, before_dur));
    }

    let loop_cue = placement.track_cue_in_beat + before_dur;
    for k in 0..count {
        let copy_start = a + (k as f64) * loop_dur;
        parts.push(format_play(copy_start, loop_cue, loop_dur));
    }

    let after_dur = p_end - b;
    if after_dur >= 0.0625 {
        let after_start = a + (count as f64) * loop_dur;
        let after_cue = placement.track_cue_in_beat + (b - p_start);
        parts.push(format_play(after_start, after_cue, after_dur));
    }

    let replacement = parts.join("\n  ");
    eng.apply_ast_patch(AstPatch::ReplaceSpan {
        byte_start: origin.byte_start,
        byte_end: origin.byte_end,
        replacement,
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_placement_pitch_mode(
    state: State<'_, AppState>,
    placement_id: u64,
    pitch_mode: String,
) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    let snap = eng.snapshot().map_err(|e| e.to_string())?;
    let placement = snap
        .compiled
        .placements
        .iter()
        .find(|p| p.id == placement_id)
        .ok_or_else(|| format!("placement {placement_id} not found"))?;
    let origin = placement
        .origin
        .as_ref()
        .ok_or_else(|| "placement has no AST origin".to_string())?;

    let pitch_str = if pitch_mode == "VinylWarp" || pitch_mode == "vinyl_warp" {
        "vinyl_warp"
    } else {
        "key_lock"
    };
    let deck = &placement.deck;
    let track_id = &placement.track_id;
    let replacement = format!(
        "play {track_id} on deck {deck} at {:.4}b {{\n    cue_in = {:.4}b\n    duration = {:.4}b\n    pitch_mode = {pitch_str}\n  }}",
        placement.set_start_beat.max(0.0),
        placement.track_cue_in_beat.max(0.0),
        placement.duration_beats.max(0.0625),
    );

    eng.apply_ast_patch(AstPatch::ReplaceSpan {
        byte_start: origin.byte_start,
        byte_end: origin.byte_end,
        replacement,
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_analysis_cache(state: State<'_, AppState>) -> Result<usize, String> {
    let eng = state.engine.lock().map_err(|e| e.to_string())?;
    eng.clear_analysis_cache().map_err(|e| e.to_string())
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
    let eng = state.engine.lock().map_err(|e| e.to_string())?;
    let sec = if let Some(tp) = tp_guard.as_ref() {
        offset + (tp.cursor_sample() as f64 / tp.sample_rate().max(1) as f64)
    } else {
        offset
    };
    let (beat, bpm) = eng
        .compiled()
        .map(|m| {
            let b = m.tempo_map.seconds_to_beat(sec);
            (b, m.tempo_map.bpm_at_beat(b))
        })
        .unwrap_or((0.0, 124.0));

    if let Some(tp) = tp_guard.as_ref() {
        Ok(PlaybackCursorDto {
            sample: tp.cursor_sample(),
            sec,
            beat,
            bpm,
            is_playing: tp.is_playing(),
        })
    } else {
        Ok(PlaybackCursorDto {
            sample: 0,
            sec,
            beat,
            bpm,
            is_playing: false,
        })
    }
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
    let engine = EngineService::new(default_cache_dir()).expect("init EngineService");
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            engine: Arc::new(Mutex::new(engine)),
            transport: Arc::new(Mutex::new(None)),
            playback_offset_sec: Arc::new(Mutex::new(0.0)),
        })
        .invoke_handler(tauri::generate_handler![
            open_project,
            new_project,
            open_last_project,
            set_deck_count,
            set_echo_time,
            set_fx_default,
            add_song_to_deck,
            move_song_placement,
            remove_song_placement,
            trim_song_placement,
            split_song_placement,
            loop_song_region,
            set_placement_pitch_mode,
            set_track_bpm,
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
