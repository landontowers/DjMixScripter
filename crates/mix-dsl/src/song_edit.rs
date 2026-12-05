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
    add_effect_keyframe_with_mode(src, mix, deck, beat, path, value, true)
}

/// Like [`add_effect_keyframe`], when `connected` is `false` emits an isolated `point`
/// statement rather than a connected `set`.
pub fn add_effect_keyframe_with_mode(
    src: &str,
    mix: &CompiledMix,
    deck: &str,
    beat: f64,
    path: &str,
    value: &str,
    connected: bool,
) -> Result<String, DslError> {
    let kw = if connected { "set" } else { "point" };
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let edit = if path == "tempo" {
        timeline_insert_edit(src, &ast, &[format!("{kw} tempo = {value} at {}", fmt_beats(beat))])
    } else if let Some((placement, play)) = owner_song(mix, &index, deck, beat) {
        let clamped_beat =
            beat.clamp(placement.set_start_beat, placement.set_start_beat + placement.duration_beats);
        let song_beat = clamped_beat - zero_beat(placement);
        song_insert_edit(
            src,
            play,
            &[format!("{kw} {path} = {value} at {}", fmt_signed_beats(song_beat))],
        )
    } else {
        return Err(DslError::Patch(format!(
            "cannot place effect `{path}` on deck {deck} at beat {}: no song on deck there",
            fmt_beats(beat)
        )));
    };
    apply_edits(src, vec![edit])
}

fn leg_end(leg: &RampLeg) -> usize {
    leg.curve.as_ref().map_or(leg.to_at.span.end, |c| c.span.end)
}

fn format_target(target: &TargetExpr) -> String {
    match target {
        TargetExpr::Tempo => "tempo".into(),
        TargetExpr::Crossfader => "crossfader".into(),
        TargetExpr::DeckField {
            deck: ExprOrIdent::Ident(d),
            path,
        } => format!("deck[{d}].{}", path.join(".")),
        TargetExpr::BusField {
            bus: ExprOrIdent::Ident(b),
            path,
        } => format!("bus[{b}].{}", path.join(".")),
        TargetExpr::SongField { path } => path.join("."),
    }
}

fn set_param_val_at_text(src: &str, sp: &SetParamStmt) -> Result<String, DslError> {
    let at = sp.at.as_ref().ok_or_else(|| {
        DslError::Patch("cannot connect statement without an explicit `at` time".into())
    })?;
    Ok(src[sp.value.span.start..at.span.end].to_string())
}

/// Inserts a connected point `" to {val_at_time}"` inside a `ramp` after `after_node_id`.
pub fn insert_ramp_point(
    src: &str,
    stmt_id: NodeId,
    after_node_id: NodeId,
    val_at_time: &str,
) -> Result<String, DslError> {
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let stmt = index.stmts.get(&stmt_id).ok_or_else(|| {
        DslError::Patch(format!("ramp statement {stmt_id} not found"))
    })?;
    let TimelineStmt::Ramp(ramp) = &stmt.node else {
        return Err(DslError::Patch(format!("statement {stmt_id} is not a `ramp`")));
    };
    let insert_at = if after_node_id == ramp.from_val.id {
        ramp.from_at.span.end
    } else if let Some(leg) = ramp.legs.iter().find(|l| l.to_val.id == after_node_id) {
        leg_end(leg)
    } else {
        return Err(DslError::Patch(format!(
            "keyframe node {after_node_id} not found inside ramp {stmt_id}"
        )));
    };
    apply_edits(src, vec![Edit::insert(insert_at, format!(" to {val_at_time}"))])
}

