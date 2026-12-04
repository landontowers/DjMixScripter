//! Script edits that keep effects attached to their songs.
//!
//! A song's effects live in its `play` block and are timed on the song's own beat grid, so
//! moving the song, or changing its deck, only rewrites the `play` header. The edits here also
//! keep a song's effects through trims, splits and loops, delete whole statements cleanly, and
//! adopt old-style deck effects (`set deck[A].eq.low = ...` at mix times) into the song they
//! sit on.
//!
//! Each operation parses the script once, collects byte-range edits against that text and
//! applies them together, so node ids and spans never go stale mid-operation.

use std::collections::{HashMap, HashSet};

use mix_types::{CompiledMix, ParamTarget, TrackPlacement};

use crate::ast::*;
use crate::error::DslError;
use crate::lexer::Span;
use crate::parser::parse_script;

/// Keyframes this close to a song's edges still count as inside it.
const EDGE_EPS_BEATS: f64 = 0.01;

/// Formats a beat position for the script: `150b`, `150.5b` (clamped at `>= 0`).
pub fn fmt_beats(beat: f64) -> String {
    fmt_signed_beats(beat.max(0.0))
}

/// Formats a signed beat position (e.g. `-1.5b` for pre-downbeat `cue_in` or intro effects).
pub fn fmt_signed_beats(beat: f64) -> String {
    let clean = if beat.abs() < 0.00005 { 0.0 } else { beat };
    let s = format!("{clean:.4}");
    let s = if s.contains('.') {
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" { "0" } else { trimmed }
    } else {
        s.as_str()
    };
    format!("{s}b")
}

/// Deletes timeline statements by id (at any depth, including song effects and template
/// calls). An `at` block left empty is deleted too; a statement alone on its line takes the
/// line with it.
pub fn delete_statements(src: &str, ids: &[NodeId]) -> Result<String, DslError> {
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let edits = deletion_edits(src, &index, ids)?;
    apply_edits(src, edits)
}

/// Adds one effect keyframe at mix beat `beat` on `deck` for `path` (`eq.low`, `send.echo`,
/// or `tempo`). Mix-wide `tempo` goes at the timeline level; song effects require a song
/// on `deck` covering `beat` and are written into that song's block on its own beat grid.
pub fn add_effect_keyframe(
    src: &str,
    mix: &CompiledMix,
    deck: &str,
    beat: f64,
    path: &str,
    value: &str,
) -> Result<String, DslError> {
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let edit = if path == "tempo" {
        timeline_insert_edit(src, &ast, &[format!("set tempo = {value} at {}", fmt_beats(beat))])
    } else if let Some((placement, play)) = owner_song(mix, &index, deck, beat) {
        let clamped_beat =
            beat.clamp(placement.set_start_beat, placement.set_start_beat + placement.duration_beats);
        let song_beat = clamped_beat - zero_beat(placement);
        song_insert_edit(
            src,
            play,
            &[format!("set {path} = {value} at {}", fmt_signed_beats(song_beat))],
        )
    } else {
        return Err(DslError::Patch(format!(
            "cannot place effect `{path}` on deck {deck} at beat {}: no song on deck there",
            fmt_beats(beat)
        )));
    };
    apply_edits(src, vec![edit])
}

/// Target position for one song in a synchronized multi-song move.
#[derive(Debug, Clone, PartialEq)]
pub struct SongMove {
    pub placement_id: u64,
    pub new_deck: String,
    pub new_start: f64,
}

/// Moves one or more songs atomically to new decks/mix beats while keeping each song's own
/// effects and adopting any wholly-contained deck effects cleanly into each song's block.
pub fn move_songs(src: &str, mix: &CompiledMix, moves: &[SongMove]) -> Result<String, DslError> {
    if moves.is_empty() {
        return Ok(src.to_string());
    }
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);

    let mut seen_placements = HashSet::new();
    let mut seen_adopted = HashSet::new();
    let mut all_adopted = Vec::new();
    let mut edits = Vec::new();

    for m in moves {
        if !seen_placements.insert(m.placement_id) {
            return Err(DslError::Patch(format!(
                "duplicate placement id {} in batch move",
                m.placement_id
            )));
        }
        let placement = find_placement(mix, m.placement_id)?;
        let (play_stmt, play) = index.play_for(placement)?;

        let (adopted, texts) = adoptable_deck_effects(src, &index, mix, placement);
        let mut kept_texts = Vec::new();
        for (node_id, text) in adopted.into_iter().zip(texts) {
            if seen_adopted.insert(node_id) {
                all_adopted.push(node_id);
                kept_texts.push(text);
            }
        }
        if !kept_texts.is_empty() {
            edits.push(song_insert_edit(src, play_stmt, &kept_texts));
        }
        edits.push(Edit::replace(play.deck_span, &m.new_deck));
        edits.push(Edit::replace(play.at.span, &fmt_beats(m.new_start.max(0.0))));
    }

    edits.extend(deletion_edits(src, &index, &all_adopted)?);
    apply_edits(src, edits)
}

/// Moves a song to `new_deck` at mix beat `new_start`. Its own effects come along because
/// they are part of its `play` block. Old-style deck effects that lie wholly within the song
/// on its deck are first adopted into the block so they come along too.
pub fn move_song(
    src: &str,
    mix: &CompiledMix,
    placement_id: u64,
    new_deck: &str,
    new_start: f64,
) -> Result<String, DslError> {
    move_songs(
        src,
        mix,
        &[SongMove {
            placement_id,
            new_deck: new_deck.to_string(),
            new_start,
        }],
    )
}

