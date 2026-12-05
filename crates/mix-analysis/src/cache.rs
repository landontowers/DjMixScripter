use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mix_types::{MixError, TrackId};

use crate::analyzer::{ANALYSIS_VERSION, AnalyzedTrack, analyze_flac_track};

/// Writes `bytes` to `path` in one step: into a temporary file beside it, flushed to disk, then
/// renamed over `path`. Anyone reading `path` (including the app's next launch after it was quit
/// or killed mid-write) sees the old contents or the new, never part of a file, and two writers
/// racing on the same path cannot interleave.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = File::create(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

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
                    crate::analyzer::populate_display_metadata(&mut cached.asset, path);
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
            let _ = write_atomic(&cache_file, &json);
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

pub fn fingerprint_file(path: &Path) -> Result<String, MixError> {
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
    fn write_atomic_replaces_whole_files_and_leaves_no_temporaries() {
        let dir = std::env::temp_dir().join(format!("djms_atomic_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.json");
        write_atomic(&path, b"[1,2,3]").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"[1,2,3]");
        write_atomic(&path, b"[]").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"[]");

        // Many writers racing on one file: it always ends up as one writer's whole contents.
        let writers: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let body = format!("{{\"writer\":{i},\"pad\":\"{}\"}}", "x".repeat(64 * 1024));
                    for _ in 0..20 {
                        write_atomic(&path, body.as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let last: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(last["writer"].is_u64());
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["index.json".to_string()], "temporary files left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    #[test]
    fn cached_v2_entry_hydrates_missing_title_and_artist_from_filename() {
        let dir = std::env::temp_dir().join(format!("djms_cache_meta_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = AnalysisCache::new(dir.clone()).expect("cache dir");
        let audio = dir.join("Daft Punk - One More Time.flac");
        let samples: Vec<f64> = (0..44_100)
            .map(|i| 0.25 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 44_100.0).sin())
            .collect();
        crate::encode_flac_24bit(&audio, 44_100, &samples, &samples).unwrap();

        let analyzed = crate::analyze_flac_track("daft_punk___one_more_time".into(), &audio).unwrap();
        assert_eq!(analyzed.asset.title.as_deref(), Some("One More Time"));
        assert_eq!(analyzed.asset.artist.as_deref(), Some("Daft Punk"));

        // Simulate a legacy v2 cache JSON saved before title/artist fields existed.
        let mut legacy = analyzed;
        legacy.asset.title = None;
        legacy.asset.artist = None;
        let key = fingerprint_file(&audio).unwrap();
        std::fs::write(
            dir.join(format!("{key}.json")),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();

        let loaded = cache
            .try_load_cached("daft_punk___one_more_time".into(), &audio)
            .unwrap()
            .expect("legacy v2 cache hit");
        assert_eq!(loaded.asset.title.as_deref(), Some("One More Time"));
        assert_eq!(loaded.asset.artist.as_deref(), Some("Daft Punk"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
