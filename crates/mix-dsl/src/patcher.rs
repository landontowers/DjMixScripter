use mix_types::AstOrigin;

use crate::error::DslError;

/// Bidirectional GUI -> DSL patch operations that preserve formatting and comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AstPatch {
    /// Replaces an arbitrary AST span (e.g. a keyframe value+time or a template argument).
    ReplaceSpan {
        byte_start: usize,
        byte_end: usize,
        replacement: String,
    },
    /// Updates a keyframe's `AstOrigin` span with new DSL text (e.g. `"65% at 03:12.000s"`).
    UpdateKeyframe {
        origin: AstOrigin,
        replacement: String,
    },
    /// Deletes the statement owning this keyframe (a whole `ramp` for either of its points).
    DeleteKeyframe {
        origin: AstOrigin,
    },
    /// Deletes timeline statements by id, at any depth (song effects, `at` blocks, template
    /// calls). `at` blocks left empty go too.
    DeleteStatements {
        ids: Vec<u64>,
    },
    /// Expands an `apply template(...)` call into explicit statements in place.
    UnrollTemplate {
        call_id: u64,
    },
}

/// Applies an `AstPatch` to the `.mix` source text, returning the updated script.
pub fn apply_patch(src: &str, patch: &AstPatch) -> Result<String, DslError> {
    match patch {
        AstPatch::UnrollTemplate { call_id } => return unroll_template_in_source(src, *call_id),
        AstPatch::DeleteStatements { ids } => return crate::song_edit::delete_statements(src, ids),
        AstPatch::DeleteKeyframe { origin } if origin.template_call_id.is_none() && origin.stmt_id != 0 => {
            return crate::song_edit::delete_statements(src, &[origin.stmt_id]);
        }
        _ => {}
    }

    let (start, end, replacement) = match patch {
        AstPatch::UnrollTemplate { .. } | AstPatch::DeleteStatements { .. } => unreachable!(),
        AstPatch::ReplaceSpan {
            byte_start,
            byte_end,
            replacement,
        } => (*byte_start, *byte_end, replacement.as_str()),
        AstPatch::UpdateKeyframe {
            origin,
            replacement,
        } => {
            if origin.template_call_id.is_some() {
                return Err(DslError::Patch(
                    "cannot directly patch keyframe inside an unexpanded template; unroll template first".into(),
                ));
            }
            (origin.byte_start, origin.byte_end, replacement.as_str())
        }
        AstPatch::DeleteKeyframe { origin } => {
            if origin.template_call_id.is_some() {
                return Err(DslError::Patch(
                    "cannot directly delete keyframe inside an unexpanded template; unroll template first".into(),
                ));
            }
            if origin.byte_start > src.len() {
                return Err(DslError::Patch("delete origin out of bounds".into()));
            }
            let line_start = src[..origin.byte_start]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let line_end = src[origin.byte_start..]
                .find('\n')
                .map(|i| origin.byte_start + i + 1)
                .unwrap_or(src.len());
            (line_start, line_end, "")
        }
    };

    if start > end || end > src.len() {
        return Err(DslError::Patch(format!(
            "patch span {start}..{end} out of bounds (len {})",
            src.len()
        )));
    }
    if !src.is_char_boundary(start) || !src.is_char_boundary(end) {
        return Err(DslError::Patch("patch span is not on UTF-8 char boundary".into()));
    }

    let mut out = String::with_capacity(src.len() - (end - start) + replacement.len());
    out.push_str(&src[..start]);
    out.push_str(replacement);
    out.push_str(&src[end..]);
    Ok(out)
}