/// Sets a song's start and cue point and length. Effects stay on the song's grid, so a trim
/// that moves start and cue together leaves every effect where it was.
pub fn set_song_bounds(
    src: &str,
    play_id: NodeId,
    start: f64,
    cue_in: f64,
    duration: f64,
) -> Result<String, DslError> {
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let (play_stmt, play) = index.play(play_id)?;
    let mut edits = vec![Edit::replace(play.at.span, &fmt_beats(start))];
    edits.extend(prop_edits(
        src,
        play_stmt,
        &[("cue_in", fmt_signed_beats(cue_in)), ("duration", fmt_beats(duration.max(0.0625)))],
    ));
    apply_edits(src, edits)
}

/// Sets `key = value` properties on a song, keeping its other properties and its effects.
pub fn set_song_props(src: &str, play_id: NodeId, props: &[(&str, String)]) -> Result<String, DslError> {
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let (play_stmt, _) = index.play(play_id)?;
    apply_edits(src, prop_edits(src, play_stmt, props))
}

/// Sets or clears a per-song `target_bpm` override (`None` removes the override so the song
/// inherits Master `initial_bpm`).
pub fn set_song_target_bpm(
    src: &str,
    play_id: NodeId,
    target_bpm: Option<f64>,
) -> Result<String, DslError> {
    if let Some(bpm) = target_bpm {
        let clamped = bpm.clamp(40.0, 240.0);
        return set_song_props(src, play_id, &[("target_bpm", format!("{clamped:.2}"))]);
    }
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let (_, play) = index.play(play_id)?;
    let edits = play
        .props
        .iter()
        .filter(|a| a.key == "target_bpm")
        .map(|a| {
            let (start, end) = removal_range(src, a.span);
            Edit {
                start,
                end,
                text: String::new(),
            }
        })
        .collect();
    apply_edits(src, edits)
}

/// One piece of a song being cut up (split or loop). The first part is the original `play`
/// statement; later parts become new `play` statements right after it.
#[derive(Debug, Clone, PartialEq)]
pub struct SongPart {
    pub start: f64,
    pub cue_in: f64,
    pub duration: f64,
    /// The song's effect statements (direct children of its block) that this part takes.
    /// Effects no part lists stay with the first part.
    pub effects: Vec<NodeId>,
}

/// Cuts a song into `parts`, moving each effect into the part listed for it. Every part keeps
/// the song's grid, so effects play where they did unless a part itself is moved later.
pub fn split_song(src: &str, play_id: NodeId, parts: &[SongPart]) -> Result<String, DslError> {
    let (first, rest) = parts
        .split_first()
        .ok_or_else(|| DslError::Patch("split needs at least one part".into()))?;
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let (play_stmt, play) = index.play(play_id)?;

    let mut edits = vec![Edit::replace(play.at.span, &fmt_beats(first.start))];
    edits.extend(prop_edits(
        src,
        play_stmt,
        &[
            ("cue_in", fmt_signed_beats(first.cue_in)),
            ("duration", fmt_beats(first.duration.max(0.0625))),
        ],
    ));

    let moved: Vec<NodeId> = rest.iter().flat_map(|p| p.effects.iter().copied()).collect();
    for id in &moved {
        if index.parent.get(id) != Some(&Some(play_id)) {
            return Err(DslError::Patch(format!("statement {id} is not an effect of this song")));
        }
    }
    edits.extend(deletion_edits(src, &index, &moved)?);

    let indent = line_indent(src, play_stmt.span.start);
    let child = child_indent(src, play_stmt);
    let kept_props: Vec<String> = play
        .props
        .iter()
        .filter(|a| a.key != "cue_in" && a.key != "duration")
        .map(|a| src[a.span.start..a.span.end].to_string())
        .collect();
    let mut new_plays = String::new();
    for part in rest {
        new_plays.push_str(&format!(
            "\n{indent}play {} on deck {} at {} {{\n{child}cue_in = {}\n{child}duration = {}\n",
            play.track_id,
            play.deck,
            fmt_beats(part.start),
            fmt_signed_beats(part.cue_in),
            fmt_beats(part.duration.max(0.0625)),
        ));
        for prop in &kept_props {
            new_plays.push_str(&format!("{child}{prop}\n"));
        }
        for id in &part.effects {
            let span = index.stmts[id].span;
            new_plays.push_str(&format!("{child}{}\n", &src[span.start..span.end]));
        }
        new_plays.push_str(&format!("{indent}}}"));
    }
    edits.push(Edit::insert(play_stmt.span.end, new_plays));
    apply_edits(src, edits)
}

/// The mix beat at which each of a song's effect statements starts (its earliest keyframe),
/// keyed by the statement's id. Statements with no keyframes are left out.
pub fn song_effect_starts(
    src: &str,
    mix: &CompiledMix,
    placement_id: u64,
) -> Result<HashMap<NodeId, f64>, DslError> {
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let placement = find_placement(mix, placement_id)?;
    let (play_stmt, _) = index.play_for(placement)?;
    let mut starts: HashMap<NodeId, f64> = HashMap::new();
    for track in &mix.automations {
        for kf in &track.keyframes {
            let Some(o) = &kf.origin else { continue };
            if o.song != Some(placement_id) {
                continue;
            }
            // Credit the keyframe to the block's direct child that holds it.
            let mut id = o.stmt_id;
            while let Some(Some(parent)) = index.parent.get(&id) {
                if *parent == play_stmt.id {
                    let e = starts.entry(id).or_insert(f64::INFINITY);
                    *e = e.min(kf.time.beat);
                    break;
                }
                id = *parent;
            }
        }
    }
    Ok(starts)
}

