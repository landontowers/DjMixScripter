use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use mix_types::{MixError, TrackId};

use crate::analyzer::{AnalyzedTrack, analyze_flac_track};

/// Content-addressed JSON cache for `AnalyzedTrack` results using BLAKE3.
pub struct AnalysisCache {
    dir: PathBuf,
}

impl AnalysisCache {
    pub fn new(dir: PathBuf) -> Result<Self, MixError> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn load_or_analyze(&self, id: TrackId, path: &Path) -> Result<AnalyzedTrack, MixError> {
        let key = fingerprint_file(path)?;
        let cache_file = self.dir.join(format!("{key}.json"));

        if cache_file.exists() {
            if let Ok(bytes) = std::fs::read(&cache_file) {
                if let Ok(mut cached) = serde_json::from_slice::<AnalyzedTrack>(&bytes) {
                    cached.asset.id = id;
                    cached.asset.path = path.to_path_buf();
                    return Ok(cached);
                }
            }
        }

        let analyzed = analyze_flac_track(id, path)?;
        if let Ok(json) = serde_json::to_vec(&analyzed) {
            let _ = std::fs::write(&cache_file, json);
        }
        Ok(analyzed)
    }
}

fn fingerprint_file(path: &Path) -> Result<String, MixError> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut hasher = blake3::Hasher::new();
    hasher.update(&len.to_le_bytes());

    const CHUNK: usize = 65_536;
    let mut buf = vec![0_u8; CHUNK];
    let n_head = file.read(&mut buf)?;
    hasher.update(&buf[..n_head]);

    if len > CHUNK as u64 {
        let tail_start = len.saturating_sub(CHUNK as u64);
        file.seek(SeekFrom::Start(tail_start))?;
        let n_tail = file.read(&mut buf)?;
        hasher.update(&buf[..n_tail]);
    }

    Ok(hasher.finalize().to_hex().to_string())
}
