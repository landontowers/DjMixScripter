import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  AstPatchPayload,
  PeakBucket,
  PlaybackCursor,
  ProjectSnapshot,
  RenderOptions,
} from './types';

export const backendIpc = {
  openProject(path: string): Promise<ProjectSnapshot> {
    return invoke('open_project', { path });
  },

  updateScriptText(text: string, save: boolean): Promise<ProjectSnapshot> {
    return invoke('update_script_text', { text, save });
  },

  applyAstPatch(patch: AstPatchPayload): Promise<ProjectSnapshot> {
    return invoke('apply_ast_patch', { patch });
  },

  getWaveformPeaks(
    trackId: string,
    startSample: number,
    endSample: number,
    buckets: number,
  ): Promise<PeakBucket[]> {
    return invoke('get_waveform_peaks', {
      trackId,
      startSample,
      endSample,
      buckets,
    });
  },

  playRange(
    startSec: number,
    endSec: number | null,
    loopRange: boolean,
    options: RenderOptions,
  ): Promise<void> {
    return invoke('play_range', { startSec, endSec, loopRange, options });
  },

  pausePlayback(paused: boolean): Promise<void> {
    return invoke('pause_playback', { paused });
  },

  stopPlayback(): Promise<void> {
    return invoke('stop_playback');
  },

  getCursor(): Promise<PlaybackCursor> {
    return invoke('get_cursor');
  },

  beatToSeconds(beat: number): Promise<number> {
    return invoke('beat_to_seconds', { beat });
  },

  renderBundle(
    name: string,
    fromSec: number | null,
    toSec: number | null,
    options: RenderOptions,
    exportCue: boolean,
  ): Promise<string> {
    return invoke('render_bundle', {
      name,
      fromSec,
      toSec,
      options,
      exportCue,
    });
  },

  onProjectUpdated(cb: (snap: ProjectSnapshot) => void): Promise<UnlistenFn> {
    return listen<ProjectSnapshot>('project-updated', (e) => cb(e.payload));
  },
};
