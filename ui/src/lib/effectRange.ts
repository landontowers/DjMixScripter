/**
 * Which effects a range-clear removes.
 *
 * An effect is one run of keyframes on a parameter lane: from where the value leaves its
 * resting (default) value to where it comes back. A run that never comes back holds its last
 * value to the end of the mix. Only effects lying wholly inside the range are cleared; one
 * that starts before it or ends after it is left alone.
 *
 * The script is edited a statement at a time (a `set`, a whole `ramp`, a preset, a template
 * call), so a statement goes only when every keyframe it makes, on any lane or deck, belongs
 * to a cleared effect. When a statement cannot go, the effects it touches stay whole.
 */
import type { AutomationTrack, CompiledMix, Keyframe, ParamTarget } from '../ipc/types';

const EPS = 1e-6;

/** The deck a target belongs to, or null for mix-wide targets (tempo, crossfader, buses). */
export function targetDeck(t: ParamTarget): string | null {
  if (typeof t === 'string') return null;
  const inner = Object.values(t)[0] as { deck?: string };
  return inner.deck ?? null;
}

export interface EffectRun {
  keyframes: Keyframe[];
  start: number;
  /** Infinity when the effect holds to the end of the mix. */
  end: number;
}

/** A lane's effects, in order. */
export function effectRuns(track: AutomationTrack): EffectRun[] {
  const rest = track.default_value;
  const atRest = (kf: Keyframe) => Math.abs(kf.value - rest) <= EPS * Math.max(1, Math.abs(rest));
  const groups: Keyframe[][] = [];
  let current: Keyframe[] = [];
  track.keyframes.forEach((kf, i) => {
    // A stretch resting at the default between two keyframes separates two effects.
    if (current.length > 0 && atRest(track.keyframes[i - 1]) && atRest(kf)) {
      groups.push(current);
      current = [];
    }
    current.push(kf);
  });
  if (current.length > 0) groups.push(current);
  return groups.map((keyframes) => {
    const last = keyframes[keyframes.length - 1];
    return {
      keyframes,
      start: keyframes[0].time.beat,
      end: atRest(last) ? last.time.beat : Number.POSITIVE_INFINITY,
    };
  });
}

/** The script statement (or template call) a keyframe comes from, or null if none. */
function unitOf(kf: Keyframe): number | null {
  const o = kf.origin;
  if (!o) return null;
  if (o.template_call_id !== null) return o.template_call_id;
  return o.stmt_id > 0 ? o.stmt_id : null;
}

export interface EffectSelection {
  /** Statement and template-call ids to delete. */
  ids: number[];
  /** Keyframes that go with them. */
  keyframes: Set<Keyframe>;
  /** Number of effects cleared. */
  effects: number;
}

/**
 * The effects lying wholly inside `[fromBeat, toBeat]` on `decks`, among lanes that
 * `includeTrack` accepts. `mixEndBeat`: a range reaching it also takes effects that hold to
 * the end of the mix.
 */
export function selectEffectsInRange(
  mix: CompiledMix,
  fromBeat: number,
  toBeat: number,
  decks: string[],
  includeTrack: (track: AutomationTrack) => boolean,
  mixEndBeat: number,
): EffectSelection {
  const [lo, hi] = fromBeat <= toBeat ? [fromBeat, toBeat] : [toBeat, fromBeat];
  const reachesEnd = hi >= mixEndBeat - EPS;

  const unitKeyframes = new Map<number, Keyframe[]>();
  for (const track of mix.automations) {
    for (const kf of track.keyframes) {
      const unit = unitOf(kf);
      if (unit === null) continue;
      const list = unitKeyframes.get(unit);
      if (list) list.push(kf);
      else unitKeyframes.set(unit, [kf]);
    }
  }

  let runs: EffectRun[] = [];
  for (const track of mix.automations) {
    const deck = targetDeck(track.target);
    if (deck === null || !decks.includes(deck) || !includeTrack(track)) continue;
    for (const run of effectRuns(track)) {
      const endsInside = run.end === Number.POSITIVE_INFINITY ? reachesEnd : run.end <= hi + EPS;
      if (run.start >= lo - EPS && endsInside) runs.push(run);
    }
  }

  // Drop effects that share a statement with something staying, until nothing changes.
  for (;;) {
    const captured = new Set(runs.flatMap((r) => r.keyframes));
    const deletable = (kf: Keyframe) => {
      const unit = unitOf(kf);
      return unit !== null && unitKeyframes.get(unit)!.every((k) => captured.has(k));
    };
    const kept = runs.filter((r) => r.keyframes.every(deletable));
    if (kept.length === runs.length) {
      const ids = new Set<number>();
      for (const kf of captured) ids.add(unitOf(kf)!);
      return { ids: [...ids].sort((a, b) => a - b), keyframes: captured, effects: runs.length };
    }
    runs = kept;
  }
}
