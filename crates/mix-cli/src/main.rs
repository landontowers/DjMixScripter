use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mix_analysis::analyze_flac_track;
use mix_engine::{EngineService, RenderOptions, total_mix_beats};

#[derive(Debug, Parser)]
#[command(name = "djmix", about = "Offline scripted DJ set mixer (FLAC)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Validate and inspect a .mix script without rendering audio.
    Check { script: PathBuf },
    /// Analyze a FLAC file for BPM, downbeat, key, and integrated LUFS.
    Analyze { track: PathBuf },
    /// Render a .mix script (full set or time slice) into an export folder containing the .mix and .flac.
    Render {
        script: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Export folder name under `exports/<name>/` when `-o` is omitted (defaults to script stem).
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        from: Option<f64>,
        #[arg(long)]
        to: Option<f64>,
        #[arg(long)]
        click_track: bool,
        #[arg(long)]
        solo: Option<String>,
        #[arg(long)]
        cue: Option<PathBuf>,
    },
    /// Render and play a transition or time slice directly through the audio device.
    Preview {
        script: PathBuf,
        #[arg(long, default_value_t = 0.0)]
        from: f64,
        #[arg(long)]
        to: Option<f64>,
        #[arg(long)]
        click_track: bool,
        #[arg(long)]
        solo: Option<String>,
    },
    /// Export .cue, JSON, or TXT tracklist metadata from a .mix script.
    ExportMeta {
        script: PathBuf,
        #[arg(long)]
        audio_name: String,
        #[arg(long)]
        cue: Option<PathBuf>,
        #[arg(long)]
        json: Option<PathBuf>,
        #[arg(long)]
        txt: Option<PathBuf>,
    },
}

/// Says on stderr which songs were found through the library and which are missing.
fn report_tracks(snap: &mix_engine::ProjectSnapshot) {
    if !snap.relocated_tracks.is_empty() {
        eprintln!(
            "found {} song(s) through the library (not at the script's paths)",
            snap.relocated_tracks.len()
        );
    }
    for m in &snap.missing_tracks {
        eprintln!("missing: {} (\"{}\" is not on disk or in the library; it will be silent)", m.id, m.path);
    }
}

fn default_cache_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let legacy = home.join(".cache").join("djmixscripter");
            if legacy.exists() {
                return legacy;
            }
            return home
                .join("Library")
                .join("Caches")
                .join("com.djmixscripter.studio");
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
        {
            return xdg.join("djmixscripter");
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            return home.join(".cache").join("djmixscripter");
        }
    }
    std::env::temp_dir().join("djmixscripter")
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Check { script } => {
            let mut svc = EngineService::new(default_cache_dir()).map_err(|e| e.to_string())?;
            let snap = svc.load_script(&script).map_err(|e| e.to_string())?;
            report_tracks(&snap);
            let beats = total_mix_beats(&snap.compiled);
            let secs = snap.compiled.tempo_map.beat_to_seconds(beats);
            println!(
                "OK: {} tracks, {} placements, {} automations, {:.2}s ({:.1} beats)",
                snap.compiled.tracks.len(),
                snap.compiled.placements.len(),
                snap.compiled.automations.len(),
                secs,
                beats
            );
        }
        Command::Analyze { track } => {
            let analyzed =
                analyze_flac_track("track".into(), &track).map_err(|e| e.to_string())?;
            let json = serde_json::to_string_pretty(&analyzed.asset).map_err(|e| e.to_string())?;
            println!("{json}");
        }
        Command::Render {
            script,
            output,
            name,
            from,
            to,
            click_track,
            solo,
            cue,
        } => {
            let mut svc = EngineService::new(default_cache_dir()).map_err(|e| e.to_string())?;
            report_tracks(&svc.load_script(&script).map_err(|e| e.to_string())?);

            let (out_flac, export_dir, bundle_name) = resolve_export_paths(&script, output, name);
            std::fs::create_dir_all(&export_dir).map_err(|e| e.to_string())?;

            // Copy the .mix script into the export folder alongside the audio
            let copied_mix = export_dir.join(format!("{bundle_name}.mix"));
            if script != copied_mix {
                std::fs::copy(&script, &copied_mix).map_err(|e| e.to_string())?;
            }

            let opts = RenderOptions {
                block_size: 512,
                click_track,
                solo_deck: solo,
                muted_decks: Vec::new(),
            };
            match (from, to) {
                (Some(s), Some(e)) => {
                    svc.render_range(s, e, &out_flac, &opts)
                        .map_err(|err| err.to_string())?;
                }
                _ => {
                    let mut last_pct = 0;
                    svc.render_full(
                        &out_flac,
                        &opts,
                        Some(&mut |p| {
                            let pct = (p * 100.0) as u32;
                            if pct >= last_pct + 10 {
                                last_pct = pct;
                                eprintln!("Rendering: {pct}%");
                            }
                        }),
                    )
                    .map_err(|err| err.to_string())?;
                }
            }
            if let Some(cue_path) = cue {
                let audio_name = out_flac
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("mix.flac");
                svc.export_metadata(audio_name, Some(&cue_path), None, None)
                    .map_err(|err| err.to_string())?;
            }
            println!(
                "Exported bundle to {} ({}, {})",
                export_dir.display(),
                out_flac.file_name().and_then(|s| s.to_str()).unwrap_or("mix.flac"),
                copied_mix.file_name().and_then(|s| s.to_str()).unwrap_or("mix.mix")
            );
        }
        Command::Preview {
            script,
            from,
            to,
            click_track,
            solo,
        } => {
            let mut svc = EngineService::new(default_cache_dir()).map_err(|e| e.to_string())?;
            report_tracks(&svc.load_script(&script).map_err(|e| e.to_string())?);
            let opts = RenderOptions {
                block_size: 512,
                click_track,
                solo_deck: solo,
                muted_decks: Vec::new(),
            };
            svc.play_range(from, to, &opts).map_err(|e| e.to_string())?;
        }
        Command::ExportMeta {
            script,
            audio_name,
            cue,
            json,
            txt,
        } => {
            let mut svc = EngineService::new(default_cache_dir()).map_err(|e| e.to_string())?;
            report_tracks(&svc.load_script(&script).map_err(|e| e.to_string())?);
            svc.export_metadata(&audio_name, cue.as_deref(), json.as_deref(), txt.as_deref())
                .map_err(|e| e.to_string())?;
            println!("Exported metadata");
        }
    }
    Ok(())
}

fn resolve_export_paths(
    script: &PathBuf,
    output: Option<PathBuf>,
    name: Option<String>,
) -> (PathBuf, PathBuf, String) {
    let stem = name.unwrap_or_else(|| {
        script
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("mix")
            .to_string()
    });
    match output {
        Some(out) => {
            let dir = out
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            (out, dir, stem)
        }
        None => {
            let dir = PathBuf::from("exports").join(&stem);
            let out = dir.join(format!("{stem}.flac"));
            (out, dir, stem)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_subcommands() {
        let cli = Cli::try_parse_from([
            "djmix",
            "render",
            "set.mix",
            "-o",
            "out.flac",
            "--click-track",
            "--cue",
            "out.cue",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::Render { click_track: true, .. }));

        let (flac, dir, bundle) = resolve_export_paths(
            &PathBuf::from("examples/tech_house_test.mix"),
            None,
            Some("tech_house_transition".into()),
        );
        assert_eq!(bundle, "tech_house_transition");
        assert_eq!(dir, PathBuf::from("exports/tech_house_transition"));
        assert_eq!(
            flac,
            PathBuf::from("exports/tech_house_transition/tech_house_transition.flac")
        );
    }
}
