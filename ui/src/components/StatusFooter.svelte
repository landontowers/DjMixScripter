<script lang="ts">
  import { formatBarBeat } from '../lib/manipSpecs';
  import { projectStore } from '../stores/project.svelte';
  import { uiStore } from '../stores/ui.svelte';
</script>

<footer class="status-footer">
  <div class="status-left">
    <span role="status">{projectStore.statusMessage}</span>
    {#if projectStore.error}
      <button
        type="button"
        class="err-pill"
        title="Click to dismiss error"
        onclick={() => (projectStore.error = null)}
      >
        Error: {projectStore.error} &times;
      </button>
    {/if}
  </div>

  <div class="telemetry tabular">
    {#if projectStore.library.analyzing || projectStore.library.pending > 0}
      <span class="lib-busy" title={projectStore.library.analyzing ?? 'Queued for background analysis'}>
        Library: {projectStore.library.ready}/{projectStore.library.total}
        {projectStore.library.analyzing ? ` (${projectStore.library.analyzing})` : ''}
      </span>
    {/if}
    {#if uiStore.hoverBeat !== null}
      <span>
        Hover: {formatBarBeat(uiStore.hoverBeat)} ({uiStore.hoverBeat.toFixed(2)}b)
      </span>
    {/if}
    <span class:free-snap={uiStore.altHeld}>
      {uiStore.altHeld ? 'Snap: Free (Alt)' : `Snap: ${uiStore.currentSnapStep()}b`}
    </span>
  </div>
</footer>

<style>
  .status-footer {
    height: 24px;
    flex-shrink: 0;
    padding: 0 10px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    background: var(--bg-chrome);
    border-top: 1px solid var(--border-subtle);
    font-size: 11px;
    color: var(--text-secondary);
  }

  .status-left {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .err-pill {
    height: 18px;
    padding: 0 6px;
    background: rgba(248, 113, 113, 0.14);
    border: 1px solid var(--accent-danger);
    border-radius: 3px;
    color: var(--accent-danger);
    font-size: 10px;
    cursor: pointer;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 420px;
  }

  .telemetry {
    display: flex;
    align-items: center;
    gap: 14px;
    flex-shrink: 0;
    font-size: 11px;
    user-select: none;
  }

  .free-snap {
    color: var(--accent-bright);
    font-weight: 600;
  }

  .lib-busy {
    color: var(--accent-primary);
    max-width: 240px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
