use std::collections::HashMap;
use std::sync::Arc;

use mix_analysis::{DecodedFlac, decode_flac_stereo};
use mix_dsp::{
    AudioGraph, RubberBandStretcher, VinylResampler, db_to_lin, resample_stereo,
};
use mix_types::{
    CompiledMix, EqBand, FilterMode, FilterParam, MixError, ParamTarget, PitchMode, SyncMode,
    TrackPlacement,
};

#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub block_size: usize,
    pub click_track: bool,
    pub solo_deck: Option<String>,
    pub muted_decks: Vec<String>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            block_size: 512,
            click_track: false,
            solo_deck: None,
            muted_decks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenderedAudio {
    pub sample_rate: u32,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
}

enum DeckStretcher {
    KeyLock(RubberBandStretcher),
    Vinyl(VinylResampler),
}

struct ActivePlacement {
    source: Arc<DecodedFlac>,
    src_cursor: i64,
    stretcher: DeckStretcher,
    lufs_gain: f64,
    block_size: usize,
    scratch_l: Vec<f64>,
    scratch_r: Vec<f64>,
    pending_l: Vec<f64>,
    pending_r: Vec<f64>,
    pending_pos: usize,
}

impl ActivePlacement {
    fn new(
        placement: &TrackPlacement,
        source: Arc<DecodedFlac>,
        target_lufs: f64,
        track_lufs: f64,
        block_size: usize,
        initial_ratio: f64,
    ) -> Result<Self, MixError> {
        let stretcher = match placement.pitch_mode {
            PitchMode::KeyLock => DeckStretcher::KeyLock(RubberBandStretcher::new(
                source.info.sample_rate,
                initial_ratio,
            )?),
            PitchMode::VinylWarp => {
                DeckStretcher::Vinyl(VinylResampler::new(initial_ratio, block_size)?)
            }
        };
        let gain_db = (target_lufs - track_lufs) + placement.gain_trim_db;
        Ok(Self {
            source,
            src_cursor: 0,
            stretcher,
            lufs_gain: db_to_lin(gain_db),
            block_size,
            scratch_l: vec![0.0_f64; block_size.max(2048)],
            scratch_r: vec![0.0_f64; block_size.max(2048)],
            pending_l: Vec::with_capacity(block_size * 2),
            pending_r: Vec::with_capacity(block_size * 2),
            pending_pos: 0,
        })
    }

    /// Seeks to `source_beat` and pre-primes / compensates internal stretcher group delay so the
    /// very next sample yielded by `pull_block` aligns with `source_beat` to < 1 ms.
    fn seek_to_source_beat(
        &mut self,
        source_beat: f64,
        native_bpm: f64,
        first_downbeat_sec: f64,
        ratio: f64,
        pitch_scale: f64,
    ) -> Result<(), MixError> {
        let sec = first_downbeat_sec + (source_beat * 60.0 / native_bpm.max(1.0));
        let target_sample = (sec * self.source.info.sample_rate as f64).round().max(0.0) as i64;
        self.pending_l.clear();
        self.pending_r.clear();
        self.pending_pos = 0;

        match &mut self.stretcher {
            DeckStretcher::KeyLock(rb) => {
                rb.reset();
                rb.set_time_ratio(ratio);
                rb.set_pitch_scale(pitch_scale);
                let start_pad = rb.preferred_start_pad() as i64;
                let mut to_discard = rb.start_delay();
                // Pre-roll from `start_pad` samples before `target_sample` (zero-padded if < 0)
                // so the initial analysis window is centered cleanly at `target_sample`.
                self.src_cursor = target_sample - start_pad;

                while to_discard > 0 {
                    let req = rb.samples_required().clamp(64, 512);
                    if self.scratch_l.len() < req {
                        self.scratch_l.resize(req, 0.0);
                        self.scratch_r.resize(req, 0.0);
                    }
                    read_source_slice_signed(
                        &self.source,
                        &mut self.src_cursor,
                        &mut self.scratch_l[..req],
                        &mut self.scratch_r[..req],
                    );
                    rb.process(&self.scratch_l[..req], &self.scratch_r[..req], false);

                    while rb.available() > 0 {
                        let avail = rb.available();
                        if to_discard > 0 {
                            let discard_now = avail.min(to_discard).min(self.scratch_l.len());
                            let got = rb.retrieve(
                                &mut self.scratch_l[..discard_now],
                                &mut self.scratch_r[..discard_now],
                            );
                            if got == 0 {
                                break;
                            }
                            to_discard -= got;
                        } else {
                            let old_len = self.pending_l.len();
                            self.pending_l.resize(old_len + avail, 0.0);
                            self.pending_r.resize(old_len + avail, 0.0);
                            let got = rb.retrieve(
                                &mut self.pending_l[old_len..],
                                &mut self.pending_r[old_len..],
                            );
                            self.pending_l.truncate(old_len + got);
                            self.pending_r.truncate(old_len + got);
                            if got == 0 {
                                break;
                            }
                        }
                    }
                }
            }
            DeckStretcher::Vinyl(resampler) => {
                resampler.reset();
                resampler.set_resample_ratio(ratio)?;
                let mut to_discard = resampler.output_delay();
                self.src_cursor = target_sample;

                while to_discard > 0 {
                    let need = resampler.input_frames_next();
                    if self.scratch_l.len() < need {
                        self.scratch_l.resize(need, 0.0);
                        self.scratch_r.resize(need, 0.0);
                    }
                    read_source_slice_signed(
                        &self.source,
                        &mut self.src_cursor,
                        &mut self.scratch_l[..need],
                        &mut self.scratch_r[..need],
                    );
                    let mut tmp_l = vec![0.0_f64; self.block_size];
                    let mut tmp_r = vec![0.0_f64; self.block_size];
                    resampler.process_block(
                        &self.scratch_l[..need],
                        &self.scratch_r[..need],
                        &mut tmp_l,
                        &mut tmp_r,
                    )?;
                    let skip = to_discard.min(self.block_size);
                    to_discard -= skip;
                    if skip < self.block_size {
                        self.pending_l.extend_from_slice(&tmp_l[skip..]);
                        self.pending_r.extend_from_slice(&tmp_r[skip..]);
                    }
                }
            }
        }
        Ok(())
    }

    fn drain_pending_slices(
        pending_l: &mut Vec<f64>,
        pending_r: &mut Vec<f64>,
        pending_pos: &mut usize,
        out_l: &mut [f64],
        out_r: &mut [f64],
        produced: &mut usize,
    ) {
        let avail = pending_l.len().saturating_sub(*pending_pos);
        if avail == 0 {
            return;
        }
        let want = out_l.len() - *produced;
        let take = avail.min(want);
        out_l[*produced..*produced + take]
            .copy_from_slice(&pending_l[*pending_pos..*pending_pos + take]);
        out_r[*produced..*produced + take]
            .copy_from_slice(&pending_r[*pending_pos..*pending_pos + take]);
        *pending_pos += take;
        *produced += take;
        if *pending_pos >= pending_l.len() {
            pending_l.clear();
            pending_r.clear();
            *pending_pos = 0;
        }
    }

