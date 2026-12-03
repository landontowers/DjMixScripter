<script lang="ts">
  import { onMount } from 'svelte';
  import { open, save } from '@tauri-apps/plugin-dialog';
  import { backendIpc } from './ipc/client';
  import { projectStore } from './stores/project.svelte';
  import { uiStore } from './stores/ui.svelte';
  import TopTransportBar from './components/TopTransportBar.svelte';
  import ConsoleDock from './components/ConsoleDock.svelte';
  import TimelineCanvas from './components/TimelineCanvas.svelte';
  import StatusFooter from './components/StatusFooter.svelte';

  let topBarRef = $state<ReturnType<typeof TopTransportBar> | null>(null);

  async function handleNewShortcut() {
    const selected = await save({
      filters: [{ name: 'Mix Script', extensions: ['mix'] }],
      defaultPath: 'new_set.mix',
    });
    if (typeof selected === 'string') {
      await projectStore.newProject(selected);
    }
  }

  async function handleOpenShortcut() {
    const selected = await open({
      multiple: false,
      filters: [{ name: 'Mix Script', extensions: ['mix'] }],
    });
    if (typeof selected === 'string') {
      await projectStore.openProject(selected);
    }
  }

  function handleKeyDown(e: KeyboardEvent) {
    if (e.key === 'Alt') {
      uiStore.altHeld = true;
    }

    if (e.key === 'Escape') {
      uiStore.triggerCancelDrag();
      if (projectStore.loopSelectMode || projectStore.loopRegion) {
        projectStore.loopSelectMode = false;
        projectStore.loopRegion = null;
      }
      if (uiStore.selectedKeyframe) {
        uiStore.selectedKeyframe = null;
      }
      return;
    }

    const target = e.target as HTMLElement | null;
    const inTextInput =
      target &&
      (target.tagName === 'INPUT' ||
        target.tagName === 'TEXTAREA' ||
        target.tagName === 'SELECT' ||
        target.isContentEditable);

    const mod = e.ctrlKey || e.metaKey;
    const keyLower = e.key.toLowerCase();

    if (mod && keyLower === 'z' && !inTextInput) {
      e.preventDefault();
      if (e.shiftKey) {
        void projectStore.redo();
      } else {
        void projectStore.undo();
      }
      return;
    }
    if (mod && keyLower === 'y' && !inTextInput) {
      e.preventDefault();
      void projectStore.redo();
      return;
    }
    if (mod && keyLower === 'n') {
      e.preventDefault();
      void handleNewShortcut();
      return;
    }
    if (mod && keyLower === 'o') {
      e.preventDefault();
      void handleOpenShortcut();
      return;
    }
    if (mod && keyLower === 'e') {
      e.preventDefault();
      topBarRef?.toggleExportPopover();
      return;
    }

    if (inTextInput) return;

    if (e.code === 'Space') {
      e.preventDefault();
      if (e.shiftKey) {
        void projectStore.stop();
      } else {
        void projectStore.togglePlayPause();
      }
    } else if (e.key === 'Home') {
      e.preventDefault();
      void projectStore.skipToMixStart();
    } else if (e.key === 'End') {
      e.preventDefault();
      void projectStore.skipToMixEnd();
    } else if (e.key === '[' || e.key === 'PageUp') {
      e.preventDefault();
      void projectStore.skipPrevSong();
    } else if (e.key === ']' || e.key === 'PageDown') {
      e.preventDefault();
      void projectStore.skipNextSong();
    } else if (keyLower === 'l') {
      e.preventDefault();
      projectStore.loopRange = !projectStore.loopRange;
    } else if (keyLower === 'f') {
      e.preventDefault();
      uiStore.followPlayhead = !uiStore.followPlayhead;
    } else if (keyLower === 'b') {
      e.preventDefault();
      uiStore.dockCollapsed = !uiStore.dockCollapsed;
    } else if (keyLower === 'z') {
      e.preventDefault();
      uiStore.zoomToFit();
    } else if (keyLower === 'i') {
      e.preventDefault();
      projectStore.setInPointAtCursor();
    } else if (keyLower === 'o') {
      e.preventDefault();
      projectStore.setOutPointAtCursor();
    } else if (keyLower === 'r') {
      e.preventDefault();
      projectStore.loopSelectMode = !projectStore.loopSelectMode;
      if (!projectStore.loopSelectMode) {
        projectStore.loopRegion = null;
      }
    } else if (e.key === 'Enter' && projectStore.loopRegion) {
      e.preventDefault();
      void projectStore.applyLoopRegion();
    } else if (keyLower === 's' && !mod && projectStore.selectedPlacementId !== null) {
      e.preventDefault();
      void projectStore.splitSelectedAtCursor();
    } else if (e.key === '0') {
      void projectStore.toggleSoloDeck(null);
    } else if (e.key === '1' || e.key === '2' || e.key === '3' || e.key === '4') {
      const idx = Number(e.key) - 1;
      const deck = projectStore.snapshot?.compiled.decks[idx];
      if (deck) {
        void projectStore.toggleSoloDeck(deck);
      }
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      if (uiStore.selectedKeyframe) {
        e.preventDefault();
        const origin = uiStore.selectedKeyframe.origin;
        uiStore.selectedKeyframe = null;
        void projectStore.patchAst({ kind: 'DeleteKeyframe', origin });
      } else if (projectStore.selectedPlacementId !== null) {
        e.preventDefault();
        void projectStore.removePlacement(projectStore.selectedPlacementId);
      }
    }
  }

  function handleKeyUp(e: KeyboardEvent) {
    if (e.key === 'Alt') {
      uiStore.altHeld = false;
    }
  }

  function handleWindowBlur() {
    uiStore.altHeld = false;
  }

  onMount(() => {
    window.addEventListener('keydown', handleKeyDown);
    window.addEventListener('keyup', handleKeyUp);
    window.addEventListener('blur', handleWindowBlur);
    void projectStore.openLastProject();

    let unlisten: (() => void) | undefined;
    backendIpc
      .onProjectUpdated((snap) => {
        projectStore.snapshot = snap;
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {
        // Running outside Tauri WebView
      });

    return () => {
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('keyup', handleKeyUp);
      window.removeEventListener('blur', handleWindowBlur);
      unlisten?.();
    };
  });
</script>

<div class="app-shell">
  <TopTransportBar bind:this={topBarRef} />
  <div class="workspace">
    <ConsoleDock />
    <TimelineCanvas />
  </div>
  <StatusFooter />
</div>

<style>
  .app-shell {
    width: 100vw;
    height: 100vh;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    background: var(--bg-canvas);
  }

  .workspace {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    overflow: hidden;
  }
</style>
