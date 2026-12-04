import assert from 'node:assert/strict';
import test from 'node:test';

import { curveShape } from '../src/lib/curves.ts';
import {
  DECK_DEFAULT_HEIGHT,
  DECK_MAX_HEIGHT,
  DECK_MIN_HEIGHT,
  autoDeckHeight,
  clampDeckHeight,
  draggedDeckHeight,
  hitDeckBoundary,
} from '../src/lib/deckLayout.ts';
import { effectRuns, selectEffectsInRange, targetDeck } from '../src/lib/effectRange.ts';
import {
  canDrawInitialPoints,
  clampBeatToSong,
  effectPlacementBounds,
  findCoveringPlacement,
  keyframeDragBounds,
} from '../src/lib/effectPlacement.ts';
import { computeSyncedMoves, toggleSelectionId } from '../src/lib/placementSelection.ts';
import { encodePeakTexel, packedTextureDimensions } from '../src/lib/glWaveform.ts';
import { buildSongColorMap, songColorByIndex } from '../src/lib/songColors.ts';
import {
  EFFECT_CONTROLS,
  MANIP_SPECS,
  formatBarBeat,
  formatTimecode,
} from '../src/lib/manipSpecs.ts';
import { LINE_PX, WheelPanner, wheelDeltaPx } from '../src/lib/wheel.ts';

test('curveShape evaluates Linear, SCurve, Step, Exponential, and Logarithmic segments', () => {
  assert.equal(curveShape('Linear', -0.5), 0);
  assert.equal(curveShape('Linear', 0.25), 0.25);
  assert.equal(curveShape('Linear', 1.5), 1);

  assert.equal(curveShape('SCurve', 0), 0);
  assert.ok(Math.abs(curveShape('SCurve', 0.5) - 0.5) < 1e-12);
  assert.equal(curveShape('SCurve', 1), 1);

  assert.equal(curveShape('Step', 0), 0);
  assert.equal(curveShape('Step', 0.999), 0);
  assert.equal(curveShape('Step', 1), 1);

  assert.ok(Math.abs(curveShape({ Exponential: { tension: 2 } }, 0.5) - 0.25) < 1e-12);
  assert.ok(Math.abs(curveShape({ Logarithmic: { tension: 2 } }, 0.5) - 0.75) < 1e-12);
});

test('targetDeck identifies deck vs mix-wide targets', () => {
  assert.equal(targetDeck('MasterTempoBpm'), null);
  assert.equal(targetDeck('Crossfader'), null);
  assert.equal(targetDeck({ BusParam: { bus: 'reverb', param: 'size' } }), null);
  assert.equal(targetDeck({ DeckFader: { deck: 'A' } }), 'A');
  assert.equal(
    targetDeck({ DeckInsertFx: { deck: 'B', fx_id: 'echo', param: 'time' } }),
    'B',
  );
});

const kf = (beat: number, value: number, stmt_id: number, template_call_id: number | null = null) => ({
  time: { beat, seconds: beat * 0.5, sample: Math.round(beat * 24000) },
  value,
  curve: 'Linear' as const,
  origin: { node_id: stmt_id, byte_start: 0, byte_end: 1, template_call_id, stmt_id, song: null },
});

