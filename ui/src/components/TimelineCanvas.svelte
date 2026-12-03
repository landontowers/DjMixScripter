<script lang="ts">
  import { onMount } from 'svelte';
  import { open, save } from '@tauri-apps/plugin-dialog';
  import DeckHeaderColumn from './DeckHeaderColumn.svelte';
  import MinimapNavBar from './MinimapNavBar.svelte';
  import { MANIP_SPECS, type ManipSpec } from '../lib/manipSpecs';
  import { curveShape } from '../lib/curves';
  import { selectEffectsInRange, targetDeck, type EffectSelection } from '../lib/effectRange';
  import { projectStore } from '../stores/project.svelte';
  import { uiStore } from '../stores/ui.svelte';
  import type { AutomationTrack, Keyframe, TrackPlacement } from '../ipc/types';

  const RULER_H = 26;
  const TEMPO_H = 22;
  const HEADER_H = RULER_H + TEMPO_H;
  const CLIP_PAD_Y = 4;

  let headerCanvasEl = $state<HTMLCanvasElement | null>(null);
  let lanesCanvasEl = $state<HTMLCanvasElement | null>(null);
  let scrollWrapEl = $state<HTMLDivElement | null>(null);
  let lanesStageEl = $state<HTMLDivElement | null>(null);

  let hoverCursor = $state<
    'default' | 'crosshair' | 'grab' | 'ns-resize' | 'move' | 'ew-resize' | 'col-resize'
  >('default');

  let draggingRuler = $state<
    | { mode: 'scrub' }
    | { mode: 'inout'; anchorBeat: number }
    | null
  >(null);

  let draggingLoop = $state<{
    placement: TrackPlacement;
    anchorBeat: number;
    startBeat: number;
    endBeat: number;
  } | null>(null);

  let draggingPlacement = $state<{
    placement: TrackPlacement;
    targetDeck: string;
    grabOffsetBeats: number;
    beat: number;
    startX: number;
    startY: number;
    hasDragged: boolean;
  } | null>(null);

  // Shift+drag on the lanes: a window; effects lying wholly inside it are cleared on release.
  let draggingClear = $state<{
    anchorBeat: number;
    beat: number;
    anchorDeck: number;
    deck: number;
  } | null>(null);

  let draggingTrim = $state<{
    placement: TrackPlacement;
    side: 'left' | 'right';
    startBeat: number;
    cueInBeat: number;
    durationBeats: number;
    minFullBeat: number;
    maxFullBeat: number;
    hasDragged: boolean;
  } | null>(null);

  let draggingKf = $state<
    | {
        mode: 'keyframe';
        deckId: string;
        spec: ManipSpec;
        track: AutomationTrack;
        kf: Keyframe;
        kfIndex: number;
        minBeat: number;
        maxBeat: number;
        beat: number;
        norm: number;
        startX: number;
        startY: number;
        hasDragged: boolean;
      }
    | {
        mode: 'line';
        deckId: string;
        spec: ManipSpec;
        minBeat: number;
        maxBeat: number;
        beat: number;
        norm: number;
        startX: number;
        startY: number;
        hasDragged: boolean;
      }
    | null
  >(null);

  function visibleSpecs(): ManipSpec[] {
    if (projectStore.activeManipulation === 'all') return MANIP_SPECS;
    return MANIP_SPECS.filter((s) => s.kind === projectStore.activeManipulation);
  }

  function beatToX(beat: number, pxPerBeat: number): number {
    return (beat - uiStore.viewStartBeat) * pxPerBeat;
  }

  function xToBeat(x: number, pxPerBeat: number): number {
    return uiStore.viewStartBeat + x / pxPerBeat;
  }

  function valToY(laneTop: number, laneH: number, norm: number): number {
    const pad = 10;
    return laneTop + laneH - pad - norm * (laneH - pad * 2);
  }

  function yToNorm(laneTop: number, laneH: number, y: number): number {
    const pad = 10;
    return Math.min(1, Math.max(0, (laneTop + laneH - pad - y) / Math.max(1, laneH - pad * 2)));
  }

  /** Mix beat of a song's beat 0 (its first downbeat): its effects are timed from here. */
  function songZeroBeat(p: TrackPlacement): number {
    return p.set_start_beat - p.track_cue_in_beat;
  }

  /** The song whose `play` block owns a keyframe, if any. */
  function owningSong(kf: Keyframe): TrackPlacement | undefined {
    const id = kf.origin?.song;
    if (id === null || id === undefined) return undefined;
    return projectStore.snapshot?.compiled.placements.find((p) => p.id === id);
  }

  /** The script's beat notation: `150b`, `150.5b`. */
  function fmtBeats(beat: number): string {
    return `${Math.max(0, beat).toFixed(4).replace(/0+$/, '').replace(/\.$/, '')}b`;
  }

  /** What the range-clear window currently covers. */
  function clearWindow() {
    if (!draggingClear) return null;
    return {
      lo: Math.min(draggingClear.anchorBeat, draggingClear.beat),
      hi: Math.max(draggingClear.anchorBeat, draggingClear.beat),
      firstDeck: Math.min(draggingClear.anchorDeck, draggingClear.deck),
      lastDeck: Math.max(draggingClear.anchorDeck, draggingClear.deck),
    };
  }

  /** The effects the range-clear window would remove (only those wholly inside it). */
  function clearSelection(): EffectSelection | null {
    const snap = projectStore.snapshot;
    const win = clearWindow();
    if (!snap || !win) return null;
    const decks = snap.compiled.decks.slice(win.firstDeck, win.lastDeck + 1);
    // With one parameter shown, only its lanes are cleared; with all shown, every effect lane.
    const specs = visibleSpecs();
    const include =
      projectStore.activeManipulation === 'all'
        ? () => true
        : (t: AutomationTrack) => specs.some((s) => s.matches(t.target, targetDeck(t.target) ?? ''));
    return selectEffectsInRange(snap.compiled, win.lo, win.hi, decks, include);
  }

  function distToSegment(
    px: number,
    py: number,
    x1: number,
    y1: number,
    x2: number,
    y2: number,
  ): number {
    const dx = x2 - x1;
    const dy = y2 - y1;
    const lenSq = dx * dx + dy * dy;
    if (lenSq === 0) return Math.hypot(px - x1, py - y1);
    const t = Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / lenSq));
    return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
  }

  /** Distance from (px, py) to the lane segment from `k0` to `k1`, in the shape it is drawn. */
  function distToCurve(
    px: number,
    py: number,
    spec: ManipSpec,
    y0: number,
    laneH: number,
    k0: Keyframe,
    k1: Keyframe,
    pxPerBeat: number,
  ): number {
    const xa = beatToX(k0.time.beat, pxPerBeat);
    const xb = beatToX(k1.time.beat, pxPerBeat);
    if (px < Math.min(xa, xb) - 12 || px > Math.max(xa, xb) + 12) return Infinity;
    const yOf = (v: number) => valToY(y0, laneH, spec.toNorm(v));
    if (k0.curve === 'Step') {
      return Math.min(
        distToSegment(px, py, xa, yOf(k0.value), xb, yOf(k0.value)),
        distToSegment(px, py, xb, yOf(k0.value), xb, yOf(k1.value)),
      );
    }
    const steps = Math.min(256, Math.max(1, Math.ceil(Math.abs(xb - xa) / 3)));
    let best = Number.POSITIVE_INFINITY;
    let lx = xa;
    let ly = yOf(k0.value);
    for (let k = 1; k <= steps; k++) {
      const u = k / steps;
      const nx = xa + (xb - xa) * u;
      const ny = yOf(k0.value + (k1.value - k0.value) * curveShape(k0.curve, u));
      best = Math.min(best, distToSegment(px, py, lx, ly, nx, ny));
      lx = nx;
      ly = ny;
    }
    return best;
  }

  function evalMixBpmAtBeat(beat: number): number {
    const snap = projectStore.snapshot;
    if (!snap) return 128;
    const tempoAuto = snap.compiled.automations.find((a) => a.target === 'MasterTempoBpm');
    if (tempoAuto && tempoAuto.keyframes.length > 0) {
      const kfs = tempoAuto.keyframes;
      if (beat <= kfs[0].time.beat) return kfs[0].value;
      if (beat >= kfs[kfs.length - 1].time.beat) return kfs[kfs.length - 1].value;
      for (let i = 0; i < kfs.length - 1; i++) {
        const k0 = kfs[i];
        const k1 = kfs[i + 1];
        if (beat >= k0.time.beat && beat <= k1.time.beat) {
          const span = Math.max(1e-6, k1.time.beat - k0.time.beat);
          const t = (beat - k0.time.beat) / span;
          return k0.value + (k1.value - k0.value) * t;
        }
      }
    }
    const firstPlacement = snap.compiled.placements[0];
    if (firstPlacement) {
      return snap.compiled.tracks[firstPlacement.track_id]?.beatgrid.bpm ?? projectStore.currentBpm;
    }
    return projectStore.currentBpm;
  }

  function drawHeaderCanvas() {
    if (!headerCanvasEl) return;
    const ctx = headerCanvasEl.getContext('2d');
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    const width = headerCanvasEl.clientWidth;
    if (width <= 0) return;

    if (headerCanvasEl.width !== width * dpr || headerCanvasEl.height !== HEADER_H * dpr) {
      headerCanvasEl.width = width * dpr;
      headerCanvasEl.height = HEADER_H * dpr;
    }

    ctx.save();
    ctx.scale(dpr, dpr);

    // Ruler background
    ctx.fillStyle = '#18181b';
    ctx.fillRect(0, 0, width, RULER_H);
    // Tempo strip background
    ctx.fillStyle = '#101014';
    ctx.fillRect(0, RULER_H, width, TEMPO_H);

    const visBeats = uiStore.visibleBeats;
    const pxPerBeat = width / visBeats;
    const viewStart = uiStore.viewStartBeat;
    const viewEnd = viewStart + visBeats;
    const maxBeats = uiStore.totalBeats();

    // [In .. Out] range bracket on Ruler
    if (projectStore.hasValidInOut) {
      const ix0 = Math.max(0, beatToX(projectStore.inBeat!, pxPerBeat));
      const ix1 = Math.min(width, beatToX(projectStore.outBeat!, pxPerBeat));
      if (ix1 > ix0) {
        ctx.fillStyle = 'rgba(245, 158, 11, 0.22)';
        ctx.fillRect(ix0, 0, ix1 - ix0, RULER_H);
        ctx.fillStyle = '#f59e0b';
        ctx.fillRect(ix0, 0, ix1 - ix0, 3);
        ctx.fillRect(ix0, 0, 2, RULER_H);
        ctx.fillRect(ix1 - 2, 0, 2, RULER_H);
      }
    }

    // Ruler ticks & bar labels
    ctx.font = '10px ui-monospace, monospace';
    const stepBeats =
      visBeats <= 4
        ? 0.25
        : visBeats <= 16
          ? 0.5
          : visBeats <= 32
            ? 1
            : visBeats <= 96
              ? 4
              : 16;
    const firstGrid = Math.floor(viewStart / stepBeats) * stepBeats;
    for (let b = firstGrid; b <= viewEnd; b += stepBeats) {
      if (b < 0 || b > maxBeats) continue;
      const x = beatToX(b, pxPerBeat);
      const isBar = Math.abs(b % 4) < 1e-6;
      const isBeat = Math.abs(b % 1) < 1e-6;
      const isPhrase = Math.abs(b % 16) < 1e-6;

      ctx.strokeStyle = isPhrase ? '#52525b' : isBar ? '#3f3f46' : '#27272a';
      ctx.beginPath();
      ctx.moveTo(x, isBar ? 4 : isBeat ? 14 : 19);
      ctx.lineTo(x, RULER_H);
      ctx.stroke();

      if (isBar && (visBeats <= 80 || isPhrase)) {
        ctx.fillStyle = '#a1a1aa';
        ctx.fillText(`bar ${Math.round(b / 4) + 1}`, x + 4, 16);
      } else if (!isBar && isBeat && visBeats <= 16) {
        const barNum = Math.floor(b / 4) + 1;
        const beatNum = Math.round(b % 4) + 1;
        ctx.fillStyle = '#71717a';
        ctx.fillText(`${barNum}.${beatNum}`, x + 3, 16);
      }
    }

    // Ruler bottom divider
    ctx.strokeStyle = '#27272a';
    ctx.beginPath();
    ctx.moveTo(0, RULER_H);
    ctx.lineTo(width, RULER_H);
    ctx.stroke();

    // Master Tempo Curve Strip (RULER_H .. HEADER_H)
    if (projectStore.snapshot) {
      const steps = Math.min(160, Math.max(32, Math.floor(width / 8)));
      let minBpm = Infinity;
      let maxBpm = -Infinity;
      const samples: { x: number; bpm: number }[] = [];
      for (let i = 0; i <= steps; i++) {
        const x = (i / steps) * width;
        const beat = xToBeat(x, pxPerBeat);
        const bpm = evalMixBpmAtBeat(beat);
        minBpm = Math.min(minBpm, bpm);
        maxBpm = Math.max(maxBpm, bpm);
        samples.push({ x, bpm });
      }
      const span = Math.max(4, maxBpm - minBpm);
      const mid = (minBpm + maxBpm) * 0.5;
      const lo = mid - span * 0.65;
      const hi = mid + span * 0.65;

      ctx.strokeStyle = '#e4e4e7';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      samples.forEach((pt, idx) => {
        const norm = (pt.bpm - lo) / Math.max(0.1, hi - lo);
        const y = RULER_H + TEMPO_H - 3 - norm * (TEMPO_H - 6);
        if (idx === 0) ctx.moveTo(pt.x, y);
        else ctx.lineTo(pt.x, y);
      });
      ctx.stroke();
      ctx.lineWidth = 1;

      ctx.fillStyle = '#71717a';
      const tempoText =
        Math.abs(maxBpm - minBpm) < 0.05
          ? `${minBpm.toFixed(1)} BPM`
          : `${minBpm.toFixed(1)}–${maxBpm.toFixed(1)} BPM`;
      ctx.fillText(tempoText, 6, RULER_H + 14);
    }

    // Playhead cap & vertical line across Ruler + Tempo strip
    const px = beatToX(projectStore.cursorBeat, pxPerBeat);
    if (px >= -6 && px <= width + 6) {
      ctx.fillStyle = '#ef4444';
      ctx.beginPath();
      ctx.moveTo(px - 5, 0);
      ctx.lineTo(px + 5, 0);
      ctx.lineTo(px, 7);
      ctx.closePath();
      ctx.fill();

      ctx.strokeStyle = '#ef4444';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(px, 0);
      ctx.lineTo(px, HEADER_H);
      ctx.stroke();
      ctx.lineWidth = 1;
    }

    ctx.restore();
  }

  function drawLanesCanvas() {
    if (!lanesCanvasEl) return;
    const ctx = lanesCanvasEl.getContext('2d');
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    const width = lanesCanvasEl.clientWidth;
    uiStore.lanesWidthPx = width;
    const decks = projectStore.snapshot?.compiled.decks ?? ['A', 'B'];
    const laneH = uiStore.laneHeight;
    const height = decks.length * laneH;
    if (width <= 0 || height <= 0) return;

    if (lanesCanvasEl.width !== width * dpr || lanesCanvasEl.height !== height * dpr) {
      lanesCanvasEl.width = width * dpr;
      lanesCanvasEl.height = height * dpr;
      lanesCanvasEl.style.height = `${height}px`;
    }

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.fillStyle = '#09090b';
    ctx.fillRect(0, 0, width, height);

    const maxBeats = uiStore.totalBeats();
    const visBeats = uiStore.visibleBeats;
    const pxPerBeat = width / visBeats;
    const viewStart = uiStore.viewStartBeat;
    const viewEnd = viewStart + visBeats;
    const clearSel = clearSelection();

    // Alternating lane subtle background
    decks.forEach((_, idx) => {
      if (idx % 2 === 1) {
        ctx.fillStyle = '#0d0d10';
        ctx.fillRect(0, idx * laneH, width, laneH);
      }
    });

    // Vertical grid lines
    const stepBeats =
      visBeats <= 4
        ? 0.25
        : visBeats <= 16
          ? 0.5
          : visBeats <= 32
            ? 1
            : visBeats <= 96
              ? 4
              : 16;
    const firstGrid = Math.floor(viewStart / stepBeats) * stepBeats;
    for (let b = firstGrid; b <= viewEnd; b += stepBeats) {
      if (b < 0 || b > maxBeats) continue;
      const x = beatToX(b, pxPerBeat);
      const isBar = Math.abs(b % 4) < 1e-6;
      const isPhrase = Math.abs(b % 16) < 1e-6;
      ctx.strokeStyle = isPhrase ? '#323238' : isBar ? '#222227' : '#18181c';
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, height);
      ctx.stroke();
    }

    const snap = projectStore.snapshot;
    const specs = visibleSpecs();
    const activeSingleSpec =
      projectStore.activeManipulation === 'all' ? null : specs[0] ?? null;

    if (snap) {
      ctx.font = '10px ui-monospace, monospace';
      decks.forEach((deckId, idx) => {
        const y0 = idx * laneH;
        const clipTop = y0 + CLIP_PAD_Y;
        const clipH = laneH - CLIP_PAD_Y * 2;
        const clipBottom = clipTop + clipH;

        // Bottom lane divider
        ctx.strokeStyle = '#27272a';
        ctx.beginPath();
        ctx.moveTo(0, y0 + laneH);
        ctx.lineTo(width, y0 + laneH);
        ctx.stroke();

        // Neutral "no-effect" reference line when a specific parameter is selected
        if (activeSingleSpec) {
          const defVal =
            activeSingleSpec.kind === 'echo.time'
              ? snap.compiled.default_echo_beats
              : activeSingleSpec.defaultPhysical;
          const defNorm = activeSingleSpec.toNorm(defVal);
          const defY = valToY(y0, laneH, defNorm);
          ctx.save();
          ctx.strokeStyle = 'rgba(255, 255, 255, 0.11)';
          ctx.setLineDash([4, 4]);
          ctx.beginPath();
          ctx.moveTo(0, defY);
          ctx.lineTo(width, defY);
          ctx.stroke();
          ctx.restore();
        }

        const placements = snap.compiled.placements.filter((p) => {
          if (draggingPlacement && draggingPlacement.placement.id === p.id) {
            return draggingPlacement.targetDeck === deckId;
          }
          return p.deck === deckId;
        });

        if (placements.length === 0) {
          ctx.fillStyle = '#52525b';
          ctx.fillText(
            `Deck ${deckId} — Empty • Click "+" on the Deck ${deckId} header to import FLAC`,
            14,
            y0 + laneH * 0.5 + 3,
          );
        }

        for (const p of placements) {
          const isTrimmed = draggingTrim && draggingTrim.placement.id === p.id;
          const startBeat = isTrimmed
            ? draggingTrim!.startBeat
            : draggingPlacement && draggingPlacement.placement.id === p.id
              ? draggingPlacement.beat
              : p.set_start_beat;
          const durBeats = isTrimmed ? draggingTrim!.durationBeats : p.duration_beats;
          const cueInBeats = isTrimmed ? draggingTrim!.cueInBeat : p.track_cue_in_beat;
          const isSelected = projectStore.selectedPlacementId === p.id;

          // Trim re-expansion ghost outline showing full uncropped recording bounds
          if (isTrimmed) {
            const gx0 = beatToX(draggingTrim!.minFullBeat, pxPerBeat);
            const gx1 = beatToX(draggingTrim!.maxFullBeat, pxPerBeat);
            if (gx1 > gx0) {
              ctx.save();
              ctx.strokeStyle = 'rgba(56, 189, 248, 0.45)';
              ctx.setLineDash([5, 4]);
              ctx.strokeRect(gx0, clipTop + 1, gx1 - gx0, clipH - 2);
              ctx.restore();
            }
          }

          const x0 = beatToX(startBeat, pxPerBeat);
          const w = durBeats * pxPerBeat;
          if (x0 + w < 0 || x0 > width) continue;

          const drawX0 = Math.max(0, x0);
          const drawX1 = Math.min(width, x0 + w);
          ctx.fillStyle = isSelected ? 'rgba(56, 189, 248, 0.20)' : 'rgba(37, 99, 235, 0.14)';
          ctx.fillRect(drawX0, clipTop, drawX1 - drawX0, clipH);
          ctx.strokeStyle = isSelected ? '#38bdf8' : '#3b82f6';
          ctx.lineWidth = isSelected ? 2 : 1;
          ctx.strokeRect(x0, clipTop, w, clipH);
          ctx.lineWidth = 1;

          const peaks = projectStore.peaksByTrack[p.track_id] ?? [];
          const asset = snap.compiled.tracks[p.track_id];
          if (peaks.length > 0 && w > 0) {
            const totalTrackBeats =
              asset && asset.sample_rate > 0
                ? ((asset.duration_samples / asset.sample_rate) * asset.beatgrid.bpm) / 60
                : durBeats;
            const downbeatBeats =
              asset && asset.sample_rate > 0
                ? (asset.beatgrid.first_downbeat_sec * asset.beatgrid.bpm) / 60
                : 0;
            const startFrac = Math.max(
              0,
              Math.min(1, (downbeatBeats + cueInBeats) / Math.max(1, totalTrackBeats)),
            );
            const endFrac = Math.max(
              startFrac,
              Math.min(1, (downbeatBeats + cueInBeats + durBeats) / Math.max(1, totalTrackBeats)),
            );

            const midY = clipTop + clipH * 0.5;
            const amp = (clipH - 6) * 0.5;
            const barStep = 0.5; // 2x horizontal bar density (sub-pixel / retina-native columns)
            const startPx = Math.max(0, Math.floor((drawX0 - x0) / barStep) * barStep);
            const endPx = Math.min(w, Math.ceil((drawX1 - x0) / barStep) * barStep);
            const nPeaks = peaks.length;

            for (let px = startPx; px < endPx; px += barStep) {
              const frac0 = startFrac + (px / w) * (endFrac - startFrac);
              const frac1 = startFrac + ((px + barStep) / w) * (endFrac - startFrac);
              const b0 = Math.min(nPeaks - 1, Math.max(0, Math.floor(frac0 * nPeaks)));
              const b1 = Math.min(nPeaks, Math.max(b0 + 1, Math.ceil(frac1 * nPeaks)));

              let lowPeak = 0;
              let mhPeak = 0;
              let fallbackPeak = 0;
              for (let bi = b0; bi < b1; bi++) {
                const bk = peaks[bi];
                if (bk.low > lowPeak) lowPeak = bk.low;
                if (bk.mid_high > mhPeak) mhPeak = bk.mid_high;
                const env = Math.max(Math.abs(bk.max), Math.abs(bk.min));
                if (env > fallbackPeak) fallbackPeak = env;
              }

              if (lowPeak === 0 && mhPeak === 0 && fallbackPeak > 0) {
                mhPeak = fallbackPeak;
              }

              const lowH = Math.min(amp, lowPeak * amp);
              const mhH = Math.min(amp, mhPeak * amp);

              if (lowH >= mhH) {
                const outerH = Math.max(1, lowH * 2);
                ctx.fillStyle = 'rgba(249, 115, 22, 0.84)'; // Low end (< 250 Hz): warm bass orange
                ctx.fillRect(x0 + px, midY - outerH * 0.5, barStep, outerH);

                if (mhH > 0.25) {
                  const innerH = Math.max(1, Math.min(mhH, lowH * 0.72) * 2);
                  ctx.fillStyle = 'rgba(125, 211, 252, 0.90)'; // Mids & highs (>= 250 Hz): sky cyan
                  ctx.fillRect(x0 + px, midY - innerH * 0.5, barStep, innerH);
                }
              } else {
                const outerH = Math.max(1, mhH * 2);
                ctx.fillStyle = 'rgba(56, 189, 248, 0.82)'; // Mids & highs (>= 250 Hz): sky cyan
                ctx.fillRect(x0 + px, midY - outerH * 0.5, barStep, outerH);

                if (lowH > 0.25) {
                  const innerH = Math.max(1, Math.min(lowH, mhH * 0.72) * 2);
                  ctx.fillStyle = 'rgba(251, 146, 60, 0.90)'; // Low end (< 250 Hz): warm bass orange
                  ctx.fillRect(x0 + px, midY - innerH * 0.5, barStep, innerH);
                }
              }
            }
          }

          // Zoom-scaled beatmarker ticks on waveform
          if (w > 0) {
            const beatMarkerStep = uiStore.currentBeatMarkerStep();
            const customBeats = asset?.beatgrid.custom_beats_sec;

            const drawTick = (mx: number, isBar: boolean) => {
              if (mx < drawX0 || mx > drawX1) return;
              const tickH = isBar ? 6 : 3;
              ctx.strokeStyle = isBar ? 'rgba(255, 255, 255, 0.18)' : 'rgba(255, 255, 255, 0.09)';
              ctx.beginPath();
              ctx.moveTo(mx, clipTop);
              ctx.lineTo(mx, clipTop + tickH);
              ctx.moveTo(mx, clipBottom);
              ctx.lineTo(mx, clipBottom - tickH);
              ctx.stroke();
            };

            if (customBeats && customBeats.length > 0 && asset) {
              const bpm = asset.beatgrid.bpm > 0 ? asset.beatgrid.bpm : 120;
              const downbeatSec = asset.beatgrid.first_downbeat_sec;
              const subdivs = beatMarkerStep < 1 ? Math.round(1 / beatMarkerStep) : 1;
              for (let i = 0; i < customBeats.length; i++) {
                const t0 = customBeats[i];
                const sb0 = ((t0 - downbeatSec) * bpm) / 60;
                if (subdivs === 1) {
                  if (sb0 < cueInBeats || sb0 > cueInBeats + durBeats) continue;
                  const beatIdx = Math.round(sb0);
                  if (Math.abs(beatIdx) % beatMarkerStep !== 0) continue;
                  const mx = beatToX(startBeat + (sb0 - cueInBeats), pxPerBeat);
                  drawTick(mx, Math.abs(beatIdx) % 4 === 0);
                } else {
                  const tNext = i + 1 < customBeats.length ? customBeats[i + 1] : t0 + 60 / bpm;
                  const sbNext = ((tNext - downbeatSec) * bpm) / 60;
                  for (let k = 0; k < subdivs; k++) {
                    const sb = sb0 + (k / subdivs) * (sbNext - sb0);
                    if (sb < cueInBeats || sb > cueInBeats + durBeats) continue;
                    const mx = beatToX(startBeat + (sb - cueInBeats), pxPerBeat);
                    drawTick(mx, k === 0 && Math.abs(Math.round(sb0)) % 4 === 0);
                  }
                }
              }
            } else {
              const firstBeat = Math.ceil(cueInBeats / beatMarkerStep) * beatMarkerStep;
              for (let b = firstBeat; b <= cueInBeats + durBeats; b += beatMarkerStep) {
                const mx = beatToX(startBeat + (b - cueInBeats), pxPerBeat);
                drawTick(mx, Math.abs(b % 4) < 1e-6);
              }
            }
          }

          // Clip title pill badge with live tempo stretch %
          const trackBpm = asset?.beatgrid.bpm;
          let label = p.track_id;
          if (trackBpm && trackBpm > 0) {
            const mixBpmAtStart = evalMixBpmAtBeat(startBeat);
            const pct = ((mixBpmAtStart - trackBpm) / trackBpm) * 100;
            const stretchTag =
              Math.abs(pct) >= 0.1 ? ` (${pct > 0 ? '+' : ''}${pct.toFixed(1)}%)` : '';
            label = `${p.track_id} • ${trackBpm.toFixed(1)} BPM${stretchTag}`;
          }
          const pillX = Math.max(6, x0 + 6);
          if (pillX < x0 + w - 24) {
            const textW = ctx.measureText(label).width;
            ctx.fillStyle = 'rgba(9, 9, 11, 0.78)';
            ctx.fillRect(pillX - 3, clipTop + 4, Math.min(textW + 8, x0 + w - pillX), 15);
            ctx.fillStyle = '#f4f4f5';
            ctx.fillText(label, pillX + 1, clipTop + 15);
          }

          // Active Loop Region Amber Overlay
          const activeLoop =
            draggingLoop && draggingLoop.placement.id === p.id
              ? draggingLoop
              : projectStore.loopRegion && projectStore.loopRegion.placementId === p.id
                ? projectStore.loopRegion
                : null;
          if (activeLoop && activeLoop.endBeat > activeLoop.startBeat) {
            const lx0 = Math.max(0, beatToX(activeLoop.startBeat, pxPerBeat));
            const lx1 = Math.min(width, beatToX(activeLoop.endBeat, pxPerBeat));
            if (lx1 > lx0) {
              ctx.fillStyle = 'rgba(245, 158, 11, 0.25)';
              ctx.fillRect(lx0, clipTop, lx1 - lx0, clipH);
              ctx.strokeStyle = '#f59e0b';
              ctx.lineWidth = 2;
              ctx.strokeRect(lx0, clipTop, lx1 - lx0, clipH);
              ctx.lineWidth = 1;
              const loopLbl = `Loop ${(activeLoop.endBeat - activeLoop.startBeat).toFixed(2)}b ×${projectStore.loopCount}`;
              ctx.fillStyle = 'rgba(9, 9, 11, 0.82)';
              ctx.fillRect(lx0 + 3, clipBottom - 18, ctx.measureText(loopLbl).width + 8, 15);
              ctx.fillStyle = '#fde68a';
              ctx.fillText(loopLbl, lx0 + 7, clipBottom - 7);
            }
          }
        }

        // Draw visible manipulation curves & keyframes
        for (const spec of specs) {
          const track = snap.compiled.automations.find((a) => spec.matches(a.target, deckId));
          if (!track || track.keyframes.length === 0) continue;

          // An effect runs from its first point to its last: no line before the first point
          // or after the last, where the deck plays with no effect. Segments are drawn in the
          // shape the audio follows (S-curve, exp, log, step), not as straight lines.
          const pts = track.keyframes.map((kf) => {
            const isDragged = draggingKf?.mode === 'keyframe' && draggingKf.kf === kf;
            return {
              curve: kf.curve,
              beat: isDragged ? draggingKf!.beat : kf.time.beat,
              value: isDragged ? spec.fromNorm(draggingKf!.norm) : kf.value,
            };
          });
          const yOf = (value: number) => valToY(y0, laneH, spec.toNorm(value));
          ctx.strokeStyle = spec.color;
          ctx.lineWidth = 2;
          ctx.beginPath();
          for (let i = 0; i + 1 < pts.length; i++) {
            const a = pts[i];
            const b = pts[i + 1];
            const xa = beatToX(a.beat, pxPerBeat);
            const xb = beatToX(b.beat, pxPerBeat);
            if (Math.max(xa, xb) < 0 || Math.min(xa, xb) > width) continue;
            ctx.moveTo(xa, yOf(a.value));
            if (a.curve === 'Step') {
              ctx.lineTo(xb, yOf(a.value));
              ctx.lineTo(xb, yOf(b.value));
              continue;
            }
            const steps = Math.min(256, Math.max(1, Math.ceil(Math.abs(xb - xa) / 3)));
            for (let k = 1; k <= steps; k++) {
              const u = k / steps;
              const v = a.value + (b.value - a.value) * curveShape(a.curve, u);
              ctx.lineTo(xa + (xb - xa) * u, yOf(v));
            }
          }
          ctx.stroke();
          ctx.lineWidth = 1;

          // Keyframe nodes (with white outer selection ring when selected)
          for (const kf of track.keyframes) {
            const isDragged = draggingKf?.mode === 'keyframe' && draggingKf.kf === kf;
            const b = isDragged ? draggingKf!.beat : kf.time.beat;
            const norm = isDragged ? draggingKf!.norm : spec.toNorm(kf.value);
            const kx = beatToX(b, pxPerBeat);
            if (kx < -14 || kx > width + 14) continue;
            const ky = valToY(y0, laneH, norm);

            const isSelectedKf =
              uiStore.selectedKeyframe &&
              kf.origin &&
              uiStore.selectedKeyframe.origin.byte_start === kf.origin.byte_start &&
              uiStore.selectedKeyframe.origin.byte_end === kf.origin.byte_end;

            if (isSelectedKf || isDragged) {
              ctx.strokeStyle = '#ffffff';
              ctx.lineWidth = 1.5;
              ctx.beginPath();
              ctx.arc(kx, ky, 7.5, 0, Math.PI * 2);
              ctx.stroke();
              ctx.lineWidth = 1;
            }
            if (clearSel?.keyframes.has(kf)) {
              ctx.strokeStyle = '#fb7185';
              ctx.lineWidth = 2;
              ctx.beginPath();
              ctx.arc(kx, ky, 8, 0, Math.PI * 2);
              ctx.stroke();
              ctx.lineWidth = 1;
            }

            ctx.fillStyle = spec.pointColor;
            ctx.beginPath();
            ctx.arc(kx, ky, 4.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.strokeStyle = '#09090b';
            ctx.stroke();
          }

          if (
            draggingKf?.mode === 'line' &&
            draggingKf.deckId === deckId &&
            draggingKf.spec.kind === spec.kind
          ) {
            const lx = beatToX(draggingKf.beat, pxPerBeat);
            const ly = valToY(y0, laneH, draggingKf.norm);
            ctx.fillStyle = '#ffffff';
            ctx.beginPath();
            ctx.arc(lx, ly, 5.5, 0, Math.PI * 2);
            ctx.fill();
          }
        }

        // Dim muted or non-soloed deck lanes
        const isMuted = projectStore.mutedDecks.includes(deckId);
        const isDimmedBySolo =
          projectStore.soloDeck !== null && projectStore.soloDeck !== deckId;
        if (isMuted || isDimmedBySolo) {
          ctx.fillStyle = 'rgba(9, 9, 11, 0.56)';
          ctx.fillRect(0, y0, width, laneH - 1);
        }
      });
    }

    // A dragged song carries its own effects: ghost them at its new place.
    if (draggingPlacement?.hasDragged && projectStore.snapshot) {
      const p = draggingPlacement.placement;
      const shift = draggingPlacement.beat - p.set_start_beat;
      const row = Math.max(0, decks.indexOf(draggingPlacement.targetDeck));
      for (const spec of specs) {
        for (const track of projectStore.snapshot.compiled.automations) {
          if (!spec.matches(track.target, p.deck)) continue;
          for (const kf of track.keyframes) {
            if (kf.origin?.song !== p.id) continue;
            const gx = beatToX(kf.time.beat + shift, pxPerBeat);
            if (gx < -10 || gx > width + 10) continue;
            const gy = valToY(row * laneH, laneH, spec.toNorm(kf.value));
            ctx.strokeStyle = spec.pointColor;
            ctx.lineWidth = 1.5;
            ctx.beginPath();
            ctx.arc(gx, gy, 4.5, 0, Math.PI * 2);
            ctx.stroke();
            ctx.lineWidth = 1;
          }
        }
      }
    }

    // Range-clear window and what it will take
    const win = clearWindow();
    if (win) {
      const wx0 = beatToX(win.lo, pxPerBeat);
      const wx1 = beatToX(win.hi, pxPerBeat);
      const wy0 = win.firstDeck * laneH;
      const wy1 = (win.lastDeck + 1) * laneH;
      ctx.fillStyle = 'rgba(251, 113, 133, 0.10)';
      ctx.fillRect(wx0, wy0, wx1 - wx0, wy1 - wy0);
      ctx.save();
      ctx.strokeStyle = '#fb7185';
      ctx.setLineDash([5, 4]);
      ctx.strokeRect(wx0 + 0.5, wy0 + 0.5, Math.max(0, wx1 - wx0 - 1), wy1 - wy0 - 1);
      ctx.restore();
      const n = clearSel?.effects ?? 0;
      const label = n === 0 ? 'No effects wholly inside' : `Clear ${n} effect${n === 1 ? '' : 's'}`;
      ctx.font = '10px ui-monospace, monospace';
      const tw = ctx.measureText(label).width + 10;
      const lx = Math.max(4, Math.min(width - tw - 4, wx0 + 4));
      ctx.fillStyle = '#1e1e24';
      ctx.fillRect(lx, wy0 + 4, tw, 17);
      ctx.strokeStyle = '#fb7185';
      ctx.strokeRect(lx, wy0 + 4, tw, 17);
      ctx.fillStyle = '#f4f4f5';
      ctx.fillText(label, lx + 5, wy0 + 16);
    }

    // Floating value @ beat tooltip during active keyframe drag
    if (draggingKf) {
      const idx = Math.max(
        0,
        (projectStore.snapshot?.compiled.decks ?? ['A', 'B']).indexOf(draggingKf.deckId),
      );
      const y0 = idx * laneH;
      const tx = beatToX(draggingKf.beat, pxPerBeat);
      const ty = valToY(y0, laneH, draggingKf.norm);
      const valText = `${draggingKf.spec.formatDisplay(draggingKf.spec.fromNorm(draggingKf.norm))} @ ${draggingKf.beat.toFixed(2)}b`;
      ctx.font = '10px ui-monospace, monospace';
      const tw = ctx.measureText(valText).width + 10;
      const bx = Math.max(4, Math.min(width - tw - 4, tx - tw * 0.5));
      const by = Math.max(y0 + 4, ty - 24);
      ctx.fillStyle = '#1e1e24';
      ctx.strokeStyle = draggingKf.spec.color;
      ctx.fillRect(bx, by, tw, 17);
      ctx.strokeRect(bx, by, tw, 17);
      ctx.fillStyle = '#f4f4f5';
      ctx.fillText(valText, bx + 5, by + 12);
    }

    // Playhead vertical line
    const px = beatToX(projectStore.cursorBeat, pxPerBeat);
    if (px >= 0 && px <= width) {
      ctx.strokeStyle = '#ef4444';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(px, 0);
      ctx.lineTo(px, height);
      ctx.stroke();
      ctx.lineWidth = 1;
    }

    ctx.restore();
  }

  function drawAll() {
    drawHeaderCanvas();
    drawLanesCanvas();
  }

  // Follow Playhead (only when explicitly enabled by user; scrolling turns it off)
  $effect(() => {
    if (uiStore.followPlayhead && projectStore.isPlaying) {
      const b = projectStore.cursorBeat;
      if (b < uiStore.viewStartBeat || b > uiStore.viewStartBeat + uiStore.visibleBeats * 0.92) {
        uiStore.viewStartBeat = Math.max(0, b - uiStore.visibleBeats * 0.1);
        uiStore.clampViewport();
      }
    }
  });

  // Cancel any in-progress drag on Escape
  $effect(() => {
    if (uiStore.cancelDragToken > 0) {
      draggingRuler = null;
      draggingLoop = null;
      draggingPlacement = null;
      draggingTrim = null;
      draggingKf = null;
      draggingClear = null;
    }
  });

  // Lets Escape cancel a drag first, before it deselects anything.
  $effect(() => {
    uiStore.canvasDragActive = !!(
      draggingRuler ||
      draggingLoop ||
      draggingPlacement ||
      draggingTrim ||
      draggingKf ||
      draggingClear
    );
  });

  // Reactive redraw
  $effect(() => {
    void projectStore.snapshot;
    void projectStore.peaksByTrack;
    void projectStore.cursorBeat;
    void projectStore.activeManipulation;
    void projectStore.selectedPlacementId;
    void projectStore.soloDeck;
    void projectStore.mutedDecks;
    void projectStore.loopRegion;
    void projectStore.loopCount;
    void projectStore.inBeat;
    void projectStore.outBeat;
    void uiStore.viewStartBeat;
    void uiStore.visibleBeats;
    void uiStore.laneHeight;
    void uiStore.selectedKeyframe;
    void draggingKf;
    void draggingPlacement;
    void draggingTrim;
    void draggingLoop;
    void draggingClear;
    drawAll();
  });

  onMount(() => {
    const updateSizes = () => {
      if (scrollWrapEl) {
        const decks = projectStore.snapshot?.compiled.decks ?? ['A', 'B'];
        const availH = scrollWrapEl.clientHeight;
        if (availH > 0) {
          uiStore.laneHeight = Math.max(
            124,
            Math.min(220, Math.floor(availH / Math.max(1, decks.length))),
          );
        }
      }
      drawAll();
    };
    const ro = new ResizeObserver(updateSizes);
    if (scrollWrapEl) ro.observe(scrollWrapEl);
    if (headerCanvasEl) ro.observe(headerCanvasEl);
    updateSizes();
    return () => ro.disconnect();
  });

  /**
   * Wheel anywhere in the arrangement (lanes, the space below them, deck headers, ruler,
   * overview bar): horizontal input (side wheel, Shift+wheel, trackpad swipe) pans the decks;
   * Ctrl/Cmd+wheel zooms; a plain wheel zooms over the lanes and ruler and is otherwise left
   * alone, so it still scrolls the deck list.
   */
  function handleWheel(e: WheelEvent) {
    const lanes = lanesCanvasEl ?? headerCanvasEl;
    if (!lanes) return;
    const rect = lanes.getBoundingClientRect();
    uiStore.lanesWidthPx = rect.width;
    const modZoom = e.ctrlKey || e.metaKey;
    const horizontal = e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY);

    if (horizontal && !modZoom) {
      e.preventDefault();
      uiStore.panByWheel(e);
      return;
    }
    const target = e.target as Node | null;
    const overTimeline =
      target !== null && (target === headerCanvasEl || (lanesStageEl?.contains(target) ?? false));
    if (!modZoom && !overTimeline) return;
    e.preventDefault();
    if (e.deltaY === 0) return;
    const pxPerBeat = rect.width / uiStore.visibleBeats;
    const x = Math.min(rect.width, Math.max(0, e.clientX - rect.left));
    uiStore.zoomBy(e.deltaY > 0 ? 1.18 : 0.85, xToBeat(x, pxPerBeat));
  }

  // Ruler & Master Tempo Strip Pointer Handlers
  async function handleHeaderPointerDown(e: PointerEvent) {
    if (!headerCanvasEl || !projectStore.snapshot || e.button !== 0) return;
    const rect = headerCanvasEl.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const pxPerBeat = rect.width / uiStore.visibleBeats;

    if (y > RULER_H) {
      // Clicked inside Master Tempo Strip -> activate Tempo manipulation
      projectStore.activeManipulation = 'tempo';
      return;
    }

    headerCanvasEl.setPointerCapture(e.pointerId);
    const beat = Math.max(0, Math.min(uiStore.totalBeats(), uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)));
    if (e.shiftKey) {
      draggingRuler = { mode: 'inout', anchorBeat: beat };
      projectStore.inBeat = beat;
      projectStore.outBeat = beat + uiStore.currentSnapStep();
    } else {
      draggingRuler = { mode: 'scrub' };
      await projectStore.seekToBeat(beat);
    }
  }

  function handleHeaderPointerMove(e: PointerEvent) {
    if (!headerCanvasEl) return;
    const rect = headerCanvasEl.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const pxPerBeat = rect.width / uiStore.visibleBeats;
    const raw = Math.max(0, Math.min(uiStore.totalBeats(), xToBeat(x, pxPerBeat)));
    uiStore.hoverBeat = raw;

    if (!draggingRuler) return;
    const snapped = uiStore.snapBeat(raw, e.altKey);
    if (draggingRuler.mode === 'scrub') {
      projectStore.cursorBeat = snapped;
      projectStore.cursorSec = (snapped * 60) / (projectStore.currentBpm || 128);
    } else {
      projectStore.inBeat = Math.min(draggingRuler.anchorBeat, snapped);
      projectStore.outBeat = Math.max(draggingRuler.anchorBeat, snapped);
    }
  }

  async function handleHeaderPointerUp(e: PointerEvent) {
    if (!headerCanvasEl || !draggingRuler) return;
    if (headerCanvasEl.hasPointerCapture(e.pointerId)) {
      headerCanvasEl.releasePointerCapture(e.pointerId);
    }
    const mode = draggingRuler.mode;
    draggingRuler = null;
    if (mode === 'scrub') {
      await projectStore.seekToBeat(projectStore.cursorBeat);
    }
  }

  // Lanes Canvas Pointer Handlers
  async function handleLanesPointerDown(e: PointerEvent) {
    if (!lanesCanvasEl || !projectStore.snapshot || e.button !== 0) return;
    lanesCanvasEl.setPointerCapture(e.pointerId);
    const rect = lanesCanvasEl.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const maxBeats = uiStore.totalBeats();
    const pxPerBeat = rect.width / uiStore.visibleBeats;
    const decks = projectStore.snapshot.compiled.decks;
    const specs = visibleSpecs();
    const laneH = uiStore.laneHeight;

    if (e.shiftKey) {
      const deck = Math.max(0, Math.min(decks.length - 1, Math.floor(y / laneH)));
      const beat = Math.max(0, Math.min(maxBeats, uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)));
      draggingClear = { anchorBeat: beat, beat, anchorDeck: deck, deck };
      return;
    }

    for (let idx = 0; idx < decks.length; idx++) {
      const deckId = decks[idx];
      const y0 = idx * laneH;
      if (y < y0 || y > y0 + laneH) continue;

      // 1. Hit-test existing keyframe nodes (Click = Select, Drag = Move)
      for (const spec of specs) {
        let track = projectStore.snapshot?.compiled.automations.find((a) =>
          spec.matches(a.target, deckId),
        );
        if (!track) continue;

        for (let i = 0; i < track.keyframes.length; i++) {
          const kf = track.keyframes[i];
          const kx = beatToX(kf.time.beat, pxPerBeat);
          const ky = valToY(y0, laneH, spec.toNorm(kf.value));
          if (Math.hypot(x - kx, y - ky) < 12) {
            if (kf.origin?.template_call_id !== null && kf.origin?.template_call_id !== undefined) {
              await projectStore.patchAst({
                kind: 'UnrollTemplate',
                call_id: kf.origin.template_call_id,
              });
              track = projectStore.snapshot?.compiled.automations.find((a) =>
                spec.matches(a.target, deckId),
              );
              if (!track || !track.keyframes[i]) return;
            }
            const activeKf = track.keyframes[i];
            const song = owningSong(activeKf);
            const minBeat = Math.max(
              i > 0 ? track.keyframes[i - 1].time.beat + 0.05 : 0,
              song ? songZeroBeat(song) : 0,
            );
            const maxBeat =
              i + 1 < track.keyframes.length ? track.keyframes[i + 1].time.beat - 0.05 : maxBeats;

            draggingKf = {
              mode: 'keyframe',
              deckId,
              spec,
              track,
              kf: activeKf,
              kfIndex: i,
              minBeat,
              maxBeat,
              beat: activeKf.time.beat,
              norm: spec.toNorm(activeKf.value),
              startX: x,
              startY: y,
              hasDragged: false,
            };
            return;
          }
        }
      }

      // 2. Hit-test curve segments to insert an intermediate keyframe. Only with an effect
      // selected: with none, a click on a song whose curves cross it selects the song.
      const effectSelected = projectStore.activeManipulation !== 'all';
      for (const spec of effectSelected ? specs : []) {
        const track = projectStore.snapshot.compiled.automations.find((a) =>
          spec.matches(a.target, deckId),
        );
        if (!track || track.keyframes.length < 2) continue;

        for (let i = 0; i < track.keyframes.length - 1; i++) {
          const k0 = track.keyframes[i];
          const k1 = track.keyframes[i + 1];

          if (distToCurve(x, y, spec, y0, laneH, k0, k1, pxPerBeat) < 9) {
            const minBeat = k0.time.beat + 0.05;
            const maxBeat = k1.time.beat - 0.05;
            const beat = Math.max(minBeat, Math.min(maxBeat, uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)));
            const norm = yToNorm(y0, laneH, y);

            draggingKf = {
              mode: 'line',
              deckId,
              spec,
              minBeat,
              maxBeat,
              beat,
              norm,
              startX: x,
              startY: y,
              hasDragged: false,
            };
            return;
          }
        }
      }

      // 3. Create 1st or 2nd point on empty lane when a specific effect is selected
      if (effectSelected) {
        const spec = specs[0];
        const existing = spec
          ? projectStore.snapshot.compiled.automations.find((a) => spec.matches(a.target, deckId))
          : undefined;
        if (spec && (!existing || existing.keyframes.length < 2) && !projectStore.loopSelectMode) {
          const beat = Math.max(0, Math.min(maxBeats, uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)));
          const norm = yToNorm(y0, laneH, y);
          draggingKf = {
            mode: 'line',
            deckId,
            spec,
            minBeat: 0,
            maxBeat: maxBeats,
            beat,
            norm,
            startX: x,
            startY: y,
            hasDragged: false,
          };
          return;
        }
      }

      // 4. Hit-test song placements (Loop Region, Trim Edges, or Select/Move)
      const clipTop = y0 + CLIP_PAD_Y;
      const clipBottom = y0 + laneH - CLIP_PAD_Y;
      if (y >= clipTop && y <= clipBottom) {
        const placements = projectStore.snapshot.compiled.placements.filter(
          (p) => p.deck === deckId,
        );
        for (const p of placements) {
          const x0 = beatToX(p.set_start_beat, pxPerBeat);
          const w = p.duration_beats * pxPerBeat;
          if (x >= x0 && x <= x0 + w) {
            projectStore.selectedPlacementId = p.id;
            uiStore.selectedKeyframe = null;

            // Drag existing Loop Region left/right handle if present on this clip
            if (projectStore.loopRegion && projectStore.loopRegion.placementId === p.id) {
              const lx0 = beatToX(projectStore.loopRegion.startBeat, pxPerBeat);
              const lx1 = beatToX(projectStore.loopRegion.endBeat, pxPerBeat);
              if (Math.abs(x - lx0) < 8) {
                draggingLoop = {
                  placement: p,
                  anchorBeat: projectStore.loopRegion.endBeat,
                  startBeat: projectStore.loopRegion.startBeat,
                  endBeat: projectStore.loopRegion.endBeat,
                };
                return;
              }
              if (Math.abs(x - lx1) < 8) {
                draggingLoop = {
                  placement: p,
                  anchorBeat: projectStore.loopRegion.startBeat,
                  startBeat: projectStore.loopRegion.startBeat,
                  endBeat: projectStore.loopRegion.endBeat,
                };
                return;
              }
            }

            if (projectStore.loopSelectMode) {
              const pEnd = p.set_start_beat + p.duration_beats;
              const anchor = Math.max(
                p.set_start_beat,
                Math.min(pEnd, uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)),
              );
              draggingLoop = {
                placement: p,
                anchorBeat: anchor,
                startBeat: anchor,
                endBeat: anchor,
              };
              return;
            }

            const asset = projectStore.snapshot.compiled.tracks[p.track_id];
            const totalTrackBeats =
              asset && asset.sample_rate > 0
                ? ((asset.duration_samples / asset.sample_rate) * asset.beatgrid.bpm) / 60
                : p.track_cue_in_beat + p.duration_beats;
            const downbeatBeats =
              asset && asset.sample_rate > 0
                ? (asset.beatgrid.first_downbeat_sec * asset.beatgrid.bpm) / 60
                : 0;
            const minFullBeat = Math.max(0, p.set_start_beat - p.track_cue_in_beat);
            const maxFullBeat =
              p.set_start_beat + Math.max(p.duration_beats, totalTrackBeats - downbeatBeats - p.track_cue_in_beat);

            if (Math.abs(x - x0) < 8) {
              draggingTrim = {
                placement: p,
                side: 'left',
                startBeat: p.set_start_beat,
                cueInBeat: p.track_cue_in_beat,
                durationBeats: p.duration_beats,
                minFullBeat,
                maxFullBeat,
                hasDragged: false,
              };
              return;
            }
            if (Math.abs(x - (x0 + w)) < 8) {
              draggingTrim = {
                placement: p,
                side: 'right',
                startBeat: p.set_start_beat,
                cueInBeat: p.track_cue_in_beat,
                durationBeats: p.duration_beats,
                minFullBeat,
                maxFullBeat,
                hasDragged: false,
              };
              return;
            }

            const clickBeat = xToBeat(x, pxPerBeat);
            draggingPlacement = {
              placement: p,
              targetDeck: p.deck,
              grabOffsetBeats: clickBeat - p.set_start_beat,
              beat: p.set_start_beat,
              startX: x,
              startY: y,
              hasDragged: false,
            };
            return;
          }
        }
      }
    }

    // Clicked empty lane background: deselect clip & keyframe, seek playhead
    projectStore.selectedPlacementId = null;
    uiStore.selectedKeyframe = null;
    const beat = Math.max(0, Math.min(maxBeats, uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)));
    await projectStore.seekToBeat(beat);
  }

  function handleLanesPointerMove(e: PointerEvent) {
    if (!lanesCanvasEl || !projectStore.snapshot) return;
    const rect = lanesCanvasEl.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const pxPerBeat = rect.width / uiStore.visibleBeats;
    const laneH = uiStore.laneHeight;
    uiStore.hoverBeat = Math.max(0, xToBeat(x, pxPerBeat));

    if (draggingClear) {
      const decks = projectStore.snapshot.compiled.decks;
      draggingClear = {
        ...draggingClear,
        beat: Math.max(0, Math.min(uiStore.totalBeats(), uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey))),
        deck: Math.max(0, Math.min(decks.length - 1, Math.floor(y / laneH))),
      };
      return;
    }

    if (draggingLoop) {
      const p = draggingLoop.placement;
      const pEnd = p.set_start_beat + p.duration_beats;
      const cur = Math.max(
        p.set_start_beat,
        Math.min(pEnd, uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)),
      );
      draggingLoop = {
        ...draggingLoop,
        startBeat: Math.min(draggingLoop.anchorBeat, cur),
        endBeat: Math.max(draggingLoop.anchorBeat, cur),
      };
      return;
    }

    if (draggingTrim) {
      const p = draggingTrim.placement;
      const asset = projectStore.snapshot?.compiled.tracks[p.track_id];
      const totalTrackBeats =
        asset && asset.sample_rate > 0
          ? ((asset.duration_samples / asset.sample_rate) * asset.beatgrid.bpm) / 60
          : Infinity;
      const downbeatBeats =
        asset && asset.sample_rate > 0
          ? (asset.beatgrid.first_downbeat_sec * asset.beatgrid.bpm) / 60
          : 0;
      const snappedBeat = uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey);
      if (draggingTrim.side === 'right') {
        const maxDur = Math.max(0.0625, totalTrackBeats - downbeatBeats - p.track_cue_in_beat);
        const nextDur = Math.min(maxDur, Math.max(0.0625, snappedBeat - p.set_start_beat));
        draggingTrim = { ...draggingTrim, durationBeats: nextDur, hasDragged: true };
      } else {
        const endBeat = p.set_start_beat + p.duration_beats;
        const clampedStart = Math.max(0, Math.min(endBeat - 0.0625, snappedBeat));
        const delta = clampedStart - p.set_start_beat;
        const nextCue = Math.max(0, p.track_cue_in_beat + delta);
        const actualDelta = nextCue - p.track_cue_in_beat;
        draggingTrim = {
          ...draggingTrim,
          startBeat: p.set_start_beat + actualDelta,
          cueInBeat: nextCue,
          durationBeats: p.duration_beats - actualDelta,
          hasDragged: true,
        };
      }
      return;
    }

    if (draggingPlacement) {
      const decks = projectStore.snapshot.compiled.decks;
      const laneIdx = Math.max(0, Math.min(decks.length - 1, Math.floor(y / laneH)));
      const targetDeck = decks[laneIdx];
      const rawBeat = Math.max(0, xToBeat(x, pxPerBeat) - draggingPlacement.grabOffsetBeats);
      const beat = uiStore.snapBeat(rawBeat, e.altKey);
      const moved = Math.hypot(x - draggingPlacement.startX, y - draggingPlacement.startY) >= 4;
      draggingPlacement = {
        ...draggingPlacement,
        targetDeck,
        beat,
        hasDragged: draggingPlacement.hasDragged || moved,
      };
      return;
    }

    if (!draggingKf) {
      // A crosshair means a click draws; with no effect selected a click only selects or seeks.
      const effectSelected = projectStore.activeManipulation !== 'all';
      const base: typeof hoverCursor = effectSelected ? 'crosshair' : 'default';
      let nextCursor: typeof hoverCursor = base;
      const decks = projectStore.snapshot.compiled.decks;
      const specs = visibleSpecs();
      for (let idx = 0; idx < decks.length; idx++) {
        const y0 = idx * laneH;
        for (const spec of specs) {
          const track = projectStore.snapshot.compiled.automations.find((a) =>
            spec.matches(a.target, decks[idx]),
          );
          if (!track) continue;
          for (const kf of track.keyframes) {
            const kx = beatToX(kf.time.beat, pxPerBeat);
            const ky = valToY(y0, laneH, spec.toNorm(kf.value));
            if (Math.hypot(x - kx, y - ky) < 12) {
              nextCursor = 'grab';
              break;
            }
          }
          if (nextCursor !== base) break;
          for (let i = 0; effectSelected && i < track.keyframes.length - 1; i++) {
            const k0 = track.keyframes[i];
            const k1 = track.keyframes[i + 1];
            if (distToCurve(x, y, spec, y0, laneH, k0, k1, pxPerBeat) < 9) {
              nextCursor = 'ns-resize';
              break;
            }
          }
          if (nextCursor !== base) break;
        }

        // A selected effect with fewer than 2 points on this lane draws even over a song.
        const drawsHere =
          effectSelected &&
          !projectStore.loopSelectMode &&
          specs.length > 0 &&
          (projectStore.snapshot.compiled.automations.find((a) => specs[0].matches(a.target, decks[idx]))
            ?.keyframes.length ?? 0) < 2;

        if (
          nextCursor === base &&
          !drawsHere &&
          y >= y0 + CLIP_PAD_Y &&
          y <= y0 + laneH - CLIP_PAD_Y
        ) {
          const placements = projectStore.snapshot.compiled.placements.filter(
            (p) => p.deck === decks[idx],
          );
          for (const p of placements) {
            const x0 = beatToX(p.set_start_beat, pxPerBeat);
            const w = p.duration_beats * pxPerBeat;
            if (x >= x0 && x <= x0 + w) {
              if (projectStore.loopSelectMode) {
                nextCursor = 'col-resize';
              } else {
                nextCursor =
                  Math.abs(x - x0) < 8 || Math.abs(x - (x0 + w)) < 8 ? 'ew-resize' : 'move';
              }
              break;
            }
          }
        }
      }
      hoverCursor = nextCursor;
      return;
    }

    const decks = projectStore.snapshot.compiled.decks;
    const idx = Math.max(0, decks.indexOf(draggingKf.deckId));
    const y0 = idx * laneH;
    const norm = yToNorm(y0, laneH, y);
    const beat = Math.max(
      draggingKf.minBeat,
      Math.min(draggingKf.maxBeat, uiStore.snapBeat(xToBeat(x, pxPerBeat), e.altKey)),
    );

    const moved = Math.hypot(x - draggingKf.startX, y - draggingKf.startY) >= 4;
    draggingKf = { ...draggingKf, beat, norm, hasDragged: draggingKf.hasDragged || moved };
  }

  async function handleLanesPointerUp(e: PointerEvent) {
    if (lanesCanvasEl && lanesCanvasEl.hasPointerCapture(e.pointerId)) {
      lanesCanvasEl.releasePointerCapture(e.pointerId);
    }

    if (draggingClear) {
      const win = clearWindow();
      const sel = clearSelection();
      draggingClear = null;
      if (!win || win.hi - win.lo < 1e-6) return;
      const range = `${win.lo.toFixed(2)}b – ${win.hi.toFixed(2)}b`;
      if (!sel || sel.ids.length === 0) {
        projectStore.statusMessage = `No effects lie wholly inside ${range}`;
        return;
      }
      uiStore.selectedKeyframe = null;
      await projectStore.clearEffects(
        sel.ids,
        `Cleared ${sel.effects} effect${sel.effects === 1 ? '' : 's'} inside ${range}`,
      );
      return;
    }

    if (draggingLoop) {
      const committed = draggingLoop;
      draggingLoop = null;
      if (committed.endBeat - committed.startBeat >= 0.0625) {
        projectStore.loopRegion = {
          placementId: committed.placement.id,
          startBeat: committed.startBeat,
          endBeat: committed.endBeat,
        };
      }
      return;
    }

    if (draggingTrim) {
      const committed = draggingTrim;
      draggingTrim = null;
      if (committed.hasDragged) {
        await projectStore.trimPlacement(
          committed.placement.id,
          committed.startBeat,
          committed.cueInBeat,
          committed.durationBeats,
        );
      }
      return;
    }

    if (draggingPlacement) {
      const committed = draggingPlacement;
      draggingPlacement = null;
      if (committed.hasDragged) {
        await projectStore.movePlacement(
          committed.placement.id,
          committed.targetDeck,
          committed.beat,
        );
      } else if (lanesCanvasEl) {
        const rect = lanesCanvasEl.getBoundingClientRect();
        const beat = Math.max(
          0,
          Math.min(
            uiStore.totalBeats(),
            uiStore.snapBeat(xToBeat(e.clientX - rect.left, rect.width / uiStore.visibleBeats), e.altKey),
          ),
        );
        await projectStore.seekToBeat(beat);
      }
      return;
    }

    if (!draggingKf) return;
    const committed = draggingKf;
    draggingKf = null;

    const physicalVal = committed.spec.fromNorm(committed.norm);
    const valStr = committed.spec.formatDsl(physicalVal);

    if (committed.mode === 'keyframe' && committed.kf.origin) {
      if (!committed.hasDragged) {
        // Safe single-click: Select keyframe for inspection instead of accidental deletion!
        uiStore.selectedKeyframe = {
          deckId: committed.deckId,
          specKind: committed.spec.kind,
          beat: committed.kf.time.beat,
          value: committed.kf.value,
          origin: committed.kf.origin,
        };
      } else {
        uiStore.selectedKeyframe = null;
        // A song's effects are timed on the song's own beat grid.
        const song = owningSong(committed.kf);
        const time = song
          ? fmtBeats(committed.beat - songZeroBeat(song))
          : `${committed.beat.toFixed(4)}b`;
        await projectStore.patchAst({
          kind: 'UpdateKeyframe',
          origin: committed.kf.origin,
          replacement: `${valStr} at ${time}`,
        });
      }
    } else if (committed.mode === 'line' && projectStore.snapshot) {
      // Joins the song under it on this deck (tempo is mix-wide).
      await projectStore.addEffectKeyframe(
        committed.deckId,
        committed.beat,
        committed.spec.kind,
        valStr,
      );
    }
  }

  async function deleteKeyframeAtPointer(e: MouseEvent) {
    if (!lanesCanvasEl || !projectStore.snapshot) return;
    const rect = lanesCanvasEl.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const pxPerBeat = rect.width / uiStore.visibleBeats;
    const decks = projectStore.snapshot.compiled.decks;
    const laneH = uiStore.laneHeight;

    for (let idx = 0; idx < decks.length; idx++) {
      const y0 = idx * laneH;
      if (y < y0 || y > y0 + laneH) continue;
      for (const spec of visibleSpecs()) {
        const track = projectStore.snapshot.compiled.automations.find((a) =>
          spec.matches(a.target, decks[idx]),
        );
        if (!track) continue;
        for (const kf of track.keyframes) {
          const kx = beatToX(kf.time.beat, pxPerBeat);
          const ky = valToY(y0, laneH, spec.toNorm(kf.value));
          if (Math.hypot(x - kx, y - ky) < 12 && kf.origin) {
            e.preventDefault();
            if (
              uiStore.selectedKeyframe &&
              uiStore.selectedKeyframe.origin.byte_start === kf.origin.byte_start
            ) {
              uiStore.selectedKeyframe = null;
            }
            await projectStore.patchAst({
              kind: 'DeleteKeyframe',
              origin: kf.origin,
            });
            return;
          }
        }
      }
    }
  }

  async function handleColdNew() {
    const selected = await save({
      filters: [{ name: 'Mix Script', extensions: ['mix'] }],
      defaultPath: 'new_set.mix',
    });
    if (typeof selected === 'string') {
      await projectStore.newProject(selected);
    }
  }

  async function handleColdOpen() {
    const selected = await open({
      multiple: false,
      filters: [{ name: 'Mix Script', extensions: ['mix'] }],
    });
    if (typeof selected === 'string') {
      await projectStore.openProject(selected);
    }
  }
