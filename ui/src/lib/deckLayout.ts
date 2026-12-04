/**
 * Shared sizing constants and boundary-drag math for timeline deck rows so every deck
 * resizes together in lockstep from either the header splitter or the canvas divider.
 */

export const DECK_MIN_HEIGHT = 88;
export const DECK_MAX_HEIGHT = 480;
export const DECK_DEFAULT_HEIGHT = 164;

const AUTO_MIN_HEIGHT = 124;
const AUTO_MAX_HEIGHT = 220;

export function clampDeckHeight(px: number): number {
  if (!Number.isFinite(px)) return DECK_DEFAULT_HEIGHT;
  return Math.round(Math.min(DECK_MAX_HEIGHT, Math.max(DECK_MIN_HEIGHT, px)));
}

export function autoDeckHeight(availHeightPx: number, deckCount: number): number {
  if (!Number.isFinite(availHeightPx) || availHeightPx <= 0) return DECK_DEFAULT_HEIGHT;
  return Math.max(
    AUTO_MIN_HEIGHT,
    Math.min(AUTO_MAX_HEIGHT, Math.floor(availHeightPx / Math.max(1, deckCount))),
  );
}

/**
 * Computes the uniform deck height when dragging the bottom border of deck `boundaryIdx`
 * (0-indexed) by `deltaY` pixels so the dragged divider tracks the cursor 1:1.
 */
export function draggedDeckHeight(
  startHeight: number,
  deltaY: number,
  boundaryIdx: number,
): number {
  const divisor = Math.max(1, boundaryIdx + 1);
  return clampDeckHeight(startHeight + deltaY / divisor);
}

/**
 * Returns the 0-indexed deck whose bottom divider lies within `tolerancePx` of `y`,
 * or `null` when `y` is not near any deck's bottom edge.
 */
export function hitDeckBoundary(
  y: number,
  deckCount: number,
  laneHeight: number,
  tolerancePx = 4,
): number | null {
  if (!Number.isFinite(y) || !Number.isFinite(laneHeight) || laneHeight <= 0) return null;
  for (let idx = 0; idx < deckCount; idx++) {
    const boundaryY = (idx + 1) * laneHeight;
    if (Math.abs(y - boundaryY) <= tolerancePx) {
      return idx;
    }
  }
  return null;
}