/// Deletes a single keyframe: removes just that point from a 3+ point `ramp`, or deletes the
/// owning statement for a `point`, `set`, or 2-point `ramp`.
pub fn delete_keyframe(src: &str, origin: &mix_types::AstOrigin) -> Result<String, DslError> {
    if origin.template_call_id.is_some() {
        return Err(DslError::Patch(
            "cannot directly delete keyframe inside an unexpanded template; unroll template first".into(),
        ));
    }
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let stmt = index.stmts.get(&origin.stmt_id).ok_or_else(|| {
        DslError::Patch(format!(
            "statement {} not found (statements inside a template cannot be deleted on their own)",
            origin.stmt_id
        ))
    })?;
    if let TimelineStmt::Ramp(ramp) = &stmt.node {
        if ramp.legs.len() >= 2 {
            if origin.node_id == ramp.from_val.id {
                let mut edits = vec![Edit::replace(
                    Span {
                        start: ramp.from_val.span.start,
                        end: ramp.legs[0].to_val.span.start,
                    },
                    "",
                )];
                if let Some(c) = &ramp.legs[0].curve {
                    edits.push(Edit::replace(
                        Span {
                            start: ramp.legs[0].to_at.span.end,
                            end: c.span.end,
                        },
                        "",
                    ));
                }
                return apply_edits(src, edits);
            }
            if let Some(idx) = ramp.legs.iter().position(|l| l.to_val.id == origin.node_id) {
                let prev_end = if idx == 0 {
                    ramp.from_at.span.end
                } else {
                    leg_end(&ramp.legs[idx - 1])
                };
                let this_end = leg_end(&ramp.legs[idx]);
                return apply_edits(
                    src,
                    vec![Edit::replace(
                        Span {
                            start: prev_end,
                            end: this_end,
                        },
                        "",
                    )],
                );
            }
        }
    }
    delete_statements(src, &[origin.stmt_id])
}

/// Sets or updates the curve shape on the connected segment `(left, right)`.
/// Passing `None` or `Some("linear")` restores linear interpolation by removing any `curve ...` suffix.
pub fn set_segment_curve(
    src: &str,
    left: &mix_types::AstOrigin,
    right: &mix_types::AstOrigin,
    curve_spec: Option<&str>,
) -> Result<String, DslError> {
    if left.template_call_id.is_some() || right.template_call_id.is_some() {
        return Err(DslError::Patch(
            "cannot edit curve inside an unexpanded template; unroll template first".into(),
        ));
    }
    let clean_curve = curve_spec
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "linear");
    let suffix = clean_curve
        .map(|s| format!(" curve {s}"))
        .unwrap_or_default();

    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);

    if left.stmt_id == right.stmt_id {
        let stmt = index.stmts.get(&left.stmt_id).ok_or_else(|| {
            DslError::Patch(format!("statement {} not found", left.stmt_id))
        })?;
        let TimelineStmt::Ramp(ramp) = &stmt.node else {
            return Err(DslError::Patch(format!(
                "statement {} is not a `ramp`",
                left.stmt_id
            )));
        };
        let target_leg = if ramp.from_val.id == left.node_id
            && ramp.legs.first().is_some_and(|l| l.to_val.id == right.node_id)
        {
            Some(&ramp.legs[0])
        } else {
            ramp.legs
                .windows(2)
                .find(|w| w[0].to_val.id == left.node_id && w[1].to_val.id == right.node_id)
                .map(|w| &w[1])
        };
        let leg = target_leg.ok_or_else(|| {
            DslError::Patch(format!(
                "segment ({}, {}) not found in ramp {}",
                left.node_id, right.node_id, left.stmt_id
            ))
        })?;
        let edit = Edit::replace(
            Span {
                start: leg.to_at.span.end,
                end: leg_end(leg),
            },
            &suffix,
        );
        return apply_edits(src, vec![edit]);
    }

    let left_stmt = index.stmts.get(&left.stmt_id).ok_or_else(|| {
        DslError::Patch(format!("left statement {} not found", left.stmt_id))
    })?;
    let right_stmt = index.stmts.get(&right.stmt_id).ok_or_else(|| {
        DslError::Patch(format!("right statement {} not found", right.stmt_id))
    })?;
    if index.parent.get(&left.stmt_id) != index.parent.get(&right.stmt_id) {
        return Err(DslError::Patch(
            "cannot shape curve across different enclosing scopes".into(),
        ));
    }
    match (&left_stmt.node, &right_stmt.node) {
        (TimelineStmt::SetParam(sp_l), TimelineStmt::SetParam(sp_r))
            if !sp_l.isolated && !sp_r.isolated =>
        {
            let target = format_target(&sp_l.target);
            let l_txt = set_param_val_at_text(src, sp_l)?;
            let r_txt = set_param_val_at_text(src, sp_r)?;
            let mut edits = vec![Edit::replace(
                left_stmt.span,
                &format!("ramp {target} from {l_txt} to {r_txt}{suffix}"),
            )];
            edits.extend(deletion_edits(src, &index, &[right_stmt.id])?);
            apply_edits(src, edits)
        }
        _ => Err(DslError::Patch(
            "can only curve a ramp segment or connected `set` pair".into(),
        )),
    }
}