    fn pull_block(
        &mut self,
        ratio: f64,
        pitch_scale: f64,
        out_l: &mut [f64],
        out_r: &mut [f64],
    ) -> Result<(), MixError> {
        let frames = out_l.len().min(out_r.len());
        let mut produced = 0usize;
        Self::drain_pending_slices(
            &mut self.pending_l,
            &mut self.pending_r,
            &mut self.pending_pos,
            out_l,
            out_r,
            &mut produced,
        );

        match &mut self.stretcher {
            DeckStretcher::KeyLock(rb) => {
                rb.set_time_ratio(ratio);
                rb.set_pitch_scale(pitch_scale);

                while produced < frames {
                    let avail = rb.available();
                    if avail > 0 {
                        let want = avail.min(frames - produced);
                        let got = rb.retrieve(
                            &mut out_l[produced..produced + want],
                            &mut out_r[produced..produced + want],
                        );
                        produced += got;
                        if produced >= frames {
                            break;
                        }
                    }

                    let req = rb.samples_required().clamp(64, 512);
                    if self.scratch_l.len() < req {
                        self.scratch_l.resize(req, 0.0);
                        self.scratch_r.resize(req, 0.0);
                    }
                    read_source_slice_signed(
                        &self.source,
                        &mut self.src_cursor,
                        &mut self.scratch_l[..req],
                        &mut self.scratch_r[..req],
                    );
                    rb.process(&self.scratch_l[..req], &self.scratch_r[..req], false);
                }
            }
            DeckStretcher::Vinyl(resampler) => {
                resampler.set_resample_ratio(ratio)?;
                while produced < frames {
                    let need = resampler.input_frames_next();
                    if self.scratch_l.len() < need {
                        self.scratch_l.resize(need, 0.0);
                        self.scratch_r.resize(need, 0.0);
                    }
                    read_source_slice_signed(
                        &self.source,
                        &mut self.src_cursor,
                        &mut self.scratch_l[..need],
                        &mut self.scratch_r[..need],
                    );
                    if frames - produced >= self.block_size {
                        resampler.process_block(
                            &self.scratch_l[..need],
                            &self.scratch_r[..need],
                            &mut out_l[produced..produced + self.block_size],
                            &mut out_r[produced..produced + self.block_size],
                        )?;
                        produced += self.block_size;
                    } else {
                        self.pending_l.resize(self.block_size, 0.0);
                        self.pending_r.resize(self.block_size, 0.0);
                        self.pending_pos = 0;
                        resampler.process_block(
                            &self.scratch_l[..need],
                            &self.scratch_r[..need],
                            &mut self.pending_l,
                            &mut self.pending_r,
                        )?;
                        Self::drain_pending_slices(
                            &mut self.pending_l,
                            &mut self.pending_r,
                            &mut self.pending_pos,
                            out_l,
                            out_r,
                            &mut produced,
                        );
                    }
                }
            }
        }

        for (l, r) in out_l[..frames].iter_mut().zip(out_r[..frames].iter_mut()) {
            *l *= self.lufs_gain;
            *r *= self.lufs_gain;
        }
        Ok(())
    }
}

fn read_source_slice_signed(
    src: &DecodedFlac,
    cursor: &mut i64,
    out_l: &mut [f64],
    out_r: &mut [f64],
) {
    let start = *cursor;
    let total = src.left.len() as i64;
    for i in 0..out_l.len() {
        let idx = start + i as i64;
        if idx >= 0 && idx < total {
            out_l[i] = src.left[idx as usize];
            out_r[i] = src.right[idx as usize];
        } else {
            out_l[i] = 0.0;
            out_r[i] = 0.0;
        }
    }
    *cursor += out_l.len() as i64;
}

/// Computes the total duration in beats of a `CompiledMix`.
pub fn total_mix_beats(mix: &CompiledMix) -> f64 {
    mix.placements
        .iter()
        .map(|p| p.set_start_beat + p.duration_beats)
        .fold(0.0_f64, f64::max)
}

/// Decodes and sample-rate converts tracks referenced by placements in `mix` into
/// `mix.sample_rate`, reusing any tracks already cached in `cache`.
pub fn ensure_placed_tracks_decoded(
    mix: &CompiledMix,
    cache: &mut HashMap<String, Arc<DecodedFlac>>,
) -> Result<(), MixError> {
    let sr = mix.sample_rate;
    let mut needed: Vec<String> = Vec::new();
    for p in &mix.placements {
        if !cache.contains_key(&p.track_id) && !needed.contains(&p.track_id) {
            needed.push(p.track_id.clone());
        }
    }
    for id in needed {
        let asset = mix
            .tracks
            .get(&id)
            .ok_or_else(|| MixError::DspProcess(format!("missing track '{id}'")))?;
        let mut decoded = decode_flac_stereo(&asset.path)?;
        if decoded.info.sample_rate != sr {
            let (rl, rr) =
                resample_stereo(decoded.info.sample_rate, sr, &decoded.left, &decoded.right)?;
            decoded.left = rl;
            decoded.right = rr;
            decoded.info.sample_rate = sr;
            decoded.info.total_samples = Some(decoded.left.len() as u64);
        }
        cache.insert(id, Arc::new(decoded));
    }
    Ok(())
}

/// Decodes and sample-rate converts placed tracks in `mix` into `mix.sample_rate`.
pub fn decode_mix_tracks(mix: &CompiledMix) -> Result<HashMap<String, Arc<DecodedFlac>>, MixError> {
    let mut cache = HashMap::new();
    ensure_placed_tracks_decoded(mix, &mut cache)?;
    Ok(cache)
}

/// Block-by-block streaming mix engine used by both offline rendering and live preview.
pub struct MixPlaybackEngine {
    mix: CompiledMix,
    mix_rev: u64,
    live_mix: Option<Arc<std::sync::RwLock<(u64, CompiledMix)>>>,
    explicit_end_sec: Option<f64>,
    decoded_cache: HashMap<String, Arc<DecodedFlac>>,
    graph: AudioGraph,
    active: HashMap<u64, ActivePlacement>,
    scratch_l: Vec<f64>,
    scratch_r: Vec<f64>,
    start_sample: u64,
    end_sample: u64,
    cursor_sample: u64,
    block_size: usize,
    opts: RenderOptions,
    prev_click_beat: i64,
}

impl MixPlaybackEngine {
    pub fn new(
        mix: CompiledMix,
        decoded_cache: HashMap<String, Arc<DecodedFlac>>,
        start_sec: f64,
        end_sec: Option<f64>,
        opts: RenderOptions,
    ) -> Result<Self, MixError> {
        let sr = mix.sample_rate;
        let block_size = opts.block_size.max(64);
        let end_beat = total_mix_beats(&mix);
        let full_end_sec = mix.tempo_map.beat_to_seconds(end_beat);
        let target_end_sec = end_sec.unwrap_or(full_end_sec).max(start_sec);

        let start_sample = (start_sec.max(0.0) * sr as f64).round() as u64;
        let end_sample = (target_end_sec * sr as f64).round() as u64;
        let graph = AudioGraph::new(sr, block_size, &mix.decks, mix.true_peak_ceiling_db)?;

        Ok(Self {
            mix,
            mix_rev: 0,
            live_mix: None,
            explicit_end_sec: end_sec,
            decoded_cache,
            graph,
            active: HashMap::new(),
            scratch_l: vec![0.0_f64; block_size],
            scratch_r: vec![0.0_f64; block_size],
            start_sample,
            end_sample,
            cursor_sample: start_sample,
            block_size,
            opts,
            prev_click_beat: -1,
        })
    }

