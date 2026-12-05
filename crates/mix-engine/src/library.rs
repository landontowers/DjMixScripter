use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mix_analysis::{
    AnalysisCache, AnalyzedTrack, fingerprint_file, read_display_metadata, write_atomic,
};
use mix_stems::{ExecutionProviderKind, StemCache};
use mix_types::StemKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibraryTrackStatus {
    Pending,
    Analyzing,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StemStatus {
    #[default]
    NotSplit,
    Queued,
    Splitting,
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
    #[serde(default)]
    pub content_hash: Option<String>,
    #[serde(default)]
    pub stem_status: StemStatus,
    #[serde(default)]
    pub stem_progress: Option<f32>,
    #[serde(default)]
    pub stem_stage: Option<String>,
    #[serde(default)]
    pub stem_provider: Option<String>,
    #[serde(default)]
    pub stem_error: Option<String>,
    #[serde(default)]
    pub stem_files: Option<HashMap<StemKind, String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LibrarySnapshot {
    pub tracks: Vec<LibraryEntry>,
    pub total: usize,
    pub pending: usize,
    pub analyzing: Option<String>,
    pub ready: usize,
    pub failed: usize,
    #[serde(default)]
    pub stem_splitting: Option<String>,
    #[serde(default)]
    pub stem_queued: usize,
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
    if entry.content_hash.is_none() {
        entry.content_hash = fingerprint_file(&analyzed.asset.path).ok();
    }
}

fn populate_stem_cache_state(entry: &mut LibraryEntry, stem_cache: Option<&StemCache>) {
    let Some(stem_cache) = stem_cache else {
        return;
    };
    if entry.content_hash.is_none() {
        entry.content_hash = fingerprint_file(Path::new(&entry.path)).ok();
    }
    let Some(hash) = entry.content_hash.as_deref() else {
        return;
    };
    if let Some(cached) = stem_cache.get_cached(hash) {
        entry.stem_status = StemStatus::Ready;
        entry.stem_progress = Some(1.0);
        entry.stem_stage = None;
        entry.stem_provider = Some(cached.metadata.provider.label().to_string());
        entry.stem_error = None;
        entry.stem_files = Some(
            cached
                .files
                .into_iter()
                .map(|(k, p)| (k, p.to_string_lossy().into_owned()))
                .collect(),
        );
    } else if entry.stem_status == StemStatus::Ready {
        entry.stem_status = StemStatus::NotSplit;
        entry.stem_progress = None;
        entry.stem_stage = None;
        entry.stem_files = None;
    }
}

/// Persistent index of imported library tracks and their cached analysis summaries.
pub struct LibraryIndex {
    index_path: PathBuf,
    entries: HashMap<String, LibraryEntry>,
}

impl LibraryIndex {
    pub fn load_or_new(index_path: PathBuf, cache: &AnalysisCache) -> Self {
        Self::load_or_new_with_stems(index_path, cache, None)
    }

    pub fn load_or_new_with_stems(
        index_path: PathBuf,
        cache: &AnalysisCache,
        stem_cache: Option<&StemCache>,
    ) -> Self {
        let mut entries: HashMap<String, LibraryEntry> = HashMap::new();
        if let Ok(bytes) = std::fs::read(&index_path) {
            let parsed = serde_json::from_slice::<Vec<LibraryEntry>>(&bytes);
            if parsed.is_err() {
                // Keep an unreadable index for inspection instead of overwriting it with an
                // empty library at the next save.
                let _ = std::fs::rename(&index_path, index_path.with_extension("json.unreadable"));
            }
            if let Ok(list) = parsed {
                for mut item in list {
                    if item.status == LibraryTrackStatus::Analyzing {
                        item.status = LibraryTrackStatus::Pending;
                    }
                    if item.stem_status == StemStatus::Splitting {
                        item.stem_status = StemStatus::Queued;
                        item.stem_stage = Some("Queued".into());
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
                    populate_stem_cache_state(&mut item, stem_cache);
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
            let _ = write_atomic(&self.index_path, &json);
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

            let (title, artist, duration_sec) = read_display_metadata(&path);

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
                content_hash: fingerprint_file(&path).ok(),
                stem_status: StemStatus::NotSplit,
                stem_progress: None,
                stem_stage: None,
                stem_provider: None,
                stem_error: None,
                stem_files: None,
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
        let mut stem_splitting = None;
        let mut stem_queued = 0usize;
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
            match t.stem_status {
                StemStatus::Queued => stem_queued += 1,
                StemStatus::Splitting => {
                    stem_queued += 1;
                    stem_splitting = Some(t.title.clone());
                }
                _ => {}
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
            stem_splitting,
            stem_queued,
        }
    }

    pub fn refresh_stem_cache(&mut self, stem_cache: &StemCache) {
        for entry in self.entries.values_mut() {
            populate_stem_cache_state(entry, Some(stem_cache));
        }
        self.persist();
    }

    /// Queues a track by filesystem path for background stem splitting (importing it if missing).
    /// Returns `true` if a new split job was queued.
    pub fn request_stem_split(
        &mut self,
        path: &Path,
        cache: &AnalysisCache,
        stem_cache: &StemCache,
    ) -> Result<LibraryEntry, String> {
        let norm = normalize_path(path);
        let key = norm.to_string_lossy().into_owned();
        if !self.entries.contains_key(&key) {
            if !is_flac_file(&norm) {
                return Err(format!("Track file is not a valid .flac: {}", norm.display()));
            }
            self.import_paths(cache, std::slice::from_ref(&norm));
        }
        let Some(entry) = self.entries.get_mut(&key) else {
            return Err(format!("Track not found: {}", norm.display()));
        };
        populate_stem_cache_state(entry, Some(stem_cache));
        if entry.stem_status == StemStatus::Ready {
            let out = entry.clone();
            self.persist();
            return Ok(out);
        }
        if entry.stem_status != StemStatus::Splitting {
            entry.stem_status = StemStatus::Queued;
            entry.stem_progress = Some(0.0);
            entry.stem_stage = Some("Queued".into());
            entry.stem_error = None;
        }
        let out = entry.clone();
        self.persist();
        Ok(out)
    }

    pub fn next_stem_pending(&mut self) -> Option<(String, String)> {
        let next_key = self
            .entries
            .values()
            .filter(|e| e.stem_status == StemStatus::Queued)
            .min_by(|a, b| a.added_at_ms.cmp(&b.added_at_ms).then(a.path.cmp(&b.path)))
            .map(|e| e.path.clone())?;
        let entry = self.entries.get_mut(&next_key)?;
        if entry.content_hash.is_none() {
            entry.content_hash = fingerprint_file(Path::new(&entry.path)).ok();
        }
        let hash = entry.content_hash.clone()?;
        entry.stem_status = StemStatus::Splitting;
        entry.stem_progress = Some(0.0);
        entry.stem_stage = Some("Starting…".into());
        entry.stem_error = None;
        Some((next_key, hash))
    }

    pub fn update_stem_progress(
        &mut self,
        path: &str,
        progress: Option<f32>,
        stage: String,
        provider: Option<ExecutionProviderKind>,
    ) {
        if let Some(entry) = self.entries.get_mut(path) {
            entry.stem_status = StemStatus::Splitting;
            if let Some(p) = progress {
                entry.stem_progress = Some(p.clamp(0.0, 1.0));
            }
            entry.stem_stage = Some(stage);
            if let Some(prov) = provider {
                entry.stem_provider = Some(prov.label().to_string());
            }
        }
    }

    pub fn mark_stem_ready(&mut self, path: &str, cached: &mix_stems::CachedStems) {
        if let Some(entry) = self.entries.get_mut(path) {
            entry.content_hash = Some(cached.metadata.content_hash.clone());
            entry.stem_status = StemStatus::Ready;
            entry.stem_progress = Some(1.0);
            entry.stem_stage = None;
            entry.stem_provider = Some(cached.metadata.provider.label().to_string());
            entry.stem_error = None;
            entry.stem_files = Some(
                cached
                    .files
                    .iter()
                    .map(|(k, p)| (*k, p.to_string_lossy().into_owned()))
                    .collect(),
            );
            self.persist();
        }
    }

    pub fn mark_stem_failed(&mut self, path: &str, err: String) {
        if let Some(entry) = self.entries.get_mut(path) {
            entry.stem_status = StemStatus::Failed;
            entry.stem_progress = None;
            entry.stem_stage = None;
            entry.stem_error = Some(err);
            self.persist();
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

        // Quitting mid-analysis: a claimed track can be saved as Analyzing (another worker's save
        // writes every entry); the next launch queues it again.
        let claimed = reloaded.next_pending().expect("a requeued track to claim");
        reloaded.persist();
        let relaunched = LibraryIndex::load_or_new(index_path.clone(), &cache);
        let entry = relaunched.entries.get(&claimed).expect("claimed track kept");
        assert_eq!(entry.status, LibraryTrackStatus::Pending);

        // An unreadable index is set aside, not overwritten by the next save.
        std::fs::write(&index_path, b"[{\"path\": \"truncated").unwrap();
        let mut fresh = LibraryIndex::load_or_new(index_path.clone(), &cache);
        assert_eq!(fresh.snapshot().total, 0);
        let aside = index_path.with_extension("json.unreadable");
        assert_eq!(std::fs::read(&aside).unwrap(), b"[{\"path\": \"truncated");
        fresh.import_paths(&cache, &[music.clone()]);
        assert_eq!(fresh.snapshot().total, 2, "re-importing restores the library from the cache");
        assert!(aside.exists());

        let _ = std::fs::remove_dir_all(&base);
    }
}
