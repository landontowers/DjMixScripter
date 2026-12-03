/**
 * Segment shapes, matching `CurveType::shape` in `mix-types` so a lane is drawn the way the
 * audio follows it.
 */
import type { CurveType } from '../ipc/types';

/** Fraction of the way from one point's value to the next at `u` (0..1) along the segment. */
export function curveShape(curve: CurveType, u: number): number {
  const t = Math.min(1, Math.max(0, u));
  if (curve === 'Linear') return t;
  if (curve === 'SCurve') return 0.5 - 0.5 * Math.cos(Math.PI * t);
  if (curve === 'Step') return t >= 1 ? 1 : 0;
  if ('Exponential' in curve) return Math.pow(t, Math.max(0.01, curve.Exponential.tension));
  return 1 - Math.pow(1 - t, Math.max(0.01, curve.Logarithmic.tension));
}
