<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { projectStore } from '../stores/project.svelte';

  let exportName = $state('my_mix_export');

  async function handleOpen() {
    const selected = await open({
      multiple: false,
      filters: [{ name: 'Mix Script', extensions: ['mix'] }],
    });
    if (typeof selected === 'string') {
      await projectStore.openProject(selected);
    }
  }

  function decks(): string[] {
    return projectStore.snapshot?.compiled.decks ?? ['A', 'B'];
  }
</script>

<header class="transport">
  <div class="group">
    <button onclick={handleOpen}>Open .mix</button>
    {#if projectStore.isPlaying}
      <button class="active" onclick={() => projectStore.togglePlayPause()}>Pause</button>
      <button onclick={() => projectStore.stop()}>Stop</button>
    {:else if projectStore.isPaused}
      <button class="active" onclick={() => projectStore.togglePlayPause()}>Resume</button>
      <button onclick={() => projectStore.stop()}>Stop</button>
    {:else}
      <button disabled={!projectStore.snapshot} onclick={() => projectStore.play()}>Play</button>
    {/if}
    <label class="toggle">
      <input type="checkbox" bind:checked={projectStore.loopRange} />
      Loop
    </label>
    <label class="toggle">
      <input type="checkbox" bind:checked={projectStore.clickTrack} />
      Click
    </label>
    <button
      disabled={projectStore.undoStack.length === 0}
      title="Undo (Ctrl+Z)"
      onclick={() => projectStore.undo()}
    >
      Undo
    </button>
    <button
      disabled={projectStore.redoStack.length === 0}
      title="Redo (Ctrl+Shift+Z)"
      onclick={() => projectStore.redo()}
    >
      Redo
    </button>
  </div>

  <div class="group">
    <span>Control:</span>
    <select bind:value={projectStore.activeManipulation} aria-label="Active manipulation">
      <option value="all">All</option>
      <option value="fader">Fader</option>
      <option value="eq.low">EQ Low</option>
      <option value="eq.mid">EQ Mid</option>
      <option value="eq.high">EQ High</option>
      <option value="filter.cutoff">Filter Cutoff</option>
      <option value="filter.resonance">Filter Resonance</option>
      <option value="filter.mix">Filter Mix</option>
      <option value="color_filter">Color Filter (LPF/HPF)</option>
      <option value="pan">Stereo Pan</option>
      <option value="gate.mix">Tempo Gate</option>
      <option value="crush.mix">Bitcrusher</option>
      <option value="drive.mix">Drive / Saturator</option>
      <option value="flanger.mix">Flanger</option>
      <option value="roll.active">Beat Repeat / Roll</option>
      <option value="send.echo">Echo Send</option>
      <option value="send.reverb">Reverb Send</option>
    </select>
    <span>Solo:</span>
    <button
      class:active={projectStore.soloDeck === null}
      onclick={() => (projectStore.soloDeck = null)}
    >
      All
    </button>
    {#each decks() as deck}
      <button
        class:active={projectStore.soloDeck === deck}
        onclick={() => (projectStore.soloDeck = deck)}
      >
        {deck}
      </button>
    {/each}
  </div>

  <div class="group">
    <span class="readout">{projectStore.cursorSec.toFixed(2)}s</span>
    <input
      type="text"
      bind:value={exportName}
      placeholder="export folder name"
      aria-label="Export bundle name"
    />
    <button
      disabled={!projectStore.snapshot || projectStore.selectionStartSec === null}
      onclick={() => projectStore.exportBundle(exportName, true)}
    >
      Export Slice
    </button>
    <button
      disabled={!projectStore.snapshot}
      onclick={() => projectStore.exportBundle(exportName, false)}
    >
      Export Full
    </button>
  </div>
</header>

<style>
  .transport {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    align-items: center;
    justify-content: space-between;
    padding: 8px 12px;
    background: #18181b;
    border-bottom: 1px solid #27272a;
    color: #e4e4e7;
    font-size: 13px;
  }
  .group {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  button {
    background: #27272a;
    color: #f4f4f5;
    border: 1px solid #3f3f46;
    border-radius: 4px;
    padding: 4px 10px;
    cursor: pointer;
  }
  button:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  button.active {
    background: #2563eb;
    border-color: #3b82f6;
  }
  .toggle {
    display: flex;
    align-items: center;
    gap: 4px;
    cursor: pointer;
  }
  .readout {
    font-family: monospace;
    padding: 2px 6px;
    background: #09090b;
    border-radius: 4px;
  }
  input[type='text'],
  select {
    background: #09090b;
    color: #f4f4f5;
    border: 1px solid #3f3f46;
    border-radius: 4px;
    padding: 4px 8px;
  }
  input[type='text'] {
    width: 140px;
  }
</style>
