<script lang="ts">
  import { projectStore, type ManipulationKind } from '../stores/project.svelte';
  import type { AutomationTrack, Keyframe, ParamTarget, TrackPlacement } from '../ipc/types';

  type ManipSpec = {
    kind: Exclude<ManipulationKind, 'all'>;
    label: string;
    color: string;
    pointColor: string;
    matches: (target: ParamTarget, deckId: string) => boolean;
    toNorm: (val: number) => number;
    fromNorm: (norm: number) => number;
    formatDsl: (val: number) => string;
  };

  const MANIP_SPECS: ManipSpec[] = [
    {
      kind: 'tempo',
      label: 'Tempo (BPM)',
      color: '#f8fafc',
      pointColor: '#ffffff',
      matches: (t) => t === 'MasterTempoBpm',
      toNorm: (bpm) => Math.min(1, Math.max(0, (bpm - 60) / 140)),
      fromNorm: (n) => 60 + Math.min(1, Math.max(0, n)) * 140,
      formatDsl: (bpm) => bpm.toFixed(1),
    },
    {
      kind: 'fader',
      label: 'Fader',
      color: '#f59e0b',
      pointColor: '#fbbf24',
      matches: (t, d) => typeof t === 'object' && 'DeckFader' in t && t.DeckFader.deck === d,
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'eq.low',
      label: 'EQ Low',
      color: '#10b981',
      pointColor: '#34d399',
      matches: (t, d) =>
        typeof t === 'object' && 'DeckEq' in t && t.DeckEq.deck === d && t.DeckEq.band === 'Low',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'eq.mid',
      label: 'EQ Mid',
      color: '#14b8a6',
      pointColor: '#2dd4bf',
      matches: (t, d) =>
        typeof t === 'object' && 'DeckEq' in t && t.DeckEq.deck === d && t.DeckEq.band === 'Mid',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'eq.high',
      label: 'EQ High',
      color: '#38bdf8',
      pointColor: '#7dd3fc',
      matches: (t, d) =>
        typeof t === 'object' && 'DeckEq' in t && t.DeckEq.deck === d && t.DeckEq.band === 'High',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'filter.cutoff',
      label: 'Filter Cutoff',
      color: '#a855f7',
      pointColor: '#c084fc',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckFilter' in t &&
        t.DeckFilter.deck === d &&
        t.DeckFilter.param === 'CutoffHz',
      toNorm: (hz) => {
        const clamped = Math.min(18000, Math.max(20, hz));
        return Math.log(clamped / 20) / Math.log(18000 / 20);
      },
      fromNorm: (n) => 20 * Math.pow(18000 / 20, Math.min(1, Math.max(0, n))),
      formatDsl: (hz) => `${Math.round(hz)}Hz`,
    },
    {
      kind: 'filter.resonance',
      label: 'Filter Reso',
      color: '#8b5cf6',
      pointColor: '#a78bfa',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckFilter' in t &&
        t.DeckFilter.deck === d &&
        t.DeckFilter.param === 'ResonanceQ',
      toNorm: (q) => Math.min(1, Math.max(0, (q - 0.5) / 11.5)),
      fromNorm: (n) => 0.5 + Math.min(1, Math.max(0, n)) * 11.5,
      formatDsl: (q) => q.toFixed(2),
    },
    {
      kind: 'filter.mix',
      label: 'Filter Mix',
      color: '#6366f1',
      pointColor: '#818cf8',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckFilter' in t &&
        t.DeckFilter.deck === d &&
        t.DeckFilter.param === 'Mix',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'color_filter',
      label: 'Color Filter',
      color: '#d946ef',
      pointColor: '#e879f9',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckInsertFx' in t &&
        t.DeckInsertFx.deck === d &&
        t.DeckInsertFx.fx_id === 'color_filter',
      toNorm: (v) => Math.min(1, Math.max(0, (v + 1) * 0.5)),
      fromNorm: (n) => Math.min(1, Math.max(-1, n * 2 - 1)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'pan',
      label: 'Pan',
      color: '#06b6d4',
      pointColor: '#22d3ee',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckInsertFx' in t &&
        t.DeckInsertFx.deck === d &&
        t.DeckInsertFx.fx_id === 'pan',
      toNorm: (v) => Math.min(1, Math.max(0, (v + 1) * 0.5)),
      fromNorm: (n) => Math.min(1, Math.max(-1, n * 2 - 1)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'gate.mix',
      label: 'Gate',
      color: '#eab308',
      pointColor: '#facc15',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckInsertFx' in t &&
        t.DeckInsertFx.deck === d &&
        t.DeckInsertFx.fx_id === 'gate',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'crush.mix',
      label: 'Bitcrusher',
      color: '#84cc16',
      pointColor: '#a3e635',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckInsertFx' in t &&
        t.DeckInsertFx.deck === d &&
        t.DeckInsertFx.fx_id === 'crush',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'drive.mix',
      label: 'Drive',
      color: '#f97316',
      pointColor: '#fb923c',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckInsertFx' in t &&
        t.DeckInsertFx.deck === d &&
        t.DeckInsertFx.fx_id === 'drive',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'flanger.mix',
      label: 'Flanger',
      color: '#22c55e',
      pointColor: '#4ade80',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckInsertFx' in t &&
        t.DeckInsertFx.deck === d &&
        t.DeckInsertFx.fx_id === 'flanger',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'roll.active',
      label: 'Beat Roll',
      color: '#ef4444',
      pointColor: '#f87171',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckInsertFx' in t &&
        t.DeckInsertFx.deck === d &&
        t.DeckInsertFx.fx_id === 'roll',
      toNorm: (v) => (v >= 0.5 ? 1 : 0),
      fromNorm: (n) => (n >= 0.5 ? 1 : 0),
      formatDsl: (v) => (v >= 0.5 ? '1' : '0'),
    },
    {
      kind: 'send.echo',
      label: 'Echo Send',
      color: '#ec4899',
      pointColor: '#f472b6',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckSend' in t &&
        t.DeckSend.deck === d &&
        t.DeckSend.bus === 'echo',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
    {
      kind: 'send.reverb',
      label: 'Reverb Send',
      color: '#f43f5e',
      pointColor: '#fb7185',
      matches: (t, d) =>
        typeof t === 'object' &&
        'DeckSend' in t &&
        t.DeckSend.deck === d &&
        t.DeckSend.bus === 'reverb',
      toNorm: (v) => Math.min(1, Math.max(0, v)),
      fromNorm: (n) => Math.min(1, Math.max(0, n)),
      formatDsl: (v) => `${Math.round(v * 100)}%`,
    },
  ];

  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let viewStartBeat = $state(0);
  let visibleBeats = $state(64); // Default 16-bar working window
  let followPlayhead = $state(true);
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
  let draggingPlacement = $state<{
    placement: TrackPlacement;
    targetDeck: string;
    grabOffsetBeats: number;
    beat: number;
    startX: number;
    startY: number;
    hasDragged: boolean;
  } | null>(null);
  let draggingTrim = $state<{
    placement: TrackPlacement;
    side: 'left' | 'right';
    startBeat: number;
    cueInBeat: number;
    durationBeats: number;
    hasDragged: boolean;
  } | null>(null);
  let hoverCursor = $state<'crosshair' | 'grab' | 'ns-resize' | 'move' | 'ew-resize'>('crosshair');

  const LANE_HEIGHT = 240;
  const RULER_HEIGHT = 28;

  function visibleSpecs(): ManipSpec[] {
    const active = projectStore.activeManipulation;
    if (active === 'all') return MANIP_SPECS;
    return MANIP_SPECS.filter((s) => s.kind === active);
  }

  function distToSegment(px: number, py: number, x1: number, y1: number, x2: number, y2: number): number {
    const dx = x2 - x1;
    const dy = y2 - y1;
    const lenSq = dx * dx + dy * dy;
    if (lenSq === 0) return Math.hypot(px - x1, py - y1);
    const t = Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / lenSq));
    return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
  }

  function totalBeats(): number {
    const placements = projectStore.snapshot?.compiled.placements ?? [];
    let maxB = 64;
    for (const p of placements) {
      maxB = Math.max(maxB, p.set_start_beat + p.duration_beats);
    }
    return maxB;
  }

  function beatToX(beat: number, pxPerBeat: number): number {
    return (beat - viewStartBeat) * pxPerBeat;
  }

  function xToBeat(x: number, pxPerBeat: number): number {
    return viewStartBeat + x / pxPerBeat;
  }

  function clampViewport() {
    const maxB = totalBeats();
    visibleBeats = Math.max(4, Math.min(maxB, visibleBeats));
    viewStartBeat = Math.max(0, Math.min(Math.max(0, maxB - visibleBeats), viewStartBeat));
  }

  function zoomBy(factor: number, anchorBeat?: number) {
    const maxB = totalBeats();
    const oldVis = visibleBeats;
    const newVis = Math.max(4, Math.min(maxB, oldVis * factor));
    const anchor = anchorBeat ?? viewStartBeat + oldVis * 0.5;
    const ratio = (anchor - viewStartBeat) / oldVis;
    visibleBeats = newVis;
    viewStartBeat = anchor - ratio * newVis;
    clampViewport();
  }

  function handleWheel(e: WheelEvent) {
    if (!canvasEl) return;
    e.preventDefault();
    const rect = canvasEl.getBoundingClientRect();
    const pxPerBeat = rect.width / visibleBeats;
    const cursorBeatAtMouse = xToBeat(e.clientX - rect.left, pxPerBeat);

    if (e.ctrlKey || e.metaKey || (!e.shiftKey && Math.abs(e.deltaY) >= Math.abs(e.deltaX))) {
      // Zoom around cursor
      const factor = e.deltaY > 0 ? 1.18 : 0.85;
      zoomBy(factor, cursorBeatAtMouse);
    } else {
      // Scroll horizontally
      const delta = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
      viewStartBeat += (delta / rect.width) * visibleBeats * 0.5;
      clampViewport();
    }
  }

  function valToY(y0: number, norm: number): number {
    return y0 + LANE_HEIGHT - 8 - Math.min(1, Math.max(0, norm)) * (LANE_HEIGHT - 28);
  }

  function yToNorm(y0: number, y: number): number {
    return Math.min(1, Math.max(0, 1 - (y - (y0 + 20)) / (LANE_HEIGHT - 28)));
  }

  function draw() {
    if (!canvasEl) return;
    const ctx = canvasEl.getContext('2d');
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    const width = canvasEl.clientWidth;
    const decks = projectStore.snapshot?.compiled.decks ?? ['A', 'B'];
    const height = RULER_HEIGHT + decks.length * LANE_HEIGHT;

    if (canvasEl.width !== width * dpr || canvasEl.height !== height * dpr) {
      canvasEl.width = width * dpr;
      canvasEl.height = height * dpr;
      canvasEl.style.height = `${height}px`;
    }

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.fillStyle = '#09090b';
    ctx.fillRect(0, 0, width, height);

    const maxBeats = totalBeats();
    const pxPerBeat = width / visibleBeats;
    const viewEndBeat = viewStartBeat + visibleBeats;

    // Ruler & beatgrid (only visible beat range)
    ctx.fillStyle = '#18181b';
    ctx.fillRect(0, 0, width, RULER_HEIGHT);
    ctx.font = '10px monospace';
    const stepBeats = visibleBeats <= 16 ? 1 : visibleBeats <= 96 ? 4 : 16;
    const firstGridBeat = Math.floor(viewStartBeat / stepBeats) * stepBeats;
    for (let b = firstGridBeat; b <= viewEndBeat; b += stepBeats) {
      if (b < 0 || b > maxBeats) continue;
      const x = beatToX(b, pxPerBeat);
      const isBar = b % 4 === 0;
      const isPhrase = b % 16 === 0;
      ctx.strokeStyle = isPhrase ? '#3f3f46' : isBar ? '#27272a' : '#1f1f23';
      ctx.beginPath();
      ctx.moveTo(x, RULER_HEIGHT);
      ctx.lineTo(x, height);
      ctx.stroke();

      if (isBar && (visibleBeats <= 64 || isPhrase)) {
        ctx.fillStyle = '#a1a1aa';
        ctx.fillText(`bar ${Math.floor(b / 4) + 1}`, x + 3, 18);
      }
    }

    const snap = projectStore.snapshot;
    const specs = visibleSpecs();
    if (snap) {
      decks.forEach((deckId, idx) => {
        const y0 = RULER_HEIGHT + idx * LANE_HEIGHT;
        ctx.strokeStyle = '#27272a';
        ctx.beginPath();
        ctx.moveTo(0, y0 + LANE_HEIGHT);
        ctx.lineTo(width, y0 + LANE_HEIGHT);
        ctx.stroke();

        ctx.fillStyle = '#71717a';
        ctx.fillText(`Deck ${deckId}`, 8, y0 + 14);

        const placements = snap.compiled.placements.filter((p) => {
          if (draggingPlacement && draggingPlacement.placement.id === p.id) {
            return draggingPlacement.targetDeck === deckId;
          }
          return p.deck === deckId;
        });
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
          const x0 = beatToX(startBeat, pxPerBeat);
          const w = durBeats * pxPerBeat;
          if (x0 + w < 0 || x0 > width) continue;

          const drawX0 = Math.max(0, x0);
          const drawX1 = Math.min(width, x0 + w);
          ctx.fillStyle = isSelected ? 'rgba(56, 189, 248, 0.24)' : 'rgba(37, 99, 235, 0.16)';
          ctx.fillRect(drawX0, y0 + 18, drawX1 - drawX0, LANE_HEIGHT - 24);
          ctx.strokeStyle = isSelected ? '#38bdf8' : '#3b82f6';
          ctx.lineWidth = isSelected ? 2 : 1;
          ctx.strokeRect(x0, y0 + 18, w, LANE_HEIGHT - 24);
          ctx.lineWidth = 1;

          const peaks = projectStore.peaksByTrack[p.track_id] ?? [];
          const asset = snap.compiled.tracks[p.track_id];
          if (peaks.length > 0 && w > 0) {
            const totalTrackBeats =
              asset && asset.sample_rate > 0
                ? ((asset.duration_samples / asset.sample_rate) * asset.beatgrid.bpm) / 60
                : durBeats;
            const startFrac = Math.max(0, Math.min(1, cueInBeats / Math.max(1, totalTrackBeats)));
            const endFrac = Math.max(
              startFrac,
              Math.min(1, (cueInBeats + durBeats) / Math.max(1, totalTrackBeats)),
            );

            const midY = y0 + 18 + (LANE_HEIGHT - 24) / 2;
            const amp = (LANE_HEIGHT - 28) / 2;
            const startPx = Math.max(0, Math.floor(drawX0 - x0));
            const endPx = Math.min(Math.ceil(w), Math.ceil(drawX1 - x0));
            for (let px = startPx; px < endPx; px++) {
              const frac = startFrac + (px / w) * (endFrac - startFrac);
              const bi = Math.min(peaks.length - 1, Math.floor(frac * peaks.length));
              const b = peaks[bi];
              const top = midY - b.max * amp;
              const h = Math.max(1, (b.max - b.min) * amp);
              ctx.fillStyle = 'rgba(96, 165, 250, 0.45)';
              ctx.fillRect(x0 + px, top, 1, h);

              const rmsH = Math.max(1, b.rms * 2 * amp);
              ctx.fillStyle = '#93c5fd';
              ctx.fillRect(x0 + px, midY - rmsH / 2, 1, rmsH);
            }
          }

          const trackBpm = snap.compiled.tracks[p.track_id]?.beatgrid.bpm;
          const label = trackBpm ? `${p.track_id} • ${trackBpm.toFixed(1)} BPM` : p.track_id;
          ctx.fillStyle = '#e4e4e7';
          ctx.fillText(label, Math.max(6, x0 + 6), y0 + 30);
        }

        // Draw visible manipulation curves & points in their designated colors
        for (const spec of specs) {
          const track = snap.compiled.automations.find((a) => spec.matches(a.target, deckId));
          if (!track || track.keyframes.length === 0) continue;

          ctx.strokeStyle = spec.color;
          ctx.lineWidth = 2;
          ctx.beginPath();
          track.keyframes.forEach((kf, kIdx) => {
            const isDragged = draggingKf?.mode === 'keyframe' && draggingKf.kf === kf;
            const b = isDragged ? draggingKf!.beat : kf.time.beat;
            const norm = isDragged ? draggingKf!.norm : spec.toNorm(kf.value);
            const kx = beatToX(b, pxPerBeat);
            const ky = valToY(y0, norm);
            if (kIdx === 0) ctx.moveTo(kx, ky);
            else ctx.lineTo(kx, ky);
          });
          ctx.stroke();
          ctx.lineWidth = 1;

          for (const kf of track.keyframes) {
            const isDragged = draggingKf?.mode === 'keyframe' && draggingKf.kf === kf;
            const b = isDragged ? draggingKf!.beat : kf.time.beat;
            const norm = isDragged ? draggingKf!.norm : spec.toNorm(kf.value);
            const kx = beatToX(b, pxPerBeat);
            if (kx < -12 || kx > width + 12) continue;
            const ky = valToY(y0, norm);
            ctx.fillStyle = spec.pointColor;
            ctx.beginPath();
            ctx.arc(kx, ky, 5, 0, Math.PI * 2);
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
            const ly = valToY(y0, draggingKf.norm);
            ctx.fillStyle = '#ffffff';
            ctx.beginPath();
            ctx.arc(lx, ly, 6, 0, Math.PI * 2);
            ctx.fill();
          }
        }
      });
    }

    // Playhead
    const playheadBeat = projectStore.cursorBeat;
    const px = beatToX(playheadBeat, pxPerBeat);
    if (px >= 0 && px <= width) {
      ctx.strokeStyle = '#ef4444';
      ctx.beginPath();
      ctx.moveTo(px, 0);
      ctx.lineTo(px, height);
      ctx.stroke();
    }

    ctx.restore();
  }

  $effect(() => {
    if (followPlayhead && projectStore.isPlaying) {
      const b = projectStore.cursorBeat;
      if (b < viewStartBeat || b > viewStartBeat + visibleBeats * 0.92) {
        viewStartBeat = Math.max(0, b - visibleBeats * 0.1);
        clampViewport();
      }
    }
  });

  $effect(() => {
    void projectStore.snapshot;
    void projectStore.peaksByTrack;
    void projectStore.cursorBeat;
    void projectStore.activeManipulation;
    void projectStore.selectedPlacementId;
    void viewStartBeat;
    void visibleBeats;
    void draggingKf;
    void draggingPlacement;
    void draggingTrim;
    draw();
  });

  async function handlePointerDown(e: PointerEvent) {
    if (!canvasEl || !projectStore.snapshot) return;
    const rect = canvasEl.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const maxBeats = totalBeats();
    const pxPerBeat = rect.width / visibleBeats;

    const decks = projectStore.snapshot.compiled.decks;
    const specs = visibleSpecs();

    for (let idx = 0; idx < decks.length; idx++) {
      const y0 = RULER_HEIGHT + idx * LANE_HEIGHT;
      const deckId = decks[idx];

      // 1. Hit-test existing points across visible manipulations
      for (const spec of specs) {
        let track = projectStore.snapshot?.compiled.automations.find((a) =>
          spec.matches(a.target, deckId),
        );
        if (!track) continue;

        for (let kIdx = 0; kIdx < track.keyframes.length; kIdx++) {
          let kf = track.keyframes[kIdx];
          const kx = beatToX(kf.time.beat, pxPerBeat);
          const norm = spec.toNorm(kf.value);
          const ky = valToY(y0, norm);
          if (Math.hypot(x - kx, y - ky) < 12) {
            const beat = kf.time.beat;
            projectStore.cursorBeat = beat;
            projectStore.cursorSec = (beat * 60) / 128;

            if (kf.origin?.template_call_id) {
              await projectStore.patchAst({
                kind: 'UnrollTemplate',
                call_id: kf.origin.template_call_id,
              });
              if (projectStore.error) return;
              track = projectStore.snapshot?.compiled.automations.find((a) =>
                spec.matches(a.target, deckId),
              );
              if (!track) return;
              const foundIdx = track.keyframes.findIndex(
                (cand) => Math.abs(cand.time.beat - beat) < 0.01 && !cand.origin?.template_call_id,
              );
              if (foundIdx === -1) return;
              kIdx = foundIdx;
              kf = track.keyframes[kIdx];
            }

            if (kf.origin && !kf.origin.template_call_id) {
              const minBeat = kIdx > 0 ? track.keyframes[kIdx - 1].time.beat + 0.05 : 0;
              const maxBeat =
                kIdx < track.keyframes.length - 1
                  ? track.keyframes[kIdx + 1].time.beat - 0.05
                  : maxBeats;
              draggingKf = {
                mode: 'keyframe',
                deckId,
                spec,
                track,
                kf,
                kfIndex: kIdx,
                minBeat,
                maxBeat: Math.max(minBeat, maxBeat),
                beat,
                norm: spec.toNorm(kf.value),
                startX: x,
                startY: y,
                hasDragged: false,
              };
            }
            return;
          }
        }
      }

      // 2. Hit-test line segments across visible manipulations
      for (const spec of specs) {
        const track = projectStore.snapshot.compiled.automations.find((a) =>
          spec.matches(a.target, deckId),
        );
        if (!track) continue;

        for (let i = 0; i < track.keyframes.length - 1; i++) {
          const k0 = track.keyframes[i];
          const k1 = track.keyframes[i + 1];
          const x0 = beatToX(k0.time.beat, pxPerBeat);
          const y_0 = valToY(y0, spec.toNorm(k0.value));
          const x1 = beatToX(k1.time.beat, pxPerBeat);
          const y_1 = valToY(y0, spec.toNorm(k1.value));
          if (distToSegment(x, y, x0, y_0, x1, y_1) < 9) {
            const minBeat = k0.time.beat + 0.05;
            const maxBeat = Math.max(minBeat, k1.time.beat - 0.05);
            const beat = Math.max(minBeat, Math.min(maxBeat, xToBeat(x, pxPerBeat)));
            const norm = yToNorm(y0, y);
            projectStore.cursorBeat = beat;
            projectStore.cursorSec = (beat * 60) / 128;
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

      // 3. If a specific effect is selected and this track has no points/lines yet, clicking creates the first point
      if (projectStore.activeManipulation !== 'all' && y >= y0 && y <= y0 + LANE_HEIGHT) {
        const spec = specs[0];
        const existing = spec
          ? projectStore.snapshot.compiled.automations.find((a) => spec.matches(a.target, deckId))
          : undefined;
        if (spec && (!existing || existing.keyframes.length === 0)) {
          const beat = Math.max(0, Math.min(maxBeats, xToBeat(x, pxPerBeat)));
          const norm = yToNorm(y0, y);
          projectStore.cursorBeat = beat;
          projectStore.cursorSec = (beat * 60) / 128;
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

      // 4. Hit-test song placements for selection, trimming, & moving within/between tracks
      if (y >= y0 + 18 && y <= y0 + LANE_HEIGHT - 6) {
        const placements = projectStore.snapshot.compiled.placements.filter(
          (p) => p.deck === deckId,
        );
        for (const p of placements) {
          const x0 = beatToX(p.set_start_beat, pxPerBeat);
          const w = p.duration_beats * pxPerBeat;
          if (x >= x0 && x <= x0 + w) {
            projectStore.selectedPlacementId = p.id;
            if (Math.abs(x - x0) < 8) {
              draggingTrim = {
                placement: p,
                side: 'left',
                startBeat: p.set_start_beat,
                cueInBeat: p.track_cue_in_beat,
                durationBeats: p.duration_beats,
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

    // Seek playhead to clicked beat (and jump live playback if currently playing)
    projectStore.selectedPlacementId = null;
    const beat = Math.max(0, Math.min(maxBeats, xToBeat(x, pxPerBeat)));
    await projectStore.seekToBeat(beat);
  }

  function handlePointerMove(e: PointerEvent) {
    if (!canvasEl || !projectStore.snapshot) return;
    const rect = canvasEl.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const maxBeats = totalBeats();
    const pxPerBeat = rect.width / visibleBeats;
    const specs = visibleSpecs();

    if (draggingTrim) {
      const p = draggingTrim.placement;
      const asset = projectStore.snapshot?.compiled.tracks[p.track_id];
      const totalTrackBeats =
        asset && asset.sample_rate > 0
          ? ((asset.duration_samples / asset.sample_rate) * asset.beatgrid.bpm) / 60
          : Infinity;
      const rawBeat = xToBeat(x, pxPerBeat);
      const snappedBeat = e.altKey ? rawBeat : Math.round(rawBeat * 4) / 4;
      if (draggingTrim.side === 'right') {
        const maxDur = Math.max(1, totalTrackBeats - p.track_cue_in_beat);
        const nextDur = Math.min(maxDur, Math.max(1, snappedBeat - p.set_start_beat));
        draggingTrim = { ...draggingTrim, durationBeats: nextDur, hasDragged: true };
      } else {
        const endBeat = p.set_start_beat + p.duration_beats;
        const clampedStart = Math.max(0, Math.min(endBeat - 1, snappedBeat));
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
      const laneIdx = Math.max(
        0,
        Math.min(decks.length - 1, Math.floor((y - RULER_HEIGHT) / LANE_HEIGHT)),
      );
      const targetDeck = decks[laneIdx];
      const rawBeat = Math.max(0, xToBeat(x, pxPerBeat) - draggingPlacement.grabOffsetBeats);
      const beat = e.altKey ? rawBeat : Math.round(rawBeat * 4) / 4;
      const moved =
        Math.hypot(x - draggingPlacement.startX, y - draggingPlacement.startY) >= 4;
      draggingPlacement = {
        ...draggingPlacement,
        targetDeck,
        beat,
        hasDragged: draggingPlacement.hasDragged || moved,
      };
      return;
    }

    if (!draggingKf) {
      let nextCursor: 'crosshair' | 'grab' | 'ns-resize' | 'move' | 'ew-resize' = 'crosshair';
      const decks = projectStore.snapshot.compiled.decks;
      for (let idx = 0; idx < decks.length; idx++) {
        const y0 = RULER_HEIGHT + idx * LANE_HEIGHT;
        for (const spec of specs) {
          const track = projectStore.snapshot.compiled.automations.find((a) =>
            spec.matches(a.target, decks[idx]),
          );
          if (!track) continue;
          for (const kf of track.keyframes) {
            const kx = beatToX(kf.time.beat, pxPerBeat);
            const ky = valToY(y0, spec.toNorm(kf.value));
            if (Math.hypot(x - kx, y - ky) < 12) {
              nextCursor = 'grab';
              break;
            }
          }
          if (nextCursor !== 'crosshair') break;
          for (let i = 0; i < track.keyframes.length - 1; i++) {
            const k0 = track.keyframes[i];
            const k1 = track.keyframes[i + 1];
            const x0 = beatToX(k0.time.beat, pxPerBeat);
            const y_0 = valToY(y0, spec.toNorm(k0.value));
            const x1 = beatToX(k1.time.beat, pxPerBeat);
            const y_1 = valToY(y0, spec.toNorm(k1.value));
            if (distToSegment(x, y, x0, y_0, x1, y_1) < 9) {
              nextCursor = 'ns-resize';
              break;
            }
          }
          if (nextCursor !== 'crosshair') break;
        }
        if (nextCursor === 'crosshair' && y >= y0 + 18 && y <= y0 + LANE_HEIGHT - 6) {
          const placements = projectStore.snapshot.compiled.placements.filter(
            (p) => p.deck === decks[idx],
          );
          for (const p of placements) {
            const x0 = beatToX(p.set_start_beat, pxPerBeat);
            const w = p.duration_beats * pxPerBeat;
            if (x >= x0 && x <= x0 + w) {
              nextCursor =
                Math.abs(x - x0) < 8 || Math.abs(x - (x0 + w)) < 8 ? 'ew-resize' : 'move';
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
    const y0 = RULER_HEIGHT + idx * LANE_HEIGHT;
    const norm = yToNorm(y0, y);
    const beat = Math.max(draggingKf.minBeat, Math.min(draggingKf.maxBeat, xToBeat(x, pxPerBeat)));

    projectStore.cursorBeat = beat;
    projectStore.cursorSec = (beat * 60) / 128;

    const moved = Math.hypot(x - draggingKf.startX, y - draggingKf.startY) >= 4;
    const hasDragged = draggingKf.hasDragged || moved;
    draggingKf = { ...draggingKf, beat, norm, hasDragged };
  }

  async function handlePointerUp(e: PointerEvent) {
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
      } else if (canvasEl) {
        const rect = canvasEl.getBoundingClientRect();
        const beat = Math.max(
          0,
          Math.min(totalBeats(), xToBeat(e.clientX - rect.left, rect.width / visibleBeats)),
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
        await projectStore.patchAst({
          kind: 'DeleteKeyframe',
          origin: committed.kf.origin,
        });
      } else {
        await projectStore.patchAst({
          kind: 'UpdateKeyframe',
          origin: committed.kf.origin,
          replacement: `${valStr} at ${committed.beat.toFixed(2)}b`,
        });
      }
    } else if (committed.mode === 'line' && projectStore.snapshot) {
      const text = projectStore.snapshot.script_text;
      const lastBrace = text.lastIndexOf('}');
      if (lastBrace !== -1) {
        const target =
          committed.spec.kind === 'tempo'
            ? 'tempo'
            : `deck[${committed.deckId}].${committed.spec.kind}`;
        const stmt = `  set ${target} = ${valStr} at ${committed.beat.toFixed(2)}b\n`;
        await projectStore.patchAst({
          kind: 'ReplaceSpan',
          byte_start: lastBrace,
          byte_end: lastBrace,
          replacement: stmt,
        });
      }
    }
  }
</script>

<div class="timeline-wrap">
  <canvas
    bind:this={canvasEl}
    style:cursor={hoverCursor}
    onpointerdown={handlePointerDown}
    onpointermove={handlePointerMove}
    onpointerup={handlePointerUp}
    onwheel={handleWheel}
  ></canvas>
  <div class="nav-bar">
    <label class="slider-group">
      <span class="nav-lbl">Pos</span>
      <input
        type="range"
        class="nav-slider"
        min={0}
        max={Math.max(0, totalBeats() - visibleBeats)}
        step={0.25}
        bind:value={viewStartBeat}
        aria-label="Timeline horizontal scroll"
      />
    </label>
    <label class="slider-group">
      <span class="nav-lbl">Zoom</span>
      <input
        type="range"
        class="nav-slider"
        min={4}
        max={Math.max(4, totalBeats())}
        step={1}
        value={Math.max(4, totalBeats()) + 4 - visibleBeats}
        oninput={(e) => {
          const maxB = Math.max(4, totalBeats());
          const raw = Number((e.currentTarget as HTMLInputElement).value);
          const nextVis = Math.max(4, Math.min(maxB, maxB + 4 - raw));
          const center = viewStartBeat + visibleBeats * 0.5;
          visibleBeats = nextVis;
          viewStartBeat = center - nextVis * 0.5;
          clampViewport();
        }}
        aria-label="Timeline horizontal zoom"
      />
    </label>
    <div class="zoom-controls">
      <label class="follow-toggle">
        <input type="checkbox" bind:checked={followPlayhead} />
        Follow
      </label>
      <button
        onclick={() => {
          visibleBeats = totalBeats();
          viewStartBeat = 0;
        }}
      >
        Fit
      </button>
      <span class="window-info">{Math.round(visibleBeats / 4)} bars</span>
    </div>
  </div>
  <div class="legend">
    {#each visibleSpecs() as spec}
      <span class="legend-item">
        <span class="swatch" style:background={spec.color}></span>
        {spec.label}
      </span>
    {/each}
  </div>
</div>

<style>
  .timeline-wrap {
    flex: 1;
    overflow: auto;
    background: #09090b;
    display: flex;
    flex-direction: column;
  }
  canvas {
    width: 100%;
    display: block;
  }
  .nav-bar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px 12px;
    background: #141417;
    border-top: 1px solid #27272a;
  }
  .slider-group {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .nav-lbl {
    font-size: 11px;
    color: #a1a1aa;
    white-space: nowrap;
  }
  .nav-slider {
    flex: 1;
    width: 100%;
    cursor: pointer;
    accent-color: #3b82f6;
  }
  .zoom-controls {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    color: #d4d4d8;
  }
  .zoom-controls button {
    background: #27272a;
    color: #f4f4f5;
    border: 1px solid #3f3f46;
    border-radius: 4px;
    padding: 2px 8px;
    font-size: 11px;
    cursor: pointer;
  }
  .follow-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    cursor: pointer;
  }
  .window-info {
    font-family: monospace;
    color: #a1a1aa;
    min-width: 52px;
    text-align: right;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 14px;
    padding: 6px 12px;
    font-size: 11px;
    color: #d4d4d8;
    border-top: 1px solid #27272a;
    background: #18181b;
  }
  .legend-item {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .swatch {
    width: 10px;
    height: 10px;
    border-radius: 2px;
    display: inline-block;
  }
</style>
