use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mix_analysis::{AnalysisCache, AnalyzedTrack, read_flac_metadata};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibraryTrackStatus {
    Pending,
    Analyzing,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub path: String,
    pub title: String,
    pub artist: Option<String>,
    pub duration_sec: Option<f64>,
    pub bpm: Option<f64>,
    pub first_downbeat_sec: Option<f64>,
    pub key: Option<String>,
    pub integrated_lufs: Option<f64>,
    pub status: LibraryTrackStatus,
    pub error: Option<String>,
    pub added_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LibrarySnapshot {
    pub tracks: Vec<LibraryEntry>,
    pub total: usize,
    pub pending: usize,
    pub analyzing: Option<String>,
    pub ready: usize,
    pub failed: usize,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_flac_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("flac"))
}

fn normalize_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Expands files and directories into a deduplicated, deterministic list of `.flac` files.
pub fn collect_flac_files(inputs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<PathBuf> = inputs.iter().rev().cloned().collect();

    while let Some(path) = stack.pop() {
        if path.is_dir() {
            let canon = normalize_path(&path);
            if !seen_dirs.insert(canon) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
            children.sort();
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        } else if is_flac_file(&path) {
            let norm = normalize_path(&path);
            if seen_files.insert(norm.clone()) {
                out.push(norm);
            }
        }
    }
    out
}

fn fallback_title_artist(path: &Path) -> (String, Option<String>) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled Track");
    if let Some((artist, title)) = stem.split_once(" - ") {
        let a = artist.trim();
        let t = title.trim();
        if !a.is_empty() && !t.is_empty() {
            return (t.to_string(), Some(a.to_string()));
        }
    }
    (stem.to_string(), None)
}

fn entry_from_analysis(entry: &mut LibraryEntry, analyzed: &AnalyzedTrack) {
    entry.bpm = Some(analyzed.asset.beatgrid.bpm);
    entry.first_downbeat_sec = Some(analyzed.asset.beatgrid.first_downbeat_sec);
    entry.key = analyzed.asset.beatgrid.key.clone();
    entry.integrated_lufs = Some(analyzed.asset.integrated_lufs);
    if analyzed.asset.sample_rate > 0 {
        entry.duration_sec =
            Some(analyzed.asset.duration_samples as f64 / analyzed.asset.sample_rate as f64);
    }
    entry.status = LibraryTrackStatus::Ready;
    entry.error = None;
}

/// Persistent index of imported library tracks and their cached analysis summaries.
pub struct LibraryIndex {
    index_path: PathBuf,
    entries: HashMap<String, LibraryEntry>,
}

impl LibraryIndex {
    pub fn load_or_new(index_path: PathBuf, cache: &AnalysisCache) -> Self {
        let mut entries: HashMap<String, LibraryEntry> = HashMap::new();
        if let Ok(bytes) = std::fs::read(&index_path) {
            if let Ok(list) = serde_json::from_slice::<Vec<LibraryEntry>>(&bytes) {
                for mut item in list {
                    if item.status == LibraryTrackStatus::Analyzing {
                        item.status = LibraryTrackStatus::Pending;
                    }
                    if item.status == LibraryTrackStatus::Ready {
                        let p = Path::new(&item.path);
                        if !p.exists() {
                            item.status = LibraryTrackStatus::Failed;
                            item.error = Some("File not found on disk".into());
                        }
                    } else if item.status == LibraryTrackStatus::Pending {
                        let p = Path::new(&item.path);
                        if let Ok(Some(cached)) = cache.try_load_cached(item.title.clone(), p) {
                            entry_from_analysis(&mut item, &cached);
                        }
                    }
                    entries.insert(item.path.clone(), item);
                }
            }
        }
        Self {
            index_path,
            entries,
        }
    }

    fn persist(&self) {
        if let Some(parent) = self.index_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let list: Vec<&LibraryEntry> = self.entries.values().collect();
        if let Ok(json) = serde_json::to_vec(&list) {
            let _ = std::fs::write(&self.index_path, json);
        }
    }

