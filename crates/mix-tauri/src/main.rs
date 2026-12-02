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
}

impl From<RenderOptionsDto> for RenderOptions {
    fn from(d: RenderOptionsDto) -> Self {
        Self {
            block_size: d.block_size,
            click_track: d.click_track,
            solo_deck: d.solo_deck,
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
    is_playing: bool,
}

#[tauri::command]
fn open_project(state: State<'_, AppState>, path: String) -> Result<ProjectSnapshot, String> {
    let mut eng = state.engine.lock().map_err(|e| e.to_string())?;
    eng.load_script(Path::new(&path)).map_err(|e| e.to_string())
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
fn beat_to_seconds(state: State<'_, AppState>, beat: f64) -> Result<f64, String> {
    let eng = state.engine.lock().map_err(|e| e.to_string())?;
    let mix = eng.compiled().map_err(|e| e.to_string())?;
    Ok(mix.tempo_map.beat_to_seconds(beat))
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
    let beat = eng
        .compiled()
        .map(|m| m.tempo_map.seconds_to_beat(sec))
        .unwrap_or(0.0);

    if let Some(tp) = tp_guard.as_ref() {
        Ok(PlaybackCursorDto {
            sample: tp.cursor_sample(),
            sec,
            beat,
            is_playing: tp.is_playing(),
        })
    } else {
        Ok(PlaybackCursorDto {
            sample: 0,
            sec,
            beat,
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
