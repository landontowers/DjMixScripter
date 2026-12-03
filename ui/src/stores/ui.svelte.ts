import { projectStore, type ManipulationKind } from './project.svelte';
import type { AstOrigin } from '../ipc/types';

export interface SelectedKeyframe {
  deckId: string;
  specKind: Exclude<ManipulationKind, 'all'>;
  beat: number;
  value: number;
  origin: AstOrigin;
}

class UiStore {
  viewStartBeat = $state(0);
  visibleBeats = $state(64); // Default 16-bar window
  followPlayhead = $state(false);
  dockCollapsed = $state(false);
  laneHeight = $state(164);
  hoverBeat = $state<number | null>(null);
  altHeld = $state(false);
  selectedKeyframe = $state<SelectedKeyframe | null>(null);
  cancelDragToken = $state(0);

  totalBeats(): number {
    const placements = projectStore.snapshot?.compiled.placements ?? [];
    let maxB = 64;
    for (const p of placements) {
      maxB = Math.max(maxB, p.set_start_beat + p.duration_beats);
    }
    return maxB;
  }

  currentBeatMarkerStep(): number {
    const v = this.visibleBeats;
    return v <= 4
      ? 0.125
      : v <= 16
        ? 0.25
        : v <= 32
          ? 0.5
          : v <= 64
            ? 1
            : v <= 160
              ? 2
              : v <= 320
                ? 4
                : 8;
  }

  currentSnapStep(): number {
    return Math.max(0.0625, this.currentBeatMarkerStep() / 4);
  }

  snapBeat(rawBeat: number, altOverride = false): number {
    if (altOverride || this.altHeld) return rawBeat;
    const step = this.currentSnapStep();
    return Math.round(rawBeat / step) * step;
  }

  clampViewport() {
    const maxB = this.totalBeats();
    this.visibleBeats = Math.max(1, Math.min(maxB, this.visibleBeats));
    this.viewStartBeat = Math.max(
      0,
      Math.min(Math.max(0, maxB - this.visibleBeats), this.viewStartBeat),
    );
  }

  zoomBy(factor: number, anchorBeat?: number) {
    const maxB = this.totalBeats();
    const oldVis = this.visibleBeats;
    const newVis = Math.max(1, Math.min(maxB, oldVis * factor));
    const anchor = anchorBeat ?? this.viewStartBeat + oldVis * 0.5;
    const ratio = (anchor - this.viewStartBeat) / Math.max(1e-6, oldVis);
    this.visibleBeats = newVis;
    this.viewStartBeat = anchor - ratio * newVis;
    this.clampViewport();
  }

  setVisibleBeatsLog(normZeroToOne: number) {
    // normZeroToOne: 0 = widest (totalBeats), 1 = tightest (1 beat)
    const maxB = Math.max(1, this.totalBeats());
    const t = Math.min(1, Math.max(0, normZeroToOne));
    const nextVis = Math.max(1, Math.min(maxB, Math.pow(maxB, 1 - t)));
    const center = this.viewStartBeat + this.visibleBeats * 0.5;
    this.visibleBeats = nextVis;
    this.viewStartBeat = center - nextVis * 0.5;
    this.clampViewport();
  }

  getZoomLogNorm(): number {
    const maxB = Math.max(1.0001, this.totalBeats());
    const clampedVis = Math.max(1, Math.min(maxB, this.visibleBeats));
    return Math.min(1, Math.max(0, 1 - Math.log(clampedVis) / Math.log(maxB)));
  }

  zoomToFit() {
    this.visibleBeats = this.totalBeats();
    this.viewStartBeat = 0;
  }

  triggerCancelDrag() {
    this.cancelDragToken += 1;
  }
}

export const uiStore = new UiStore();
