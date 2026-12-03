use std::path::Path;

use mix_dsp::measure_integrated_lufs;
use mix_types::{BeatGrid, MixError, TrackAsset, TrackId};
use serde::{Deserialize, Serialize};
use stratum_dsp::{AnalysisConfig, analyze_audio};

use crate::beatgrid::{
    downbeat_phase_from_audio, downbeat_phase_from_tracker, fit_constant_grid, snap_to_integer_bpm,
};
use crate::flac_io::decode_flac_stereo;
use crate::peaks::WaveformPeaks;

/// Bump whenever analysis output changes, so cached results are recomputed.
pub const ANALYSIS_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzedTrack {
    /// [`ANALYSIS_VERSION`] that produced this result (0 for results cached before versioning).
    #[serde(default)]
    pub analysis_version: u32,
    pub asset: TrackAsset,
    pub peaks: WaveformPeaks,
}

/// Decodes a FLAC file and runs BPM, downbeat, key, LUFS, and waveform peak analysis.
pub fn analyze_flac_track(id: TrackId, path: &Path) -> Result<AnalyzedTrack, MixError> {
    let decoded = decode_flac_stereo(path)?;
    let sr = decoded.info.sample_rate;
    let duration_samples = decoded.left.len() as u64;

    let integrated_lufs = measure_integrated_lufs(sr, &decoded.left, &decoded.right)
        .unwrap_or(-14.0);

    // Mono f32 downmix for stratum-dsp
    let mono: Vec<f32> = decoded
        .left
        .iter()
        .zip(decoded.right.iter())
        .map(|(&l, &r)| (0.5 * (l + r)) as f32)
        .collect();

    let stratum_res = analyze_audio(&mono, sr, AnalysisConfig::default())
        .map_err(|e| MixError::DspProcess(format!("stratum-dsp analysis failed: {e}")))?;

    let detected_beats: Vec<f64> = stratum_res.beat_grid.beats.iter().map(|&b| b as f64).collect();
    let detected_downbeats: Vec<f64> = stratum_res
        .beat_grid
        .downbeats
        .iter()
        .map(|&b| b as f64)
        .collect();

    // Prefer one constant grid fitted to the beats the tracker got right; the renderer places
    // audio on a constant grid, and the tracker's own first downbeat comes from the intro, where
    // it is least reliable. Fall back to the tracker's output for material with no steady tempo.
    let (bpm, first_downbeat_sec, custom_beats_sec) = match fit_constant_grid(&detected_beats)
        .filter(|fit| fit.is_reliable())
        .map(|fit| snap_to_integer_bpm(fit, &detected_beats))
    {
        Some(fit) => {
            let phase = downbeat_phase_from_audio(&decoded.left, &decoded.right, sr, &fit)
                .or_else(|| downbeat_phase_from_tracker(&detected_downbeats, &fit))
                .unwrap_or(0);
            (fit.bpm(), fit.first_downbeat_sec(phase), None)
        }
        None => {
            let bpm = if stratum_res.bpm > 0.0 {
                stratum_res.bpm as f64
            } else {
                120.0
            };
            let first_downbeat_sec = detected_downbeats
                .first()
                .or_else(|| detected_beats.first())
                .copied()
                .unwrap_or(0.0);
            let custom = (!detected_beats.is_empty()).then_some(detected_beats);
            (bpm, first_downbeat_sec, custom)
        }
    };

    let key = if stratum_res.key_confidence > 0.1 {
        Some(stratum_res.key.alphanumeric())
    } else {
        None
    };

    // ~256 samples/bucket (~5.3 ms at 48 kHz) with 250 Hz Low vs Mid/High split
    let peaks = WaveformPeaks::compute_bands(&decoded.left, &decoded.right, sr, 256);

    Ok(AnalyzedTrack {
        analysis_version: ANALYSIS_VERSION,
        asset: TrackAsset {
            id,
            path: path.to_path_buf(),
            duration_samples,
            sample_rate: sr,
            integrated_lufs,
            beatgrid: BeatGrid {
                bpm,
                first_downbeat_sec,
                time_signature: (4, 4),
                key,
                custom_beats_sec,
            },
        },
        peaks,
    })
}