test('effectRuns splits runs at resting stretches and selectEffectsInRange respects boundaries & shared statements', () => {
  const eqTrack = {
    target: { DeckEq: { deck: 'A', band: 'Low' as const } },
    default_value: 1,
    keyframes: [
      kf(4, 1, 10),
      kf(8, 0, 10),
      kf(12, 1, 11),
      // Gap at rest (12 -> 20 both at 1) splits into a second effect run
      kf(20, 1, 12),
      kf(24, 0, 12),
    ],
  };

  const runs = effectRuns(eqTrack);
  assert.equal(runs.length, 2);
  assert.deepEqual([runs[0].start, runs[0].end], [4, 12]);
  assert.deepEqual([runs[1].start, runs[1].end], [20, 24]);

  // Statement 11 touches beat 12 (run 1), while statement 20 spans deck A & deck B (shared template call 50)
  const deckBTpl = {
    target: { DeckFader: { deck: 'B' } },
    default_value: 1,
    keyframes: [kf(6, 0.5, 21, 50), kf(30, 1.0, 22, 50)],
  };
  const deckATpl = {
    target: { DeckFader: { deck: 'A' } },
    default_value: 1,
    keyframes: [kf(6, 0.2, 23, 50), kf(10, 1.0, 24, 50)],
  };

  const mix = {
    sample_rate: 48000,
    target_lufs: -14,
    true_peak_ceiling_db: -1,
    tempo_mode: 'Manual' as const,
    default_echo_beats: 0.75,
    fx_defaults: {
      echo_beats: 0.75,
      echo_feedback: 0.5,
      echo_damping: 0.3,
      reverb_size: 0.8,
      reverb_damping: 0.3,
      gate_rate_beats: 0.5,
      gate_duty: 0.5,
      roll_beats: 0.25,
      crush_bits: 8,
      crush_downsample: 4,
      drive_amount: 3,
      flanger_rate_hz: 0.4,
      flanger_feedback: 0.4,
    },
    decks: ['A', 'B'],
    fx_buses: ['echo', 'reverb'],
    tracks: {},
    tempo_map: { segments: [] },
    placements: [],
    automations: [eqTrack, deckATpl, deckBTpl],
    markers: [],
  };

  // Range [14, 0] (reversed bounds) on deck A excludes template call 50 (only touches [6, 10] which is out,
  // and even on [4, 14] deck A's tpl run ends at 10 while deck B's tpl run ends at 30 so template call 50 stays whole!)
  const sel = selectEffectsInRange(mix, 4, 14, ['A'], () => true);
  assert.deepEqual(sel.ids, [10, 11]);
  assert.equal(sel.effects, 1);

  const reversed = selectEffectsInRange(mix, 26, 18, ['A'], () => true);
  assert.deepEqual(reversed.ids, [12]);
  assert.equal(reversed.effects, 1);
});

test('wheelDeltaPx converts pixel/line/page modes and WheelPanner handles notches vs trackpad streams', () => {
  assert.equal(wheelDeltaPx(5, 0, 800), 5);
  assert.equal(wheelDeltaPx(2, 1, 800), 2 * LINE_PX);
  assert.equal(wheelDeltaPx(-1, 2, 600), -600);

  const panner = new WheelPanner();
  // Lone slow notch (large initial gap) gets boosted to at least LINE_PX keeping sign
  assert.equal(panner.panPx(-4, 0, 1000), -LINE_PX);
  // Continuous trackpad frame within 16ms is preserved 1:1
  assert.equal(panner.panPx(-4, 0, 1010), -4);
  // Diagonal trackpad motion (non-zero acrossPx) is always preserved 1:1 regardless of timestamp gap
  assert.equal(panner.panPx(7, 2, 5000), 7);
});

test('MANIP_SPECS normalization round-trips, EFFECT_CONTROLS presets, and time formatting', () => {
  for (const spec of MANIP_SPECS) {
    const n = spec.toNorm(spec.defaultPhysical);
    const back = spec.fromNorm(n);
    assert.ok(
      Math.abs(back - spec.defaultPhysical) < 1e-6,
      `${spec.kind} failed round-trip: ${spec.defaultPhysical} -> ${n} -> ${back}`,
    );
  }

  // echo.time has presets including 3/4 and formats known beat divisions nicely
  assert.equal(MANIP_SPECS.some((s) => (s.kind as string) === 'tempo'), false);
  const echoSpec = MANIP_SPECS.find((s) => s.kind === 'echo.time')!;
  assert.equal(echoSpec.formatDisplay(0.75), '3/4b');
  assert.equal(echoSpec.formatDisplay(0.333), '0.33b');
  assert.ok(EFFECT_CONTROLS['gate.mix']?.length === 2);
  assert.ok(EFFECT_CONTROLS['echo.time']?.some((c) => c.presets?.some((p) => p.label === '3/4')));

  assert.equal(formatTimecode(0), '00:00.00');
  assert.equal(formatTimecode(65.25), '01:05.25');
  assert.equal(formatTimecode(-5), '00:00.00');

  assert.equal(formatBarBeat(0), 'Bar 1.1');
  assert.equal(formatBarBeat(5.5), 'Bar 2.2.5');
});

