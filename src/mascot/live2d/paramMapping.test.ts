import assert from 'node:assert/strict';
import test from 'node:test';
import { acceptFrame, DEFAULT_RIG, mapLive2dMouthOpen, mapParameters } from './paramMapping.ts';
import type { Animation, MascotFrame, Parameter, Rig } from './paramMapping.ts';

const empty: Animation = { sequence: 0 };
const frame = (fields: Partial<MascotFrame>): MascotFrame => ({
  generation: 1, sequence: 1, reactions: [], ...fields,
});

test('batch priority interrupts a nod and the face fades back to neutral', () => {
  const nod = acceptFrame(empty, frame({ reactions: ['nod'] }), 1, 10);
  assert.equal(mapParameters(nod, DEFAULT_RIG, 220).nod, -13);
  const duplicate = acceptFrame(nod, frame({ sequence: 2, reactions: ['nod'] }), 1, 220);
  assert.equal(mapParameters(duplicate, DEFAULT_RIG, 220).nod, -13);
  const surprised = acceptFrame(duplicate, frame({
    sequence: 3, reactions: ['surprised', 'happy', 'nod'],
  }), 1, 230);
  const next = acceptFrame(surprised, frame({ sequence: 4, reactions: ['nod'] }), 1, 300);
  const full = mapParameters(next, DEFAULT_RIG, 400);
  assert.equal(full.nod, 0);
  assert.ok(full.expression.some(p => p.id === 'ParamEyeLOpen' && p.value === 1.2));
  assert.equal(full.weight, 1);
  const fading = mapParameters(next, DEFAULT_RIG, 1250);
  assert.ok(fading.weight > 0 && fading.weight < 1);
  assert.deepEqual(mapParameters(next, DEFAULT_RIG, 1330).expression, []);
});

test('a late face while expressions are off becomes a nod and never resurfaces', () => {
  const late = acceptFrame(empty, frame({ reactions: ['happy'] }), 1, 0, false);
  const next = acceptFrame(late, frame({ sequence: 2, reactions: ['nod'] }), 1, 100, false);
  assert.notEqual(mapParameters(next, DEFAULT_RIG, 310, false).nod, 0);
  assert.equal(mapParameters(next, DEFAULT_RIG, 320, true).face, undefined);
  assert.deepEqual(next.reaction, { value: 'nod', startedAt: 0 });
});

test('a frame without reactions clears an active face when expressions are turned off', () => {
  const happy = acceptFrame(empty, frame({ reactions: ['happy'] }), 1, 0);
  assert.equal(mapParameters(happy, DEFAULT_RIG, 100).face, 'happy');
  const cleared = acceptFrame(happy, frame({ sequence: 2 }), 1, 110, false);
  assert.equal(cleared.reaction, undefined);
  assert.equal(mapParameters(cleared, DEFAULT_RIG, 120, true).face, undefined);
});

test('a delayed face cannot suppress a nod when the ON snapshot arrives before OFF', () => {
  // The snapshot jumps from ON (epoch 0) to ON (epoch 2), skipping OFF (epoch 1).
  const expressionEpoch = 2;
  const late = acceptFrame(empty, frame({ expressionEpoch: 0, reactions: ['happy'] }),
    1, 0, true, expressionEpoch);
  assert.deepEqual(late.reaction, { value: 'nod', startedAt: 0 });

  const nod = acceptFrame(late, frame({ sequence: 2, expressionEpoch: 2, reactions: ['nod'] }),
    1, 100, true, expressionEpoch);
  assert.equal(nod.sequence, 2);
  assert.deepEqual(nod.reaction, { value: 'nod', startedAt: 0 });
  const motion = mapParameters(nod, DEFAULT_RIG, 320);
  assert.equal(motion.face, undefined);
  assert.notEqual(motion.nod, 0);

  const happy = acceptFrame(nod, frame({ sequence: 3, expressionEpoch: 2, reactions: ['happy'] }),
    1, 330, true, expressionEpoch);
  assert.equal(mapParameters(happy, DEFAULT_RIG, 430).face, 'happy');
});

