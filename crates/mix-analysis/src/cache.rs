use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use mix_types::{MixError, TrackId};

use crate::analyzer::{ANALYSIS_VERSION, AnalyzedTrack, analyze_flac_track};

/// Content-addressed JSON cache for `AnalyzedTrack` results using BLAKE3.
pub struct AnalysisCache {
    dir: PathBuf,
}

impl AnalysisCache {
    pub fn new(dir: PathBuf) -> Result<Self, MixError> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// Returns the cached analysis if already present and current, without running analysis.
    pub fn try_load_cached(&self, id: TrackId, path: &Path) -> Result<Option<AnalyzedTrack>, MixError> {
        let key = fingerprint_file(path)?;
        let cache_file = self.dir.join(format!("{key}.json"));
        if !cache_file.exists() {
            return Ok(None);
        }
        if let Ok(bytes) = std::fs::read(&cache_file) {
            if let Ok(mut cached) = serde_json::from_slice::<AnalyzedTrack>(&bytes) {
                if cached.analysis_version == ANALYSIS_VERSION {
                    cached.asset.id = id;
                    cached.asset.path = path.to_path_buf();
                    return Ok(Some(cached));
                }
            }
        }
        Ok(None)
    }

    pub fn load_or_analyze(&self, id: TrackId, path: &Path) -> Result<AnalyzedTrack, MixError> {
        let key = fingerprint_file(path)?;
        let cache_file = self.dir.join(format!("{key}.json"));
        if let Some(cached) = self.try_load_cached(id.clone(), path)? {
            return Ok(cached);
        }

        let analyzed = analyze_flac_track(id, path)?;
        if let Ok(json) = serde_json::to_vec(&analyzed) {
            let _ = std::fs::write(&cache_file, json);
        }
        Ok(analyzed)
    }

    /// Removes all cached `.json` track analysis entries from disk, returning the count removed.
    pub fn clear(&self) -> Result<usize, MixError> {
        let mut removed = 0usize;
        if !self.dir.exists() {
            return Ok(0);
        }
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("json") {
                std::fs::remove_file(&path)?;
                removed += 1;
            }
        }
        Ok(removed)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_clear_removes_only_json_files_and_counts_them() {
        let dir = std::env::temp_dir().join(format!("djms_cache_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = AnalysisCache::new(dir.clone()).expect("cache dir");
        assert_eq!(cache.clear().unwrap(), 0);

        std::fs::write(dir.join("a.json"), b"{}").unwrap();
        std::fs::write(dir.join("b.json"), b"{}").unwrap();
        std::fs::write(dir.join("keep.txt"), b"stay").unwrap();

        assert_eq!(cache.clear().unwrap(), 2);
        assert!(!dir.join("a.json").exists());
        assert!(dir.join("keep.txt").exists());
        assert_eq!(cache.clear().unwrap(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