test('deckLayout keeps all decks uniformly sized, clamps bounds, and tracks dragged boundaries', () => {
  assert.equal(clampDeckHeight(10), DECK_MIN_HEIGHT);
  assert.equal(clampDeckHeight(999), DECK_MAX_HEIGHT);
  assert.equal(clampDeckHeight(Number.NaN), DECK_DEFAULT_HEIGHT);

  assert.equal(autoDeckHeight(400, 2), 200);
  assert.equal(autoDeckHeight(100, 4), 124);
  assert.equal(autoDeckHeight(800, 2), 220);

  // Dragging Deck A (idx 0) moves 1:1; dragging Deck B (idx 1) moves 1:2 so B's bottom border tracks the cursor
  assert.equal(draggedDeckHeight(164, 40, 0), 204);
  assert.equal(draggedDeckHeight(164, 40, 1), 184);
  assert.equal(draggedDeckHeight(100, -500, 0), DECK_MIN_HEIGHT);

  // Hit-testing deck boundaries
  assert.equal(hitDeckBoundary(0, 2, 164), null);
  assert.equal(hitDeckBoundary(162, 2, 164), 0);
  assert.equal(hitDeckBoundary(330, 2, 164), 1);
  assert.equal(hitDeckBoundary(250, 2, 164), null);
});

test('buildSongColorMap assigns distinct colors per song across timeline, minimap, and tracks', () => {
  const mkAsset = (id: string) => ({
    id,
    path: `${id}.flac`,
    duration_samples: 48000,
    sample_rate: 48000,
    integrated_lufs: -14,
    beatgrid: { bpm: 120, first_downbeat_sec: 0, time_signature: [4, 4] as [number, number], key: null, custom_beats_sec: null },
  });
  const mkPlacement = (id: number, track_id: string, set_start_beat: number) => ({
    id,
    track_id,
    deck: 'A',
    set_start_beat,
    track_cue_in_beat: 0,
    duration_beats: 16,
    target_bpm: null,
    pitch_mode: 'KeyLock' as const,
    sync_mode: 'Beatmatched' as const,
    gain_trim_db: 0,
    origin: null,
  });

  const colors = buildSongColorMap({
    tracks: { song_a: mkAsset('song_a'), song_b: mkAsset('song_b'), unused: mkAsset('unused') },
    placements: [
      mkPlacement(2, 'song_b', 16),
      mkPlacement(1, 'song_a', 0),
      mkPlacement(3, 'song_a', 32), // Split second part of song_a gets the same color as placement 1
    ],
  });

  assert.equal(colors.get('song_a')?.hex, songColorByIndex(0).hex);
  assert.equal(colors.get('song_b')?.hex, songColorByIndex(1).hex);
  assert.equal(colors.get('unused')?.hex, songColorByIndex(2).hex);
  assert.notEqual(colors.get('song_a')?.hex, colors.get('song_b')?.hex);
});

test('glWaveform packs oversized peak counts into tiled 2D RGBA8 textures accurately', () => {
  assert.deepEqual(packedTextureDimensions(500, 2048), { width: 500, height: 1 });
  assert.deepEqual(packedTextureDimensions(32768, 4096), { width: 4096, height: 8 });
  assert.deepEqual(packedTextureDimensions(5000, 2048), { width: 2048, height: 3 });

  const buf = new Uint8Array(8);
  encodePeakTexel({ min: -0.5, max: 1.0, rms: 0.4, low: 1.0, mid_high: 0.5 }, buf, 4);
  // Decoded values = byte / 255 * 2.0
  assert.equal(Math.round((buf[4] / 255) * 200) / 100, 1.0);
  assert.equal(Math.round((buf[5] / 255) * 200) / 100, 0.5);
  assert.equal(Math.round((buf[6] / 255) * 200) / 100, 1.0);
  assert.equal(buf[7], 255);
});

