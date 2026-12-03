import assert from 'node:assert/strict';
import test from 'node:test';

import { curveShape } from '../src/lib/curves.ts';
import { effectRuns, selectEffectsInRange, targetDeck } from '../src/lib/effectRange.ts';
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
