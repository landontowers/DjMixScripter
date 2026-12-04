<script lang="ts">
  import {
    EFFECT_CONTROLS,
    MANIP_CATEGORIES,
    MANIP_SPECS,
    type FxControl,
    type ManipSpec,
  } from '../lib/manipSpecs';
  import { clampBeatToSong } from '../lib/effectPlacement';
  import { DEFAULT_SONG_COLOR, buildSongColorMap } from '../lib/songColors';
  import { projectStore, type ManipulationKind } from '../stores/project.svelte';
  import { uiStore } from '../stores/ui.svelte';

  let manualBpmInput = $state(128.0);
  let fxDraft = $state<Record<string, number>>({});

  function fxValue(ctl: FxControl): number {
    const draft = fxDraft[ctl.key];
    if (draft !== undefined) return draft;
    return projectStore.snapshot?.compiled.fx_defaults?.[ctl.field] ?? ctl.min;
  }

  async function commitFx(ctl: FxControl, value: number) {
    fxDraft[ctl.key] = value;
    await projectStore.setFxDefault(ctl.key, value, ctl.label);
    delete fxDraft[ctl.key];
  }

  const selectedPlacement = $derived.by(() => {
    const snap = projectStore.snapshot;
    if (!snap || projectStore.selectedPlacementId === null) return null;
    return snap.compiled.placements.find((p) => p.id === projectStore.selectedPlacementId) ?? null;
  });

  const selectedAsset = $derived.by(() => {
    const snap = projectStore.snapshot;
    const p = selectedPlacement;
    if (!snap || !p) return null;
    return snap.compiled.tracks[p.track_id] ?? null;
  });

  const canSplitSelected = $derived.by(() => {
    const p = selectedPlacement;
    if (!p) return false;
    const cur = projectStore.cursorBeat;
    return cur >= p.set_start_beat + 0.0625 && cur <= p.set_start_beat + p.duration_beats - 0.0625;
  });

  const masterBpm = $derived(projectStore.snapshot?.compiled.initial_bpm ?? 128.0);
  const isManualTempo = $derived(projectStore.snapshot?.compiled.tempo_mode === 'Manual');
  $effect(() => {
    if (projectStore.snapshot) {
      manualBpmInput = Number(masterBpm.toFixed(2));
    }
  });
  const songColors = $derived(buildSongColorMap(projectStore.snapshot?.compiled));
  const selectedSongColor = $derived(
    selectedPlacement ? (songColors.get(selectedPlacement.track_id) ?? DEFAULT_SONG_COLOR) : null,
  );
  const selectedTargetBpm = $derived(
    selectedPlacement ? (selectedPlacement.target_bpm ?? masterBpm) : masterBpm,
  );
  const hasTargetOverride = $derived(
    selectedPlacement !== null &&
      selectedPlacement.target_bpm !== null &&
      selectedPlacement.target_bpm !== undefined,
  );

  function keyframeCountForSpec(spec: ManipSpec): number {
    const snap = projectStore.snapshot;
    if (!snap) return 0;
    let total = 0;
    for (const auto of snap.compiled.automations) {
      for (const deck of snap.compiled.decks) {
        if (spec.matches(auto.target, deck)) {
          total += auto.keyframes.length;
        }
      }
    }
    return total;
  }

  const activeCurveCount = $derived.by(() => {
    let n = 0;
    for (const spec of MANIP_SPECS) {
      if (keyframeCountForSpec(spec) > 0) n += 1;
    }
    return n;
  });

  const activeSpec = $derived.by(() => {
    if (projectStore.activeManipulation === 'all') return null;
    return MANIP_SPECS.find((s) => s.kind === projectStore.activeManipulation) ?? null;
  });

  const effectControls = $derived.by((): FxControl[] => {
    const spec = activeSpec;
    if (!spec) return [];
    return EFFECT_CONTROLS[spec.kind] ?? [];
  });

  const selectedKfSpec = $derived.by(() => {
    const skf = uiStore.selectedKeyframe;
    if (!skf) return null;
    return MANIP_SPECS.find((s) => s.kind === skf.specKind) ?? null;
  });

  const selectedKfSong = $derived.by(() => {
    const skf = uiStore.selectedKeyframe;
    if (!skf || skf.origin.song === null || skf.origin.song === undefined) return undefined;
    return projectStore.snapshot?.compiled.placements.find((p) => p.id === skf.origin.song);
  });

  function selectManipulation(kind: ManipulationKind) {
    // Clicking the selected effect again deselects it, back to plain clicks.
    if (kind !== 'all' && kind === projectStore.activeManipulation) {
      projectStore.deselectEffect();
      return;
    }
    projectStore.activeManipulation = kind;
    if (uiStore.selectedKeyframe && kind !== 'all' && uiStore.selectedKeyframe.specKind !== kind) {
      uiStore.selectedKeyframe = null;
    }
  }

  async function updateSelectedKfBeat(newBeat: number) {
    const skf = uiStore.selectedKeyframe;
    const spec = selectedKfSpec;
    if (!skf || !spec || !Number.isFinite(newBeat)) return;
    const valStr = spec.formatDsl(skf.value);
    // A song's effects are timed on the song's own beat grid, from its first downbeat.
    const song = projectStore.snapshot?.compiled.placements.find((p) => p.id === skf.origin.song);
    const zero = song ? song.set_start_beat - song.track_cue_in_beat : 0;
    const clamped = clampBeatToSong(song, newBeat);
    await projectStore.patchAst({
      kind: 'UpdateKeyframe',
      origin: skf.origin,
      replacement: `${valStr} at ${(clamped - zero).toFixed(4)}b`,
    });
    uiStore.selectedKeyframe = null;
  }

  async function deleteSelectedKf() {
    const skf = uiStore.selectedKeyframe;
    if (!skf) return;
    const origin = skf.origin;
    uiStore.selectedKeyframe = null;
    await projectStore.patchAst({
      kind: 'DeleteKeyframe',
      origin,
    });
  }

  function expandAndFocus() {
    uiStore.dockCollapsed = false;
  }
