<script lang="ts">
  import { open, save } from '@tauri-apps/plugin-dialog';
  import { projectStore } from '../stores/project.svelte';

  let exportName = $state('my_mix_export');
  let targetDeck = $state('A');
  let manualBpmInput = $state(128.0);

  function selectedTrackInfo(): { trackId: string; bpm: number } | null {
    const snap = projectStore.snapshot;
    if (!snap || projectStore.selectedPlacementId === null) return null;
    const p = snap.compiled.placements.find((pl) => pl.id === projectStore.selectedPlacementId);
    if (!p) return null;
    const bpm = snap.compiled.tracks[p.track_id]?.beatgrid.bpm ?? 128.0;
    return { trackId: p.track_id, bpm };
  }

  function isManualTempo(): boolean {
    return projectStore.snapshot?.compiled.tempo_mode === 'Manual';
  }

  async function handleNew() {
    const selected = await save({
      filters: [{ name: 'Mix Script', extensions: ['mix'] }],
      defaultPath: 'new_set.mix',
    });
    if (typeof selected === 'string') {
      await projectStore.newProject(selected);
    }
  }

  async function handleOpen() {
    const selected = await open({
      multiple: false,
      filters: [{ name: 'Mix Script', extensions: ['mix'] }],
    });
    if (typeof selected === 'string') {
      await projectStore.openProject(selected);
    }
  }

  async function handleAddSong() {
    const deckToUse = targetDeck;
    const selected = await open({
      multiple: false,
      filters: [{ name: 'FLAC Audio', extensions: ['flac'] }],
    });
    if (typeof selected === 'string') {
      const beat = projectStore.cursorBeat > 0 ? projectStore.cursorBeat : null;
      await projectStore.addSongToDeck(selected, deckToUse, beat);
    }
  }

  async function handleAddTrack() {
    const nextCount = Math.min(4, decks().length + 1);
    await projectStore.setDeckCount(nextCount);
    const updated = decks();
    if (updated.length > 0) {
      targetDeck = updated[updated.length - 1];
    }
  }

  function decks(): string[] {
    return projectStore.snapshot?.compiled.decks ?? ['A', 'B'];
  }

  $effect(() => {
    const list = decks();
    if (!list.includes(targetDeck)) {
      targetDeck = list[0] ?? 'A';
    }
  });
</script>

<header class="transport">
  <div class="group">
    <button onclick={handleNew}>New .mix</button>
    <button onclick={handleOpen}>Open .mix</button>
    <button
      disabled={!projectStore.snapshot}
      title="Skip to Beginning of Mix"
      onclick={() => projectStore.skipToMixStart()}
    >
      |&lt;
    </button>
    <button
      disabled={!projectStore.snapshot}
      title="Skip Back (Beginning of Song / Previous)"
      onclick={() => projectStore.skipPrevSong()}
    >
      &lt;&lt;
    </button>
    {#if projectStore.isPlaying}
      <button class="active" title="Pause (Space)" onclick={() => projectStore.togglePlayPause()}>
        &#10074;&#10074; Pause
      </button>
      <button title="Stop" onclick={() => projectStore.stop()}>&#9632;</button>
    {:else if projectStore.isPaused}
      <button class="active" title="Resume (Space)" onclick={() => projectStore.togglePlayPause()}>
        &#9654; Resume
      </button>
      <button title="Stop" onclick={() => projectStore.stop()}>&#9632;</button>
    {:else}
      <button
        disabled={!projectStore.snapshot}
        title="Play (Space)"
        onclick={() => projectStore.play()}
      >
        &#9654; Play
      </button>
    {/if}
    <button
      disabled={!projectStore.snapshot}
      title="Skip Forward (End of Song / Next)"
      onclick={() => projectStore.skipNextSong()}
    >
      &gt;&gt;
    </button>
    <button
      disabled={!projectStore.snapshot}
      title="Skip to End of Mix"
      onclick={() => projectStore.skipToMixEnd()}
    >
      &gt;|
    </button>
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
      <option value="tempo">Tempo (BPM)</option>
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
    <button
      disabled={!projectStore.snapshot || decks().length >= 4}
      title="Add Track/Deck (max 4)"
      onclick={handleAddTrack}
    >
      + Track
    </button>
    <button
      disabled={!projectStore.snapshot || decks().length <= 1}
      title="Remove last Track/Deck"
      onclick={() => projectStore.setDeckCount(decks().length - 1)}
    >
      - Track
    </button>
    <select bind:value={targetDeck} aria-label="Target track for adding song" disabled={!projectStore.snapshot}>
      {#each decks() as deck}
        <option value={deck}>Track {deck}</option>
      {/each}
    </select>
    <button disabled={!projectStore.snapshot} onclick={handleAddSong}>
      + Song
    </button>
    <button
      disabled={!projectStore.snapshot || projectStore.selectedPlacementId === null}
      title="Split selected song at playhead (S)"
      onclick={() => projectStore.splitSelectedAtCursor()}
    >
      Split
    </button>
  </div>

  <div class="group">
    <span class="readout">{projectStore.cursorSec.toFixed(2)}s</span>
    <span class="readout bpm">{projectStore.currentBpm.toFixed(1)} BPM</span>
    {#if selectedTrackInfo()}
      {@const info = selectedTrackInfo()!}
      <label class="toggle" title="Selected song native BPM">
        Song BPM:
        <input
          type="number"
          class="bpm-num"
          min="40"
          max="240"
          step="0.5"
          value={info.bpm}
          onchange={(e) =>
            projectStore.setTrackBpm(info.trackId, Number((e.currentTarget as HTMLInputElement).value))}
        />
      </label>
    {/if}
    <label class="toggle" title="Override tempo manually (turns off auto tempo crossfade)">
      <input
        type="checkbox"
        checked={isManualTempo()}
        disabled={!projectStore.snapshot}
        onchange={(e) => {
          const checked = (e.currentTarget as HTMLInputElement).checked;
          if (checked) {
            manualBpmInput = Number(projectStore.currentBpm.toFixed(1));
            void projectStore.setTempoMode(manualBpmInput);
          } else {
            void projectStore.setTempoMode(null);
          }
        }}
      />
      Manual BPM
    </label>
    {#if isManualTempo()}
      <input
        type="number"
        class="bpm-num"
        min="40"
        max="240"
        step="0.5"
        bind:value={manualBpmInput}
        onchange={() => projectStore.setTempoMode(manualBpmInput)}
        aria-label="Manual tempo BPM"
      />
    {/if}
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
  .readout.bpm {
    color: #38bdf8;
    font-weight: 600;
  }
  input[type='text'],
  input[type='number'],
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
  .bpm-num {
    width: 64px;
    font-family: monospace;
  }
</style>