/// Connects two adjacent keyframes (`left` strictly earlier in time than `right`) while keeping
/// both at their original beats and values.
pub fn connect_keyframes(
    src: &str,
    left: &mix_types::AstOrigin,
    right: &mix_types::AstOrigin,
) -> Result<String, DslError> {
    if left.template_call_id.is_some() || right.template_call_id.is_some() {
        return Err(DslError::Patch(
            "cannot connect keyframe inside an unexpanded template; unroll template first".into(),
        ));
    }
    if left.stmt_id == right.stmt_id {
        return Err(DslError::Patch("keyframes already belong to the same statement".into()));
    }
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let left_stmt = index.stmts.get(&left.stmt_id).ok_or_else(|| {
        DslError::Patch(format!("left statement {} not found", left.stmt_id))
    })?;
    let right_stmt = index.stmts.get(&right.stmt_id).ok_or_else(|| {
        DslError::Patch(format!("right statement {} not found", right.stmt_id))
    })?;

    if index.parent.get(&left.stmt_id) != index.parent.get(&right.stmt_id) {
        let uses_rel = |s: &Spanned<TimelineStmt>| match &s.node {
            TimelineStmt::SetParam(sp) => matches!(
                sp.at.as_ref().map(|t| &t.node),
                None | Some(TimeExpr::RelativeBeats(_))
            ),
            TimelineStmt::Ramp(r) => {
                matches!(r.from_at.node, TimeExpr::RelativeBeats(_))
                    || r.legs.iter().any(|l| matches!(l.to_at.node, TimeExpr::RelativeBeats(_)))
            }
            _ => false,
        };
        if uses_rel(left_stmt) || uses_rel(right_stmt) {
            return Err(DslError::Patch(
                "cannot connect keyframes across different enclosing scopes with relative times".into(),
            ));
        }
    }

    match (&left_stmt.node, &right_stmt.node) {
        (TimelineStmt::SetParam(sp_l), TimelineStmt::SetParam(sp_r)) => {
            if sp_l.isolated && sp_r.isolated {
                let target = format_target(&sp_l.target);
                let l_txt = set_param_val_at_text(src, sp_l)?;
                let r_txt = set_param_val_at_text(src, sp_r)?;
                let mut edits = vec![Edit::replace(
                    left_stmt.span,
                    &format!("ramp {target} from {l_txt} to {r_txt}"),
                )];
                edits.extend(deletion_edits(src, &index, &[right_stmt.id])?);
                apply_edits(src, edits)
            } else if !sp_l.isolated && sp_r.isolated {
                let kw_span = Span {
                    start: right_stmt.span.start,
                    end: right_stmt.span.start + "point".len(),
                };
                apply_edits(src, vec![Edit::replace(kw_span, "set")])
            } else if sp_l.isolated && !sp_r.isolated {
                let kw_span = Span {
                    start: left_stmt.span.start,
                    end: left_stmt.span.start + "point".len(),
                };
                apply_edits(src, vec![Edit::replace(kw_span, "set")])
            } else {
                Ok(src.to_string())
            }
        }
        (TimelineStmt::Ramp(r_l), TimelineStmt::SetParam(sp_r)) => {
            let last_leg = r_l.legs.last().ok_or_else(|| DslError::Patch("empty ramp".into()))?;
            if last_leg.to_val.id != left.node_id {
                return Err(DslError::Patch(
                    "can only append to the last point of an existing ramp".into(),
                ));
            }
            let r_txt = set_param_val_at_text(src, sp_r)?;
            let mut edits = vec![Edit::insert(left_stmt.span.end, format!(" to {r_txt}"))];
            edits.extend(deletion_edits(src, &index, &[right_stmt.id])?);
            apply_edits(src, edits)
        }
        (TimelineStmt::SetParam(sp_l), TimelineStmt::Ramp(r_r)) => {
            if r_r.from_val.id != right.node_id {
                return Err(DslError::Patch(
                    "can only prepend to the first point of an existing ramp".into(),
                ));
            }
            let l_txt = set_param_val_at_text(src, sp_l)?;
            let mut edits = vec![Edit::insert(r_r.from_val.span.start, format!("{l_txt} to "))];
            edits.extend(deletion_edits(src, &index, &[left_stmt.id])?);
            apply_edits(src, edits)
        }
        _ => Err(DslError::Patch(
            "connecting those statement types is not supported".into(),
        )),
    }
}