</script>

<div class="arrangement" onwheel={handleWheel}>
  <!-- Pinned 48px Header Strip: 104px Gutter + Sticky Ruler (26px) + Master Tempo Strip (22px) -->
  <div class="header-strip">
    <div class="gutter-stack tabular">
      <div class="gutter-ruler">BAR.BEAT</div>
      <div class="gutter-tempo">
        <span>BPM</span>
        <span class="mode-tag">
          {projectStore.snapshot?.compiled.tempo_mode === 'Manual' ? 'Man' : 'Auto'}
        </span>
      </div>
    </div>
    <canvas
      bind:this={headerCanvasEl}
      class="header-canvas"
      height={HEADER_H}
      title="Drag ruler to scrub playhead; Shift+Drag to set In–Out range; Double-click to clear"
      onpointerdown={handleHeaderPointerDown}
      onpointermove={handleHeaderPointerMove}
      onpointerup={handleHeaderPointerUp}
      onpointerleave={() => (uiStore.hoverBeat = null)}
      ondblclick={() => projectStore.clearInOutRange()}
    ></canvas>
  </div>

  <!-- Multi-Deck Scroll Area: Pinned 104px Deck Headers + Full-Height Waveform Canvas -->
  <div bind:this={scrollWrapEl} class="decks-scroll scroller">
    <DeckHeaderColumn />
    <div bind:this={lanesStageEl} class="lanes-stage">
      <canvas
        bind:this={lanesCanvasEl}
        class="lanes-canvas"
        style:cursor={hoverCursor}
        onpointerdown={handleLanesPointerDown}
        onpointermove={handleLanesPointerMove}
        onpointerup={handleLanesPointerUp}
        onpointerleave={() => (uiStore.hoverBeat = null)}
        oncontextmenu={deleteKeyframeAtPointer}
        ondblclick={deleteKeyframeAtPointer}
      ></canvas>

      {#if !projectStore.snapshot}
        <div class="onboarding-card">
          <h2>DjMixScripter</h2>
          <p>Create a new mix script or open an existing <code>.mix</code> file to begin arranging.</p>
          <div class="onboarding-actions">
            <button type="button" class="ui-btn primary" onclick={handleColdNew}>
              Create New .mix
            </button>
            <button type="button" class="ui-btn" onclick={handleColdOpen}>
              Open Existing .mix
            </button>
          </div>
        </div>
      {/if}
    </div>
  </div>

  <!-- Pinned 32px Overview Minimap + Logarithmic Zoom Bar -->
  <MinimapNavBar />
</div>

<style>
  .arrangement {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg-canvas);
  }

  .header-strip {
    height: 48px;
    flex-shrink: 0;
    display: flex;
    border-bottom: 1px solid var(--border-subtle);
    user-select: none;
  }

  .gutter-stack {
    width: 104px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg-panel);
    border-right: 1px solid var(--border-subtle);
    font-size: 10px;
    color: var(--text-muted);
  }

  .gutter-ruler {
    height: 26px;
    padding: 0 8px;
    display: flex;
    align-items: center;
    background: var(--bg-chrome);
    border-bottom: 1px solid var(--border-subtle);
  }

  .gutter-tempo {
    height: 22px;
    padding: 0 8px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    background: #101014;
  }

  .mode-tag {
    color: var(--accent-bright);
    font-weight: 600;
  }

  .header-canvas {
    flex: 1;
    min-width: 0;
    height: 48px;
    display: block;
    cursor: ew-resize;
  }

  .decks-scroll {
    flex: 1;
    min-height: 0;
    display: flex;
    overflow-y: auto;
    overflow-x: hidden;
    position: relative;
  }

  .lanes-stage {
    flex: 1;
    min-width: 0;
    position: relative;
  }

  .lanes-canvas {
    width: 100%;
    display: block;
  }

  .onboarding-card {
    position: absolute;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    background: var(--bg-elevated);
    border: 1px solid var(--border-strong);
    border-radius: 6px;
    padding: 18px 22px;
    max-width: 360px;
    text-align: center;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .onboarding-card h2 {
    margin: 0;
    font-size: 15px;
    font-weight: 600;
    color: var(--text-primary);
  }

  .onboarding-card p {
    margin: 0;
    font-size: 12px;
    color: var(--text-secondary);
    line-height: 1.4;
  }

  .onboarding-actions {
    display: flex;
    justify-content: center;
    gap: 8px;
    margin-top: 4px;
  }
</style>
