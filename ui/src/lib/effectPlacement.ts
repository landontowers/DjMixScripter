import type { AutomationTrack, TrackPlacement } from '../ipc/types';
import type { ManipSpec } from './manipSpecs';

export interface EffectBounds {
  minBeat: number;
  maxBeat: number;
  song?: TrackPlacement;
}

/**
 * Finds the placement on `deckId` covering `beat` (preferring the latest-starting clip if two overlap).
 */
export function findCoveringPlacement(
  placements: readonly TrackPlacement[],
  deckId: string,
  beat: number,
): TrackPlacement | undefined {
  let chosen: TrackPlacement | undefined;
  for (const p of placements) {
    if (p.deck !== deckId) continue;
    if (beat < p.set_start_beat || beat > p.set_start_beat + p.duration_beats) continue;
    if (!chosen || p.set_start_beat >= chosen.set_start_beat) {
      chosen = p;
    }
  }
  return chosen;
}

/**
 * Returns the allowed timeline beat bounds for placing a keyframe of `specKind` on `deckId` at
 * `rawBeat`, or `null` when no song covers that beat on the deck.
 */
export function effectPlacementBounds(
  _specKind: ManipSpec['kind'],
  deckId: string,
  rawBeat: number,
  placements: readonly TrackPlacement[],
  _maxBeats: number,
): EffectBounds | null {
  const song = findCoveringPlacement(placements, deckId, rawBeat);
  if (!song) return null;
  return {
    minBeat: song.set_start_beat,
    maxBeat: song.set_start_beat + song.duration_beats,
    song,
  };
}

/**
 * Computes `[minBeat, maxBeat]` when dragging an existing keyframe, keeping song-owned effects
 * inside their song's timeline span as well as ordered between neighboring keyframes.
 */
export function keyframeDragBounds(
  song: TrackPlacement | undefined,
  prevBeat: number | undefined,
  nextBeat: number | undefined,
  maxBeats: number,
): { minBeat: number; maxBeat: number } {
  const minBeat = Math.max(
    prevBeat !== undefined ? prevBeat + 0.05 : 0,
    song ? song.set_start_beat : 0,
  );
  const rawMax = Math.min(
    nextBeat !== undefined ? nextBeat - 0.05 : maxBeats,
    song ? song.set_start_beat + song.duration_beats : maxBeats,
  );
  return { minBeat, maxBeat: Math.max(minBeat, rawMax) };
}

/**
 * Returns placement bounds if clicking on `(deckId, rawBeat)` should start a 1st/2nd keyframe,
 * or `null` if no song covers that beat or the target song already has 2+ points.
 */
export function canDrawInitialPoints(
  specKind: ManipSpec['kind'],
  track: AutomationTrack | undefined,
  placements: readonly TrackPlacement[],
  deckId: string,
  rawBeat: number,
  maxBeats: number,
): EffectBounds | null {
  const bounds = effectPlacementBounds(specKind, deckId, rawBeat, placements, maxBeats);
  if (!bounds) return null;
  const songId = bounds.song!.id;
  const count = track?.keyframes.filter((kf) => kf.origin?.song === songId).length ?? 0;
  return count < 2 ? bounds : null;
}

/**
 * Clamps an edited keyframe beat inside its owning song on the timeline.
 */
export function clampBeatToSong(song: TrackPlacement | undefined, beat: number): number {
  if (!song) return Math.max(0, beat);
  return Math.max(song.set_start_beat, Math.min(song.set_start_beat + song.duration_beats, beat));
}