// ---------------------------------------------------------------------------------------------

/// Every timeline statement outside templates, with its enclosing `at` block or `play`.
struct StmtIndex<'a> {
    stmts: HashMap<NodeId, &'a Spanned<TimelineStmt>>,
    parent: HashMap<NodeId, Option<NodeId>>,
}

impl<'a> StmtIndex<'a> {
    fn new(ast: &'a MixScript) -> Self {
        let mut index = Self {
            stmts: HashMap::new(),
            parent: HashMap::new(),
        };
        for item in &ast.items {
            if let TopItem::Timeline(stmts) = &item.node {
                index.add(stmts, None);
            }
        }
        index
    }

    fn add(&mut self, stmts: &'a [Spanned<TimelineStmt>], parent: Option<NodeId>) {
        for stmt in stmts {
            self.stmts.insert(stmt.id, stmt);
            self.parent.insert(stmt.id, parent);
            match &stmt.node {
                TimelineStmt::At(block) => self.add(&block.body, Some(stmt.id)),
                TimelineStmt::Play(play) => self.add(&play.effects, Some(stmt.id)),
                _ => {}
            }
        }
    }

    fn play(&self, id: NodeId) -> Result<(&'a Spanned<TimelineStmt>, &'a PlayStmt), DslError> {
        match self.stmts.get(&id) {
            Some(stmt) => match &stmt.node {
                TimelineStmt::Play(play) => Ok((*stmt, play)),
                _ => Err(DslError::Patch(format!("statement {id} is not a `play`"))),
            },
            None => Err(DslError::Patch(format!(
                "song statement {id} not found (songs played from templates must be unrolled first)"
            ))),
        }
    }

    fn play_for(
        &self,
        placement: &TrackPlacement,
    ) -> Result<(&'a Spanned<TimelineStmt>, &'a PlayStmt), DslError> {
        match &placement.origin {
            Some(o) if o.template_call_id.is_none() => self.play(o.stmt_id),
            _ => Err(DslError::Patch(
                "this song is played from a template: unroll the template first".into(),
            )),
        }
    }

    /// Whether the statement sits inside a song's block.
    fn in_song(&self, mut id: NodeId) -> bool {
        while let Some(Some(parent)) = self.parent.get(&id) {
            if matches!(self.stmts[parent].node, TimelineStmt::Play(_)) {
                return true;
            }
            id = *parent;
        }
        false
    }
}

#[derive(Debug)]
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

impl Edit {
    fn replace(span: Span, text: &str) -> Self {
        Self {
            start: span.start,
            end: span.end,
            text: text.to_string(),
        }
    }

    fn insert(at: usize, text: String) -> Self {
        Self {
            start: at,
            end: at,
            text,
        }
    }
}

/// Applies non-overlapping edits made against the same text.
fn apply_edits(src: &str, mut edits: Vec<Edit>) -> Result<String, DslError> {
    edits.sort_by(|a, b| b.start.cmp(&a.start).then(b.end.cmp(&a.end)));
    let mut out = src.to_string();
    let mut limit = usize::MAX;
    for e in edits {
        if e.start > e.end || e.end > limit || e.end > src.len() {
            return Err(DslError::Patch(format!(
                "overlapping or out-of-range edit at {}..{}",
                e.start, e.end
            )));
        }
        out.replace_range(e.start..e.end, &e.text);
        limit = e.start;
    }
    Ok(out)
}

fn deletion_edits(src: &str, index: &StmtIndex, ids: &[NodeId]) -> Result<Vec<Edit>, DslError> {
    let mut doomed: HashSet<NodeId> = HashSet::new();
    for id in ids {
        if !index.stmts.contains_key(id) {
            return Err(DslError::Patch(format!(
                "statement {id} not found (statements inside a template cannot be deleted on their own)"
            )));
        }
        doomed.insert(*id);
    }
    // An `at` block with nothing left in it goes too, cascading outwards.
    loop {
        let emptied: Vec<NodeId> = index
            .stmts
            .iter()
            .filter(|(id, stmt)| {
                !doomed.contains(id)
                    && matches!(&stmt.node, TimelineStmt::At(b)
                        if !b.body.is_empty() && b.body.iter().all(|c| doomed.contains(&c.id)))
            })
            .map(|(id, _)| *id)
            .collect();
        if emptied.is_empty() {
            break;
        }
        doomed.extend(emptied);
    }
    // Cutting an outer statement cuts everything inside it.
    let has_doomed_ancestor = |mut id: NodeId| {
        while let Some(Some(parent)) = index.parent.get(&id) {
            if doomed.contains(parent) {
                return true;
            }
            id = *parent;
        }
        false
    };
    let mut edits: Vec<Edit> = doomed
        .iter()
        .filter(|id| !has_doomed_ancestor(**id))
        .map(|id| {
            let (start, end) = removal_range(src, index.stmts[id].span);
            Edit { start, end, text: String::new() }
        })
        .collect();
    edits.sort_by_key(|e| e.start);
    Ok(edits)
}