    pub fn with_live_mix(
        mut self,
        rev: u64,
        live_mix: Arc<std::sync::RwLock<(u64, CompiledMix)>>,
    ) -> Self {
        self.mix_rev = rev;
        self.live_mix = Some(live_mix);
        self
    }

    pub fn sample_rate(&self) -> u32 {
        self.mix.sample_rate
    }

    pub fn block_size(&self) -> usize {
        self.block_size
    }

    pub fn total_samples(&self) -> usize {
        self.end_sample.saturating_sub(self.start_sample) as usize
    }

    pub fn reset_to_start(&mut self) {
        self.cursor_sample = self.start_sample;
        self.active.clear();
        self.prev_click_beat = -1;
        for deck in self.graph.decks.values_mut() {
            deck.reset();
        }
    }

    /// Renders the next block, returning `(left, right, valid_frames)` or `None` at EOF.
    pub fn next_block(&mut self) -> Result<Option<(&[f64], &[f64], usize)>, MixError> {
        if let Some(live) = &self.live_mix {
            if let Ok(guard) = live.try_read() {
                if guard.0 != self.mix_rev && guard.1.sample_rate == self.mix.sample_rate {
                    self.mix_rev = guard.0;
                    let new_mix = &guard.1;
                    if new_mix.tempo_map != self.mix.tempo_map {
                        self.active.clear();
                    } else {
                        self.active.retain(|id, _| {
                            let Some(old_p) = self.mix.placements.iter().find(|p| p.id == *id) else {
                                return false;
                            };
                            let Some(new_p) = new_mix.placements.iter().find(|p| p.id == *id) else {
                                return false;
                            };
                            let same_placement = old_p.track_id == new_p.track_id
                                && (old_p.set_start_beat - new_p.set_start_beat).abs() <= 1e-6
                                && (old_p.track_cue_in_beat - new_p.track_cue_in_beat).abs() <= 1e-6
                                && (old_p.duration_beats - new_p.duration_beats).abs() <= 1e-6
                                && old_p.pitch_mode == new_p.pitch_mode
                                && old_p.sync_mode == new_p.sync_mode;
                            let same_grid = self.mix.tracks.get(&old_p.track_id).map(|t| &t.beatgrid)
                                == new_mix.tracks.get(&new_p.track_id).map(|t| &t.beatgrid);
                            same_placement && same_grid
                        });
                    }
                    self.mix = new_mix.clone();
                    if self.explicit_end_sec.is_none() {
                        let end_beat = total_mix_beats(&self.mix);
                        let full_end_sec = self.mix.tempo_map.beat_to_seconds(end_beat);
                        self.end_sample = (full_end_sec * self.mix.sample_rate as f64).round() as u64;
                    }
                    // Reset per-deck params & sends to neutral defaults before re-applying automations
                    for deck in self.graph.decks.values_mut() {
                        deck.params = mix_dsp::DeckParams::default();
                        deck.sends.clear();
                    }
                }
            }
        }

        if self.cursor_sample >= self.end_sample {
            return Ok(None);
        }

        let sr = self.mix.sample_rate;
        let block_end_sample = self.cursor_sample + self.block_size as u64;
        let b0 = self.mix.tempo_map.sample_to_beat(self.cursor_sample as f64, sr);
        let mid_sample = self.cursor_sample + (self.block_size as u64 / 2);
        let mid_beat = self.mix.tempo_map.sample_to_beat(mid_sample as f64, sr);
        let inst_bpm = self.mix.tempo_map.bpm_at_beat(mid_beat);
        self.graph.bpm = inst_bpm;
        self.graph.block_start_beat = b0;
        let fx = &self.mix.fx_defaults;
        self.graph.echo_beats = fx.echo_beats;
        self.graph.echo_feedback = fx.echo_feedback;
        self.graph.echo_damping = fx.echo_damping;
        self.graph.reverb_size = fx.reverb_size;
        self.graph.reverb_damping = fx.reverb_damping;
        self.graph.shimmer_beats = fx.shimmer_beats;
        self.graph.shimmer_feedback = fx.shimmer_feedback;
        for deck in self.graph.decks.values_mut() {
            deck.params.gate_rate_beats = fx.gate_rate_beats;
            deck.params.gate_duty = fx.gate_duty;
            deck.params.roll_beats = fx.roll_beats;
            deck.params.crush_bits = fx.crush_bits;
            deck.params.crush_downsample = fx.crush_downsample.round().clamp(1.0, 32.0) as usize;
            deck.params.drive_amount = fx.drive_amount;
            deck.params.flanger_rate_hz = fx.flanger_rate_hz;
            deck.params.flanger_feedback = fx.flanger_feedback;
            deck.params.pitch_semitones = 0.0;
            deck.params.phaser_rate_hz = fx.phaser_rate_hz;
            deck.params.phaser_feedback = fx.phaser_feedback;
            deck.params.chorus_rate_hz = fx.chorus_rate_hz;
            deck.params.chorus_depth_ms = fx.chorus_depth_ms;
            deck.params.duck_rate_beats = fx.duck_rate_beats;
            deck.params.duck_release = fx.duck_release;
            deck.params.autopan_rate_beats = fx.autopan_rate_beats;
            deck.params.tremolo_rate_beats = fx.tremolo_rate_beats;
            deck.params.riser_res = fx.riser_res;
            deck.params.lpf_res = fx.lpf_res;
            deck.params.hpf_res = fx.hpf_res;
            deck.params.echo_time_beats = None;
            deck.params.echo_feedback = None;
            deck.params.echo_damping = None;
            deck.params.shimmer_beats = None;
            deck.params.shimmer_feedback = None;
        }

        apply_automations(&self.mix, mid_sample, &mut self.graph);

        for deck in self.graph.decks.values_mut() {
            deck.work_block.clear();
        }

        for p in &self.mix.placements {
            if let Some(solo) = &self.opts.solo_deck {
                if &p.deck != solo {
                    continue;
                }
            }
            if self.opts.muted_decks.iter().any(|m| m == &p.deck) {
                continue;
            }
            let p_end = p.set_start_beat + p.duration_beats;
            let exact_start_sample = self.mix.tempo_map.beat_to_sample(p.set_start_beat, sr).round() as u64;
            let exact_end_sample = self.mix.tempo_map.beat_to_sample(p_end, sr).round() as u64;
            if block_end_sample <= exact_start_sample || self.cursor_sample >= exact_end_sample {
                self.active.remove(&p.id);
                continue;
            }
            let start_offset = exact_start_sample.saturating_sub(self.cursor_sample) as usize;
            let end_offset =
                (exact_end_sample.saturating_sub(self.cursor_sample) as usize).min(self.block_size);
            let valid_frames = end_offset.saturating_sub(start_offset);
            if valid_frames == 0 {
                continue;
            }

            let asset = self
                .mix
                .tracks
                .get(&p.track_id)
                .ok_or_else(|| MixError::DspProcess(format!("missing track '{}'", p.track_id)))?;

            let ratio = match p.sync_mode {
                SyncMode::Beatmatched => asset.beatgrid.bpm / inst_bpm.max(1.0),
                SyncMode::FreeRun => 1.0,
            };
            let pitch_scale = self
                .graph
                .decks
                .get(&p.deck)
                .map(|d| 2.0_f64.powf(d.params.pitch_semitones.clamp(-12.0, 12.0) / 12.0))
                .unwrap_or(1.0);

            if !self.active.contains_key(&p.id) {
                let src = self
                    .decoded_cache
                    .get(&p.track_id)
                    .ok_or_else(|| MixError::DspProcess("missing decoded track".into()))?;
                let mut ap = ActivePlacement::new(
                    p,
                    Arc::clone(src),
                    self.mix.target_lufs,
                    asset.integrated_lufs,
                    self.block_size,
                    ratio,
                )?;
                let elapsed_beats = if exact_start_sample > self.cursor_sample {
                    0.0
                } else {
                    (b0 - p.set_start_beat).max(0.0)
                };
                ap.seek_to_source_beat(
                    p.track_cue_in_beat + elapsed_beats,
                    asset.beatgrid.bpm,
                    asset.beatgrid.first_downbeat_sec,
                    ratio,
                    pitch_scale,
                )?;
                self.active.insert(p.id, ap);
            }

            let ap = self.active.get_mut(&p.id).unwrap();
            ap.pull_block(
                ratio,
                pitch_scale,
                &mut self.scratch_l[..valid_frames],
                &mut self.scratch_r[..valid_frames],
            )?;

            if let Some(deck) = self.graph.decks.get_mut(&p.deck) {
                for i in 0..valid_frames {
                    deck.work_block.left[start_offset + i] += self.scratch_l[i];
                    deck.work_block.right[start_offset + i] += self.scratch_r[i];
                }
            }
        }

        self.graph.process_mix_only();

        if self.opts.click_track {
            let beat_idx = b0.ceil().max(0.0) as i64;
            let beat_sample = self
                .mix
                .tempo_map
                .beat_to_sample(beat_idx as f64, sr)
                .round() as u64;
            if beat_sample >= self.cursor_sample
                && beat_sample < block_end_sample
                && beat_idx != self.prev_click_beat
            {
                self.prev_click_beat = beat_idx;
                let offset = (beat_sample - self.cursor_sample) as usize;
                let is_downbeat = beat_idx.rem_euclid(4) == 0;
                let freq = if is_downbeat { 1400.0 } else { 900.0 };
                let click_len = 360.min(self.block_size.saturating_sub(offset));
                for i in 0..click_len {
                    let env = (-(i as f64) / 90.0).exp();
                    let s = 0.25
                        * env
                        * (2.0 * std::f64::consts::PI * freq * i as f64 / sr as f64).sin();
                    self.graph.master_block.left[offset + i] += s;
                    self.graph.master_block.right[offset + i] += s;
                }
            }
        }

        self.graph.limit_master();

        let take = (self.end_sample - self.cursor_sample).min(self.block_size as u64) as usize;
        self.cursor_sample = block_end_sample;

        Ok(Some((
            &self.graph.master_block.left[..take],
            &self.graph.master_block.right[..take],
            take,
        )))
    }
}