test('uses a named exp3 when it exists and falls back to parameters', () => {
  const smile: Parameter[] = [{ id: 'CustomSmile', value: 0.7, blend: 'add' }];
  const rig: Rig = { ...DEFAULT_RIG, expressions: { exp_smile: smile } };
  const state = acceptFrame(empty, frame({ reactions: ['happy'] }), 1, 0);
  assert.deepEqual(mapParameters(state, rig, 100).expression, smile);
  assert.deepEqual(mapParameters(state, DEFAULT_RIG, 100).expression, [
    { id: 'ParamMouthForm', value: 1, blend: 'overwrite' },
  ]);
  for (const [face, name] of [['sad', 'exp_sad3'], ['angry', 'exp_angry'], ['shy', 'exp_shy']] as const) {
    const state: Animation = { sequence: 1, reaction: { value: face, startedAt: 0 } };
    assert.deepEqual(mapParameters(state, { ...rig, expressions: { [name]: smile } }, 100).expression, smile);
    assert.ok(mapParameters(state, DEFAULT_RIG, 100).expression.length > 0);
  }
});

test('blinking and breathing continue while lip sync samples the current utterance', () => {
  const state = acceptFrame(empty, frame({
    reactions: ['laugh'],
    lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [0, 255, 0, 255, 0, 255, 0] },
  }), 1, 1900);
  assert.equal(mapParameters(state, DEFAULT_RIG, 1910).mouth, 0.5);
  const speaking = mapParameters(state, DEFAULT_RIG, 2000);
  assert.equal(speaking.blink, 0);
  assert.equal(speaking.mouth, 1);
  assert.ok(speaking.expression.some(p => p.id === 'ParamMouthOpenY'));
  assert.notEqual(speaking.breath, mapParameters(state, DEFAULT_RIG, 1500).breath);

  const resumed = acceptFrame(state, frame({
    sequence: 2, lipSync: { utteranceId: 'A', positionMs: 20, amplitudes: [0, 255] },
  }), 1, 2050);
  assert.equal(mapParameters(resumed, DEFAULT_RIG, 2050).mouth, 1);
  assert.equal(mapParameters(resumed, DEFAULT_RIG, 2080).mouth, 0);

  const stop = acceptFrame(resumed, frame({ sequence: 3, lipSync: null }), 1, 2051);
  assert.equal(mapParameters(stop, DEFAULT_RIG, 2051).mouth, 0);
  assert.equal(acceptFrame(stop, frame({ sequence: 2 }), 1, 2052), stop);
  assert.equal(acceptFrame(empty, frame({ sequence: 9, lipSync: state.lip?.value }), 2, 2052), empty);
});

test('non-finite peaks count as zero before interpolating adjacent samples', () => {
  for (const invalid of [NaN, Infinity, -Infinity]) {
    const state = acceptFrame(empty, frame({
      lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [166, invalid, 166] },
    }), 1, 0);
    assert.deepEqual([0, 10, 20, 30, 40].map(ms => mapParameters(state, DEFAULT_RIG, ms).mouth),
      [166 / 255, 83 / 255, 0, 83 / 255, 166 / 255]);
  }
});

test('Live2D opens partially, fully and closes for corrected peaks from 62 and 109', () => {
  for (const middle of [86, 46]) {
    const state = acceptFrame(empty, frame({
      lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [middle, 166, 0] },
    }), 1, 0);
    const mouth = (ms: number) => mapLive2dMouthOpen(mapParameters(state, DEFAULT_RIG, ms).mouth!);
    assert.ok(mouth(0) > 0 && mouth(0) < 1);
    assert.equal(mouth(20), 1);
    assert.equal(mouth(40), 0);
  }
});