/// Connects an existing isolated point (or ramp endpoint) `anchor` to a newly placed second
/// endpoint `replacement` (`"{val} at {time}"`), forming a connected `ramp`.
pub fn extend_from_point(
    src: &str,
    anchor: &mix_types::AstOrigin,
    replacement: &str,
    beat_is_after: bool,
) -> Result<String, DslError> {
    if anchor.template_call_id.is_some() {
        return Err(DslError::Patch(
            "cannot extend keyframe inside an unexpanded template; unroll template first".into(),
        ));
    }
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let stmt = index.stmts.get(&anchor.stmt_id).ok_or_else(|| {
        DslError::Patch(format!("anchor statement {} not found", anchor.stmt_id))
    })?;
    match &stmt.node {
        TimelineStmt::SetParam(sp) => {
            let val_at = set_param_val_at_text(src, sp)?;
            let target = format_target(&sp.target);
            let text = if beat_is_after {
                format!("ramp {target} from {val_at} to {replacement}")
            } else {
                format!("ramp {target} from {replacement} to {val_at}")
            };
            apply_edits(src, vec![Edit::replace(stmt.span, &text)])
        }
        TimelineStmt::Ramp(r) => {
            if beat_is_after && r.legs.last().is_some_and(|l| l.to_val.id == anchor.node_id) {
                apply_edits(src, vec![Edit::insert(stmt.span.end, format!(" to {replacement}"))])
            } else if !beat_is_after && r.from_val.id == anchor.node_id {
                apply_edits(
                    src,
                    vec![Edit::insert(r.from_val.span.start, format!("{replacement} to "))],
                )
            } else {
                Err(DslError::Patch(
                    "can only extend from the start or end point of a ramp".into(),
                ))
            }
        }
        _ => Err(DslError::Patch("cannot extend from this statement type".into())),
    }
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

/// Updates a track's source `bpm` and rescales `cue_in`, `duration`, and `at` on every
/// non-template placement of that track so downbeat alignment and audio bounds stay intact.
pub fn set_track_bpm(
    src: &str,
    mix: &CompiledMix,
    track_id: &str,
    new_bpm: f64,
) -> Result<String, DslError> {
    let new_bpm = new_bpm.clamp(40.0, 240.0);
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);

    let mut edits = Vec::new();
    let mut found = false;
    let mut ast_old_bpm: Option<f64> = None;
    for item in &ast.items {
        if let TopItem::Track(t) = &item.node {
            if t.id == track_id {
                found = true;
                if let Some(b_assign) = t.props.iter().find(|a| a.key == "bpm") {
                    if let Expr::Number(v, _) = b_assign.value.node {
                        ast_old_bpm = Some(v);
                    }
                    edits.push(Edit::replace(b_assign.value.span, &format!("{new_bpm:.2}")));
                } else {
                    edits.push(Edit::insert(
                        item.span.end - 1,
                        format!("  bpm = {new_bpm:.2}\n"),
                    ));
                }
                break;
            }
        }
    }
    if !found {
        return Err(DslError::Patch(format!("track '{track_id}' not found")));
    }

    let old_bpm = mix
        .tracks
        .get(track_id)
        .map(|a| a.beatgrid.bpm)
        .or(ast_old_bpm)
        .unwrap_or(new_bpm);

    if old_bpm > 0.0 && (new_bpm - old_bpm).abs() > 1e-6 {
        let scale = new_bpm / old_bpm;
        for p in &mix.placements {
            if p.track_id != track_id {
                continue;
            }
            let Some(origin) = &p.origin else { continue };
            if origin.template_call_id.is_some() {
                continue;
            }
            let (play_stmt, play) = index.play_for(p)?;
            let zero_beat = p.set_start_beat - p.track_cue_in_beat;
            let new_cue = p.track_cue_in_beat * scale;
            let new_dur = (p.duration_beats * scale).max(0.0625);
            let new_start = (zero_beat + new_cue).max(0.0);
            if (new_start - p.set_start_beat).abs() > 1e-6 {
                edits.push(Edit::replace(play.at.span, &fmt_beats(new_start)));
            }
            let mut prop_updates: Vec<(&str, String)> = Vec::new();
            if play.props.iter().any(|a| a.key == "cue_in") {
                prop_updates.push(("cue_in", fmt_signed_beats(new_cue)));
            }
            if play.props.iter().any(|a| a.key == "duration") {
                prop_updates.push(("duration", fmt_beats(new_dur)));
            }
            if !prop_updates.is_empty() {
                edits.extend(prop_edits(src, play_stmt, &prop_updates));
            }
        }
    }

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

/// Recombines two contiguous split `play` blocks `(left_play_id, right_play_id)` back into a
/// single continuous `play` block, restoring `combined_duration` and preserving all effects.
pub fn combine_split_songs(
    src: &str,
    left_play_id: NodeId,
    right_play_id: NodeId,
    combined_duration: f64,
) -> Result<String, DslError> {
    if left_play_id == right_play_id {
        return Err(DslError::Patch("cannot combine a song with itself".into()));
    }
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    let (left_stmt, left_play) = index.play(left_play_id)?;
    let (_right_stmt, right_play) = index.play(right_play_id)?;

    let dur_str = fmt_beats(combined_duration.max(0.0625));
    let right_effect_lines: Vec<String> = right_play
        .effects
        .iter()
        .map(|eff| src[eff.span.start..eff.span.end].trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let mut edits = Vec::new();
    if left_play.block.is_some() {
        edits.extend(prop_edits(src, left_stmt, &[("duration", dur_str)]));
        if !right_effect_lines.is_empty() {
            edits.push(song_insert_edit(src, left_stmt, &right_effect_lines));
        }
    } else {
        let mut lines = vec![format!("duration = {dur_str}")];
        lines.extend(right_effect_lines);
        edits.push(song_insert_edit(src, left_stmt, &lines));
    }

    edits.extend(deletion_edits(src, &index, &[right_play_id])?);
    apply_edits(src, edits)
}

/// A rendered audio file that takes the place of several songs (see [`replace_songs_with_track`]).
#[derive(Debug, Clone)]
pub struct BouncedTrack<'a> {
    pub track_id: &'a str,
    /// The file's path as the script writes it.
    pub path: &'a str,
    pub bpm: f64,
    pub downbeat_sec: f64,
    /// Declared loudness: the mix's target, so the file plays at the level it was rendered at.
    pub lufs: f64,
    pub deck: &'a str,
    pub start: f64,
    pub cue_in: f64,
    pub duration: f64,
}

/// Replaces songs (with their effects, which the file has baked in) by one `play` of a new
/// `track`: the declaration goes before the timeline, the `play` at the timeline's end.
pub fn replace_songs_with_track(
    src: &str,
    play_ids: &[NodeId],
    track: &BouncedTrack,
) -> Result<String, DslError> {
    let ast = parse_script(src)?;
    let index = StmtIndex::new(&ast);
    for id in play_ids {
        match index.stmts.get(id).map(|s| &s.node) {
            Some(TimelineStmt::Play(_)) => {}
            _ => return Err(DslError::Patch(format!("statement {id} is not a song"))),
        }
    }
    let mut edits = deletion_edits(src, &index, play_ids)?;

    let path = track.path.replace('\\', "\\\\").replace('"', "\\\"");
    let decl = format!(
        "track {} \"{path}\" {{\n  bpm = {:.4}\n  downbeat = {:.3}s\n  lufs = {:.2}\n}}\n\n",
        track.track_id, track.bpm, track.downbeat_sec, track.lufs
    );
    let decl_at = ast
        .items
        .iter()
        .find(|item| matches!(item.node, TopItem::Timeline(_)))
        .map_or(src.len(), |item| item.span.start);
    edits.push(Edit::insert(decl_at, decl));
    edits.push(timeline_insert_edit(
        src,
        &ast,
        &[
            format!("play {} on deck {} at {} {{", track.track_id, track.deck, fmt_beats(track.start)),
            format!("  cue_in = {}", fmt_signed_beats(track.cue_in)),
            format!("  duration = {}", fmt_beats(track.duration)),
            "  pitch_mode = key_lock".to_string(),
            "}".to_string(),
        ],
    ));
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
        | ParamTarget::DeckStem { deck, .. }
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
                    let kw = if sp.isolated { "point" } else { "set" };
                    format!("{kw} {} = {} at {}", path.join("."), text_of(&sp.value), song_time(b))
                }),
                _ => None,
            },
            TimelineStmt::Ramp(r) => match &r.target {
                TargetExpr::DeckField { path, .. } => beat_of(r.from_val.id).and_then(|b0| {
                    let mut out = format!(
                        "ramp {} from {} at {}",
                        path.join("."),
                        text_of(&r.from_val),
                        song_time(b0),
                    );
                    for leg in &r.legs {
                        let b = beat_of(leg.to_val.id)?;
                        let curve = leg
                            .curve
                            .as_ref()
                            .map(|c| format!(" curve {}", c.node))
                            .unwrap_or_default();
                        out.push_str(&format!(
                            " to {} at {}{curve}",
                            text_of(&leg.to_val),
                            song_time(b),
                        ));
                    }
                    Some(out)
                }),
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

        // Changing a track's source BPM rescales cue_in, duration, and start across all placements
        // (including split parts) so downbeat alignment and audio bounds remain exact.
        let split_intro = split_song(
            intro_src,
            p_intro,
            &[
                SongPart { start: 2.5, cue_in: -1.5, duration: 9.5, effects: vec![] },
                SongPart { start: 12.0, cue_in: 8.0, duration: 8.0, effects: vec![] },
            ],
        )
        .unwrap();
        let split_mix = compile(&split_intro);
        let doubled = set_track_bpm(&split_intro, &split_mix, "one", 240.0).unwrap();
        let doubled_mix = compile(&doubled);
        assert_eq!(doubled_mix.tracks["one"].beatgrid.bpm, 240.0);
        let p_left = &doubled_mix.placements[0];
        let p_right = &doubled_mix.placements[1];
        assert!((p_left.track_cue_in_beat - (-3.0)).abs() < 1e-4, "left cue={}", p_left.track_cue_in_beat);
        assert!((p_left.set_start_beat - 1.0).abs() < 1e-4, "left start={}", p_left.set_start_beat);
        assert!((p_left.duration_beats - 19.0).abs() < 1e-4, "left dur={}", p_left.duration_beats);
        assert!((p_left.set_start_beat - p_left.track_cue_in_beat - 4.0).abs() < 1e-4);
        assert!((p_right.track_cue_in_beat - 16.0).abs() < 1e-4, "right cue={}", p_right.track_cue_in_beat);
        assert!((p_right.set_start_beat - 20.0).abs() < 1e-4, "right start={}", p_right.set_start_beat);
        assert!((p_right.duration_beats - 16.0).abs() < 1e-4, "right dur={}", p_right.duration_beats);
        // Right seam stays flush with left end (1 + 19 == 20).
        assert!(((p_left.set_start_beat + p_left.duration_beats) - p_right.set_start_beat).abs() < 1e-4);

        // Shaping an existing ramp segment updates or clears `curve s_curve(tension)` cleanly.
        let ramp_src = "track one \"one.flac\" {\n  bpm = 120.00\n  downbeat = 0.000s\n}\ntimeline {\n  play one on deck A at 0b {\n    duration = 16b\n    ramp fader from 0% at 0b to 100% at 8b to 0% at 16b\n  }\n}\n";
        let ramp_mix = compile(ramp_src);
        let kfs = &ramp_mix
            .automations
            .iter()
            .find(|a| matches!(a.target, ParamTarget::DeckFader { .. }))
            .unwrap()
            .keyframes;
        let curved = set_segment_curve(
            ramp_src,
            kfs[0].origin.as_ref().unwrap(),
            kfs[1].origin.as_ref().unwrap(),
            Some("s_curve(2.75)"),
        )
        .unwrap();
        assert!(
            curved.contains("ramp fader from 0% at 0b to 100% at 8b curve s_curve(2.75) to 0% at 16b"),
            "{curved}"
        );
        let curved_mix = compile(&curved);
        let curved_kfs = &curved_mix
            .automations
            .iter()
            .find(|a| matches!(a.target, ParamTarget::DeckFader { .. }))
            .unwrap()
            .keyframes;
        assert_eq!(
            curved_kfs[0].curve,
            mix_types::CurveType::SCurveWeighted { tension: 2.75 }
        );
        let flattened = set_segment_curve(
            &curved,
            curved_kfs[0].origin.as_ref().unwrap(),
            curved_kfs[1].origin.as_ref().unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(flattened, ramp_src);

        // Splitting a clip and then clicking the seam recombines duration and merges effects cleanly.
        let split_src = "track one \"one.flac\" {\n  bpm = 120.00\n  downbeat = 0.000s\n}\ntimeline {\n  play one on deck A at 0b {\n    cue_in = 0b\n    duration = 32b\n    ramp eq.low from 100% at 4b to 0% at 12b\n    ramp fader from 100% at 20b to 0% at 32b\n  }\n}\n";
        let split_mix = compile(split_src);
        let p_id = play_id(&split_mix, 1);
        let starts = song_effect_starts(split_src, &split_mix, 1).unwrap();
        let right_fx: Vec<NodeId> = starts
            .iter()
            .filter(|(_, b)| **b >= 16.0)
            .map(|(id, _)| *id)
            .collect();
        let cut = split_song(
            split_src,
            p_id,
            &[
                SongPart { start: 0.0, cue_in: 0.0, duration: 16.0, effects: vec![] },
                SongPart { start: 16.0, cue_in: 16.0, duration: 16.0, effects: right_fx },
            ],
        )
        .unwrap();
        let cut_mix = compile(&cut);
        assert_eq!(cut_mix.placements.len(), 2);
        let merged = combine_split_songs(
            &cut,
            play_id(&cut_mix, cut_mix.placements[0].id),
            play_id(&cut_mix, cut_mix.placements[1].id),
            32.0,
        )
        .unwrap();
        let merged_mix = compile(&merged);
        assert_eq!(merged_mix.placements.len(), 1);
        assert!((merged_mix.placements[0].duration_beats - 32.0).abs() < 1e-6);
        assert_eq!(
            keyframes(&merged_mix, &ParamTarget::DeckFader { deck: "A".into() }).len(),
            2
        );
        assert_eq!(
            keyframes(
                &merged_mix,
                &ParamTarget::DeckEq { deck: "A".into(), band: mix_types::EqBand::Low }
            )
            .len(),
            2
        );
    }

    #[test]
    fn songs_are_replaced_by_one_play_of_a_bounced_track() {
        let src = "track one \"one.flac\" {\n  bpm = 120.00\n  downbeat = 0.000s\n}\ntrack two \"two.flac\" {\n  bpm = 120.00\n  downbeat = 0.000s\n}\ntimeline {\n  play one on deck A at 4b {\n    duration = 32b\n    ramp fader from 100% at 20b to 0% at 32b\n  }\n  play two on deck B at 24b {\n    duration = 16b\n  }\n  play one on deck A at 64b {\n    duration = 8b\n  }\n}\n";
        let mix = compile(src);
        let ids = [play_id(&mix, 1), play_id(&mix, 2)];
        let out = replace_songs_with_track(
            src,
            &ids,
            &BouncedTrack {
                track_id: "combined_one_two",
                path: "combined/combined_one_two.flac",
                bpm: 120.0,
                downbeat_sec: 0.0,
                lufs: -14.0,
                deck: "A",
                start: 4.0,
                cue_in: 4.0,
                duration: 36.5,
            },
        )
        .unwrap();
        let merged = compile(&out);
        assert_eq!(merged.placements.len(), 2, "{out}");
        let kept = &merged.placements[0];
        assert_eq!((kept.track_id.as_str(), kept.set_start_beat), ("one", 64.0));
        let bounced = &merged.placements[1];
        assert_eq!(bounced.track_id, "combined_one_two");
        assert_eq!(bounced.deck, "A");
        assert!((bounced.set_start_beat - 4.0).abs() < 1e-9);
        assert!((bounced.track_cue_in_beat - 4.0).abs() < 1e-9);
        assert!((bounced.duration_beats - 36.5).abs() < 1e-9);
        // The baked-in fader ramp went with its song.
        assert!(keyframes(&merged, &ParamTarget::DeckFader { deck: "A".into() }).is_empty());
        assert!(out.contains("lufs = -14.00"), "{out}");

        // Only songs can be replaced.
        let fx_id = mix.automations[0].keyframes[0].origin.as_ref().unwrap().stmt_id;
        assert!(replace_songs_with_track(src, &[fx_id], &BouncedTrack {
            track_id: "x", path: "x.flac", bpm: 120.0, downbeat_sec: 0.0, lufs: -14.0,
            deck: "A", start: 0.0, cue_in: 0.0, duration: 4.0,
        })
        .is_err());
    }
}
