/**
 * Which effects a range-clear removes.
 *
 * An effect is one run of keyframes on a parameter lane: from where the value leaves its
 * resting (default) value to where it comes back, or to the lane's last point, where every
 * effect ends (points are contained). Only effects lying wholly inside the range are cleared;
 * one that starts before it or ends after it is left alone.
 *
 * The script is edited a statement at a time (a `set`, a whole `ramp`, a preset, a template
 * call), so a statement goes only when every keyframe it makes, on any lane or deck, belongs
 * to a cleared effect. When a statement cannot go, the effects it touches stay whole.
 */
import type {
  AutomationTrack,
  CompiledMix,
  Keyframe,
  ParamTarget,
  TrackPlacement,
} from '../ipc/types';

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
  end: number;
}

/** A lane's effects, in order. */
export function effectRuns(track: AutomationTrack, splitByOwner = false): EffectRun[] {
  const rest = track.default_value;
  const atRest = (kf: Keyframe) => Math.abs(kf.value - rest) <= EPS * Math.max(1, Math.abs(rest));
  const groups: Keyframe[][] = [];
  let current: Keyframe[] = [];
  track.keyframes.forEach((kf, i) => {
    // Disconnected points or a stretch resting at the default between keyframes separate effects.
    const prev = i > 0 ? track.keyframes[i - 1] : undefined;
    const connected = prev
      ? (prev.connect_next ?? true) && (kf.connect_prev ?? true)
      : false;
    const ownerChanged =
      splitByOwner && prev !== undefined && (prev.origin?.song ?? null) !== (kf.origin?.song ?? null);
    if (current.length > 0 && (ownerChanged || !connected || (prev && atRest(prev) && atRest(kf)))) {
      groups.push(current);
      current = [];
    }
    current.push(kf);
  });
  if (current.length > 0) groups.push(current);
  return groups.map((keyframes) => ({
    keyframes,
    start: keyframes[0].time.beat,
    end: keyframes[keyframes.length - 1].time.beat,
  }));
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

/** Fixed-point closure resolving whole statements/template calls captured by `runs`. */
function resolveEffectSelection(mix: CompiledMix, initialRuns: EffectRun[]): EffectSelection {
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

  let runs = initialRuns;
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

/**
 * The effects lying wholly inside `[fromBeat, toBeat]` on `decks`, among lanes that
 * `includeTrack` accepts.
 */
export function selectEffectsInRange(
  mix: CompiledMix,
  fromBeat: number,
  toBeat: number,
  decks: string[],
  includeTrack: (track: AutomationTrack) => boolean,
): EffectSelection {
  const [lo, hi] = fromBeat <= toBeat ? [fromBeat, toBeat] : [toBeat, fromBeat];
  const runs: EffectRun[] = [];
  for (const track of mix.automations) {
    const deck = targetDeck(track.target);
    if (deck === null || !decks.includes(deck) || !includeTrack(track)) continue;
    for (const run of effectRuns(track)) {
      if (run.start >= lo - EPS && run.end <= hi + EPS) runs.push(run);
    }
  }
  return resolveEffectSelection(mix, runs);
}

/**
 * Effects belonging to `songs`, filtered by `includeTrack`. Captures both effects owned inside
 * each song's `play` block (exact `origin.song` match) and legacy deck-level effects wholly
 * inside that song's span, while never touching effects owned by other songs or shared outside.
 */
export function selectEffectsForSongs(
  mix: CompiledMix,
  songs: readonly TrackPlacement[],
  includeTrack: (track: AutomationTrack, song: TrackPlacement) => boolean,
): EffectSelection {
  if (songs.length === 0) {
    return { ids: [], keyframes: new Set(), effects: 0 };
  }
  const songById = new Map(songs.map((s) => [s.id, s]));
  const runs: EffectRun[] = [];

  for (const track of mix.automations) {
    const deck = targetDeck(track.target);
    if (deck === null) continue;
    for (const run of effectRuns(track, true)) {
      const ownerId = run.keyframes[0]?.origin?.song ?? null;
      if (ownerId !== null) {
        const song = songById.get(ownerId);
        if (song && song.deck === deck && includeTrack(track, song)) {
          runs.push(run);
        }
      } else {
        for (const song of songs) {
          if (
            song.deck === deck &&
            includeTrack(track, song) &&
            run.start >= song.set_start_beat - EPS &&
            run.end <= song.set_start_beat + song.duration_beats + EPS
          ) {
            runs.push(run);
            break;
          }
        }
      }
    }
  }

  return resolveEffectSelection(mix, runs);
}