    /// Imports `.flac` files and directories recursively. Cached tracks become `Ready`
    /// immediately; uncached tracks enter `Pending` for background analysis.
    /// Returns the number of tracks newly queued for analysis.
    pub fn import_paths(&mut self, cache: &AnalysisCache, inputs: &[PathBuf]) -> usize {
        let files = collect_flac_files(inputs);
        let mut queued = 0usize;
        let base_ts = now_ms();

        for (idx, path) in files.into_iter().enumerate() {
            let key = path.to_string_lossy().into_owned();
            if let Some(existing) = self.entries.get(&key) {
                if existing.status == LibraryTrackStatus::Ready
                    || existing.status == LibraryTrackStatus::Pending
                    || existing.status == LibraryTrackStatus::Analyzing
                {
                    continue;
                }
            }

            let meta = read_flac_metadata(&path).ok();
            let (fb_title, fb_artist) = fallback_title_artist(&path);
            let title = meta
                .as_ref()
                .and_then(|m| m.title.clone())
                .unwrap_or(fb_title);
            let artist = meta
                .as_ref()
                .and_then(|m| m.artist.clone())
                .or(fb_artist);
            let duration_sec = meta.as_ref().and_then(|m| m.duration_sec);

            let mut entry = LibraryEntry {
                path: key.clone(),
                title: title.clone(),
                artist,
                duration_sec,
                bpm: None,
                first_downbeat_sec: None,
                key: None,
                integrated_lufs: None,
                status: LibraryTrackStatus::Pending,
                error: None,
                added_at_ms: base_ts.saturating_add(idx as u64),
            };

            if let Ok(Some(cached)) = cache.try_load_cached(title, &path) {
                entry_from_analysis(&mut entry, &cached);
            } else {
                queued += 1;
            }
            self.entries.insert(key, entry);
        }

        self.persist();
        queued
    }

    /// Marks any entry missing from `cache` as `Pending` so background workers re-analyze it.
    pub fn refresh_cache_status(&mut self, cache: &AnalysisCache) -> usize {
        let mut queued = 0usize;
        for entry in self.entries.values_mut() {
            let p = Path::new(&entry.path);
            if !p.exists() {
                continue;
            }
            match cache.try_load_cached(entry.title.clone(), p) {
                Ok(Some(cached)) => entry_from_analysis(entry, &cached),
                _ => {
                    entry.status = LibraryTrackStatus::Pending;
                    entry.error = None;
                    queued += 1;
                }
            }
        }
        self.persist();
        queued
    }

    /// Claims the next `Pending` track for background analysis.
    pub fn next_pending(&mut self) -> Option<String> {
        let next_key = self
            .entries
            .values()
            .filter(|e| e.status == LibraryTrackStatus::Pending)
            .min_by(|a, b| a.added_at_ms.cmp(&b.added_at_ms).then(a.path.cmp(&b.path)))
            .map(|e| e.path.clone())?;
        if let Some(entry) = self.entries.get_mut(&next_key) {
            entry.status = LibraryTrackStatus::Analyzing;
            entry.error = None;
        }
        Some(next_key)
    }

    pub fn mark_ready(&mut self, path: &str, analyzed: &AnalyzedTrack) {
        if let Some(entry) = self.entries.get_mut(path) {
            entry_from_analysis(entry, analyzed);
            self.persist();
        }
    }

    pub fn mark_failed(&mut self, path: &str, err: String) {
        if let Some(entry) = self.entries.get_mut(path) {
            entry.status = LibraryTrackStatus::Failed;
            entry.error = Some(err);
            self.persist();
        }
    }

    pub fn remove_track(&mut self, path: &str) -> bool {
        let removed = self.entries.remove(path).is_some();
        if removed {
            self.persist();
        }
        removed
    }