/// The bytes to cut for a statement: its whole line(s) when nothing else is on them but
/// whitespace or a trailing `#` comment, otherwise the statement and the blanks after it.
fn removal_range(src: &str, span: Span) -> (usize, usize) {
    let line_start = line_start(src, span.start);
    let line_end = src[span.end..]
        .find('\n')
        .map_or(src.len(), |i| span.end + i + 1);
    let before = &src[line_start..span.start];
    let after = &src[span.end..line_end];
    let after_code = after.split('#').next().unwrap_or("");
    if before.trim().is_empty() && after_code.trim().is_empty() {
        (line_start, line_end)
    } else {
        let blanks = src[span.end..]
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        (span.start, span.end + blanks)
    }
}

fn line_start(src: &str, pos: usize) -> usize {
    src[..pos].rfind('\n').map_or(0, |i| i + 1)
}

fn line_indent(src: &str, pos: usize) -> String {
    let start = line_start(src, pos);
    src[start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// The indentation of the first thing inside a `play` block, or the play's own plus two.
fn child_indent(src: &str, play_stmt: &Spanned<TimelineStmt>) -> String {
    let TimelineStmt::Play(play) = &play_stmt.node else {
        unreachable!("child_indent on a non-play statement")
    };
    let first = play
        .props
        .iter()
        .map(|a| a.span.start)
        .chain(play.effects.iter().map(|e| e.span.start))
        .min();
    if let Some(pos) = first
        && src[line_start(src, pos)..pos].trim().is_empty()
    {
        return line_indent(src, pos);
    }
    format!("{}  ", line_indent(src, play_stmt.span.start))
}

/// Inserts lines at the end of a song's block, creating the block if it has none.
fn song_insert_edit(src: &str, play_stmt: &Spanned<TimelineStmt>, lines: &[String]) -> Edit {
    let TimelineStmt::Play(play) = &play_stmt.node else {
        unreachable!("song_insert_edit on a non-play statement")
    };
    let indent = line_indent(src, play_stmt.span.start);
    let child = child_indent(src, play_stmt);
    let body: String = lines.iter().map(|l| format!("{child}{l}\n")).collect();
    match play.block {
        Some(block) => {
            let close = block.end - 1;
            let close_line = line_start(src, close);
            if src[close_line..close].trim().is_empty() {
                Edit::insert(close_line, body)
            } else {
                Edit::insert(close, format!("\n{body}{indent}"))
            }
        }
        None => Edit::insert(play_stmt.span.end, format!(" {{\n{body}{indent}}}")),
    }
}

/// Inserts lines at the end of the (last) `timeline` block, creating one if there is none.
fn timeline_insert_edit(src: &str, ast: &MixScript, lines: &[String]) -> Edit {
    let timeline = ast
        .items
        .iter()
        .rev()
        .find(|item| matches!(item.node, TopItem::Timeline(_)));
    match timeline {
        Some(item) => {
            let TopItem::Timeline(stmts) = &item.node else { unreachable!() };
            let child = stmts
                .first()
                .filter(|s| src[line_start(src, s.span.start)..s.span.start].trim().is_empty())
                .map_or_else(|| "  ".to_string(), |s| line_indent(src, s.span.start));
            let body: String = lines.iter().map(|l| format!("{child}{l}\n")).collect();
            let close = item.span.end - 1;
            let close_line = line_start(src, close);
            if src[close_line..close].trim().is_empty() {
                Edit::insert(close_line, body)
            } else {
                Edit::insert(close, format!("\n{body}"))
            }
        }
        None => {
            let body: String = lines.iter().map(|l| format!("  {l}\n")).collect();
            let sep = if src.is_empty() || src.ends_with('\n') { "" } else { "\n" };
            Edit::insert(src.len(), format!("{sep}\ntimeline {{\n{body}}}\n"))
        }
    }
}

/// Edits that set `key = value` properties on a song: replacing existing values, adding the
/// rest after its last property.
fn prop_edits(src: &str, play_stmt: &Spanned<TimelineStmt>, props: &[(&str, String)]) -> Vec<Edit> {
    let TimelineStmt::Play(play) = &play_stmt.node else {
        unreachable!("prop_edits on a non-play statement")
    };
    let mut edits = Vec::new();
    let mut missing = Vec::new();
    for (key, value) in props {
        match play.props.iter().find(|a| a.key == *key) {
            Some(a) => edits.push(Edit::replace(a.value.span, value)),
            None => missing.push(format!("{key} = {value}")),
        }
    }
    if missing.is_empty() {
        return edits;
    }
    let child = child_indent(src, play_stmt);
    let added: String = missing.iter().map(|m| format!("\n{child}{m}")).collect();
    match (play.props.last(), play.block) {
        (Some(last), _) => edits.push(Edit::insert(last.span.end, added)),
        (None, Some(block)) => edits.push(Edit::insert(block.start + 1, added)),
        (None, None) => {
            let indent = line_indent(src, play_stmt.span.start);
            edits.push(Edit::insert(play_stmt.span.end, format!(" {{{added}\n{indent}}}")));
        }
    }
    edits
}

fn find_placement(mix: &CompiledMix, id: u64) -> Result<&TrackPlacement, DslError> {
    mix.placements
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| DslError::Patch(format!("song placement {id} not found")))
}

/// Mix beat of a song's beat 0, the origin of its effects' times.
fn zero_beat(p: &TrackPlacement) -> f64 {
    p.set_start_beat - p.track_cue_in_beat
}

/// The song on `deck` playing at mix `beat`, if any (within `EDGE_EPS_BEATS` of its edges).
fn owner_song<'a, 'b>(
    mix: &'b CompiledMix,
    index: &StmtIndex<'a>,
    deck: &str,
    beat: f64,
) -> Option<(&'b TrackPlacement, &'a Spanned<TimelineStmt>)> {
    let end = |p: &TrackPlacement| p.set_start_beat + p.duration_beats;
    let chosen = mix
        .placements
        .iter()
        .filter(|p| {
            p.deck == deck
                && index.play_for(p).is_ok()
                && p.set_start_beat - EDGE_EPS_BEATS <= beat
                && beat <= end(p) + EDGE_EPS_BEATS
        })
        .max_by(|a, b| a.set_start_beat.total_cmp(&b.set_start_beat))?;
    let (stmt, _) = index.play_for(chosen).ok()?;
    Some((chosen, stmt))
}

fn target_deck(t: &ParamTarget) -> Option<&str> {
    match t {
        ParamTarget::DeckGain { deck }
        | ParamTarget::DeckFader { deck }
        | ParamTarget::DeckEq { deck, .. }
        | ParamTarget::DeckFilter { deck, .. }
        | ParamTarget::DeckFilterMode { deck }
        | ParamTarget::DeckSend { deck, .. }
        | ParamTarget::DeckInsertFx { deck, .. } => Some(deck),
        _ => None,
    }
}

/// Old-style deck effects (outside any song, not from a template) on the song's deck whose
/// keyframes all lie within the song, rewritten as song effects. Returns the statements to
/// remove and the lines to add to the song's block, in script order.
fn adoptable_deck_effects(
    src: &str,
    index: &StmtIndex,
    mix: &CompiledMix,
    song: &TrackPlacement,
) -> (Vec<NodeId>, Vec<String>) {
    let zero = zero_beat(song);
    let (lo, hi) = (
        song.set_start_beat - EDGE_EPS_BEATS,
        song.set_start_beat + song.duration_beats + EDGE_EPS_BEATS,
    );
    // Every keyframe of each statement, with whether it is adoptable.
    let mut per_stmt: HashMap<NodeId, (bool, Vec<(u64, f64)>)> = HashMap::new();
    for track in &mix.automations {
        for kf in &track.keyframes {
            let Some(o) = &kf.origin else { continue };
            let ok = o.song.is_none()
                && o.template_call_id.is_none()
                && target_deck(&track.target) == Some(song.deck.as_str())
                && (lo..=hi).contains(&kf.time.beat);
            let entry = per_stmt.entry(o.stmt_id).or_insert((true, Vec::new()));
            entry.0 &= ok;
            entry.1.push((o.node_id, kf.time.beat));
        }
    }
    let song_time = |beat: f64| fmt_signed_beats(beat - zero);
    let text_of = |e: &Spanned<Expr>| &src[e.span.start..e.span.end];
    let mut adopted: Vec<(usize, NodeId, String)> = Vec::new();
    for (id, (ok, kfs)) in per_stmt {
        if !ok || index.in_song(id) {
            continue;
        }
        let Some(stmt) = index.stmts.get(&id) else { continue };
        let beat_of = |node: NodeId| kfs.iter().find(|(n, _)| *n == node).map(|(_, b)| *b);
        let text = match &stmt.node {
            TimelineStmt::SetParam(sp) => match &sp.target {
                TargetExpr::DeckField { path, .. } => beat_of(sp.value.id).map(|b| {
                    format!("set {} = {} at {}", path.join("."), text_of(&sp.value), song_time(b))
                }),
                _ => None,
            },
            TimelineStmt::Ramp(r) => match (&r.target, beat_of(r.from_val.id), beat_of(r.to_val.id)) {
                (TargetExpr::DeckField { path, .. }, Some(b0), Some(b1)) => {
                    let curve = r.curve.as_ref().map(|c| format!(" curve {}", c.node)).unwrap_or_default();
                    Some(format!(
                        "ramp {} from {} at {} to {} at {}{curve}",
                        path.join("."),
                        text_of(&r.from_val),
                        song_time(b0),
                        text_of(&r.to_val),
                        song_time(b1),
                    ))
                }
                _ => None,
            },
            TimelineStmt::UsePreset(up) => kfs
                .first()
                .map(|(_, b)| format!("use preset {} at {}", up.preset_name, song_time(*b))),
            _ => None,
        };
        if let Some(text) = text {
            adopted.push((stmt.span.start, id, text));
        }
    }
    adopted.sort_by_key(|(pos, _, _)| *pos);
    adopted.into_iter().map(|(_, id, text)| (id, text)).unzip()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile_script;
    use mix_types::ParamTarget;

    const SCRIPT: &str = r#"set { initial_bpm = 120 }
track one "one.flac" {}
track two "two.flac" {}
timeline {
  play one on deck A at bar 1.1 {
    cue_in = 32b
    duration = 64b
    pitch_mode = vinyl_warp
    set send.echo = 50% at 60b   # echo throw
    ramp eq.low from 100% at 80b to 0% at 88b curve s_curve
  }
  play two on deck B at 48b {
    duration = 64b
  }
  set deck[B].fader = 0% at 50b
  at bar 16.1 {
    set deck[B].fader = 100% at +4b
  }
  ramp deck[B].eq.low from 0% at 100b to 100% at 120b
  apply nothing()
}
"#;

    fn with_template(src: &str) -> String {
        format!("template nothing() {{ }}\n{src}")
    }

    fn compile(src: &str) -> CompiledMix {
        compile_script(&parse_script(src).unwrap(), &HashMap::new()).unwrap()
    }

    fn keyframes(mix: &CompiledMix, target: &ParamTarget) -> Vec<(f64, f64)> {
        mix.automations
            .iter()
            .find(|a| &a.target == target)
            .map(|a| a.keyframes.iter().map(|k| (k.time.beat, k.value)).collect())
            .unwrap_or_default()
    }

    fn echo_a() -> ParamTarget {
        ParamTarget::DeckSend { deck: "A".into(), bus: "echo".into() }
    }

    fn low(deck: &str) -> ParamTarget {
        ParamTarget::DeckEq { deck: deck.into(), band: mix_types::EqBand::Low }
    }

    fn play_id(mix: &CompiledMix, placement: u64) -> NodeId {
        mix.placements.iter().find(|p| p.id == placement).unwrap().origin.as_ref().unwrap().stmt_id
    }

    #[test]
    fn song_effects_compile_on_the_songs_grid_and_deck() {
        let src = with_template(SCRIPT);
        let mix = compile(&src);
        // Song one starts at mix beat 0 with cue 32b: its beat 60 is mix beat 28.
        assert_eq!(keyframes(&mix, &echo_a()), vec![(28.0, 0.5)]);
        assert_eq!(keyframes(&mix, &low("A")), vec![(48.0, 1.0), (56.0, 0.0)]);
        let owners: Vec<Option<u64>> = mix
            .automations
            .iter()
            .find(|a| a.target == echo_a())
            .unwrap()
            .keyframes
            .iter()
            .map(|k| k.origin.as_ref().unwrap().song)
            .collect();
        assert_eq!(owners, vec![Some(1)]);
    }

    #[test]
    fn song_scope_rejects_global_targets_templates_and_seconds() {
        for bad in [
            "set deck[A].fader = 0% at 4b",
            "set tempo = 128 at 4b",
            "apply nothing()",
            "set fader = 0% at 03:00.000s",
            "use preset p on deck A at 4b",
        ] {
            let src = format!(
                "template nothing() {{ }}\npreset p: filter {{ mode = hpf }}\ntrack one \"one.flac\" {{}}\ntimeline {{\n  play one on deck A at 0b {{\n    {bad}\n  }}\n}}\n"
            );
            let err = compile_script(&parse_script(&src).unwrap(), &HashMap::new());
            assert!(err.is_err(), "accepted inside a song: {bad}");
        }
        let outside = "track one \"one.flac\" {}\ntimeline {\n  set fader = 0% at 4b\n}\n";
        assert!(compile_script(&parse_script(outside).unwrap(), &HashMap::new()).is_err());
    }

    #[test]
    fn moving_a_song_carries_its_effects_and_adopts_deck_effects_inside_it() {
        let src = with_template(SCRIPT);
        let mix = compile(&src);
        // Song two (deck B, beats 48..112) moves to deck A at beat 200.
        let moved = move_song(&src, &mix, 2, "A", 200.0).unwrap();
        let after = compile(&moved);

        // Song one's own effects did not move.
        assert_eq!(keyframes(&after, &echo_a()), vec![(28.0, 0.5)]);
        // The deck B fader moves inside song two (50b, and +4b after bar 16.1 = 64b) came
        // along to deck A, 152 beats later; the eq ramp reaching past the song stayed.
        assert_eq!(
            keyframes(&after, &ParamTarget::DeckFader { deck: "A".into() }),
            vec![(202.0, 0.0), (216.0, 1.0)]
        );
        assert!(keyframes(&after, &ParamTarget::DeckFader { deck: "B".into() }).is_empty());
        assert_eq!(keyframes(&after, &low("B")), vec![(100.0, 0.0), (120.0, 1.0)]);
        // The emptied `at` block is gone; the adopted lines read on the song's grid.
        assert!(!moved.contains("at bar 16.1"), "{moved}");
        assert!(moved.contains("play two on deck A at 200b {\n    duration = 64b\n    set fader = 0% at 2b\n    set fader = 100% at 16b\n  }"), "{moved}");

        // Moving it again only touches the header.
        let again = move_song(&moved, &after, 2, "B", 0.0).unwrap();
        assert_eq!(
            keyframes(&compile(&again), &ParamTarget::DeckFader { deck: "B".into() }),
            vec![(2.0, 0.0), (16.0, 1.0)]
        );
    }

    #[test]
    fn trimming_keeps_effects_on_the_waveform_and_keeps_other_props() {
        let src = with_template(SCRIPT);
        let mix = compile(&src);
        // Left-trim song one by 8 beats: start and cue move together.
        let trimmed = set_song_bounds(&src, play_id(&mix, 1), 8.0, 40.0, 56.0).unwrap();
        let after = compile(&trimmed);
        assert_eq!(keyframes(&after, &echo_a()), vec![(28.0, 0.5)]);
        let p = &after.placements[0];
        assert_eq!((p.set_start_beat, p.track_cue_in_beat, p.duration_beats), (8.0, 40.0, 56.0));
        assert_eq!(p.pitch_mode, mix_types::PitchMode::VinylWarp);
        // A song without a cue_in gets one added after its last property.
        let two = set_song_bounds(&src, play_id(&mix, 2), 48.0, 4.0, 60.0).unwrap();
        assert!(two.contains("play two on deck B at 48b {\n    duration = 60b\n    cue_in = 4b\n  }"), "{two}");
    }

    #[test]
    fn splitting_hands_later_effects_to_the_second_part() {
        let src = with_template(SCRIPT);
        let mix = compile(&src);
        let starts = song_effect_starts(&src, &mix, 1).unwrap();
        assert_eq!(starts.len(), 2);
        // Split song one at mix beat 40 (its beat 72): the echo (28) stays, the ramp (48) goes.
        let later: Vec<NodeId> = starts.iter().filter(|(_, b)| **b >= 40.0).map(|(id, _)| *id).collect();
        let parts = [
            SongPart { start: 0.0, cue_in: 32.0, duration: 40.0, effects: vec![] },
            SongPart { start: 40.0, cue_in: 72.0, duration: 24.0, effects: later },
        ];
        let split = split_song(&src, play_id(&mix, 1), &parts).unwrap();
        let after = compile(&split);
        assert_eq!(after.placements.len(), 3);
        assert_eq!(keyframes(&after, &echo_a()), vec![(28.0, 0.5)]);
        assert_eq!(keyframes(&after, &low("A")), vec![(48.0, 1.0), (56.0, 0.0)]);
        let second = after.placements.iter().find(|p| p.set_start_beat == 40.0).unwrap();
        let ramp_owner = after
            .automations
            .iter()
            .find(|a| a.target == low("A"))
            .unwrap()
            .keyframes[0]
            .origin
            .as_ref()
            .unwrap()
            .song;
        assert_eq!(ramp_owner, Some(second.id));
        assert_eq!(second.pitch_mode, mix_types::PitchMode::VinylWarp);
    }

    #[test]
    fn new_keyframes_require_a_song_under_them() {
        let src = with_template(SCRIPT);
        let mix = compile(&src);
        // Inside song one (deck A, 0..64): written on its grid (mix 10 = song beat 42).
        let a = add_effect_keyframe(&src, &mix, "A", 10.0, "eq.high", "20%").unwrap();
        assert!(a.contains("    ramp eq.low from 100% at 80b to 0% at 88b curve s_curve\n    set eq.high = 20% at 42b\n  }"), "{a}");
        // After song one ends (empty deck space on A): rejected.
        let tail = add_effect_keyframe(&src, &mix, "A", 70.0, "send.echo", "0%");
        assert!(matches!(tail, Err(DslError::Patch(_))), "expected rejection after song ends, got {tail:?}");
        // Empty deck C: rejected.
        let c = add_effect_keyframe(&src, &mix, "C", 10.0, "fader", "50%");
        assert!(matches!(c, Err(DslError::Patch(_))), "expected rejection on empty deck, got {c:?}");
        // Gap before a delayed song starts: rejected.
        let delayed = "track one \"one.flac\" {}\ntimeline {\n  play one on deck A at 16b {\n    duration = 32b\n  }\n}\n";
        let before = add_effect_keyframe(delayed, &compile(delayed), "A", 8.0, "eq.low", "50%");
        assert!(matches!(before, Err(DslError::Patch(_))), "expected rejection before song starts, got {before:?}");
        // Exact song boundary (within EDGE_EPS_BEATS) still attaches cleanly and clamps to song bounds.
        let at_edge = add_effect_keyframe(delayed, &compile(delayed), "A", 15.995, "eq.low", "50%").unwrap();
        assert!(at_edge.contains("set eq.low = 50% at 0b"), "{at_edge}");
        // Tempo is always mix-wide.
        let t = add_effect_keyframe(&src, &mix, "C", 10.0, "tempo", "122").unwrap();
        assert!(t.contains("  set tempo = 122 at 10b\n}"), "{t}");
        // A song without a block gets one.
        let bare = "track one \"one.flac\" {}\ntimeline {\n  play one on deck A at 0b\n}\n";
        let out = add_effect_keyframe(bare, &compile(bare), "A", 4.0, "fader", "0%").unwrap();
        assert_eq!(out, "track one \"one.flac\" {}\ntimeline {\n  play one on deck A at 0b {\n    set fader = 0% at 4b\n  }\n}\n");
        compile(&out);
    }

    #[test]
    fn deleting_statements_removes_lines_and_emptied_at_blocks() {
        let src = with_template(SCRIPT);
        let ast = parse_script(&src).unwrap();
        let index = StmtIndex::new(&ast);
        let id_of = |needle: &str| {
            *index
                .stmts
                .iter()
                .filter(|(_, s)| src[s.span.start..s.span.end].starts_with(needle))
                .min_by_key(|(_, s)| s.span.end - s.span.start)
                .unwrap()
                .0
        };
        let out = delete_statements(
            &src,
            &[id_of("set send.echo"), id_of("set deck[B].fader = 100%")],
        )
        .unwrap();
        assert!(!out.contains("echo throw"), "trailing comment goes with its line: {out}");
        assert!(!out.contains("at bar 16.1"), "emptied at block remains: {out}");
        assert!(out.contains("    pitch_mode = vinyl_warp\n    ramp eq.low"), "{out}");
        compile(&out);

        // Deleting a song deletes its effects with it.
        let out = delete_statements(&src, &[id_of("play one")]).unwrap();
        assert!(!out.contains("echo throw") && !out.contains("play one"), "{out}");
        assert!(keyframes(&compile(&out), &echo_a()).is_empty());

        // Statements on a shared line are cut without taking the line.
        let inline = "track one \"one.flac\" {}\ntimeline {\n  play one on deck A at 0b { duration = 8b set fader = 0% at 4b }\n}\n";
        let ast = parse_script(inline).unwrap();
        let TopItem::Timeline(stmts) = &ast.items[1].node else { panic!() };
        let TimelineStmt::Play(play) = &stmts[0].node else { panic!() };
        let out = delete_statements(inline, &[play.effects[0].id]).unwrap();
        assert_eq!(out, "track one \"one.flac\" {}\ntimeline {\n  play one on deck A at 0b { duration = 8b }\n}\n");
    }

    #[test]
    fn set_song_props_and_split_errors_behave_cleanly() {
        let src = with_template(SCRIPT);
        let mix = compile(&src);
        let p1 = play_id(&mix, 1);

        let updated = set_song_props(&src, p1, &[("pitch_mode", "key_lock".into()), ("gain_trim", "-2.5dB".into())]).unwrap();
        assert!(updated.contains("pitch_mode = key_lock"), "{updated}");
        assert!(updated.contains("gain_trim = -2.5dB"), "{updated}");
        let after = compile(&updated);
        assert_eq!(after.placements[0].pitch_mode, mix_types::PitchMode::KeyLock);
        assert!((after.placements[0].gain_trim_db + 2.5).abs() < 1e-9);

        // Empty parts or foreign effect id in split_song returns Err
        assert!(split_song(&src, p1, &[]).is_err());
        assert!(split_song(
            &src,
            p1,
            &[
                SongPart { start: 0.0, cue_in: 32.0, duration: 32.0, effects: vec![] },
                SongPart { start: 32.0, cue_in: 64.0, duration: 32.0, effects: vec![999_999] },
            ]
        )
        .is_err());

        // Template-spawned song cannot be edited before unrolling
        let tpl_src = "track one \"one.flac\" {}\ntemplate put() { play one on deck A at 0b }\ntimeline { apply put() }\n";
        let tpl_mix = compile(tpl_src);
        let tpl_id = tpl_mix.placements[0].id;
        assert!(move_song(tpl_src, &tpl_mix, tpl_id, "C", 0.0).is_err());
        assert!(song_effect_starts(tpl_src, &tpl_mix, tpl_id).is_err());
    }

    #[test]
    fn moving_multiple_songs_together_preserves_sync_and_effects() {
        let src = with_template(SCRIPT);
        let mix = compile(&src);
        let out = move_songs(
            &src,
            &mix,
            &[
                SongMove { placement_id: 1, new_deck: "B".into(), new_start: 16.0 },
                SongMove { placement_id: 2, new_deck: "A".into(), new_start: 64.0 },
            ],
        )
        .unwrap();
        let moved = compile(&out);
        assert_eq!(moved.placements[0].deck, "B");
        assert!((moved.placements[0].set_start_beat - 16.0).abs() < 1e-9);
        assert_eq!(moved.placements[1].deck, "A");
        assert!((moved.placements[1].set_start_beat - 64.0).abs() < 1e-9);

        // Song 1's echo (song 60b -> mix 28b) and eq.low ramp (song 80..88b -> mix 48..56b) moved +16b to deck B.
        let echo_b = ParamTarget::DeckSend { deck: "B".into(), bus: "echo".into() };
        assert_eq!(keyframes(&moved, &echo_b), vec![(44.0, 0.5)]);
        let low_b = ParamTarget::DeckEq { deck: "B".into(), band: mix_types::EqBand::Low };
        assert_eq!(keyframes(&moved, &low_b), vec![(64.0, 1.0), (72.0, 0.0), (100.0, 0.0), (120.0, 1.0)]);
        // Song 2's adopted deck fader statements (originally mix 50b, 64b) moved +16b onto deck A.
        let fader_a = ParamTarget::DeckFader { deck: "A".into() };
        assert_eq!(keyframes(&moved, &fader_a), vec![(66.0, 0.0), (80.0, 1.0)]);

        // Duplicate placement id in batch is rejected atomically.
        assert!(move_songs(
            &src,
            &mix,
            &[
                SongMove { placement_id: 1, new_deck: "A".into(), new_start: 8.0 },
                SongMove { placement_id: 1, new_deck: "B".into(), new_start: 16.0 },
            ],
        )
        .is_err());

        // Setting and clearing a per-song target_bpm override preserves effects cleanly.
        let p2 = play_id(&mix, 2);
        let with_override = set_song_target_bpm(&src, p2, Some(134.5)).unwrap();
        assert!(with_override.contains("target_bpm = 134.50"), "{with_override}");
        let with_mix = compile(&with_override);
        assert_eq!(with_mix.placements[1].target_bpm, Some(134.5));
        let cleared = set_song_target_bpm(&with_override, play_id(&with_mix, 2), None).unwrap();
        assert!(!cleared.contains("target_bpm"), "{cleared}");
        assert_eq!(compile(&cleared).placements[1].target_bpm, None);

        // Negative pre-downbeat cue_in and intro effects survive trims and effect insertion.
        let intro_src = "track one \"one.flac\" {\n  bpm = 120.00\n  downbeat = 0.750s\n}\ntimeline {\n  play one on deck A at 2.5b {\n    cue_in = -1.5b\n    duration = 16b\n  }\n}\n";
        let intro_mix = compile(intro_src);
        let p_intro = play_id(&intro_mix, 1);
        let trimmed_intro = set_song_bounds(intro_src, p_intro, 3.0, -1.0, 15.5).unwrap();
        assert!(trimmed_intro.contains("cue_in = -1b"), "{trimmed_intro}");
        let trimmed_mix = compile(&trimmed_intro);
        let with_intro_fx = add_effect_keyframe(&trimmed_intro, &trimmed_mix, "A", 3.5, "fader", "50%").unwrap();
        assert!(with_intro_fx.contains("set fader = 50% at -0.5b"), "{with_intro_fx}");
        assert!((keyframes(&compile(&with_intro_fx), &ParamTarget::DeckFader { deck: "A".into() })[0].0 - 3.5).abs() < 1e-6);
    }
}