test('a reaction-only batch preserves the audio clock', () => {
  const state = acceptFrame(empty, frame({
    lipSync: { utteranceId: 'B', positionMs: 0, amplitudes: [0, 255, 0] },
  }), 1, 100);
  const next = acceptFrame(state, frame({ sequence: 2, reactions: ['thinking'] }), 1, 110);
  assert.equal(mapParameters(next, DEFAULT_RIG, 120).mouth, 1);
});

test('Live2D lip sync closes the mouth at and below the peak noise floor', () => {
  for (const amplitude of [0, 0.02, 0.03]) {
    assert.equal(mapLive2dMouthOpen(amplitude), 0);
  }
});

test('Live2D lip sync scales speech peaks up to a fully open mouth', () => {
  assert.ok(Math.abs(mapLive2dMouthOpen(0.19) - 0.5) < 1e-12);
  assert.equal(mapLive2dMouthOpen(0.35), 1);
  assert.equal(mapLive2dMouthOpen(0.8), 1);
});

test('Live2D lip sync closes the mouth for non-finite peaks', () => {
  for (const amplitude of [NaN, Infinity, -Infinity]) {
    assert.equal(mapLive2dMouthOpen(amplitude), 0);
  }
});

test('disabling expressions neutralizes active faces but preserves speech and motion', () => {
  for (const value of ['happy', 'laugh', 'surprised', 'thinking', 'nod'] as const) {
    const state: Animation = {
      sequence: 1, reaction: { value, startedAt: 1790 },
      lip: { startedAt: 2000, value: { utteranceId: 'A', amplitudes: [128], positionMs: 0 } },
    };
    const enabled = mapParameters(state, DEFAULT_RIG, 2000);
    assert.deepEqual(mapParameters(state, DEFAULT_RIG, 2000, false),
      { ...enabled, face: undefined, expression: [], weight: 0 });
    if (value === 'nod') assert.equal(enabled.nod, -13);
    else assert.equal(enabled.face, value);
  }
});

test('base expression is sampled each frame without blending it into a reaction', () => {
  const smile: Parameter[] = [{ id: 'Smile', value: 1, blend: 'add' }];
  const rig = { ...DEFAULT_RIG, expressions: { exp_smile: smile } };
  assert.deepEqual(mapParameters(empty, rig, 0, true, 'happy').expression, smile);
  const worried = mapParameters(empty, rig, 0, true, 'worried');
  assert.equal(worried.weight, 1);
  assert.deepEqual(worried.expression.map(p => p.id).sort(),
    ['ParamBrowLForm', 'ParamBrowLY', 'ParamBrowRForm', 'ParamBrowRY']);
  assert.ok(worried.expression.every(p => p.value < 0));
  const reacting = acceptFrame(empty, frame({ reactions: ['happy'] }), 1, 0);
  assert.equal(mapParameters(reacting, rig, 0, true, 'sad').face, 'sad');
  for (const time of [45, 965]) {
    const sample = mapParameters(reacting, rig, time, true, 'worried');
    assert.equal(sample.weight, 0.5);
    assert.deepEqual(sample.expression, smile);
  }
  assert.equal(mapParameters(reacting, rig, 1100, true, 'shy').face, 'shy');
  const nod = acceptFrame(empty, frame({ reactions: ['nod'] }), 1, 1790);
  const on = mapParameters(nod, rig, 2000, true, 'thinking');
  assert.equal(on.nod, -13);
  assert.equal(on.face, 'thinking');
  assert.deepEqual(mapParameters(nod, rig, 2000, false, 'thinking'), on);
  const offReaction = mapParameters(reacting, rig, 100, false, 'sad');
  assert.equal(offReaction.face, 'sad');
  assert.equal(offReaction.weight, 1);
  assert.deepEqual(offReaction.expression.map(p => p.id).sort(),
    ['ParamBrowLForm', 'ParamBrowRForm']);
});
