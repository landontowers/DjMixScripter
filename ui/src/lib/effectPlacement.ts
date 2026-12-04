import type { AutomationTrack, Keyframe, TrackPlacement } from '../ipc/types';
import type { ManipSpec } from './manipSpecs';

export interface EffectBounds {
  minBeat: number;
  maxBeat: number;
  song?: TrackPlacement;
}

export interface ConnectCandidate {
  kf: Keyframe;
  kfIndex: number;
  left: Keyframe;
  right: Keyframe;
}

export interface KeyframeHit {
  track: AutomationTrack;
  kf: Keyframe;
  kfIndex: number;
  spec: ManipSpec;
  dist: number;
}

/**
 * Finds the closest keyframe node to pointer `(x, y)` within `maxDist` across `specs` on `deckId`.
 * Picking the closest node rather than the first node avoids accidentally grabbing an earlier
 * point (whose drag is capped at the later point) when two points sit close together on screen.
 */
export function findNearestKeyframeHit(
  automations: readonly AutomationTrack[],
  specs: readonly ManipSpec[],
  deckId: string,
  x: number,
  y: number,
  y0: number,
  laneH: number,
  beatToX: (beat: number) => number,
  valToY: (laneTop: number, laneHeight: number, norm: number) => number,
  maxDist = 12,
): KeyframeHit | null {
  let best: KeyframeHit | null = null;
  for (const spec of specs) {
    const track = automations.find((a) => spec.matches(a.target, deckId));
    if (!track) continue;
    for (let i = 0; i < track.keyframes.length; i++) {
      const kf = track.keyframes[i];
      const kx = beatToX(kf.time.beat);
      const ky = valToY(y0, laneH, spec.toNorm(kf.value));
      const d = Math.hypot(x - kx, y - ky);
      if (d >= maxDist) continue;
      const preferTie =
        best !== null &&
        Math.abs(d - best.dist) < 1e-6 &&
        ((x >= kx && kf.time.beat > best.kf.time.beat) ||
          (x < kx && kf.time.beat < best.kf.time.beat));
      if (!best || d < best.dist - 1e-6 || preferTie) {
        best = { track, kf, kfIndex: i, spec, dist: d };
      }
    }
  }
  return best;
}

/** Whether segment `(keyframes[idx], keyframes[idx + 1])` is connected by a line. */
export function isSegmentConnected(track: AutomationTrack, idx: number): boolean {
  if (idx < 0 || idx + 1 >= track.keyframes.length) return false;
  const a = track.keyframes[idx];
  const b = track.keyframes[idx + 1];
  return (a.connect_next ?? true) && (b.connect_prev ?? true);
}

/** Whether keyframe `idx` is isolated (not connected to either neighbor). */
export function isKeyframeUnconnected(track: AutomationTrack, idx: number): boolean {
  if (idx < 0 || idx >= track.keyframes.length) return false;
  return !isSegmentConnected(track, idx - 1) && !isSegmentConnected(track, idx);
}

/** Contiguous beat spans covered by connected multi-point effect regions on `track`. */
export function connectedRegions(track: AutomationTrack): Array<{ start: number; end: number }> {
  const regions: Array<{ start: number; end: number }> = [];
  let start: number | null = null;
  for (let i = 0; i < track.keyframes.length; i++) {
    const connNext = isSegmentConnected(track, i);
    if (connNext && start === null) {
      start = track.keyframes[i].time.beat;
    } else if (!connNext && start !== null) {
      regions.push({ start, end: track.keyframes[i].time.beat });
      start = null;
    }
  }
  return regions;
}

/**
 * Adjacent neighbor keyframes (`idx - 1` or `idx + 1`) that an unconnected keyframe at `idx`
 * may connect to when dragged onto them, restricted to the same owning song (or timeline).
 */
export function connectableNeighbors(track: AutomationTrack, kfIndex: number): ConnectCandidate[] {
  const kf = track.keyframes[kfIndex];
  if (!kf || !isKeyframeUnconnected(track, kfIndex)) return [];
  const songOf = (k: Keyframe) => k.origin?.song ?? null;
  const out: ConnectCandidate[] = [];
  if (kfIndex > 0) {
    const prev = track.keyframes[kfIndex - 1];
    if (songOf(prev) === songOf(kf)) {
      out.push({ kf: prev, kfIndex: kfIndex - 1, left: prev, right: kf });
    }
  }
  if (kfIndex + 1 < track.keyframes.length) {
    const next = track.keyframes[kfIndex + 1];
    if (songOf(next) === songOf(kf)) {
      out.push({ kf: next, kfIndex: kfIndex + 1, left: kf, right: next });
    }
  }
  return out;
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
 * Computes `[minBeat, maxBeat]` around an already-placed anchor keyframe on `song` so the second
 * click of two-point placement stays on that song without crossing neighboring keyframes.
 */
export function pendingPlacementBounds(
  track: AutomationTrack | undefined,
  song: TrackPlacement | undefined,
  anchorBeat: number,
  maxBeats: number,
): { minBeat: number; maxBeat: number } {
  const baseMin = song ? song.set_start_beat : 0;
  const baseMax = song ? song.set_start_beat + song.duration_beats : maxBeats;
  if (!track) return { minBeat: baseMin, maxBeat: baseMax };
  let prevBeat: number | undefined;
  let nextBeat: number | undefined;
  for (const kf of track.keyframes) {
    const b = kf.time.beat;
    if (Math.abs(b - anchorBeat) <= 1e-4) continue;
    if (b < anchorBeat) {
      if (prevBeat === undefined || b > prevBeat) prevBeat = b;
    } else if (nextBeat === undefined || b < nextBeat) {
      nextBeat = b;
    }
  }
  const minBeat = prevBeat !== undefined ? Math.max(baseMin, prevBeat + 0.05) : baseMin;
  const maxBeat = nextBeat !== undefined ? Math.min(baseMax, nextBeat - 0.05) : baseMax;
  return { minBeat, maxBeat: Math.max(minBeat, maxBeat) };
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
 * Returns placement bounds for creating a new unconnected point at `(deckId, rawBeat)` where no
 * connected effect region covers `rawBeat`, or `null` if no song covers that beat or an active
 * connected region already spans `rawBeat`.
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
  if (!track) return bounds;
  for (const r of connectedRegions(track)) {
    if (rawBeat >= r.start && rawBeat <= r.end) return null;
  }
  let prevBeat: number | undefined;
  let nextBeat: number | undefined;
  for (const kf of track.keyframes) {
    const b = kf.time.beat;
    if (b <= rawBeat) {
      if (prevBeat === undefined || b > prevBeat) prevBeat = b;
    } else if (nextBeat === undefined || b < nextBeat) {
      nextBeat = b;
    }
  }
  const minBeat = prevBeat !== undefined ? Math.max(bounds.minBeat, prevBeat + 0.05) : bounds.minBeat;
  const maxBeat = nextBeat !== undefined ? Math.min(bounds.maxBeat, nextBeat - 0.05) : bounds.maxBeat;
  if (minBeat > maxBeat) return null;
  return { minBeat, maxBeat, song: bounds.song };
}

/**
 * Clamps an edited keyframe beat inside its owning song on the timeline.
 */
export function clampBeatToSong(song: TrackPlacement | undefined, beat: number): number {
  if (!song) return Math.max(0, beat);
  return Math.max(song.set_start_beat, Math.min(song.set_start_beat + song.duration_beats, beat));
}