/// Renders a `[start_sec, end_sec]` window (or full mix if `end_sec` is `None`) to `RenderedAudio`.
pub fn render_mix_range(
    mix: &CompiledMix,
    start_sec: f64,
    end_sec: Option<f64>,
    opts: &RenderOptions,
    mut on_progress: Option<&mut dyn FnMut(f64)>,
) -> Result<RenderedAudio, MixError> {
    let decoded_cache = decode_mix_tracks(mix)?;
    let mut engine = MixPlaybackEngine::new(
        mix.clone(),
        decoded_cache,
        start_sec,
        end_sec,
        opts.clone(),
    )?;

    let total_out_samples = engine.total_samples();
    let mut out_l = Vec::with_capacity(total_out_samples);
    let mut out_r = Vec::with_capacity(total_out_samples);

    while let Some((l, r, _take)) = engine.next_block()? {
        out_l.extend_from_slice(l);
        out_r.extend_from_slice(r);
        if let Some(cb) = on_progress.as_deref_mut() {
            let progress = (out_l.len() as f64 / total_out_samples.max(1) as f64).clamp(0.0, 1.0);
            cb(progress);
        }
    }

    Ok(RenderedAudio {
        sample_rate: engine.sample_rate(),
        left: out_l,
        right: out_r,
    })
}