    pub fn snapshot(&self) -> LibrarySnapshot {
        let mut tracks: Vec<LibraryEntry> = self.entries.values().cloned().collect();
        tracks.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
                .then(a.path.cmp(&b.path))
        });

        let mut pending = 0usize;
        let mut ready = 0usize;
        let mut failed = 0usize;
        let mut analyzing = None;
        for t in &tracks {
            match t.status {
                LibraryTrackStatus::Pending => pending += 1,
                LibraryTrackStatus::Analyzing => {
                    pending += 1;
                    analyzing = Some(t.title.clone());
                }
                LibraryTrackStatus::Ready => ready += 1,
                LibraryTrackStatus::Failed => failed += 1,
            }
        }
        let total = tracks.len();
        LibrarySnapshot {
            tracks,
            total,
            pending,
            analyzing,
            ready,
            failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use mix_analysis::encode_flac_24bit;

    use super::*;

    fn write_test_kick_flac(path: &Path, bpm: f64, beats: usize) {
        let sr = 44_100_u32;
        let total = ((beats as f64 * 60.0 / bpm + 0.5) * sr as f64).ceil() as usize;
        let mut buf = vec![0.0_f64; total];
        for b in 0..beats {
            let s0 = ((b as f64 * 60.0 / bpm) * sr as f64).round() as usize;
            for k in 0..2200 {
                if s0 + k < total {
                    let t = k as f64 / sr as f64;
                    let freq = 130.0 * (-t * 24.0).exp() + 48.0;
                    buf[s0 + k] += 0.65 * (-t * 16.0).exp() * (2.0 * PI * freq * t).sin();
                }
            }
        }
        encode_flac_24bit(path, sr, &buf, &buf).unwrap();
    }

    #[test]
    fn collects_folders_recursively_analyzes_and_caches_in_library() {
        let base = std::env::temp_dir().join(format!("djms_library_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let music = base.join("music");
        let sub = music.join("nested");
        let cache_dir = base.join("cache");
        let index_path = cache_dir.join("library").join("index.json");
        std::fs::create_dir_all(&sub).unwrap();

        let flac_a = music.join("Alpha Artist - First Groove.flac");
        let flac_b = sub.join("Second Track.flac");
        let non_flac = sub.join("notes.txt");
        write_test_kick_flac(&flac_a, 128.0, 24);
        write_test_kick_flac(&flac_b, 132.0, 24);
        std::fs::write(&non_flac, b"ignore").unwrap();

        let found = collect_flac_files(&[music.clone(), flac_a.clone()]);
        assert_eq!(found.len(), 2, "expected deduplicated 2 flacs, got {found:?}");

        let cache = AnalysisCache::new(cache_dir.clone()).unwrap();
        let mut lib = LibraryIndex::load_or_new(index_path.clone(), &cache);
        let queued = lib.import_paths(&cache, &[music.clone()]);
        assert_eq!(queued, 2);
        let snap1 = lib.snapshot();
        assert_eq!(snap1.total, 2);
        assert_eq!(snap1.pending, 2);
        assert_eq!(snap1.ready, 0);

        let a_entry = snap1
            .tracks
            .iter()
            .find(|t| t.title == "First Groove")
            .expect("parsed title from filename");
        assert_eq!(a_entry.artist.as_deref(), Some("Alpha Artist"));
        assert!(a_entry.duration_sec.unwrap_or(0.0) > 5.0);

        while let Some(next_path) = lib.next_pending() {
            let analyzed = cache
                .load_or_analyze("tmp".into(), Path::new(&next_path))
                .unwrap();
            lib.mark_ready(&next_path, &analyzed);
        }

        let snap2 = lib.snapshot();
        assert_eq!(snap2.ready, 2);
        assert_eq!(snap2.pending, 0);
        assert!(snap2.tracks.iter().all(|t| t.bpm.is_some()));

        // Re-loading from disk preserves ready entries cleanly, and cache clear does not delete index.json
        let cleared = cache.clear().unwrap();
        assert!(cleared >= 2);
        assert!(index_path.exists(), "library index must survive cache clear");

        let mut reloaded = LibraryIndex::load_or_new(index_path.clone(), &cache);
        assert_eq!(reloaded.snapshot().total, 2);
        let requeued = reloaded.refresh_cache_status(&cache);
        assert_eq!(requeued, 2);

        let key = reloaded.snapshot().tracks[0].path.clone();
        assert!(reloaded.remove_track(&key));
        assert_eq!(reloaded.snapshot().total, 1);

        let _ = std::fs::remove_dir_all(&base);
    }
}
