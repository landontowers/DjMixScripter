/**
 * Segment shapes, matching `CurveType::shape` in `mix-types` so a lane is drawn the way the
 * audio follows it, plus interactive S-curve drag tension helpers.
 */
import type { CurveType } from '../ipc/types';

export const STANDARD_SCURVE_TENSION = 1.65;
export const MIN_CURVE_TENSION = 1.0;
export const MAX_CURVE_TENSION = 12.0;

/** Fraction of the way from one point's value to the next at `u` (0..1) along the segment. */
export function curveShape(curve: CurveType, u: number): number {
  const t = Math.min(1, Math.max(0, u));
  if (curve === 'Linear') return t;
  if (curve === 'SCurve') return 0.5 - 0.5 * Math.cos(Math.PI * t);
  if (curve === 'Step') return t >= 1 ? 1 : 0;
  if ('SCurveWeighted' in curve) {
    const p = Math.min(16, Math.max(0.1, curve.SCurveWeighted.tension));
    if (Math.abs(p - 1.0) < 1e-6 || t <= 0 || t >= 1) return t;
    const a = Math.pow(t, p);
    const b = Math.pow(1 - t, p);
    return a / (a + b);
  }
  if ('Exponential' in curve) return Math.pow(t, Math.max(0.01, curve.Exponential.tension));
  return 1 - Math.pow(1 - t, Math.max(0.01, curve.Logarithmic.tension));
}

/** Extracts starting S-curve tension from an existing segment curve (`1.0` = Linear center). */
export function initialCurveTension(curve: CurveType): number {
  if (curve === 'SCurve') return STANDARD_SCURVE_TENSION;
  if (typeof curve === 'object' && 'SCurveWeighted' in curve) {
    return Math.min(MAX_CURVE_TENSION, Math.max(MIN_CURVE_TENSION, curve.SCurveWeighted.tension));
  }
  return MIN_CURVE_TENSION;
}

/** Shortest Euclidean distance (in px) from `(px, py)` to the infinite line through `(x0, y0)-(x1, y1)`. */
export function perpendicularDistToSegmentLine(
  px: number,
  py: number,
  x0: number,
  y0: number,
  x1: number,
  y1: number,
): number {
  const dx = x1 - x0;
  const dy = y1 - y0;
  const len = Math.hypot(dx, dy);
  if (len < 1e-6) return Math.hypot(px - x0, py - y0);
  return Math.abs(dy * (px - x0) - dx * (py - y0)) / len;
}

/**
 * Computes live S-curve tension from how far the pointer has moved away from (or back toward)
 * the unbent linear centerline. Pulling close to center (`<= 5px`) snaps back to `1.0` (Linear).
 */
export function draggedSCurveTension(opts: {
  initialTension: number;
  startDistPx: number;
  currentDistPx: number;
  pxPerTension?: number;
}): number {
  const scale = opts.pxPerTension ?? 28;
  if (opts.currentDistPx <= 5 && (opts.initialTension <= 1.05 || opts.startDistPx > 6)) {
    return MIN_CURVE_TENSION;
  }
  const raw = opts.initialTension + (opts.currentDistPx - opts.startDistPx) / scale;
  const clamped = Math.min(MAX_CURVE_TENSION, Math.max(MIN_CURVE_TENSION, raw));
  return clamped <= 1.05 ? MIN_CURVE_TENSION : Number(clamped.toFixed(2));
}

/** Converts a tension scalar into the corresponding `CurveType` for live preview rendering. */
export function curveTypeForTension(tension: number): CurveType {
  if (tension <= 1.05) return 'Linear';
  return { SCurveWeighted: { tension: Number(tension.toFixed(2)) } };
}

/** Formats DSL curve token (`"s_curve(2.40)"`), or `null` when straight `linear`. */
export function formatDslCurveForTension(tension: number): string | null {
  if (tension <= 1.05) return null;
  return `s_curve(${tension.toFixed(2)})`;
}