fn apply_automations(mix: &CompiledMix, sample: u64, graph: &mut AudioGraph) {
    for auto in &mix.automations {
        let val = auto.evaluate_at_sample(sample);
        match &auto.target {
            ParamTarget::Crossfader => graph.crossfader = val,
            ParamTarget::DeckGain { deck } => {
                if let Some(ch) = graph.decks.get_mut(deck) {
                    ch.params.gain_db = val;
                }
            }
            ParamTarget::DeckFader { deck } => {
                if let Some(ch) = graph.decks.get_mut(deck) {
                    ch.params.fader = val;
                }
            }
            ParamTarget::DeckEq { deck, band } => {
                if let Some(ch) = graph.decks.get_mut(deck) {
                    match band {
                        EqBand::Low => ch.params.eq_low = val,
                        EqBand::Mid => ch.params.eq_mid = val,
                        EqBand::High => ch.params.eq_high = val,
                    }
                }
            }
            ParamTarget::DeckFilter { deck, param } => {
                if let Some(ch) = graph.decks.get_mut(deck) {
                    match param {
                        FilterParam::CutoffHz => ch.params.filter_cutoff_hz = val,
                        FilterParam::ResonanceQ => ch.params.filter_q = val,
                        FilterParam::Mix => ch.params.filter_mix = val,
                    }
                }
            }
            ParamTarget::DeckFilterMode { deck } => {
                if let Some(ch) = graph.decks.get_mut(deck) {
                    ch.params.filter_mode = match val.round() as u8 {
                        1 => FilterMode::LowPass,
                        2 => FilterMode::HighPass,
                        3 => FilterMode::BandPass,
                        4 => FilterMode::Notch,
                        _ => FilterMode::Bypass,
                    };
                }
            }
            ParamTarget::DeckSend { deck, bus } => {
                if let Some(ch) = graph.decks.get_mut(deck) {
                    if let Some(slot) = ch.sends.get_mut(bus) {
                        *slot = val;
                    } else {
                        ch.sends.insert(bus.clone(), val);
                    }
                }
            }
            ParamTarget::DeckInsertFx { deck, fx_id, param } => {
                if let Some(ch) = graph.decks.get_mut(deck) {
                    match (fx_id.as_str(), param.as_str()) {
                        ("color_filter", _) => ch.params.color_filter = val,
                        ("pan", _) => ch.params.pan = val,
                        ("gate", "rate") => ch.params.gate_rate_beats = val.clamp(0.0625, 4.0),
                        ("gate", "duty") => ch.params.gate_duty = val.clamp(0.1, 0.9),
                        ("gate", _) => ch.params.gate_mix = val,
                        ("crush", "bits") => ch.params.crush_bits = val.clamp(2.0, 24.0),
                        ("crush", "downsample") => {
                            ch.params.crush_downsample = val.round().clamp(1.0, 32.0) as usize
                        }
                        ("crush", _) => ch.params.crush_mix = val,
                        ("drive", "amount") => ch.params.drive_amount = val.clamp(1.0, 10.0),
                        ("drive", _) => ch.params.drive_mix = val,
                        ("flanger", "rate") => ch.params.flanger_rate_hz = val.clamp(0.05, 5.0),
                        ("flanger", "feedback") => {
                            ch.params.flanger_feedback = val.clamp(-0.85, 0.85)
                        }
                        ("flanger", _) => ch.params.flanger_mix = val,
                        ("pitch", _) => ch.params.pitch_semitones = val.clamp(-12.0, 12.0),
                        ("phaser", "rate") => ch.params.phaser_rate_hz = val.clamp(0.05, 5.0),
                        ("phaser", "feedback") => {
                            ch.params.phaser_feedback = val.clamp(-0.85, 0.85)
                        }
                        ("phaser", _) => ch.params.phaser_mix = val,
                        ("chorus", "rate") => ch.params.chorus_rate_hz = val.clamp(0.05, 5.0),
                        ("chorus", "depth") => ch.params.chorus_depth_ms = val.clamp(0.5, 12.0),
                        ("chorus", _) => ch.params.chorus_mix = val,
                        ("duck", "rate") => ch.params.duck_rate_beats = val.clamp(0.25, 4.0),
                        ("duck", "release") => ch.params.duck_release = val.clamp(0.15, 0.95),
                        ("duck", _) => ch.params.duck_mix = val,
                        ("autopan", "rate") => {
                            ch.params.autopan_rate_beats = val.clamp(0.25, 8.0)
                        }
                        ("autopan", _) => ch.params.autopan_mix = val,
                        ("tremolo", "rate") => {
                            ch.params.tremolo_rate_beats = val.clamp(0.125, 4.0)
                        }
                        ("tremolo", _) => ch.params.tremolo_mix = val,
                        ("riser", "res") => ch.params.riser_res = val.clamp(0.5, 8.0),
                        ("riser", _) => ch.params.riser_mix = val,
                        ("lpf", "res") => ch.params.lpf_res = val.clamp(0.5, 8.0),
                        ("lpf", _) => ch.params.lpf_mix = val.clamp(0.0, 1.0),
                        ("hpf", "res") => ch.params.hpf_res = val.clamp(0.5, 8.0),
                        ("hpf", _) => ch.params.hpf_mix = val.clamp(0.0, 1.0),
                        ("shimmer", "beats") => {
                            ch.params.shimmer_beats = Some(val.clamp(0.0625, 4.0))
                        }
                        ("shimmer", "feedback") => {
                            ch.params.shimmer_feedback = Some(val.clamp(0.0, 0.95))
                        }
                        ("roll", "beats") => ch.params.roll_beats = val.clamp(0.0625, 4.0),
                        ("roll", _) => ch.params.roll_active = val >= 0.5,
                        ("echo", "feedback") => ch.params.echo_feedback = Some(val.clamp(0.0, 0.95)),
                        ("echo", "damping") => ch.params.echo_damping = Some(val.clamp(0.0, 0.95)),
                        ("echo", _) => ch.params.echo_time_beats = Some(val.clamp(0.0625, 4.0)),
                        _ => {}
                    }
                }
            }
            ParamTarget::BusParam { bus, param } => match (bus.as_str(), param.as_str()) {
                ("echo", "time" | "beats") => graph.echo_beats = val.clamp(0.0625, 4.0),
                ("echo", "feedback") => graph.echo_feedback = val.clamp(0.0, 0.95),
                ("echo", "damping") => graph.echo_damping = val.clamp(0.0, 0.95),
                ("reverb", "size") => graph.reverb_size = val.clamp(0.1, 0.96),
                ("reverb", "damping") => graph.reverb_damping = val.clamp(0.0, 0.95),
                ("shimmer", "beats" | "time") => graph.shimmer_beats = val.clamp(0.0625, 4.0),
                ("shimmer", "feedback") => graph.shimmer_feedback = val.clamp(0.0, 0.95),
                _ => {}
            },
            ParamTarget::MasterTempoBpm => {}
        }
    }

    // The filter type is a setting that holds, but the filter is an effect: it runs only while
    // a cutoff curve is between its first and last point. Otherwise, once a sweep ended, the
    // held type would go on filtering at the default cutoff.
    for (deck, ch) in graph.decks.iter_mut() {
        if ch.params.filter_mode == FilterMode::Bypass {
            continue;
        }
        let sweeping = mix.automations.iter().any(|a| {
            matches!(&a.target, ParamTarget::DeckFilter { deck: d, param: FilterParam::CutoffHz } if d == deck)
                && a.spans_sample(sample)
        });
        if !sweeping {
            ch.params.filter_mode = FilterMode::Bypass;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_mix_beats_computes_max_end() {
        let mut mix = CompiledMix::default();
        assert_eq!(total_mix_beats(&mix), 0.0);
        mix.placements.push(TrackPlacement {
            id: 1,
            track_id: "t1".into(),
            deck: "A".into(),
            set_start_beat: 0.0,
            track_cue_in_beat: 0.0,
            duration_beats: 32.0,
            target_bpm: None,
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });
        mix.placements.push(TrackPlacement {
            id: 2,
            track_id: "t2".into(),
            deck: "B".into(),
            set_start_beat: 16.0,
            track_cue_in_beat: 0.0,
            duration_beats: 48.0,
            target_bpm: None,
            pitch_mode: PitchMode::VinylWarp,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });
        assert_eq!(total_mix_beats(&mix), 64.0);
    }
    /// Points are contained: after an effect's last point the deck is back to no effect, and
    /// the filter (whose type is a setting) runs only while its cutoff curve is in force.
    #[test]
    fn effects_stop_at_their_last_point_and_the_filter_with_its_cutoff() {
        use mix_types::{AutomationTrack, CurveType, Keyframe, TimelineTime};
        let mut mix = CompiledMix::default(); // 124 BPM, 48 kHz
        let sr = mix.sample_rate;
        let tm = mix.tempo_map.clone();
        let at = |beat: f64| TimelineTime::from_beat(beat, &tm, sr);
        let kf = |beat: f64, value: f64| Keyframe::connected(at(beat), value, CurveType::Linear, None);
        let deck = || "A".to_string();

        let mut mode = AutomationTrack::new(ParamTarget::DeckFilterMode { deck: deck() }, 0.0);
        mode.keyframes = vec![kf(0.0, FilterMode::HighPass as u8 as f64)];
        let mut cutoff = AutomationTrack::new(
            ParamTarget::DeckFilter { deck: deck(), param: FilterParam::CutoffHz },
            1_000.0,
        );
        cutoff.keyframes = vec![kf(4.0, 20.0), kf(8.0, 2_000.0)];
        let mut fader = AutomationTrack::new(ParamTarget::DeckFader { deck: deck() }, 1.0);
        fader.keyframes = vec![kf(4.0, 1.0), kf(8.0, 0.0)];
        mix.automations = vec![mode, cutoff, fader];

        let mut graph = AudioGraph::new(sr, 512, &mix.decks, mix.true_peak_ceiling_db).unwrap();
        let state = |graph: &mut AudioGraph, beat: f64| {
            apply_automations(&mix, at(beat).sample, graph);
            let p = &graph.decks["A"].params;
            // Beat times round to whole samples, so compare the fader to 4 decimals.
            (p.filter_mode, (p.fader * 1e4).round() / 1e4)
        };
        assert_eq!(state(&mut graph, 2.0), (FilterMode::Bypass, 1.0));
        assert_eq!(state(&mut graph, 6.0), (FilterMode::HighPass, 0.5));
        assert_eq!(state(&mut graph, 8.0), (FilterMode::HighPass, 0.0));
        assert_eq!(state(&mut graph, 8.5), (FilterMode::Bypass, 1.0));
    }

    #[test]
    fn solo_mute_click_track_and_live_mix_hot_reload() {
        let sr = 48_000;
        let len = sr as usize * 4;
        let sine: Vec<f64> = (0..len)
            .map(|i| 0.4 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / sr as f64).sin())
            .collect();
        let flac = Arc::new(DecodedFlac {
            info: mix_analysis::FlacInfo {
                sample_rate: sr,
                channels: 2,
                bits_per_sample: 24,
                total_samples: Some(len as u64),
            },
            left: sine.clone(),
            right: sine,
        });
        let mut decoded = HashMap::new();
        decoded.insert("t1".to_string(), flac);

        let mut mix = CompiledMix::default();
        mix.tempo_map = mix_types::TempoMap::constant(120.0);
        mix.tracks.insert(
            "t1".into(),
            mix_types::TrackAsset {
                id: "t1".into(),
                path: std::path::PathBuf::from("mem.flac"),
                duration_samples: len as u64,
                sample_rate: sr,
                integrated_lufs: -14.0,
                beatgrid: mix_types::BeatGrid {
                    bpm: 120.0,
                    first_downbeat_sec: 0.0,
                    time_signature: (4, 4),
                    key: None,
                    custom_beats_sec: None,
                },
            },
        );
        mix.placements.push(TrackPlacement {
            id: 1,
            track_id: "t1".into(),
            deck: "A".into(),
            set_start_beat: 0.0,
            track_cue_in_beat: 0.0,
            duration_beats: 4.0,
            target_bpm: None,
            pitch_mode: PitchMode::VinylWarp,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });

        let peak_of = |eng: &mut MixPlaybackEngine, blocks: usize| -> f64 {
            let mut peak = 0.0_f64;
            for _ in 0..blocks {
                if let Some((l, _r, n)) = eng.next_block().unwrap() {
                    for &s in &l[..n] {
                        peak = peak.max(s.abs());
                    }
                }
            }
            peak
        };

        // 1) Normal unmuted deck A produces audio; muted_decks=["A"] and solo_deck="B" silence it.
        let mut normal = MixPlaybackEngine::new(
            mix.clone(),
            decoded.clone(),
            0.0,
            Some(0.5),
            RenderOptions::default(),
        )
        .unwrap();
        assert!(peak_of(&mut normal, 10) > 0.05, "deck A should produce signal");

        let mut muted = MixPlaybackEngine::new(
            mix.clone(),
            decoded.clone(),
            0.0,
            Some(0.5),
            RenderOptions {
                muted_decks: vec!["A".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(peak_of(&mut muted, 10) < 1e-6, "muted deck A should be silent");

        let mut solo_b = MixPlaybackEngine::new(
            mix.clone(),
            decoded.clone(),
            0.0,
            Some(0.5),
            RenderOptions {
                solo_deck: Some("B".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(peak_of(&mut solo_b, 10) < 1e-6, "soloing deck B should mute deck A");

        // 2) Click track on empty mix still emits periodic metronome pulses.
        let mut click_mix = CompiledMix::default();
        click_mix.tempo_map = mix_types::TempoMap::constant(120.0);
        let mut click_eng = MixPlaybackEngine::new(
            click_mix,
            HashMap::new(),
            0.0,
            Some(0.6),
            RenderOptions {
                click_track: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(peak_of(&mut click_eng, 20) > 0.01, "click track should be audible");

        // 3) Live mix hot-reload picks up updated automation mid-playback.
        let mut muted_mix = mix.clone();
        muted_mix.automations.push(mix_types::AutomationTrack {
            target: ParamTarget::DeckFader { deck: "A".into() },
            default_value: 0.0,
            keyframes: vec![],
        });
        let shared = Arc::new(std::sync::RwLock::new((0_u64, mix.clone())));
        let mut live_eng = MixPlaybackEngine::new(
            mix,
            decoded,
            0.0,
            Some(1.0),
            RenderOptions::default(),
        )
        .unwrap()
        .with_live_mix(0, Arc::clone(&shared));
        assert!(peak_of(&mut live_eng, 10) > 0.05);
        {
            let mut g = shared.write().unwrap();
            g.0 = 1;
            g.1 = muted_mix;
        }
        // Let smoother settle after live reload.
        let _ = peak_of(&mut live_eng, 15);
        assert!(peak_of(&mut live_eng, 10) < 0.01, "live mix reload should mute deck A fader");
    }

    #[test]
    fn beatmatched_decks_and_downbeats_align_to_measures() {
        let sr = 48_000;
        let pulse_track = |bpm: f64, downbeat_sec: f64, beats: usize| -> Arc<DecodedFlac> {
            let total_sec = downbeat_sec + beats as f64 * 60.0 / bpm + 0.5;
            let n = (total_sec * sr as f64).ceil() as usize;
            let mut audio = vec![0.0_f64; n];
            for b in 0..beats {
                let s = ((downbeat_sec + b as f64 * 60.0 / bpm) * sr as f64).round() as usize;
                for k in 0..2400 {
                    if s + k < n {
                        audio[s + k] += 0.6 * (-(k as f64) / 400.0).exp() * (2.0 * std::f64::consts::PI * 500.0 * k as f64 / sr as f64).sin();
                    }
                }
            }
            Arc::new(DecodedFlac {
                info: mix_analysis::FlacInfo {
                    sample_rate: sr,
                    channels: 2,
                    bits_per_sample: 24,
                    total_samples: Some(n as u64),
                },
                left: audio.clone(),
                right: audio,
            })
        };

        // Deck A: 120 BPM with pre-downbeat intro, placed at beat 0 in KeyLock
        // Deck B: 132 BPM with different pre-downbeat, placed mid-block at beat 8.125 (or 8.0) in KeyLock
        let mut decoded = HashMap::new();
        decoded.insert("t1".into(), pulse_track(120.0, 0.35, 32));
        decoded.insert("t2".into(), pulse_track(132.0, 0.20, 24));

        let mut mix = CompiledMix::default();
        mix.tempo_map = mix_types::TempoMap::constant(128.0);
        for (id, bpm, db) in [("t1", 120.0, 0.35), ("t2", 132.0, 0.20)] {
            let n = decoded[id].left.len() as u64;
            mix.tracks.insert(
                id.into(),
                mix_types::TrackAsset {
                    id: id.into(),
                    path: std::path::PathBuf::from(format!("{id}.flac")),
                    duration_samples: n,
                    sample_rate: sr,
                    integrated_lufs: -14.0,
                    beatgrid: mix_types::BeatGrid {
                        bpm,
                        first_downbeat_sec: db,
                        time_signature: (4, 4),
                        key: None,
                        custom_beats_sec: None,
                    },
                },
            );
        }
        mix.placements.push(TrackPlacement {
            id: 1,
            track_id: "t1".into(),
            deck: "A".into(),
            set_start_beat: 0.0,
            track_cue_in_beat: 0.0,
            duration_beats: 16.0,
            target_bpm: None,
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });
        mix.placements.push(TrackPlacement {
            id: 2,
            track_id: "t2".into(),
            deck: "B".into(),
            set_start_beat: 8.125, // intentionally mid-block!
            track_cue_in_beat: 0.0,
            duration_beats: 8.0,
            target_bpm: None,
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });

        let render_deck = |solo: &str| -> Vec<f64> {
            let mut eng = MixPlaybackEngine::new(
                mix.clone(),
                decoded.clone(),
                0.0,
                Some(8.0),
                RenderOptions {
                    solo_deck: Some(solo.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            let mut out = Vec::new();
            while let Some((l, _, n)) = eng.next_block().unwrap() {
                out.extend_from_slice(&l[..n]);
            }
            out
        };

        let out_a = render_deck("A");
        let out_b = render_deck("B");
        let limiter_lookahead = (sr as f64 * 0.005).round() as usize; // 240 samples on master bus

        // Compare true beat onset (first sample > 0.05 inside +/- 30ms window around expected beat)
        let find_onset_near = |buf: &[f64], expected: usize| -> usize {
            let lo = expected.saturating_sub(sr as usize / 33);
            let hi = (expected + sr as usize / 33).min(buf.len());
            (lo..hi)
                .find(|&i| buf[i].abs() > 0.05)
                .unwrap_or_else(|| panic!("no beat onset near sample {expected}"))
        };

        // Measure 1..4 on Deck A (120 BPM stretched to 128 BPM) must align within < 1 ms of beat_to_sample + limiter
        for beat in [0.0, 4.0, 8.0, 12.0] {
            let exp = mix.tempo_map.beat_to_sample(beat, sr).round() as usize + limiter_lookahead;
            let got = find_onset_near(&out_a, exp);
            let err = (got as isize - exp as isize).abs();
            assert!(err < 48, "Deck A beat {beat} misaligned: expected {exp}, got {got} (err={err})");
        }

        // Deck B starting mid-block at 8.125 (132 BPM stretched to 128 BPM) must align to < 1 ms
        for b_off in [0.0, 4.0] {
            let exp = mix.tempo_map.beat_to_sample(8.125 + b_off, sr).round() as usize + limiter_lookahead;
            let got = find_onset_near(&out_b, exp);
            let err = (got as isize - exp as isize).abs();
            assert!(err < 48, "Deck B beat {} misaligned: expected {exp}, got {got} (err={err})", 8.125 + b_off);
        }
    }

    #[test]
    fn tempo_ramp_and_live_bpm_updates_preserve_deck_alignment() {
        let sr = 44_100;
        let pulse_track = |bpm: f64, downbeat_sec: f64, beats: usize| -> Arc<DecodedFlac> {
            let total_sec = downbeat_sec + beats as f64 * 60.0 / bpm + 0.5;
            let n = (total_sec * sr as f64).ceil() as usize;
            let mut audio = vec![0.0_f64; n];
            for b in 0..beats {
                let s = ((downbeat_sec + b as f64 * 60.0 / bpm) * sr as f64).round() as usize;
                for k in 0..1200 {
                    if s + k < n {
                        audio[s + k] += 0.6
                            * (-(k as f64) / 250.0).exp()
                            * (2.0 * std::f64::consts::PI * 500.0 * k as f64 / sr as f64).sin();
                    }
                }
            }
            Arc::new(DecodedFlac {
                info: mix_analysis::FlacInfo {
                    sample_rate: sr,
                    channels: 2,
                    bits_per_sample: 24,
                    total_samples: Some(n as u64),
                },
                left: audio.clone(),
                right: audio,
            })
        };

        let mut decoded = HashMap::new();
        decoded.insert("t1".into(), pulse_track(132.0, 0.25, 96));
        decoded.insert("t2".into(), pulse_track(136.0, 0.50, 96));

        let mut mix = CompiledMix::default();
        mix.sample_rate = sr;
        mix.tempo_map = mix_types::TempoMap::from_segments(vec![
            mix_types::TempoSegment {
                start_beat: 0.0,
                end_beat: Some(16.0),
                start_bpm: 140.0,
                end_bpm: 140.0,
                curve: mix_types::TempoCurveKind::Linear,
            },
            mix_types::TempoSegment {
                start_beat: 16.0,
                end_beat: Some(32.0),
                start_bpm: 140.0,
                end_bpm: 130.0,
                curve: mix_types::TempoCurveKind::SCurve,
            },
            mix_types::TempoSegment {
                start_beat: 32.0,
                end_beat: None,
                start_bpm: 130.0,
                end_bpm: 130.0,
                curve: mix_types::TempoCurveKind::Linear,
            },
        ])
        .unwrap();

        for (id, bpm, db) in [("t1", 132.0, 0.25), ("t2", 136.0, 0.50)] {
            mix.tracks.insert(
                id.into(),
                mix_types::TrackAsset {
                    id: id.into(),
                    path: std::path::PathBuf::from(format!("{id}.flac")),
                    duration_samples: decoded[id].left.len() as u64,
                    sample_rate: sr,
                    integrated_lufs: -14.0,
                    beatgrid: mix_types::BeatGrid {
                        bpm,
                        first_downbeat_sec: db,
                        time_signature: (4, 4),
                        key: None,
                        custom_beats_sec: None,
                    },
                },
            );
        }
        mix.placements.push(TrackPlacement {
            id: 1,
            track_id: "t1".into(),
            deck: "A".into(),
            set_start_beat: 0.0,
            track_cue_in_beat: 0.0,
            duration_beats: 64.0,
            target_bpm: Some(140.0),
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });
        mix.placements.push(TrackPlacement {
            id: 2,
            track_id: "t2".into(),
            deck: "B".into(),
            set_start_beat: 16.0,
            track_cue_in_beat: 0.0,
            duration_beats: 48.0,
            target_bpm: Some(130.0),
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });

        let render_deck = |solo: &str| -> Vec<f64> {
            let mut eng = MixPlaybackEngine::new(
                mix.clone(),
                decoded.clone(),
                0.0,
                None,
                RenderOptions {
                    solo_deck: Some(solo.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            let mut out = Vec::new();
            while let Some((l, _, n)) = eng.next_block().unwrap() {
                out.extend_from_slice(&l[..n]);
            }
            out
        };

        let out_a = render_deck("A");
        let out_b = render_deck("B");
        let limiter_lookahead = (sr as f64 * 0.005).round() as usize;
        let find_onset_near = |buf: &[f64], expected: usize| -> usize {
            let lo = expected.saturating_sub(sr as usize / 20);
            let hi = (expected + sr as usize / 20).min(buf.len());
            (lo..hi)
                .find(|&i| buf[i].abs() > 0.05)
                .unwrap_or_else(|| panic!("no beat onset near sample {expected}"))
        };

        for beat in [0, 16, 24, 32, 48, 60] {
            let exp = mix.tempo_map.beat_to_sample(beat as f64, sr).round() as usize + limiter_lookahead;
            let got_a = find_onset_near(&out_a, exp);
            assert!(
                (got_a as isize - exp as isize).abs() < 260,
                "Deck A beat {beat} drifted: expected {exp}, got {got_a}"
            );
            if beat >= 16 {
                let got_b = find_onset_near(&out_b, exp);
                assert!(
                    (got_b as isize - got_a as isize).abs() < 88,
                    "Decks drifted apart at beat {beat}: A={got_a}, B={got_b}"
                );
            }
        }

        // Live hot-reload invalidates active placements when tempo_map or track BPM changes,
        // keeping already-playing decks synced to the updated timeline.
        let live = Arc::new(std::sync::RwLock::new((1_u64, mix.clone())));
        let mut live_eng = MixPlaybackEngine::new(
            mix.clone(),
            decoded,
            0.0,
            None,
            RenderOptions::default(),
        )
        .unwrap()
        .with_live_mix(1, Arc::clone(&live));
        let _ = live_eng.next_block().unwrap();
        assert!(live_eng.active.contains_key(&1));

        let mut updated = mix.clone();
        updated.tempo_map = mix_types::TempoMap::constant(120.0);
        *live.write().unwrap() = (2, updated);
        let _ = live_eng.next_block().unwrap();
        assert_eq!(live_eng.mix_rev, 2);
        // After tempo_map swap, active entry 1 was re-created & re-seeked cleanly.
        assert!(live_eng.active.contains_key(&1));
    }

    #[test]
    fn dedicated_lpf_and_hpf_ramps_filter_rendered_mix_strongly() {
        let sr = 48_000_u32;
        let len = sr as usize * 6; // 12 beats at 120 BPM
        let mut bass_audio = Vec::with_capacity(len);
        let mut treble_audio = Vec::with_capacity(len);
        for i in 0..len {
            let t = i as f64 / sr as f64;
            bass_audio.push(0.45 * (2.0 * std::f64::consts::PI * 70.0 * t).sin());
            treble_audio.push(0.45 * (2.0 * std::f64::consts::PI * 5_000.0 * t).sin());
        }
        let mk_decoded = |buf: Vec<f64>| {
            Arc::new(DecodedFlac {
                info: mix_analysis::FlacInfo {
                    sample_rate: sr,
                    channels: 2,
                    bits_per_sample: 24,
                    total_samples: Some(len as u64),
                },
                left: buf.clone(),
                right: buf,
            })
        };
        let mut decoded = HashMap::new();
        decoded.insert("bass".into(), mk_decoded(bass_audio));
        decoded.insert("treble".into(), mk_decoded(treble_audio));

        let mut mix = CompiledMix::default();
        mix.sample_rate = sr;
        mix.tempo_map = mix_types::TempoMap::constant(120.0);
        for id in ["bass", "treble"] {
            mix.tracks.insert(
                id.into(),
                mix_types::TrackAsset {
                    id: id.into(),
                    path: std::path::PathBuf::from(format!("{id}.flac")),
                    duration_samples: len as u64,
                    sample_rate: sr,
                    integrated_lufs: -14.0,
                    beatgrid: mix_types::BeatGrid {
                        bpm: 120.0,
                        first_downbeat_sec: 0.0,
                        time_signature: (4, 4),
                        key: None,
                        custom_beats_sec: None,
                    },
                },
            );
        }
        mix.placements.push(TrackPlacement {
            id: 1,
            track_id: "treble".into(),
            deck: "A".into(),
            set_start_beat: 0.0,
            track_cue_in_beat: 0.0,
            duration_beats: 12.0,
            target_bpm: None,
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });
        mix.placements.push(TrackPlacement {
            id: 2,
            track_id: "bass".into(),
            deck: "B".into(),
            set_start_beat: 0.0,
            track_cue_in_beat: 0.0,
            duration_beats: 12.0,
            target_bpm: None,
            pitch_mode: PitchMode::KeyLock,
            sync_mode: SyncMode::Beatmatched,
            gain_trim_db: 0.0,
            origin: None,
        });

        let tm = mix.tempo_map.clone();
        let mut lpf_track = mix_types::AutomationTrack::new(
            ParamTarget::DeckInsertFx {
                deck: "A".into(),
                fx_id: "lpf".into(),
                param: "mix".into(),
            },
            0.0,
        );
        lpf_track.keyframes = vec![
            mix_types::Keyframe::connected(mix_types::TimelineTime::from_beat(0.0, &tm, sr), 0.0, mix_types::CurveType::Linear, None),
            mix_types::Keyframe::connected(mix_types::TimelineTime::from_beat(4.0, &tm, sr), 0.85, mix_types::CurveType::Linear, None),
            mix_types::Keyframe::connected(mix_types::TimelineTime::from_beat(6.0, &tm, sr), 0.85, mix_types::CurveType::Linear, None),
        ];
        let mut hpf_track = mix_types::AutomationTrack::new(
            ParamTarget::DeckInsertFx {
                deck: "B".into(),
                fx_id: "hpf".into(),
                param: "mix".into(),
            },
            0.0,
        );
        hpf_track.keyframes = vec![
            mix_types::Keyframe::connected(mix_types::TimelineTime::from_beat(0.0, &tm, sr), 0.0, mix_types::CurveType::Linear, None),
            mix_types::Keyframe::connected(mix_types::TimelineTime::from_beat(4.0, &tm, sr), 0.85, mix_types::CurveType::Linear, None),
            mix_types::Keyframe::connected(mix_types::TimelineTime::from_beat(6.0, &tm, sr), 0.85, mix_types::CurveType::Linear, None),
        ];
        mix.automations.push(lpf_track);
        mix.automations.push(hpf_track);

        let render_solo = |deck: &str| {
            let mut eng = MixPlaybackEngine::new(
                mix.clone(),
                decoded.clone(),
                0.0,
                None,
                RenderOptions {
                    solo_deck: Some(deck.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            let mut out = Vec::new();
            while let Some((l, _, n)) = eng.next_block().unwrap() {
                out.extend_from_slice(&l[..n]);
            }
            out
        };

        let out_a = render_solo("A");
        let out_b = render_solo("B");
        let rms = |s: &[f64]| (s.iter().map(|x| x * x).sum::<f64>() / s.len() as f64).sqrt();

        // Near beat 0 (open) vs beat 5 (85% LPF): 5 kHz treble drops by > 30 dB
        let dry_treble = rms(&out_a[1000..8000]);
        let wet_treble = rms(&out_a[sr as usize * 2..sr as usize * 2 + 12000]);
        assert!(wet_treble < dry_treble * 0.02, "expected 24 dB/oct LPF kill on 5 kHz: dry={dry_treble}, wet={wet_treble}");

        // Near beat 0 (open) vs beat 5 (85% HPF): 70 Hz bass drops by > 30 dB
        let dry_bass = rms(&out_b[1000..8000]);
        let wet_bass = rms(&out_b[sr as usize * 2..sr as usize * 2 + 12000]);
        assert!(wet_bass < dry_bass * 0.02, "expected 24 dB/oct HPF kill on 70 Hz: dry={dry_bass}, wet={wet_bass}");
    }
}