</script>

<aside
  id="console-dock"
  class="dock scroller"
  class:collapsed={uiStore.dockCollapsed}
  class:resizing={uiStore.dockResizing}
  style:width={uiStore.dockCollapsed ? undefined : `${uiStore.dockWidth}px`}
  aria-label="Console Dock Inspector"
>
  <div class="dock-header">
    {#if !uiStore.dockCollapsed}
      <span>Inspector</span>
    {/if}
    <button
      type="button"
      class="collapse-btn"
      aria-label={uiStore.dockCollapsed ? 'Expand Console Dock' : 'Collapse Console Dock'}
      title={uiStore.dockCollapsed ? 'Expand Dock (B)' : 'Collapse Dock (B)'}
      onclick={() => (uiStore.dockCollapsed = !uiStore.dockCollapsed)}
    >
      {uiStore.dockCollapsed ? '\u00bb' : '\u00ab'}
    </button>
  </div>

  {#if uiStore.dockCollapsed}
    <div class="rail-icons">
      <button type="button" class="rail-btn" title="Expand Selected Clip Inspector" onclick={expandAndFocus}>
        Clip
      </button>
      <button type="button" class="rail-btn" title="Expand Tempo Mode" onclick={expandAndFocus}>
        BPM
      </button>
      <button type="button" class="rail-btn" title="Expand Automation Matrix" onclick={expandAndFocus}>
        FX
      </button>
    </div>
  {:else}
    <div class="dock-body">
      <!-- 1. Fixed-Slot Selected Clip & Loop Region Card (never jumps!) -->
      <section class="section">
        <div class="sec-title">
          <span>Selected Clip</span>
          <div class="badges">
            {#if (projectStore.snapshot?.compiled.placements.length ?? 0) > 0}
              <button
                type="button"
                class="all-pill tabular"
                aria-pressed={projectStore.selectedPlacementIds.length > 0 &&
                  projectStore.selectedPlacementIds.length ===
                    (projectStore.snapshot?.compiled.placements.length ?? 0)}
                title="Select all songs on the timeline (Ctrl+A)"
                onclick={() => projectStore.selectAllPlacements()}
              >
                All ({projectStore.snapshot?.compiled.placements.length ?? 0})
              </button>
            {/if}
            {#if projectStore.selectedPlacementIds.length === 1 && selectedAsset}
              {#if selectedAsset.beatgrid.key}
                <span class="badge key tabular">{selectedAsset.beatgrid.key}</span>
              {/if}
              <span class="badge tabular">{selectedAsset.integrated_lufs.toFixed(1)} LUFS</span>
            {/if}
          </div>
        </div>

        {#if projectStore.selectedPlacementIds.length > 1}
          <div class="clip-card">
            <div class="clip-top">
              <span class="clip-name tabular">
                {projectStore.selectedPlacementIds.length} songs selected
              </span>
              <div class="badges">
                <button
                  type="button"
                  class="all-pill"
                  title="Clear selection (Esc)"
                  onclick={() => projectStore.clearPlacementSelection()}
                >
                  Clear
                </button>
                <button
                  type="button"
                  class="del-btn"
                  title="Remove all selected songs from timeline (Delete)"
                  onclick={() =>
                    void projectStore.removePlacements([...projectStore.selectedPlacementIds])}
                >
                  Del All
                </button>
              </div>
            </div>
            <div class="empty-card">
              <p>
                Drag any selected waveform to move all {projectStore.selectedPlacementIds.length} in
                sync. Ctrl+Click songs to add or remove from selection.
              </p>
            </div>
          </div>
        {:else if selectedPlacement && selectedAsset}
          <div class="clip-card">
            <div class="clip-top">
              <span class="clip-name tabular" title={selectedAsset.path}>
                {#if selectedSongColor}
                  <span class="clip-swatch" style:background={selectedSongColor.hex}></span>
                {/if}
                <span class="clip-title-text">{selectedPlacement.track_id}</span>
              </span>
              <button
                type="button"
                class="del-btn"
                title="Remove selected clip from timeline (Delete)"
                onclick={() => projectStore.removePlacement(selectedPlacement.id)}
              >
                Del
              </button>
            </div>

            <div class="row">
              <span class="lbl">Deck</span>
              <div class="seg-group" role="group" aria-label="Move clip to deck">
                {#each projectStore.snapshot?.compiled.decks ?? ['A', 'B'] as d}
                  <button
                    type="button"
                    class="seg-btn tabular"
                    aria-pressed={selectedPlacement.deck === d}
                    onclick={() => {
                      if (selectedPlacement.deck !== d) {
                        void projectStore.movePlacement(
                          selectedPlacement.id,
                          d,
                          selectedPlacement.set_start_beat,
                        );
                      }
                    }}
                  >
                    {d}
                  </button>
                {/each}
              </div>
            </div>

            <div class="row">
              <span class="lbl">
                Target BPM
                <span class="badge tabular">{hasTargetOverride ? 'Override' : 'Master'}</span>
              </span>
              <div class="bpm-ctrl">
                <button
                  type="button"
                  class="step-btn tabular"
                  title="Shift target BPM down by 1"
                  onclick={() =>
                    void projectStore.setPlacementTargetBpm(
                      selectedPlacement.id,
                      selectedTargetBpm - 1,
                    )}
                >
                  &minus;1
                </button>
                <input
                  type="number"
                  class="ui-input bpm-input tabular"
                  min="40"
                  max="240"
                  step="0.5"
                  value={Number(selectedTargetBpm.toFixed(2))}
                  aria-label="Selected song target BPM"
                  onchange={(e) =>
                    void projectStore.setPlacementTargetBpm(
                      selectedPlacement.id,
                      Number((e.currentTarget as HTMLInputElement).value),
                    )}
                />
                <button
                  type="button"
                  class="step-btn tabular"
                  title="Shift target BPM up by 1"
                  onclick={() =>
                    void projectStore.setPlacementTargetBpm(
                      selectedPlacement.id,
                      selectedTargetBpm + 1,
                    )}
                >
                  +1
                </button>
              </div>
            </div>

            <div class="row">
              <span class="lbl">Source BPM</span>
              <div class="bpm-ctrl">
                <input
                  type="number"
                  class="ui-input bpm-input tabular"
                  min="40"
                  max="240"
                  step="0.5"
                  value={Number(selectedAsset.beatgrid.bpm.toFixed(2))}
                  aria-label="Selected song analyzed source BPM"
                  onchange={(e) =>
                    projectStore.setTrackBpm(
                      selectedPlacement.track_id,
                      Number((e.currentTarget as HTMLInputElement).value),
                    )}
                />
                <button
                  type="button"
                  class="all-pill tabular"
                  title="Set target BPM to match this song's native BPM"
                  onclick={() =>
                    void projectStore.setPlacementTargetBpm(
                      selectedPlacement.id,
                      selectedAsset.beatgrid.bpm,
                    )}
                >
                  Match
                </button>
                {#if hasTargetOverride}
                  <button
                    type="button"
                    class="all-pill"
                    title="Clear override and follow Master BPM default"
                    onclick={() =>
                      void projectStore.setPlacementTargetBpm(selectedPlacement.id, null)}
                  >
                    Master
                  </button>
                {/if}
              </div>
            </div>

            <div class="row">
              <span class="lbl">Stretch</span>
              <div class="seg-group" role="group" aria-label="Pitch stretch mode">
                <button
                  type="button"
                  class="seg-btn"
                  aria-pressed={selectedPlacement.pitch_mode === 'KeyLock'}
                  onclick={() =>
                    projectStore.setPlacementPitchMode(selectedPlacement.id, 'KeyLock')}
                >
                  KeyLock
                </button>
                <button
                  type="button"
                  class="seg-btn"
                  aria-pressed={selectedPlacement.pitch_mode === 'VinylWarp'}
                  onclick={() =>
                    projectStore.setPlacementPitchMode(selectedPlacement.id, 'VinylWarp')}
                >
                  Vinyl
                </button>
              </div>
            </div>

            <div class="action-row">
              <button
                type="button"
                class="ui-btn half"
                disabled={!canSplitSelected}
                title={canSplitSelected
                  ? `Split at ${projectStore.cursorBeat.toFixed(2)}b (S)`
                  : 'Place playhead inside selected clip to split (S)'}
                onclick={() => projectStore.splitSelectedAtCursor()}
              >
                Split (S)
              </button>
              <button
                type="button"
                class="ui-btn amber half"
                aria-pressed={projectStore.loopSelectMode}
                title="Drag across clip waveform to select a region to loop (R)"
                onclick={() => {
                  projectStore.loopSelectMode = !projectStore.loopSelectMode;
                  if (!projectStore.loopSelectMode) {
                    projectStore.loopRegion = null;
                  }
                }}
              >
                Loop Reg (R)
              </button>
            </div>

            {#if projectStore.loopSelectMode || projectStore.loopRegion}
              <div class="loop-box">
                <div class="loop-readout tabular">
                  {#if projectStore.loopRegion}
                    {(projectStore.loopRegion.endBeat - projectStore.loopRegion.startBeat).toFixed(2)}b
                    ({projectStore.loopRegion.startBeat.toFixed(2)}–{projectStore.loopRegion.endBeat.toFixed(2)}b)
                  {:else}
                    Drag across clip waveform…
                  {/if}
                </div>
                <div class="loop-controls">
                  <div class="seg-group" role="group" aria-label="Loop repeat presets">
                    {#each [2, 4, 8] as preset}
                      <button
                        type="button"
                        class="seg-btn tabular"
                        aria-pressed={projectStore.loopCount === preset}
                        onclick={() => (projectStore.loopCount = preset)}
                      >
                        &times;{preset}
                      </button>
                    {/each}
                  </div>
                  <input
                    type="number"
                    class="ui-input count-input tabular"
                    min="2"
                    max="64"
                    step="1"
                    bind:value={projectStore.loopCount}
                    aria-label="Custom loop repeat count"
                  />
                  <button
                    type="button"
                    class="ui-btn primary"
                    disabled={!projectStore.loopRegion}
                    title="Cut and paste selected region N times (Enter)"
                    onclick={() => projectStore.applyLoopRegion()}
                  >
                    Apply
                  </button>
                </div>
              </div>
            {/if}
          </div>
        {:else}
          <div class="empty-card">
            {#if projectStore.loopSelectMode}
              <p class="amber-hint">Loop Region active — drag across any song waveform to highlight a region.</p>
              <button
                type="button"
                class="ui-btn"
                onclick={() => {
                  projectStore.loopSelectMode = false;
                  projectStore.loopRegion = null;
                }}
              >
                Exit Loop Tool (Esc)
              </button>
            {:else}
              <p>
                Click a clip to inspect, Ctrl+Click to multi-select, or Ctrl+A to select all and
                move in sync.
              </p>
              <button
                type="button"
                class="ui-btn amber"
                disabled={!projectStore.snapshot}
                aria-pressed={projectStore.loopSelectMode}
                onclick={() => (projectStore.loopSelectMode = true)}
              >
                Loop Region Tool (R)
              </button>
            {/if}
          </div>
        {/if}
      </section>

      <!-- 2. Master Tempo & Auto BPM Transitions -->
      <section class="section">
        <div class="sec-title">
          <span>Master Tempo</span>
        </div>
        <div class="row">
          <span class="lbl">Default BPM</span>
          <div class="bpm-ctrl">
            <button
              type="button"
              class="step-btn tabular"
              disabled={!projectStore.snapshot}
              title="Shift master BPM down by 1"
              onclick={() => void projectStore.setMasterBpm(masterBpm - 1)}
            >
              &minus;1
            </button>
            <input
              type="number"
              class="ui-input bpm-input tabular"
              min="40"
              max="240"
              step="0.5"
              disabled={!projectStore.snapshot}
              bind:value={manualBpmInput}
              aria-label="Master default BPM"
              onchange={() => void projectStore.setMasterBpm(manualBpmInput)}
            />
            <button
              type="button"
              class="step-btn tabular"
              disabled={!projectStore.snapshot}
              title="Shift master BPM up by 1"
              onclick={() => void projectStore.setMasterBpm(masterBpm + 1)}
            >
              +1
            </button>
          </div>
        </div>
        <div class="seg-group" role="group" aria-label="Mix tempo mode">
          <button
            type="button"
            class="seg-btn"
            disabled={!projectStore.snapshot}
            aria-pressed={!isManualTempo}
            title="Master sets default BPM; songs with Target BPM overrides auto-transition"
            onclick={() => projectStore.setTempoMode(null)}
          >
            Auto Transitions
          </button>
          <button
            type="button"
            class="seg-btn"
            disabled={!projectStore.snapshot}
            aria-pressed={isManualTempo}
            title="Lock the entire mix flat to Master BPM (ignores per-song overrides)"
            onclick={() => {
              manualBpmInput = Number(masterBpm.toFixed(2));
              void projectStore.setTempoMode(manualBpmInput);
            }}
          >
            Lock All
          </button>
        </div>
      </section>

      <!-- 3. Categorized Automation Matrix & Keyframe Inspector -->
      <section class="section no-border">
        <div class="sec-title">
          <span>Automation</span>
          <button
            type="button"
            class="all-pill tabular"
            aria-pressed={projectStore.activeManipulation === 'all'}
            onclick={() => selectManipulation('all')}
          >
            All Active ({activeCurveCount})
          </button>
        </div>

        <!-- Permanent Effect Controls box: always present, populated by the selected effect -->
        <div class="fx-box" aria-label="Effect controls" role="group">
          <div class="fx-box-head">
            <span class="fx-box-title">Effect Controls</span>
            {#if activeSpec}
              <span class="fx-box-name" style:color={activeSpec.pointColor}>{activeSpec.shortLabel}</span>
              <button
                type="button"
                class="fx-deselect"
                title="Deselect effect (Esc): clicks select and move songs again"
                aria-label={`Deselect ${activeSpec.label}`}
                onclick={() => projectStore.deselectEffect()}
              >
                ×
              </button>
            {/if}
          </div>
          {#if !activeSpec}
            <p class="fx-empty">
              Select an effect below to draw it and edit its settings; Esc or clicking it again
              deselects it. Shift+drag across the lanes to clear the effects inside a window.
            </p>
          {:else if effectControls.length === 0}
            <p class="fx-empty">
              {activeSpec.label} has no extra settings — draw its curve on the timeline.
            </p>
          {:else}
            {#each effectControls as ctl (ctl.key)}
              {@const cur = fxValue(ctl)}
              <div class="fx-ctl tabular">
                <div class="row">
                  <span class="lbl">{ctl.label}</span>
                  <span class="fx-val">{ctl.format(cur)}</span>
                </div>
                <input
                  type="range"
                  class="fx-slider"
                  min={ctl.min}
                  max={ctl.max}
                  step={ctl.step}
                  value={cur}
                  disabled={!projectStore.snapshot}
                  aria-label={ctl.label}
                  oninput={(e) => (fxDraft[ctl.key] = Number((e.currentTarget as HTMLInputElement).value))}
                  onchange={(e) => commitFx(ctl, Number((e.currentTarget as HTMLInputElement).value))}
                />
                {#if ctl.presets}
                  <div class="seg-group" role="group" aria-label={`${ctl.label} presets`}>
                    {#each ctl.presets as pre}
                      <button
                        type="button"
                        class="seg-btn tabular"
                        disabled={!projectStore.snapshot}
                        aria-pressed={Math.abs(cur - pre.value) < 0.01}
                        title={`${ctl.label}: ${pre.value}`}
                        onclick={() => commitFx(ctl, pre.value)}
                      >
                        {pre.label}
                      </button>
                    {/each}
                  </div>
                {/if}
              </div>
            {/each}
          {/if}
        </div>

        {#each MANIP_CATEGORIES as cat}
          <div class="cat-lbl">{cat}</div>
          <div class="pill-grid">
            {#each MANIP_SPECS.filter((s) => s.category === cat) as spec}
              {@const count = keyframeCountForSpec(spec)}
              <button
                type="button"
                class="param-pill"
                class:has-pts={count > 0}
                aria-pressed={projectStore.activeManipulation === spec.kind}
                title={projectStore.activeManipulation === spec.kind
                  ? `${spec.label}: click again (or Esc) to deselect`
                  : `${spec.label} (${spec.rangeLabel}, Default: ${spec.defaultLabel})`}
                onclick={() => selectManipulation(spec.kind)}
              >
                <span class="param-left">
                  <span
                    class="dot"
                    class:hollow={count === 0}
                    style:background={count > 0 ? spec.color : 'transparent'}
                    style:border-color={spec.color}
                  ></span>
                  <span class="param-name">{spec.shortLabel}</span>
                </span>
                {#if count > 0}
                  <span class="pt-count tabular">{count}</span>
                {/if}
              </button>
            {/each}
          </div>
        {/each}

        <!-- Parameter / Selected Keyframe Footer -->
        <div class="kf-footer tabular">
          {#if uiStore.selectedKeyframe && selectedKfSpec}
            <div class="row">
              <span style:color={selectedKfSpec.pointColor}>
                {selectedKfSpec.shortLabel} ({uiStore.selectedKeyframe.deckId})
              </span>
              <button type="button" class="del-btn" onclick={deleteSelectedKf}>
                Delete Pt
              </button>
            </div>
            <div class="row">
              <span>Val: {selectedKfSpec.formatDisplay(uiStore.selectedKeyframe.value)}</span>
              <label class="beat-edit">
                @
                <input
                  type="number"
                  class="ui-input beat-input tabular"
                  min={selectedKfSong ? Number(selectedKfSong.set_start_beat.toFixed(4)) : 0}
                  max={selectedKfSong
                    ? Number((selectedKfSong.set_start_beat + selectedKfSong.duration_beats).toFixed(4))
                    : undefined}
                  step="0.25"
                  value={Number(uiStore.selectedKeyframe.beat.toFixed(4))}
                  onchange={(e) =>
                    updateSelectedKfBeat(Number((e.currentTarget as HTMLInputElement).value))}
                />
                b
              </label>
            </div>
          {:else if activeSpec}
            <div class="row">
              <span style:color={activeSpec.pointColor}>{activeSpec.label}</span>
              <span class="muted">{activeSpec.rangeLabel}</span>
            </div>
            <div class="muted">
              No-effect default: {activeSpec.defaultLabel}. Click lane twice to draw first ramp.
            </div>
          {:else}
            <div class="muted">
              Showing all active curves. Select a parameter above to add new points.
            </div>
          {/if}
        </div>
      </section>
    </div>
  {/if}
</aside>

<style>
  .dock {
    width: 240px;
    max-width: 60vw;
    flex-shrink: 0;
    background: var(--bg-panel);
    border-right: 1px solid var(--border-subtle);
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    overflow-x: hidden;
    user-select: none;
  }

  @media (prefers-reduced-motion: no-preference) {
    .dock {
      transition: width 120ms ease-out;
    }
  }

  .dock.collapsed {
    width: 36px;
    overflow: hidden;
  }

  .dock.resizing {
    transition: none;
  }

  .dock-header {
    height: 26px;
    flex-shrink: 0;
    padding: 0 8px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    background: var(--bg-chrome);
    border-bottom: 1px solid var(--border-subtle);
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-secondary);
  }

  .collapse-btn {
    background: transparent;
    border: 1px solid transparent;
    border-radius: 3px;
    color: var(--text-secondary);
    cursor: pointer;
    padding: 1px 5px;
    font-size: 12px;
  }

  @media (hover: hover) {
    .collapse-btn:hover {
      background: var(--bg-control);
      color: var(--text-primary);
    }
  }

  .rail-icons {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 8px 3px;
  }

  .rail-btn {
    width: 28px;
    height: 26px;
    padding: 0;
    font-size: 9px;
    font-weight: 600;
    background: var(--bg-control);
    border: 1px solid var(--border-strong);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
  }

  .dock-body {
    display: flex;
    flex-direction: column;
  }

  .section {
    padding: 9px 10px;
    border-bottom: 1px solid var(--border-subtle);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .section.no-border {
    border-bottom: none;
  }

  .sec-title {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-secondary);
  }

  .badges {
    display: flex;
    gap: 4px;
  }

  .badge {
    font-size: 10px;
    padding: 1px 5px;
    border-radius: 3px;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    color: var(--text-secondary);
    text-transform: none;
    letter-spacing: 0;
  }

  .badge.key {
    color: var(--accent-success);
    border-color: rgba(52, 211, 153, 0.35);
  }

  .clip-card,
  .empty-card {
    min-height: 162px;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 4px;
    padding: 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .empty-card {
    border-style: dashed;
    justify-content: center;
    align-items: stretch;
    text-align: center;
    color: var(--text-muted);
    font-size: 11px;
    line-height: 1.35;
  }

  .empty-card p {
    margin: 0 0 4px 0;
  }

  .amber-hint {
    color: #fde68a;
  }

  .clip-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }

  .clip-name {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-primary);
  }

  .clip-swatch {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    flex-shrink: 0;
  }

  .clip-title-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .del-btn {
    height: 20px;
    padding: 0 6px;
    font-size: 10px;
    background: var(--bg-control);
    border: 1px solid var(--border-strong);
    border-radius: 3px;
    color: var(--text-secondary);
    cursor: pointer;
  }

  @media (hover: hover) {
    .del-btn:hover {
      border-color: var(--accent-danger);
      color: var(--accent-danger);
    }
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }

  .lbl {
    font-size: 11px;
    color: var(--text-secondary);
  }

  .bpm-ctrl {
    display: flex;
    align-items: center;
    gap: 3px;
  }

  .step-btn {
    height: 23px;
    padding: 0 5px;
    background: var(--bg-control);
    border: 1px solid var(--border-strong);
    border-radius: 3px;
    color: var(--text-secondary);
    font-size: 10px;
    cursor: pointer;
  }

  .step-btn:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }

  .bpm-input {
    width: 64px;
    height: 23px;
    text-align: right;
  }

  .seg-group {
    display: flex;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 4px;
    padding: 1px;
    gap: 1px;
  }

  .seg-btn {
    flex: 1;
    min-width: 24px;
    height: 21px;
    padding: 0 6px;
    background: transparent;
    border: 1px solid transparent;
    border-radius: 3px;
    font-size: 11px;
    color: var(--text-secondary);
    cursor: pointer;
  }

  .seg-btn[aria-pressed='true'] {
    background: var(--bg-control);
    border-color: var(--border-strong);
    color: var(--text-primary);
    font-weight: 500;
  }

  .seg-btn:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }

  .action-row {
    display: flex;
    gap: 5px;
  }

  .half {
    flex: 1;
    font-size: 11px;
    padding: 0 6px;
  }

  .loop-box {
    border-top: 1px solid var(--border-subtle);
    padding-top: 5px;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .loop-readout {
    font-size: 10px;
    color: #fde68a;
  }

  .loop-controls {
    display: flex;
    align-items: center;
    gap: 4px;
  }

  .count-input {
    width: 46px;
    height: 23px;
    padding: 0 4px;
    text-align: center;
  }

  .all-pill {
    height: 20px;
    padding: 0 6px;
    font-size: 10px;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 3px;
    color: var(--text-secondary);
    cursor: pointer;
  }

  .all-pill[aria-pressed='true'] {
    background: rgba(37, 99, 235, 0.22);
    border-color: var(--accent-bright);
    color: var(--text-primary);
  }

  .cat-lbl {
    font-size: 9px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--text-muted);
    margin-top: 2px;
  }

  .pill-grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 4px;
  }

  .param-pill {
    height: 23px;
    padding: 0 6px;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 4px;
    font-size: 11px;
    color: var(--text-secondary);
    cursor: pointer;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px;
    min-width: 0;
  }

  .param-pill.has-pts {
    background: #17171d;
    color: var(--text-primary);
    border-color: var(--border-strong);
  }

  .param-pill[aria-pressed='true'] {
    background: rgba(37, 99, 235, 0.24);
    border-color: var(--accent-bright);
    color: #ffffff;
  }

  .param-left {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
  }

  .param-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    border: 1.5px solid transparent;
    flex-shrink: 0;
  }

  .pt-count {
    font-size: 9px;
    color: var(--text-muted);
  }

  .kf-footer {
    margin-top: 4px;
    padding: 6px 7px;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 4px;
    font-size: 10px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    line-height: 1.35;
  }

  .fx-box {
    margin: 2px 0 4px 0;
    padding: 7px 8px;
    min-height: 118px;
    background: var(--bg-canvas);
    border: 1px solid var(--border-strong);
    border-radius: 4px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .fx-box-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-secondary);
  }

  .fx-box-name {
    margin-left: auto;
    text-transform: none;
    letter-spacing: 0;
    font-size: 11px;
  }

  /* Small enough not to change the header row's height. */
  .fx-deselect {
    margin-left: 6px;
    width: 16px;
    height: 16px;
    padding: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-size: 13px;
    line-height: 1;
    color: var(--text-muted);
    background: transparent;
    border: 1px solid var(--border-strong);
    border-radius: 3px;
    cursor: pointer;
  }

  .fx-deselect:hover {
    color: var(--text-primary);
    background: var(--bg-control-hover);
  }

  .fx-empty {
    margin: auto 0;
    text-align: center;
    font-size: 11px;
    line-height: 1.35;
    color: var(--text-muted);
  }

  .fx-ctl {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .fx-val {
    font-size: 11px;
    color: var(--accent-bright);
  }

  .fx-slider {
    width: 100%;
    cursor: pointer;
    accent-color: #3b82f6;
  }

  .muted {
    color: var(--text-muted);
  }

  .beat-edit {
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }

  .beat-input {
    width: 62px;
    height: 20px;
    padding: 0 4px;
    font-size: 10px;
    text-align: right;
  }
</style>