fn unroll_template_in_source(src: &str, call_id: u64) -> Result<String, DslError> {
    use crate::ast::{Expr, TimelineStmt, TopItem};
    use crate::parser::parse_script;
    use std::collections::HashMap;

    let ast = parse_script(src)?;
    let mut templates = HashMap::new();
    let mut target_call = None;

    fn find_call<'a>(
        stmts: &'a [crate::ast::Spanned<TimelineStmt>],
        call_id: u64,
    ) -> Option<(crate::lexer::Span, &'a crate::ast::ApplyTemplateStmt)> {
        for s in stmts {
            if s.id == call_id {
                if let TimelineStmt::ApplyTemplate(app) = &s.node {
                    return Some((s.span, app));
                }
            }
            if let TimelineStmt::At(at_blk) = &s.node {
                if let Some(found) = find_call(&at_blk.body, call_id) {
                    return Some(found);
                }
            }
        }
        None
    }

    for item in &ast.items {
        match &item.node {
            TopItem::Template(t) => {
                templates.insert(t.name.clone(), t);
            }
            TopItem::Timeline(stmts) => {
                if let Some(found) = find_call(stmts, call_id) {
                    target_call = Some(found);
                }
            }
            _ => {}
        }
    }

    let (call_span, app) = target_call
        .ok_or_else(|| DslError::Patch(format!("template call id {call_id} not found")))?;
    let tpl = templates
        .get(&app.template_name)
        .ok_or_else(|| DslError::Patch(format!("template '{}' not found", app.template_name)))?;

    let mut subs: HashMap<String, String> = HashMap::new();
    for p in &tpl.params {
        if let Some(def) = &p.default {
            subs.insert(p.name.clone(), src[def.span.start..def.span.end].to_string());
        }
    }
    for arg in &app.args {
        subs.insert(
            arg.name.clone(),
            src[arg.value.span.start..arg.value.span.end].to_string(),
        );
    }

    // Preserve indentation of the `apply ...` line
    let line_start = src[..call_span.start]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let indent: String = src[line_start..call_span.start]
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();

    let mut expanded_lines = Vec::new();
    for (idx, stmt) in tpl.body.iter().enumerate() {
        let raw_line = &src[stmt.span.start..stmt.span.end];
        let substituted = substitute_identifiers(raw_line, &subs);
        // Also evaluate simple arithmetic like `32*0.5` -> `16` if possible? Keep raw valid expr; parser handles arithmetic!
        let _ = Expr::Ident; // keep import used
        if idx == 0 {
            expanded_lines.push(substituted);
        } else {
            expanded_lines.push(format!("{indent}{substituted}"));
        }
    }

    let replacement = expanded_lines.join("\n");
    let mut out = String::with_capacity(src.len() + replacement.len());
    out.push_str(&src[..call_span.start]);
    out.push_str(&replacement);
    out.push_str(&src[call_span.end..]);
    Ok(out)
}

