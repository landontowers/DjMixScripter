import { backendIpc } from '../ipc/client';
import type {
  AstPatchPayload,
  PeakBucket,
  ProjectSnapshot,
  RenderOptions,
} from '../ipc/types';

export type ManipulationKind =
  | 'all'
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
  loopRange = $state(false);
  clickTrack = $state(false);
  soloDeck = $state<string | null>(null);
  activeManipulation = $state<ManipulationKind>('all');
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
      const sec = await backendIpc.beatToSeconds(clampedBeat);
      this.cursorSec = sec;
      this.selectionStartSec = sec;
      this.selectionEndSec = sec + 16;
      if (this.isPlaying) {
        await this.play(sec, null);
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
  }

  private startCursorPolling() {
    this.stopCursorPolling();
    this.cursorTimer = window.setInterval(async () => {
      try {
        const c = await backendIpc.getCursor();
        this.cursorSec = c.sec;
        this.cursorBeat = c.beat;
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
