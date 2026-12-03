import { backendIpc } from '../ipc/client';
import type {
  AstPatchPayload,
  PeakBucket,
  ProjectSnapshot,
  RenderOptions,
} from '../ipc/types';

export type ManipulationKind =
  | 'all'
  | 'tempo'
  | 'fader'
  | 'eq.low'
  | 'eq.mid'
  | 'eq.high'
  | 'filter.cutoff'
  | 'filter.resonance'
  | 'filter.mix'
  | 'color_filter'
  | 'pan'
  | 'gate.mix'
  | 'crush.mix'
  | 'drive.mix'
  | 'flanger.mix'
  | 'roll.active'
  | 'send.echo'
  | 'send.reverb';

class ProjectStore {
  snapshot = $state<ProjectSnapshot | null>(null);
  peaksByTrack = $state<Record<string, PeakBucket[]>>({});
  error = $state<string | null>(null);
  statusMessage = $state<string>('Open a .mix file to begin');
  isPlaying = $state(false);
  isPaused = $state(false);
  cursorSec = $state(0);
  cursorBeat = $state(0);
  currentBpm = $state(124.0);
  loopRange = $state(false);
  clickTrack = $state(false);
  soloDeck = $state<string | null>(null);
  activeManipulation = $state<ManipulationKind>('all');
  selectedPlacementId = $state<number | null>(null);
  selectionStartSec = $state<number | null>(null);
  selectionEndSec = $state<number | null>(null);
  undoStack = $state<string[]>([]);
  redoStack = $state<string[]>([]);

  private cursorTimer: number | null = null;

  get renderOptions(): RenderOptions {
    return {
      block_size: 512,
      click_track: this.clickTrack,
      solo_deck: this.soloDeck,
    };
  }

  async openProject(path: string) {
    this.error = null;
    this.statusMessage = `Loading ${path}...`;
    try {
      const snap = await backendIpc.openProject(path);
      this.undoStack = [];
      this.redoStack = [];
      this.applySnapshot(snap);
      this.statusMessage = `Loaded ${path}`;
    } catch (e) {
      this.error = String(e);
      this.statusMessage = 'Load failed';
    }
  }

  async newProject(path: string) {
    this.error = null;
    this.statusMessage = `Creating ${path}...`;
    try {
      const snap = await backendIpc.newProject(path);
      this.undoStack = [];
      this.redoStack = [];
      this.applySnapshot(snap);
      this.statusMessage = `Created ${path}`;
    } catch (e) {
      this.error = String(e);
      this.statusMessage = 'Create failed';
    }
  }