fn substitute_identifiers(text: &str, subs: &std::collections::HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut prev_word = String::new();
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            // Never replace DSL keywords (e.g. `curve` in `curve curve`, `set`, `deck`, `at`, `from`, `to`)
            let is_kw = matches!(word, "ramp" | "from" | "at" | "to" | "set" | "deck" | "bus")
                || (word == "curve" && prev_word != "curve");
            if !is_kw {
                if let Some(val) = subs.get(word) {
                    out.push_str(val);
                    prev_word = word.to_string();
                    continue;
                }
            }
            out.push_str(word);
            prev_word = word.to_string();
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use mix_types::ParamTarget;

    use super::*;
    use crate::compiler::compile_script;
    use crate::parser::parse_script;

    #[test]
    fn patches_keyframe_in_place_preserving_comments() {
        let src = "# Keep this comment!\ntimeline {\n  ramp deck[A].fader from 50% at 0b to 100% at 8b\n}\n";
        let ast = parse_script(src).unwrap();
        let mix = compile_script(&ast, &HashMap::new()).unwrap();

        let fader_track = mix
            .automations
            .iter()
            .find(|a| a.target == ParamTarget::DeckFader { deck: "A".into() })
            .unwrap();
        let kf0_origin = fader_track.keyframes[0].origin.clone().unwrap();

        let patched = apply_patch(
            src,
            &AstPatch::UpdateKeyframe {
                origin: kf0_origin,
                replacement: "75% at 2b".into(),
            },
        )
        .unwrap();

        assert!(patched.starts_with("# Keep this comment!"));
        assert!(patched.contains("from 75% at 2b to 100% at 8b"));

        let re_ast = parse_script(&patched).unwrap();
        let re_mix = compile_script(&re_ast, &HashMap::new()).unwrap();
        let re_fader = re_mix
            .automations
            .iter()
            .find(|a| a.target == ParamTarget::DeckFader { deck: "A".into() })
            .unwrap();
        assert!((re_fader.keyframes[0].value - 0.75).abs() < 1e-9);
    }

    #[test]
    fn patches_set_param_keyframe_in_place_cleanly() {
        let src = "timeline {\n  set deck[A].fader = 50% at 4.00b\n}\n";
        let ast = parse_script(src).unwrap();
        let mix = compile_script(&ast, &HashMap::new()).unwrap();
        let track = &mix.automations[0];
        let origin = track.keyframes[0].origin.clone().unwrap();

        let patched = apply_patch(
            src,
            &AstPatch::UpdateKeyframe {
                origin: origin.clone(),
                replacement: "80% at 6.00b".into(),
            },
        )
        .unwrap();
        assert_eq!(patched, "timeline {\n  set deck[A].fader = 80% at 6.00b\n}\n");
        let re_ast = parse_script(&patched).unwrap();
        let re_mix = compile_script(&re_ast, &HashMap::new()).unwrap();
        assert!((re_mix.automations[0].keyframes[0].value - 0.80).abs() < 1e-9);

        let deleted = apply_patch(&patched, &AstPatch::DeleteKeyframe { origin }).unwrap();
        assert_eq!(deleted, "timeline {\n}\n");
    }

    #[test]
    fn unrolls_template_call_into_editable_ramps() {
        let src = r#"
template swap(from_deck, to_deck, bars = 16, curve = s_curve) {
  ramp deck[to_deck].fader from 0% at +0b to 100% at +bars*0.5b curve curve
  ramp deck[from_deck].fader from 100% at +bars*0.5b to 0% at +bars*1b curve curve
}
timeline {
  at bar 5.1 {
    apply swap(from_deck = A, to_deck = B, bars = 32)
  }
}
"#;
        let ast = parse_script(src).unwrap();
        let mix = compile_script(&ast, &HashMap::new()).unwrap();
        let call_id = mix.automations[0].keyframes[0]
            .origin
            .as_ref()
            .unwrap()
            .template_call_id
            .unwrap();

        let unrolled = apply_patch(src, &AstPatch::UnrollTemplate { call_id }).unwrap();
        assert!(!unrolled.contains("apply swap"));
        assert!(unrolled.contains("ramp deck[B].fader"));
        assert!(unrolled.contains("ramp deck[A].fader"));

        let re_ast = parse_script(&unrolled).unwrap();
        let re_mix = compile_script(&re_ast, &HashMap::new()).unwrap();
        assert!(re_mix.automations[0].keyframes[0]
            .origin
            .as_ref()
            .unwrap()
            .template_call_id
            .is_none());
    }

    /// A self-contained, project-shaped script (comments, set block, tracks, preset,
    /// multi-parameter template, nested `at` blocks) so the test never depends on local files.
    const PROJECT_SCRIPT: &str = r#"
# Two-deck tech house transition
set {
  sample_rate = 48000
  target_lufs = -14.0
  initial_bpm = 124.0
}

track t1 "music/track_one.flac" {
  bpm = 124.0
  downbeat = 0:00.412s
}

track t2 "music/track_two.flac" {
  bpm = 124.0
  downbeat = 0:01.105s
}

preset warm_hpf : filter {
  mode = hpf
  resonance = 0.9
}

template bass_swap(from_deck, to_deck, bars = 16, curve = s_curve) {
  ramp deck[to_deck].fader   from 0%   at +0b            to 100% at +bars*2b   curve curve
  ramp deck[from_deck].eq.low from 100% at +bars*2b-1b to 0%   at +bars*2b+1b curve linear
  ramp deck[to_deck].eq.low   from 0%   at +bars*2b-1b to 100% at +bars*2b+1b curve linear
  ramp deck[from_deck].fader from 100% at +bars*2b     to 0%   at +bars*4b   curve curve
}

timeline {
  play t1 on deck A at bar 1.1 { duration = 128b }
  play t2 on deck B at bar 17.1 { cue_in = 16b duration = 128b }

  # The transition itself
  at bar 17.1 {
    apply bass_swap(from_deck = A, to_deck = B, bars = 8)
    use preset warm_hpf on deck B
    ramp deck[B].filter.cutoff from 800Hz at +0b to 20Hz at +16b curve log
  }
}
"#;

    /// `(target, [(sample, value)])` for every automation, sorted, ignoring AST origins.
    fn automation_values(mix: &mix_types::CompiledMix) -> Vec<(String, Vec<(u64, i64)>)> {
        let mut out: Vec<(String, Vec<(u64, i64)>)> = mix
            .automations
            .iter()
            .map(|a| {
                let kfs = a
                    .keyframes
                    .iter()
                    .map(|k| (k.time.sample, (k.value * 1e9).round() as i64))
                    .collect();
                (format!("{:?}", a.target), kfs)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn unrolls_template_in_full_project_script_then_patches_unrolled_keyframe() {
        let ast = parse_script(PROJECT_SCRIPT).unwrap();
        let mix = compile_script(&ast, &HashMap::new()).unwrap();
        let call_id = mix
            .automations
            .iter()
            .flat_map(|a| a.keyframes.iter())
            .find_map(|k| k.origin.as_ref().and_then(|o| o.template_call_id))
            .unwrap();

        let unrolled = apply_patch(PROJECT_SCRIPT, &AstPatch::UnrollTemplate { call_id }).unwrap();
        assert!(!unrolled.contains("apply bass_swap"));
        assert!(unrolled.contains("# The transition itself"));
        assert!(unrolled.contains("use preset warm_hpf on deck B"));

        // Unrolling must not change what the mix sounds like.
        let unrolled_mix = compile_script(&parse_script(&unrolled).unwrap(), &HashMap::new()).unwrap();
        assert_eq!(automation_values(&mix), automation_values(&unrolled_mix));
        assert!(unrolled_mix
            .automations
            .iter()
            .flat_map(|a| a.keyframes.iter())
            .all(|k| k.origin.as_ref().is_none_or(|o| o.template_call_id.is_none())));

        // Unrolled keyframes are now individually editable.
        let fader_b = unrolled_mix
            .automations
            .iter()
            .find(|a| a.target == ParamTarget::DeckFader { deck: "B".into() })
            .unwrap();
        let origin = fader_b.keyframes[1].origin.clone().unwrap();
        let edited = apply_patch(
            &unrolled,
            &AstPatch::UpdateKeyframe {
                origin,
                replacement: "90% at +12b".into(),
            },
        )
        .unwrap();
        let edited_mix = compile_script(&parse_script(&edited).unwrap(), &HashMap::new()).unwrap();
        let edited_fader_b = edited_mix
            .automations
            .iter()
            .find(|a| a.target == ParamTarget::DeckFader { deck: "B".into() })
            .unwrap();
        assert!((edited_fader_b.keyframes[1].value - 0.90).abs() < 1e-9);
        assert!((edited_fader_b.keyframes[1].time.beat - (64.0 + 12.0)).abs() < 1e-9);
    }

    #[test]
    fn rejects_invalid_spans_and_template_keyframes() {
        assert!(apply_patch("abc", &AstPatch::ReplaceSpan { byte_start: 2, byte_end: 10, replacement: "x".into() }).is_err());
        assert!(apply_patch(
            "abc",
            &AstPatch::UpdateKeyframe {
                origin: AstOrigin {
                    node_id: 1,
                    byte_start: 0,
                    byte_end: 1,
                    template_call_id: Some(99),
                    stmt_id: 1,
                    song: None,
                },
                replacement: "x".into(),
            }
        )
        .is_err());
    }

    #[test]
    fn deletes_single_keyframe_statement_and_updates_song_keyframe() {
        let src = r#"
track t1 "a.flac" { bpm = 120.0 }
timeline {
  play t1 on deck A at 0b {
    duration = 32b
    set eq.low = 0% at 8b
    ramp fader from 100% at 16b to 0% at 24b curve linear
  }
}
"#;
        let mix = compile_script(&parse_script(src).unwrap(), &HashMap::new()).unwrap();
        let low = mix
            .automations
            .iter()
            .find(|a| matches!(&a.target, ParamTarget::DeckEq { band: mix_types::EqBand::Low, .. }))
            .unwrap();
        let updated = apply_patch(
            src,
            &AstPatch::UpdateKeyframe {
                origin: low.keyframes[0].origin.clone().unwrap(),
                replacement: "25% at 10b".into(),
            },
        )
        .unwrap();
        assert!(updated.contains("set eq.low = 25% at 10b"));

        let deleted = apply_patch(
            &updated,
            &AstPatch::DeleteKeyframe {
                origin: compile_script(&parse_script(&updated).unwrap(), &HashMap::new())
                    .unwrap()
                    .automations
                    .iter()
                    .find(|a| matches!(&a.target, ParamTarget::DeckEq { band: mix_types::EqBand::Low, .. }))
                    .unwrap()
                    .keyframes[0]
                    .origin
                    .clone()
                    .unwrap(),
            },
        )
        .unwrap();
        assert!(!deleted.contains("eq.low"));
        assert!(deleted.contains("ramp fader"));
    }
}
