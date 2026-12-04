/**
 * Deterministic, collision-free (for typical set sizes) color assignment per song (`track_id`),
 * shared between the main waveform clips, the bottom overview minimap, and the clip inspector.
 */
import type { CompiledMix } from '../ipc/types';

export interface SongColor {
  hex: string;
  rgbNorm: [number, number, number];
  fill: string;
  selectedFill: string;
  minimapFill: string;
  minimapSelectedFill: string;
}

const RGB_PALETTE: [string, number, number, number][] = [
  ['#38bdf8', 56, 189, 248], // Sky Blue
  ['#10b981', 16, 185, 129], // Emerald
  ['#a855f7', 168, 85, 247], // Violet
  ['#ec4899', 236, 72, 153], // Pink
  ['#eab308', 234, 179, 8], // Gold
  ['#14b8a6', 20, 184, 166], // Teal
  ['#6366f1', 99, 102, 241], // Indigo
  ['#84cc16', 132, 204, 22], // Lime
  ['#d946ef', 217, 70, 239], // Fuchsia
  ['#06b6d4', 6, 182, 212], // Cyan
];

function makeColor([hex, r, g, b]: [string, number, number, number]): SongColor {
  return {
    hex,
    rgbNorm: [r / 255, g / 255, b / 255],
    fill: `rgba(${r}, ${g}, ${b}, 0.13)`,
    selectedFill: `rgba(${r}, ${g}, ${b}, 0.25)`,
    minimapFill: `rgba(${r}, ${g}, ${b}, 0.56)`,
    minimapSelectedFill: `rgba(${r}, ${g}, ${b}, 0.88)`,
  };
}

export const SONG_PALETTE: SongColor[] = RGB_PALETTE.map(makeColor);
export const DEFAULT_SONG_COLOR: SongColor = SONG_PALETTE[0];

export function songColorByIndex(index: number): SongColor {
  const len = SONG_PALETTE.length;
  const idx = ((Math.trunc(index) % len) + len) % len;
  return SONG_PALETTE[idx];
}

/**
 * Maps every `track_id` in `mix` to a stable `SongColor` using placement declaration
 * order (`placement.id`) followed by any remaining declared tracks.
 */
export function buildSongColorMap(
  mix: Pick<CompiledMix, 'tracks' | 'placements'> | null | undefined,
): Map<string, SongColor> {
  const map = new Map<string, SongColor>();
  if (!mix) return map;

  const orderedPlacements = [...mix.placements].sort((a, b) => a.id - b.id);
  for (const p of orderedPlacements) {
    if (!map.has(p.track_id)) {
      map.set(p.track_id, songColorByIndex(map.size));
    }
  }

  for (const trackId of Object.keys(mix.tracks).sort()) {
    if (!map.has(trackId)) {
      map.set(trackId, songColorByIndex(map.size));
    }
  }

  return map;
}
