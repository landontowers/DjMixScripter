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
    /// Deletes the statement line owning this keyframe.
    DeleteKeyframe {
        origin: AstOrigin,
    },
    /// Expands an `apply template(...)` call into explicit statements in place.
    UnrollTemplate {
        call_id: u64,
    },
}

/// Applies an `AstPatch` to the `.mix` source text, returning the updated script.
pub fn apply_patch(src: &str, patch: &AstPatch) -> Result<String, DslError> {
    if let AstPatch::UnrollTemplate { call_id } = patch {
        return unroll_template_in_source(src, *call_id);
    }

    let (start, end, replacement) = match patch {
        AstPatch::UnrollTemplate { .. } => unreachable!(),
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

        // Also test unrolling the exact tech_house_test.mix template and then updating a keyframe
        let real_src = include_str!("../../../examples/tech_house_test.mix");
        let real_ast = parse_script(real_src).unwrap();
        let real_mix = compile_script(&real_ast, &HashMap::new()).unwrap();
        let real_call_id = real_mix
            .automations
            .iter()
            .flat_map(|a| a.keyframes.iter())
            .find_map(|k| k.origin.as_ref().and_then(|o| o.template_call_id))
            .unwrap();
        let real_unrolled = apply_patch(real_src, &AstPatch::UnrollTemplate { call_id: real_call_id }).unwrap();
        let real_ast2 = parse_script(&real_unrolled).unwrap();
        let real_mix2 = compile_script(&real_ast2, &HashMap::new()).unwrap();
        assert!(!real_mix2.automations.is_empty());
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
                },
                replacement: "x".into(),
            }
        )
        .is_err());
    }
}