test('effectPlacement requires a covering song for deck effects and bounds drags to that song', () => {
  const mkPlacement = (
    id: number,
    deck: string,
    set_start_beat: number,
    duration_beats: number,
    track_cue_in_beat = 0,
  ) => ({
    id,
    track_id: `t${id}`,
    deck,
    set_start_beat,
    track_cue_in_beat,
    duration_beats,
    target_bpm: null,
    pitch_mode: 'KeyLock' as const,
    sync_mode: 'Beatmatched' as const,
    gain_trim_db: 0,
    origin: null,
  });
  const mkKf = (beat: number, song: number | null) => ({
    time: { beat, sample: 0 },
    value: 0.5,
    curve: 'Linear' as const,
    origin:
      song === null
        ? null
        : { node_id: 1, byte_start: 0, byte_end: 10, template_call_id: null, stmt_id: 1, song },
  });

  const placements = [mkPlacement(1, 'A', 16, 48, 8), mkPlacement(2, 'A', 80, 32, 0)];

  assert.equal(findCoveringPlacement(placements, 'A', 8), undefined);
  assert.equal(findCoveringPlacement(placements, 'A', 70), undefined);
  assert.equal(findCoveringPlacement(placements, 'B', 24), undefined);
  assert.equal(effectPlacementBounds('eq.low', 'A', 8, placements, 160), null);
  assert.equal(effectPlacementBounds('fader', 'A', 70, placements, 160), null);
  assert.equal(effectPlacementBounds('eq.low', 'B', 24, placements, 160), null);

  assert.deepEqual(effectPlacementBounds('eq.low', 'A', 24, placements, 160), {
    minBeat: 16,
    maxBeat: 64,
    song: placements[0],
  });

  assert.deepEqual(keyframeDragBounds(placements[0], undefined, undefined, 160), {
    minBeat: 16,
    maxBeat: 64,
  });
  assert.deepEqual(keyframeDragBounds(placements[0], 20, 90, 160), {
    minBeat: 20.05,
    maxBeat: 64,
  });

  const eqTrack = {
    target: { DeckEq: { deck: 'A', band: 'Low' as const } },
    default_value: 1,
    keyframes: [mkKf(20, 1), mkKf(50, 1)],
  };
  assert.equal(canDrawInitialPoints('eq.low', eqTrack, placements, 'A', 30, 160), null);
  assert.equal(canDrawInitialPoints('eq.low', eqTrack, placements, 'A', 70, 160), null);
  assert.deepEqual(canDrawInitialPoints('eq.low', eqTrack, placements, 'A', 90, 160), {
    minBeat: 80,
    maxBeat: 112,
    song: placements[1],
  });

  assert.equal(clampBeatToSong(placements[0], 4), 16);
  assert.equal(clampBeatToSong(placements[0], 100), 64);
  assert.equal(clampBeatToSong(placements[0], 32), 32);
  assert.equal(clampBeatToSong(undefined, -5), 0);
});

test('placementSelection toggles ids and keeps multi-song moves rigidly in sync', () => {
  assert.deepEqual(toggleSelectionId([], 1), [1]);
  assert.deepEqual(toggleSelectionId([1, 2], 3), [1, 2, 3]);
  assert.deepEqual(toggleSelectionId([1, 2, 3], 2), [1, 3]);

  const mkP = (id: number, deck: string, set_start_beat: number) => ({
    id,
    track_id: `t${id}`,
    deck,
    set_start_beat,
    track_cue_in_beat: 0,
    duration_beats: 32,
    target_bpm: null,
    pitch_mode: 'KeyLock' as const,
    sync_mode: 'Beatmatched' as const,
    gain_trim_db: 0,
    origin: null,
  });

  const placements = [mkP(1, 'A', 16), mkP(2, 'B', 48), mkP(3, 'A', 96)];
  const decks4 = ['A', 'B', 'C', 'D'];

  // Select songs 1 (Deck A, 16) and 2 (Deck B, 48); drag song 2 +16b and down 1 deck (B -> C).
  const res = computeSyncedMoves(placements[1], 64, 'C', placements, [1, 2], decks4);
  assert.equal(res.deltaBeats, 16);
  assert.equal(res.deltaRow, 1);
  assert.deepEqual(res.moves, [
    { placementId: 1, newDeck: 'B', newStartBeat: 32 },
    { placementId: 2, newDeck: 'C', newStartBeat: 64 },
  ]);

  // Dragging left past beat 0 clamps the earliest selected song at 0b so relative spacing holds.
  const clampedLeft = computeSyncedMoves(placements[1], 10, 'B', placements, [1, 2], decks4);
  assert.equal(clampedLeft.deltaBeats, -16);
  assert.deepEqual(clampedLeft.moves, [
    { placementId: 1, newDeck: 'A', newStartBeat: 0 },
    { placementId: 2, newDeck: 'B', newStartBeat: 32 },
  ]);

  // Trying to drag group up when song 1 is already on the top deck clamps deltaRow to 0.
  const clampedTop = computeSyncedMoves(placements[1], 48, 'A', placements, [1, 2], decks4);
  assert.equal(clampedTop.deltaRow, 0);
  assert.deepEqual(clampedTop.moves, [
    { placementId: 1, newDeck: 'A', newStartBeat: 16 },
    { placementId: 2, newDeck: 'B', newStartBeat: 48 },
  ]);
});