  async setDeckCount(count: number) {
    if (!this.snapshot) return;
    this.error = null;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.setDeckCount(count);
      if (prev !== snap.script_text) this.pushUndo(prev);
      this.applySnapshot(snap);
      this.statusMessage = `Decks: ${snap.compiled.decks.join(', ')}`;
    } catch (e) {
      this.error = String(e);
    }
  }

  async addSongToDeck(flacPath: string, deck: string, startBeat: number | null = null) {
    if (!this.snapshot) return;
    this.error = null;
    this.statusMessage = `Analyzing & adding song to Deck ${deck}...`;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.addSongToDeck(flacPath, deck, startBeat);
      if (prev !== snap.script_text) this.pushUndo(prev);
      this.applySnapshot(snap);
      this.statusMessage = `Added song to Deck ${deck}`;
    } catch (e) {
      this.error = String(e);
      this.statusMessage = 'Add song failed';
    }
  }

  async movePlacement(placementId: number, newDeck: string, newStartBeat: number) {
    if (!this.snapshot) return;
    this.error = null;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.moveSongPlacement(placementId, newDeck, newStartBeat);
      if (prev !== snap.script_text) this.pushUndo(prev);
      this.applySnapshot(snap);
      this.statusMessage = `Moved song to Deck ${newDeck} @ ${newStartBeat.toFixed(2)}b`;
    } catch (e) {
      this.error = String(e);
    }
  }

  async removePlacement(placementId: number) {
    if (!this.snapshot) return;
    this.error = null;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.removeSongPlacement(placementId);
      if (prev !== snap.script_text) this.pushUndo(prev);
      if (this.selectedPlacementId === placementId) {
        this.selectedPlacementId = null;
      }
      this.applySnapshot(snap);
      this.statusMessage = 'Removed song from timeline';
    } catch (e) {
      this.error = String(e);
    }
  }

  async trimPlacement(
    placementId: number,
    newStartBeat: number,
    newCueInBeat: number,
    newDurationBeats: number,
  ) {
    if (!this.snapshot) return;
    this.error = null;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.trimSongPlacement(
        placementId,
        newStartBeat,
        newCueInBeat,
        newDurationBeats,
      );
      if (prev !== snap.script_text) this.pushUndo(prev);
      this.applySnapshot(snap);
      this.statusMessage = `Trimmed song (${newDurationBeats.toFixed(1)}b)`;
    } catch (e) {
      this.error = String(e);
    }
  }

  async splitSelectedAtCursor() {
    if (!this.snapshot || this.selectedPlacementId === null) return;
    this.error = null;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.splitSongPlacement(
        this.selectedPlacementId,
        this.cursorBeat,
      );
      if (prev !== snap.script_text) this.pushUndo(prev);
      this.selectedPlacementId = null;
      this.applySnapshot(snap);
      this.statusMessage = `Split song at ${this.cursorBeat.toFixed(2)}b`;
    } catch (e) {
      this.error = String(e);
    }
  }

  async setTrackBpm(trackId: string, bpm: number) {
    if (!this.snapshot) return;
    this.error = null;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.setTrackBpm(trackId, bpm);
      if (prev !== snap.script_text) this.pushUndo(prev);
      this.applySnapshot(snap);
      this.statusMessage = `Set ${trackId} tempo to ${bpm.toFixed(1)} BPM`;
    } catch (e) {
      this.error = String(e);
    }
  }

  async setTempoMode(manualBpm: number | null) {
    if (!this.snapshot) return;
    this.error = null;
    const prev = this.snapshot.script_text;
    try {
      const snap = await backendIpc.setTempoMode(manualBpm);
      if (prev !== snap.script_text) this.pushUndo(prev);
      this.applySnapshot(snap);
      this.statusMessage =
        manualBpm !== null
          ? `Manual tempo override: ${manualBpm.toFixed(1)} BPM (auto crossfade off)`
          : 'Auto tempo crossfade enabled';
    } catch (e) {
      this.error = String(e);
    }
  }

  async updateScript(text: string, save: boolean) {
    this.error = null;
    const prev = this.snapshot?.script_text;
    try {
      const snap = await backendIpc.updateScriptText(text, save);
      if (prev !== undefined && prev !== snap.script_text) {
        this.pushUndo(prev);
      }
      this.applySnapshot(snap);
      this.statusMessage = save ? 'Saved & compiled' : 'Compiled';
    } catch (e) {
      this.error = String(e);
    }
  }

  async patchAst(patch: AstPatchPayload) {
    this.error = null;
    const prev = this.snapshot?.script_text;
    try {
      const snap = await backendIpc.applyAstPatch(patch);
      if (prev !== undefined && prev !== snap.script_text) {
        this.pushUndo(prev);
      }
      this.applySnapshot(snap);
      this.statusMessage = 'Patched .mix script';
    } catch (e) {
      this.error = String(e);
    }
  }

  async undo() {
    if (this.undoStack.length === 0 || !this.snapshot) return;
    const prev = this.undoStack[this.undoStack.length - 1];
    this.undoStack = this.undoStack.slice(0, -1);
    this.redoStack = [...this.redoStack, this.snapshot.script_text];
    this.error = null;
    try {
      const snap = await backendIpc.updateScriptText(prev, true);
      this.applySnapshot(snap);
      this.statusMessage = 'Undid last edit';
    } catch (e) {
      this.error = String(e);
    }
  }

  async redo() {
    if (this.redoStack.length === 0 || !this.snapshot) return;
    const next = this.redoStack[this.redoStack.length - 1];
    this.redoStack = this.redoStack.slice(0, -1);
    this.undoStack = [...this.undoStack, this.snapshot.script_text];
    this.error = null;
    try {
      const snap = await backendIpc.updateScriptText(next, true);
      this.applySnapshot(snap);
      this.statusMessage = 'Redid edit';
    } catch (e) {
      this.error = String(e);
    }
  }

  private pushUndo(prevText: string) {
    this.undoStack = [...this.undoStack.slice(-99), prevText];
    this.redoStack = [];
  }

  async play(startSec?: number, endSec?: number | null) {
    if (!this.snapshot) return;
    this.error = null;
    const from = startSec ?? this.cursorSec ?? 0;
    const to = endSec !== undefined ? endSec : null;
    this.statusMessage = `Starting live playback from ${from.toFixed(1)}s...`;
    try {
      await backendIpc.playRange(from, to, this.loopRange, this.renderOptions);
      this.isPlaying = true;
      this.isPaused = false;
      this.statusMessage = 'Playing';
      this.startCursorPolling();
    } catch (e) {
      this.error = String(e);
      this.statusMessage = `Playback error: ${this.error}`;
    }
  }

  async seekToBeat(beat: number) {
    if (!this.snapshot) return;
    const clampedBeat = Math.max(0, beat);
    this.cursorBeat = clampedBeat;
    try {
      const pos = await backendIpc.beatToSeconds(clampedBeat);
      this.cursorSec = pos.sec;
      this.currentBpm = pos.bpm;
      this.selectionStartSec = pos.sec;
      this.selectionEndSec = pos.sec + 16;
      if (this.isPlaying) {
        await this.play(pos.sec, null);
      } else if (this.isPaused) {
        this.isPaused = false;
        await backendIpc.stopPlayback();
      }
    } catch (e) {
      this.error = String(e);
    }
  }

  async togglePlayPause() {
    if (!this.snapshot) return;
    this.error = null;
    try {
      if (this.isPlaying) {
        await backendIpc.pausePlayback(true);
        this.isPlaying = false;
        this.isPaused = true;
      } else if (this.isPaused) {
        await backendIpc.pausePlayback(false);
        this.isPlaying = true;
        this.isPaused = false;
        this.startCursorPolling();
      } else {
        await this.play();
      }
    } catch (e) {
      this.error = String(e);
    }
  }

  async stop() {
    await backendIpc.stopPlayback();
    this.isPlaying = false;
    this.isPaused = false;
    this.stopCursorPolling();
  }

  private songBoundaries(): number[] {
    const snap = this.snapshot;
    if (!snap) return [0];
    const pts = new Set<number>([0]);
    for (const p of snap.compiled.placements) {
      pts.add(p.set_start_beat);
      pts.add(p.set_start_beat + p.duration_beats);
    }
    return Array.from(pts).sort((a, b) => a - b);
  }

  async skipToMixStart() {
    await this.seekToBeat(0);
  }

  async skipToMixEnd() {
    const pts = this.songBoundaries();
    const end = pts[pts.length - 1] ?? 0;
    await this.seekToBeat(end);
  }

  async skipPrevSong() {
    const pts = this.songBoundaries();
    const cur = this.cursorBeat;
    const prev = [...pts].reverse().find((b) => b < cur - 0.5);
    await this.seekToBeat(prev ?? 0);
  }

  async skipNextSong() {
    const pts = this.songBoundaries();
    const cur = this.cursorBeat;
    const next = pts.find((b) => b > cur + 0.5);
    await this.seekToBeat(next ?? (pts[pts.length - 1] ?? 0));
  }

  async exportBundle(name: string, sliceOnly: boolean) {
    this.error = null;
    this.statusMessage = `Exporting exports/${name}/...`;
    try {
      const from = sliceOnly ? this.selectionStartSec : null;
      const to = sliceOnly ? this.selectionEndSec : null;
      const dir = await backendIpc.renderBundle(
        name,
        from,
        to,
        this.renderOptions,
        true,
      );
      this.statusMessage = `Exported to ${dir}`;
    } catch (e) {
      this.error = String(e);
      this.statusMessage = 'Export failed';
    }
  }

  private async applySnapshot(snap: ProjectSnapshot) {
    this.snapshot = snap;
    const nextPeaks: Record<string, PeakBucket[]> = {};
    for (const [id, asset] of Object.entries(snap.compiled.tracks)) {
      try {
        nextPeaks[id] = await backendIpc.getWaveformPeaks(
          id,
          0,
          asset.duration_samples,
          2400,
        );
      } catch {
        nextPeaks[id] = [];
      }
    }
    this.peaksByTrack = nextPeaks;
    try {
      const pos = await backendIpc.beatToSeconds(this.cursorBeat);
      this.cursorSec = pos.sec;
      this.currentBpm = pos.bpm;
    } catch {
      // ignore if empty project
    }
  }

  private startCursorPolling() {
    this.stopCursorPolling();
    this.cursorTimer = window.setInterval(async () => {
      try {
        const c = await backendIpc.getCursor();
        this.cursorSec = c.sec;
        this.cursorBeat = c.beat;
        this.currentBpm = c.bpm;
        this.isPlaying = c.is_playing;
        if (!c.is_playing) {
          this.stopCursorPolling();
        }
      } catch {
        this.stopCursorPolling();
      }
    }, 33);
  }

  private stopCursorPolling() {
    if (this.cursorTimer !== null) {
      clearInterval(this.cursorTimer);
      this.cursorTimer = null;
    }
  }
}

export const projectStore = new ProjectStore();
