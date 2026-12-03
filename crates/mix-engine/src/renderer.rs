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
    src_cursor: f64,
    stretcher: DeckStretcher,
    lufs_gain: f64,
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
            src_cursor: 0.0,
            stretcher,
            lufs_gain: db_to_lin(gain_db),
        })
    }

    fn seek_to_source_beat(&mut self, source_beat: f64, native_bpm: f64, first_downbeat_sec: f64) {
        let sec = first_downbeat_sec + (source_beat * 60.0 / native_bpm.max(1.0));
        let sample = (sec * self.source.info.sample_rate as f64).max(0.0);
        self.src_cursor = sample;
    }

    fn pull_block(
        &mut self,
        ratio: f64,
        out_l: &mut [f64],
        out_r: &mut [f64],
    ) -> Result<(), MixError> {
        let frames = out_l.len();
        match &mut self.stretcher {
            DeckStretcher::KeyLock(rb) => {
                rb.set_time_ratio(ratio);
                let mut produced = 0;
                let mut tmp_l = vec![0.0_f64; 512];
                let mut tmp_r = vec![0.0_f64; 512];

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
                    read_source_slice(
                        &self.source,
                        &mut self.src_cursor,
                        &mut tmp_l[..req],
                        &mut tmp_r[..req],
                    );
                    rb.process(&tmp_l[..req], &tmp_r[..req], false);
                }
            }
            DeckStretcher::Vinyl(resampler) => {
                resampler.set_resample_ratio(ratio)?;
                let need = resampler.input_frames_next();
                let mut in_l = vec![0.0_f64; need];
                let mut in_r = vec![0.0_f64; need];
                read_source_slice(&self.source, &mut self.src_cursor, &mut in_l, &mut in_r);
                resampler.process_block(&in_l, &in_r, out_l, out_r)?;
            }
        }

        for (l, r) in out_l.iter_mut().zip(out_r.iter_mut()) {
            *l *= self.lufs_gain;
            *r *= self.lufs_gain;
        }
        Ok(())
    }
}

fn read_source_slice(
    src: &DecodedFlac,
    cursor: &mut f64,
    out_l: &mut [f64],
    out_r: &mut [f64],
) {
    let start = *cursor as usize;
    let total = src.left.len();
    for i in 0..out_l.len() {
        let idx = start + i;
        if idx < total {
            out_l[i] = src.left[idx];
            out_r[i] = src.right[idx];
        } else {
            out_l[i] = 0.0;
            out_r[i] = 0.0;
        }
    }
    *cursor += out_l.len() as f64;
}

/// Computes the total duration in beats of a `CompiledMix`.
pub fn total_mix_beats(mix: &CompiledMix) -> f64 {
    mix.placements
        .iter()
        .map(|p| p.set_start_beat + p.duration_beats)
        .fold(0.0_f64, f64::max)
}

/// Decodes and sample-rate converts all tracks in `mix` into `mix.sample_rate`.
pub fn decode_mix_tracks(mix: &CompiledMix) -> Result<HashMap<String, Arc<DecodedFlac>>, MixError> {
    let sr = mix.sample_rate;
    let mut cache = HashMap::new();
    for (id, asset) in &mix.tracks {
        let mut decoded = decode_flac_stereo(&asset.path)?;
        if decoded.info.sample_rate != sr {
            let (rl, rr) =
                resample_stereo(decoded.info.sample_rate, sr, &decoded.left, &decoded.right)?;
            decoded.left = rl;
            decoded.right = rr;
            decoded.info.sample_rate = sr;
            decoded.info.total_samples = Some(decoded.left.len() as u64);
        }
        cache.insert(id.clone(), Arc::new(decoded));
    }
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
                    self.mix = guard.1.clone();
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
        let b1 = self.mix.tempo_map.sample_to_beat(block_end_sample as f64, sr);
        let mid_sample = self.cursor_sample + (self.block_size as u64 / 2);
        let mid_beat = self.mix.tempo_map.sample_to_beat(mid_sample as f64, sr);
        let inst_bpm = self.mix.tempo_map.bpm_at_beat(mid_beat);
        self.graph.bpm = inst_bpm;
        let fx = &self.mix.fx_defaults;
        self.graph.echo_beats = fx.echo_beats;
        self.graph.echo_feedback = fx.echo_feedback;
        self.graph.echo_damping = fx.echo_damping;
        self.graph.reverb_size = fx.reverb_size;
        self.graph.reverb_damping = fx.reverb_damping;
        for deck in self.graph.decks.values_mut() {
            deck.params.gate_rate_beats = fx.gate_rate_beats;
            deck.params.gate_duty = fx.gate_duty;
            deck.params.roll_beats = fx.roll_beats;
            deck.params.crush_bits = fx.crush_bits;
            deck.params.crush_downsample = fx.crush_downsample.round().clamp(1.0, 32.0) as usize;
            deck.params.drive_amount = fx.drive_amount;
            deck.params.flanger_rate_hz = fx.flanger_rate_hz;
            deck.params.flanger_feedback = fx.flanger_feedback;
            deck.params.echo_time_beats = None;
            deck.params.echo_feedback = None;
            deck.params.echo_damping = None;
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
            if b1 < p.set_start_beat || b0 >= p_end {
                self.active.remove(&p.id);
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
                let elapsed_beats = (b0 - p.set_start_beat).max(0.0);
                ap.seek_to_source_beat(
                    p.track_cue_in_beat + elapsed_beats,
                    asset.beatgrid.bpm,
                    asset.beatgrid.first_downbeat_sec,
                );
                self.active.insert(p.id, ap);
            }

            let ap = self.active.get_mut(&p.id).unwrap();
            ap.pull_block(ratio, &mut self.scratch_l, &mut self.scratch_r)?;

            if let Some(deck) = self.graph.decks.get_mut(&p.deck) {
                for i in 0..self.block_size {
                    deck.work_block.left[i] += self.scratch_l[i];
                    deck.work_block.right[i] += self.scratch_r[i];
                }
            }
        }

        self.graph.process_block();

        if self.opts.click_track {
            let beat_idx = b0.floor() as i64;
            if beat_idx != self.prev_click_beat && b0 >= 0.0 {
                self.prev_click_beat = beat_idx;
                let is_downbeat = beat_idx.rem_euclid(4) == 0;
                let freq = if is_downbeat { 1400.0 } else { 900.0 };
                let click_len = 360.min(self.block_size);
                for i in 0..click_len {
                    let env = (-(i as f64) / 90.0).exp();
                    let s = 0.25
                        * env
                        * (2.0 * std::f64::consts::PI * freq * i as f64 / sr as f64).sin();
                    self.graph.master_block.left[i] += s;
                    self.graph.master_block.right[i] += s;
                }
            }
        }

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
                    ch.sends.insert(bus.clone(), val);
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
        let kf = |beat: f64, value: f64| Keyframe { time: at(beat), value, curve: CurveType::Linear, origin: None };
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
}
