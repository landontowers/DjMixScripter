import type { TrackPlacement } from '../ipc/types';

export interface PlacementMoveTarget {
  placementId: number;
  newDeck: string;
  newStartBeat: number;
}

export interface SyncedMoveResult {
  deltaBeats: number;
  deltaRow: number;
  moves: PlacementMoveTarget[];
  byId: Map<number, PlacementMoveTarget>;
}

/**
 * Toggles a placement ID in a multi-selection list while preserving insertion order.
 */
export function toggleSelectionId(selected: readonly number[], id: number): number[] {
  return selected.includes(id) ? selected.filter((item) => item !== id) : [...selected, id];
}

export interface SyncedMoveOptions {
  /** When true, every clip starting strictly after `anchor` shifts in beat time alongside it (on its own deck). */
  rippleFollowing?: boolean;
}

/**
 * Computes synchronized target beats and decks for all selected placements (plus optional later
 * clips in ripple mode) when dragging `anchor` to `(targetBeat, targetDeck)`, clamping deltas as
 * a rigid group so no placement goes negative or past the first/last deck.
 */
export function computeSyncedMoves(
  anchor: TrackPlacement,
  targetBeat: number,
  targetDeck: string,
  placements: readonly TrackPlacement[],
  selectedIds: readonly number[],
  decks: readonly string[],
  options?: SyncedMoveOptions,
): SyncedMoveResult {
  const idSet = new Set(selectedIds);
  idSet.add(anchor.id);
  const selectedItems = placements.filter((p) => idSet.has(p.id));
  if (selectedItems.length === 0) {
    return { deltaBeats: 0, deltaRow: 0, moves: [], byId: new Map() };
  }

  let minStart = Infinity;
  let minRow = Infinity;
  let maxRow = -Infinity;
  for (const p of selectedItems) {
    if (p.set_start_beat < minStart) minStart = p.set_start_beat;
    const row = Math.max(0, decks.indexOf(p.deck));
    if (row < minRow) minRow = row;
    if (row > maxRow) maxRow = row;
  }

  const minDeltaBeats = -minStart;
  const deltaBeats = Math.max(minDeltaBeats, targetBeat - anchor.set_start_beat) || 0;

  const anchorRow = Math.max(0, decks.indexOf(anchor.deck));
  const desiredRow = Math.max(0, decks.indexOf(targetDeck));
  const maxDeckRow = Math.max(0, decks.length - 1);
  const deltaRow = Math.max(-minRow, Math.min(maxDeckRow - maxRow, desiredRow - anchorRow)) || 0;

  const moves: PlacementMoveTarget[] = [];
  const byId = new Map<number, PlacementMoveTarget>();
  for (const p of selectedItems) {
    const row = Math.max(0, decks.indexOf(p.deck));
    const move: PlacementMoveTarget = {
      placementId: p.id,
      newDeck: decks[row + deltaRow] ?? p.deck,
      newStartBeat: Math.max(0, p.set_start_beat + deltaBeats),
    };
    moves.push(move);
    byId.set(p.id, move);
  }

  if (options?.rippleFollowing && Math.abs(deltaBeats) > 1e-6) {
    for (const p of placements) {
      if (byId.has(p.id)) continue;
      if (p.origin?.template_call_id !== null && p.origin?.template_call_id !== undefined) {
        continue;
      }
      if (p.set_start_beat > anchor.set_start_beat + 1e-6) {
        const move: PlacementMoveTarget = {
          placementId: p.id,
          newDeck: p.deck,
          newStartBeat: Math.max(0, p.set_start_beat + deltaBeats),
        };
        moves.push(move);
        byId.set(p.id, move);
      }
    }
  }

  return { deltaBeats, deltaRow, moves, byId };
}

export interface SelectionBox {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

/**
 * Returns the IDs of the songs a selection box contains, in mix order: a song is contained when
 * its whole span lies inside the box's beat range and the box reaches its deck's clip row.
 */
export function selectPlacementsInBox(
  placements: readonly TrackPlacement[],
  decks: readonly string[],
  box: SelectionBox,
  beatToX: (beat: number) => number,
  laneH: number,
  clipPadY: number,
): number[] {
  const left = Math.min(box.x0, box.x1);
  const right = Math.max(box.x0, box.x1);
  const top = Math.min(box.y0, box.y1);
  const bottom = Math.max(box.y0, box.y1);
  const ids: number[] = [];
  for (const p of placements) {
    const deckIdx = decks.indexOf(p.deck);
    if (deckIdx < 0) continue;
    const clipTop = deckIdx * laneH + clipPadY;
    const clipBottom = (deckIdx + 1) * laneH - clipPadY;
    if (clipBottom <= top || clipTop >= bottom) continue;
    const clipLeft = beatToX(p.set_start_beat);
    const clipRight = beatToX(p.set_start_beat + p.duration_beats);
    if (clipLeft < left - 0.5 || clipRight > right + 0.5) continue;
    ids.push(p.id);
  }
  return ids;
}
