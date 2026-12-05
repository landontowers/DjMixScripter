import type { TrackPlacement } from '../ipc/types';

export interface CombinableSplitSeam {
  left: TrackPlacement;
  right: TrackPlacement;
  seamBeat: number;
}

const SEAM_BEAT_EPS = 0.02;

/** Returns true if `(left, right)` is a continuous, unexpanded split of the same clip on one deck. */
export function isCombinableSplitPair(left: TrackPlacement, right: TrackPlacement): boolean {
  if (left.id === right.id || left.deck !== right.deck || left.track_id !== right.track_id) {
    return false;
  }
  if (
    left.origin?.template_call_id !== null &&
    left.origin?.template_call_id !== undefined
  ) {
    return false;
  }
  if (
    right.origin?.template_call_id !== null &&
    right.origin?.template_call_id !== undefined
  ) {
    return false;
  }
  if (left.pitch_mode !== right.pitch_mode || left.sync_mode !== right.sync_mode) {
    return false;
  }
  const bpmA = left.target_bpm ?? null;
  const bpmB = right.target_bpm ?? null;
  if ((bpmA === null) !== (bpmB === null)) {
    return false;
  }
  if (bpmA !== null && bpmB !== null && Math.abs(bpmA - bpmB) >= 1e-3) {
    return false;
  }
  if (Math.abs(left.gain_trim_db - right.gain_trim_db) >= 1e-4) {
    return false;
  }

  const timelineGap = Math.abs(left.set_start_beat + left.duration_beats - right.set_start_beat);
  const cueGap = Math.abs(left.track_cue_in_beat + left.duration_beats - right.track_cue_in_beat);
  return timelineGap < SEAM_BEAT_EPS && cueGap < SEAM_BEAT_EPS;
}

/** Collects all combinable split seams on `deckId`, ordered left-to-right. */
export function collectCombinableSplitSeams(
  placements: TrackPlacement[],
  deckId: string,
): CombinableSplitSeam[] {
  const onDeck = placements
    .filter((p) => p.deck === deckId)
    .slice()
    .sort((a, b) => a.set_start_beat - b.set_start_beat);

  const seams: CombinableSplitSeam[] = [];
  for (let i = 0; i < onDeck.length; i++) {
    const left = onDeck[i];
    for (let j = 0; j < onDeck.length; j++) {
      if (i === j) continue;
      const right = onDeck[j];
      if (isCombinableSplitPair(left, right)) {
        seams.push({ left, right, seamBeat: right.set_start_beat });
        break;
      }
    }
  }
  return seams;
}

/** Returns the closest combinable split seam within `tolerancePx` of canvas coordinate `x`. */
export function findHitSplitSeam(
  placements: TrackPlacement[],
  deckId: string,
  x: number,
  beatToX: (beat: number) => number,
  tolerancePx = 8,
): CombinableSplitSeam | null {
  let best: CombinableSplitSeam | null = null;
  let bestDist = tolerancePx;
  for (const seam of collectCombinableSplitSeams(placements, deckId)) {
    const d = Math.abs(x - beatToX(seam.seamBeat));
    if (d < bestDist) {
      bestDist = d;
      best = seam;
    }
  }
  return best;
}

/**
 * Groups selected placements into contiguous combinable sequences on the same deck (length >= 2).
 */
export function findCombinableChains(placements: readonly TrackPlacement[]): TrackPlacement[][] {
  const byDeck = new Map<string, TrackPlacement[]>();
  for (const p of placements) {
    const list = byDeck.get(p.deck) ?? [];
    list.push(p);
    byDeck.set(p.deck, list);
  }

  const chains: TrackPlacement[][] = [];
  for (const list of byDeck.values()) {
    list.sort((a, b) => a.set_start_beat - b.set_start_beat);
    let current: TrackPlacement[] = [];
    for (const p of list) {
      if (current.length === 0) {
        current = [p];
        continue;
      }
      if (isCombinableSplitPair(current[current.length - 1], p)) {
        current.push(p);
      } else {
        if (current.length >= 2) chains.push(current);
        current = [p];
      }
    }
    if (current.length >= 2) chains.push(current);
  }
  return chains;
}

/**
 * Returns non-template placements whose span straddles `beat` cleanly inside `marginBeats`.
 */
export function findPlacementsStraddlingBeat(
  placements: readonly TrackPlacement[],
  beat: number,
  marginBeats = 0.0625,
): TrackPlacement[] {
  return placements.filter(
    (p) =>
      (p.origin?.template_call_id === null || p.origin?.template_call_id === undefined) &&
      beat >= p.set_start_beat + marginBeats &&
      beat <= p.set_start_beat + p.duration_beats - marginBeats,
  );
}
