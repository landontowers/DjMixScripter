<script lang="ts">
  import { onMount } from 'svelte';
  import { backendIpc } from './ipc/client';
  import { projectStore } from './stores/project.svelte';
  import TransportBar from './components/TransportBar.svelte';
  import TimelineCanvas from './components/TimelineCanvas.svelte';

  function handleKeyDown(e: KeyboardEvent) {
    const target = e.target as HTMLElement | null;
    const inTextInput =
      target &&
      (target.tagName === 'INPUT' ||
        target.tagName === 'TEXTAREA' ||
        target.tagName === 'SELECT' ||
        target.isContentEditable);

    const mod = e.ctrlKey || e.metaKey;
    if (mod && e.key.toLowerCase() === 'z' && !inTextInput) {
      e.preventDefault();
      if (e.shiftKey) {
        void projectStore.redo();
      } else {
        void projectStore.undo();
      }
      return;
    }
    if (mod && e.key.toLowerCase() === 'y' && !inTextInput) {
      e.preventDefault();
      void projectStore.redo();
      return;
    }

    if (inTextInput) return;

    if (e.code === 'Space') {
      e.preventDefault();
      void projectStore.togglePlayPause();
    } else if (e.key.toLowerCase() === 'l') {
      e.preventDefault();
      projectStore.loopRange = !projectStore.loopRange;
    } else if (e.key.toLowerCase() === 's' && !mod && projectStore.selectedPlacementId !== null) {
      e.preventDefault();
      void projectStore.splitSelectedAtCursor();
    } else if (e.key === '0') {
      projectStore.soloDeck = null;
    } else if (e.key === '1') {
      projectStore.soloDeck = 'A';
    } else if (e.key === '2') {
      projectStore.soloDeck = 'B';
    } else if ((e.key === 'Delete' || e.key === 'Backspace') && projectStore.selectedPlacementId !== null) {
      e.preventDefault();
      void projectStore.removePlacement(projectStore.selectedPlacementId);
    }
  }

  onMount(() => {
    window.addEventListener('keydown', handleKeyDown);
    let unlisten: (() => void) | undefined;
    backendIpc
      .onProjectUpdated((snap) => {
        projectStore.snapshot = snap;
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {
        // Running outside Tauri WebView (e.g. vite dev preview)
      });
    return () => {
      window.removeEventListener('keydown', handleKeyDown);
      unlisten?.();
    };
  });
</script>

<main class="app-shell">
  <TransportBar />
  <div class="workspace">
    <TimelineCanvas />
  </div>
  <footer class="status">
    <span>{projectStore.statusMessage}</span>
    {#if projectStore.error}
      <span class="status-err"> — {projectStore.error}</span>
    {/if}
  </footer>
</main>

<style>
  :global(body) {
    margin: 0;
    background: #09090b;
    color: #f4f4f5;
    font-family: system-ui, -apple-system, sans-serif;
  }
  .app-shell {
    height: 100vh;
    display: flex;
    flex-direction: column;
  }
  .workspace {
    flex: 1;
    display: flex;
    min-height: 0;
  }
  .status {
    padding: 4px 12px;
    font-size: 11px;
    color: #a1a1aa;
    background: #18181b;
    border-top: 1px solid #27272a;
  }
  .status-err {
    color: #f87171;
  }
</style>
