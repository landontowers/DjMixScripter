use std::path::Path;

use mix_dsp::measure_integrated_lufs;
use mix_types::{BeatGrid, MixError, TrackAsset, TrackId};
use serde::{Deserialize, Serialize};
use stratum_dsp::{AnalysisConfig, analyze_audio};

use crate::flac_io::decode_flac_stereo;
use crate::peaks::WaveformPeaks;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzedTrack {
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

    let bpm = if stratum_res.bpm > 0.0 {
        stratum_res.bpm as f64
    } else {
        120.0
    };

    let first_downbeat_sec = stratum_res
        .beat_grid
        .downbeats
        .first()
        .copied()
        .or_else(|| stratum_res.beat_grid.beats.first().copied())
        .unwrap_or(0.0) as f64;

    let custom_beats_sec = if stratum_res.beat_grid.beats.is_empty() {
        None
    } else {
        Some(
            stratum_res
                .beat_grid
                .beats
                .iter()
                .map(|&b| b as f64)
                .collect(),
        )
    };

    let key = if stratum_res.key_confidence > 0.1 {
        Some(stratum_res.key.alphanumeric())
    } else {
        None
    };

    // ~256 samples/bucket (~5.3 ms at 48 kHz) with 250 Hz Low vs Mid/High split
    let peaks = WaveformPeaks::compute_bands(&decoded.left, &decoded.right, sr, 256);

    Ok(AnalyzedTrack {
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
