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

/**
 * Computes synchronized target beats and decks for all selected placements when dragging `anchor`
 * to `(targetBeat, targetDeck)`, clamping horizontal and vertical deltas as a rigid group so no
 * placement goes negative or past the first/last deck and relative spacing stays intact.
 */
export function computeSyncedMoves(
  anchor: TrackPlacement,
  targetBeat: number,
  targetDeck: string,
  placements: readonly TrackPlacement[],
  selectedIds: readonly number[],
  decks: readonly string[],
): SyncedMoveResult {
  const idSet = new Set(selectedIds);
  idSet.add(anchor.id);
  const items = placements.filter((p) => idSet.has(p.id));
  if (items.length === 0) {
    return { deltaBeats: 0, deltaRow: 0, moves: [], byId: new Map() };
  }

  let minStart = Infinity;
  let minRow = Infinity;
  let maxRow = -Infinity;
  for (const p of items) {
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
  for (const p of items) {
    const row = Math.max(0, decks.indexOf(p.deck));
    const move: PlacementMoveTarget = {
      placementId: p.id,
      newDeck: decks[row + deltaRow] ?? p.deck,
      newStartBeat: Math.max(0, p.set_start_beat + deltaBeats),
    };
    moves.push(move);
    byId.set(p.id, move);
  }

  return { deltaBeats, deltaRow, moves, byId };
}
