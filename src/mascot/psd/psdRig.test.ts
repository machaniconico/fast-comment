import assert from 'node:assert/strict'
import test from 'node:test'
import { writePsd, type Layer } from 'ag-psd'
import { acceptFrame } from '../live2d/paramMapping.ts'
import { decodePsd, readPsdManifest } from './decode.ts'
import { applyPsdOutfitOverride, extractPsdOutfits, inferPsdRig, advancePsdMouthStage, createPsdMouthStageTracker } from './rig.ts'
import { detectNo7, detectZunko, detectMochiko, detectHau, detectSakamotoTsumugi, detectSakamotoZundamonV3 } from './rigPresets.ts'
import { computePsdMotion, createPsdAnimation, mountPsdModel } from './runtime.ts'

const raster = (name: string, hidden = false): Layer => ({
  name, hidden, imageData: { width: 1, height: 1, data: new Uint8ClampedArray([100, 80, 60, 255]) }
})
const group = (name: string, ...names: string[]): Layer => ({
  name, children: names.map((part, i) => raster('*' + part, i > 0))
})
function fixture(children: Layer[]) {
  const bytes = writePsd({ width: 2, height: 2, children })
  const { manifest, frames } = decodePsd(bytes)
  assert.equal(frames.size, 54)
  assert.deepEqual(decodePsd(bytes, 'unknown').frames, frames)
  const path = (id: number) => manifest.layers[id - 1].path.join('/')
  const layers = (key: string) => frames.get(key)!.map(path)
  return { manifest, layers, path }
}

test('synthetic Tsumugi PSD resolves nested eyes, brows, mouth stages and radio alternatives', () => {
  const { manifest, layers, path } = fixture([
    raster('*体'), raster('!サイドテール'), raster('!ほくろ'),
    group('!まゆ', '普通眉', 'ごきげん眉', 'おこ眉'),
    group('!口', 'ほほえみ', 'お', 'わあーい', 'おあー', 'むん'),
    group('!ほっぺ', '基本', '赤面'), group('!右腕', '基本', 'ピース'), group('!左腕', '基本'),
    { name: '!目', children: [
      { name: '*基本目セット', children: [
        raster('*白目基本'), raster('*白目見開き', true), group('!黒目', '基本', 'カメラ目線')
      ] },
      raster('*閉じ', true), raster('*にっこり', true), raster('*><', true), raster('*上向き', true)
    ] }
  ])
  assert.ok(detectSakamotoTsumugi(manifest))
  assert.ok(!detectSakamotoZundamonV3(manifest))
  const rig = inferPsdRig(manifest)
  assert.deepEqual([rig.mouth.closed, rig.mouth.half, rig.mouth.open, rig.eyes.closed].map(path),
    ['!口/*ほほえみ', '!口/*お', '!口/*わあーい', '!目/*閉じ'])
  for (const [stage, mouth] of ['ほほえみ', 'お', 'わあーい'].entries()) {
    const visible = layers(`neutral:${stage}:true`)
    assert.ok(visible.includes('*体'))
    assert.deepEqual(visible.filter(p => p.startsWith('!口/')), ['!口/*' + mouth])
    assert.deepEqual(visible.filter(p => p.startsWith('!目/')), ['!目/*閉じ'])
  }
  const happy = layers('happy:0:true')
  for (const part of ['!目/*にっこり', '!まゆ/*ごきげん眉', '!ほっぺ/*赤面', '!右腕/*ピース']) assert.ok(happy.includes(part))
  assert.ok(!happy.includes('!目/*閉じ'))
  assert.ok(layers('laugh:0:true').includes('!目/*><'))
  assert.ok(layers('thinking:0:false').includes('!目/*上向き'))
  const surprised = layers('surprised:0:false')
  assert.ok(surprised.includes('!目/*基本目セット/*白目見開き'))
  assert.ok(surprised.includes('!目/*基本目セット/!黒目/*カメラ目線'))
  assert.ok(surprised.includes('!口/*おあー'))
})

test('Zundamon preset and generic Japanese groups work independently', () => {
  const groups = [group('!眉', '基本眉', '上がり眉'), group('!目', '基本目', '閉じ', '^^'),
    group('!口', 'んー', 'ほあ', 'ほあー'), group('!顔色', 'ほっぺ基本'), group('!右腕', '横'), group('!左腕', '基本')]
  const zunda = fixture([...groups, raster('枝豆通常')])
  assert.ok(detectSakamotoZundamonV3(zunda.manifest))
  assert.ok(zunda.layers('laugh:2:true').includes('!目/*^^'))
  assert.ok(zunda.layers('laugh:2:true').includes('!口/*ほあー'))
  const generic = fixture([{ name: '四国めたん', children: [raster('体'), ...groups] }])
  assert.ok(generic.layers('neutral:1:true').includes('四国めたん/体'))
  assert.ok(!detectSakamotoZundamonV3(generic.manifest))
  assert.ok(generic.layers('surprised:1:true').includes('四国めたん/!眉/*上がり眉'))
  assert.ok(generic.layers('neutral:1:true').includes('四国めたん/!口/*ほあ'))
  assert.ok(generic.layers('neutral:1:true').includes('四国めたん/!目/*閉じ'))
})

test('generic neutral layers respect their own visibility and all ancestor groups', () => {
  const { layers } = fixture([
    raster('体'),
    { name: '顔', children: [
      raster('基本'), raster('基本（非表示）', true), raster('笑い', true)
    ] },
    { name: '下書き', hidden: true, children: [
      raster('基本'), raster('!基本'), { name: '入れ子', children: [raster('基本')] }
    ] }
  ])
  assert.deepEqual(layers('neutral:0:false'), ['体', '顔/基本'])
  assert.deepEqual(layers('thinking:0:false'), ['体', '顔/基本'])
  assert.deepEqual(layers('happy:0:false'), ['体', '顔/笑い'])
})

test('mouth fallback, blink and expressions never activate a hidden draft', () => {
  const { manifest, layers } = fixture([
    raster('体'),
    { name: '下書き', hidden: true, children: [
      { name: '口', children: [raster('*んー'), raster('!影')] },
      group('目', '閉じ'), group('眉', 'ごきげん眉')
    ] }
  ])
  const rig = inferPsdRig(manifest)
  assert.deepEqual(layers('neutral:0:false'), ['体'])
  assert.deepEqual(layers('happy:2:true'), ['体'])
  assert.equal(rig.mouth.group, null)
  assert.equal(rig.eyes.closed, null)
})

test('a hidden radio alternative can still supply a mouth stage', () => {
  const { layers } = fixture([{ name: '口', children: [
    group('*通常', 'んー'), { ...group('*差分', 'ほあ'), hidden: true }
  ] }])
  assert.deepEqual(layers('neutral:1:false'), ['口/*差分/*ほあ'])
})

test('mouth group selection ignores a preceding visible flipped group', () => {
  const { manifest, path } = fixture([
    group('口:flipx', 'んー'), group('口', 'んー', 'ほあ', 'ほあー')
  ])
  const { group: mouthGroup, closed, half, open } = inferPsdRig(manifest).mouth
  assert.equal(path(mouthGroup!), '口')
  assert.deepEqual([closed, half, open].map(path), ['口/*んー', '口/*ほあ', '口/*ほあー'])
})

test('Zundamon V3 lip sync ignores modifiers on ancestor groups', () => {
  const { manifest, layers, path } = fixture([
    raster('枝豆通常'), group('!眉', '基本眉'), group('!目', '基本目'),
    { name: '!口', children: [
      group('差分:flipx', 'ほあ'), raster('*んー'), raster('*ほあ', true), raster('*ほあー', true)
    ] },
    group('!顔色', 'ほっぺ基本'), group('!右腕', '横'), group('!左腕', '基本')
  ])
  assert.ok(detectSakamotoZundamonV3(manifest))
  assert.equal(path(inferPsdRig(manifest).mouth.half!), '!口/*ほあ')
  assert.deepEqual(layers('neutral:1:false').filter(p => p.startsWith('!口/')), ['!口/*ほあ'])
})

test('Zundamon V3 lip sync picks ordinary mouths when flipped alternatives come first', () => {
  const { manifest, layers, path } = fixture([
    raster('枝豆通常'), group('!眉', '基本眉'), group('!目', '基本目'),
    { name: '!口', children: [
      raster('*んー:flipy', true), raster('*んー'), raster('*ほあ:flipx', true),
      raster('*ほあ', true), raster('*ほあー:flipxy', true), raster('*ほあー', true)
    ] },
    group('!顔色', 'ほっぺ基本'), group('!右腕', '横'), group('!左腕', '基本')
  ])
  assert.ok(detectSakamotoZundamonV3(manifest))
  const { closed, half, open } = inferPsdRig(manifest).mouth
  const mouths = ['!口/*んー', '!口/*ほあ', '!口/*ほあー']
  assert.deepEqual([closed, half, open].map(path), mouths)
  for (const [stage, mouth] of mouths.entries()) {
    assert.deepEqual(layers(`neutral:${stage}:false`).filter(p => p.startsWith('!口/')), [mouth])
  }
})

test('silent PSD breathing stays subtle and scales the two axes in opposite directions', () => {
  for (let frame = 0; frame <= 1200; frame++) {
    const { scaleX, scaleY } = computePsdMotion(frame / 60, 0, 0)
    assert.ok(Math.abs(scaleY - 1) <= 0.0025)
    assert.ok((scaleX - 1) * (scaleY - 1) <= 0)
  }
  const inhale = computePsdMotion(0.9, 0, 0)
  assert.ok(inhale.scaleX < 1)
  assert.ok(inhale.scaleY > 1)
  assert.ok(inhale.translateX > 0)
  assert.ok(inhale.skewX < 0)
  const exhale = computePsdMotion(2.7, 0, 0)
  assert.ok(exhale.scaleX > 1)
  assert.ok(exhale.scaleY < 1)
})

test('speech gently scales and lifts the PSD while a nod lowers it', () => {
  const speaking = { scaleX: 1.0015, scaleY: 1.0025, translateX: 0, translateY: -0.0025, skewX: 0 }
  assert.deepEqual(computePsdMotion(0, 1, 0), speaking)
  assert.deepEqual(computePsdMotion(0, 1, -13), { ...speaking, translateY: 0.0015 })
})

test('non-finite PSD motion inputs contribute zero independently', () => {
  const neutral = { scaleX: 1, scaleY: 1, translateX: 0, translateY: 0, skewX: 0 }
  for (const value of [NaN, Infinity, -Infinity]) {
    assert.deepEqual(computePsdMotion(value, value, value), neutral)
    assert.deepEqual(computePsdMotion(value, 1, -13), computePsdMotion(0, 1, -13))
    assert.deepEqual(computePsdMotion(0.9, value, -13), computePsdMotion(0.9, 0, -13))
    assert.deepEqual(computePsdMotion(0.9, 1, value), computePsdMotion(0.9, 1, 0))
  }
})

test('animation follows speech, reaction priority, expiration, breathing and independent blink clocks', () => {
  const sample = createPsdAnimation(0, () => 0.5)
  const idle = { sequence: 0 }
  const nod = acceptFrame(idle, { generation: 1, sequence: 1, reactions: ['nod'] }, 1, 0)
  assert.deepEqual(sample(nod, 210).motion, computePsdMotion(0.21, 0, -13))
  const speech = acceptFrame(nod, { generation: 1, sequence: 2, reactions: ['happy'],
    lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [0, 80, 255, 0] } }, 1, 300)
  assert.equal(sample(speech, 320).key, 'happy:1:false')
  assert.deepEqual(sample(speech, 340), { key: 'happy:2:false', motion: computePsdMotion(0.34, 1, 0) })
  assert.equal(sample(speech, 360).key, 'happy:0:false')
  const surprise = acceptFrame(speech, { generation: 1, sequence: 3, reactions: ['surprised'] }, 1, 400)
  assert.equal(sample(surprise, 500).key, 'surprised:0:false')
  assert.equal(sample(surprise, 1500).key, 'neutral:0:false')
  assert.notEqual(sample(idle, 2000).motion.scaleY, sample(idle, 3000).motion.scaleY)
  assert.deepEqual(createPsdAnimation(2000, () => 0.5)(idle, 2900).motion, computePsdMotion(0.9, 0, 0))
  assert.equal(sample(idle, 4000).key, 'neutral:0:true')
  assert.equal(createPsdAnimation(0, () => 0.9)(idle, 4000).key, 'neutral:0:false')
  assert.equal(sample(idle, 4120).key, 'neutral:0:false')
  const tracker = createPsdMouthStageTracker()
  assert.deepEqual([0.8, 0.12, 0.08, 0.08, 0.08, 0.3, 0].map(v => advancePsdMouthStage(tracker, v, 30)),
    [2, 1, 1, 1, 0, 1, 0])
})

test('PSD shows half, open and closed stages for corrected peaks from 62 and 109', () => {
  for (const middle of [86, 46]) {
    const sample = createPsdAnimation(0, () => 0.5)
    const speech = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: [],
      lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [middle, 166, 0] } }, 1, 0)
    assert.deepEqual([0, 20, 40].map(ms => sample(speech, ms).key),
      ['neutral:1:false', 'neutral:2:false', 'neutral:0:false'])
  }
})

test('PSD closes on a non-finite peak without losing adjacent speech', () => {
  for (const invalid of [NaN, Infinity, -Infinity]) {
    const sample = createPsdAnimation(0, () => 0.5)
    const speech = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: [],
      lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [166, invalid, 86] } }, 1, 0)
    assert.deepEqual([0, 20, 40].map(ms => sample(speech, ms).key),
      ['neutral:2:false', 'neutral:0:false', 'neutral:1:false'])
  }
})

test('live expression toggle keeps PSD speech, blink timing and nod motion', () => {
  let enabled = true
  const sample = createPsdAnimation(0, () => 0.5, () => enabled)
  const speech = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: ['laugh'],
    lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [255, 255, 255] } }, 1, 3960)
  assert.equal(sample(speech, 3980).key, 'laugh:2:false')
  enabled = false
  assert.deepEqual(sample(speech, 4000), { key: 'neutral:2:true', motion: computePsdMotion(4, 1, 0) })
  const nod = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 2, reactions: ['nod'] }, 1, 4100)
  assert.deepEqual(sample(nod, 4310).motion, computePsdMotion(4.31, 0, -13))
})

test('Yukari PSD keeps the hysteresis boundaries', () => {
  const tracker = createPsdMouthStageTracker(true)
  assert.deepEqual(
    [0.1499, 0.15, 0.10, 0.5499, 0.55, 0.52, 0.5199].map(value =>
      advancePsdMouthStage(tracker, value, 30)),
    [0, 1, 1, 1, 2, 2, 1]
  )
})

test('Yukari PSD holds stage 2 for 24 ms', () => {
  const tracker = createPsdMouthStageTracker(true)
  assert.equal(advancePsdMouthStage(tracker, 0.8, 0), 2)
  assert.equal(advancePsdMouthStage(tracker, 0.51, 10), 2)
  for (const delta of [NaN, Infinity, -Infinity, -1, 0]) {
    assert.equal(advancePsdMouthStage(tracker, 0.51, delta), 2)
  }
  assert.equal(advancePsdMouthStage(tracker, 0.51, 13), 2)
  for (const delta of [NaN, Infinity, -Infinity, -1, 0]) {
    assert.equal(advancePsdMouthStage(tracker, 0.51, delta), 2)
  }
  assert.equal(advancePsdMouthStage(tracker, 0.51, 1), 1)
  assert.equal(advancePsdMouthStage(tracker, 0.8, 100), 2)
  assert.equal(advancePsdMouthStage(tracker, 0.51, 23), 2)
  assert.equal(advancePsdMouthStage(tracker, 0.51, 1), 1)
})

test('Yukari PSD keeps the close hold and closes on silence', () => {
  const tracker = createPsdMouthStageTracker(true)
  assert.equal(advancePsdMouthStage(tracker, 0.8, 0), 2)
  assert.equal(advancePsdMouthStage(tracker, 0.02, 0), 1)
  for (const delta of [NaN, Infinity, -Infinity, -1, 0]) {
    assert.equal(advancePsdMouthStage(tracker, 0.02, delta), 1)
  }
  assert.equal(advancePsdMouthStage(tracker, 0.02, 59), 1)
  assert.equal(advancePsdMouthStage(tracker, 0.02, 1), 0)

  const recovered = createPsdMouthStageTracker(true)
  assert.equal(advancePsdMouthStage(recovered, 0.8, 0), 2)
  assert.equal(advancePsdMouthStage(recovered, 0.02, 0), 1)
  assert.equal(advancePsdMouthStage(recovered, 0.02, 30), 1)
  assert.equal(advancePsdMouthStage(recovered, 0.10, 0), 1)
  assert.equal(advancePsdMouthStage(recovered, 0.02, 0), 1)
  assert.equal(advancePsdMouthStage(recovered, 0.02, 30), 1)

  const timedOpen = createPsdMouthStageTracker(true)
  assert.equal(advancePsdMouthStage(timedOpen, 0.8, 0), 2)
  assert.equal(advancePsdMouthStage(timedOpen, 0.8, 30), 2)
  assert.equal(advancePsdMouthStage(timedOpen, 0.8, 30), 2)
  assert.equal(advancePsdMouthStage(timedOpen, 0.02, 0), 1)
  assert.equal(advancePsdMouthStage(timedOpen, 0.8, 0), 2)
  assert.equal(advancePsdMouthStage(timedOpen, 0.51, 23), 2)
  assert.equal(advancePsdMouthStage(timedOpen, 0.51, 1), 1)

  for (const closeHold of [false, true]) {
    for (const silent of [0.0199, 0, NaN, Infinity, -Infinity]) {
      const mouth = createPsdMouthStageTracker(true)
      assert.equal(advancePsdMouthStage(mouth, 0.8, 0), 2)
      if (closeHold) {
        assert.equal(advancePsdMouthStage(mouth, 0.02, 0), 1)
        assert.equal(advancePsdMouthStage(mouth, 0.02, 30), 1)
      }
      assert.equal(advancePsdMouthStage(mouth, silent, 30), 0)
      assert.equal(advancePsdMouthStage(mouth, 0.8, 0), 2)
    }
  }
})

test('Yukari PSD closes on speech end or envelope exhaustion', () => {
  const sample = createPsdAnimation(0, () => 0.5, () => true, 'yukari')
  const full = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: [],
    lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: [166, 166] } }, 1, 0)
  assert.equal(sample(full, 0).key, 'neutral:2:false')
  const ended = acceptFrame(full, { generation: 1, sequence: 2, reactions: [], lipSync: null }, 1, 20)
  assert.equal(sample(ended, 20).key, 'neutral:0:false')

  const short = createPsdAnimation(0, () => 0.5, () => true, 'yukari')
  const single = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: [],
    lipSync: { utteranceId: 'B', positionMs: 0, amplitudes: [166] } }, 1, 0)
  assert.equal(short(single, 0).key, 'neutral:2:false')
  assert.equal(short(single, 20).key, 'neutral:0:false')

  const continued = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: [],
    lipSync: { utteranceId: 'C', positionMs: 0, amplitudes: [166, 166, 0] } }, 1, 0)
  const omitted = acceptFrame(continued, { generation: 1, sequence: 2, reactions: [] }, 1, 20)
  const carry = createPsdAnimation(0, () => 0.5, () => true, 'yukari')
  assert.equal(carry(continued, 0).key, 'neutral:2:false')
  assert.equal(carry(omitted, 20).key, 'neutral:2:false')
})

test('Yukari PSD damps repeated stage changes', () => {
  const amplitudes = [86, 166, 100, 100, 140, 141, 140, 141, 0]
  const render = (character?: 'yukari') => {
    const sample = createPsdAnimation(0, () => 0.5, () => true, character)
    const speech = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: ['happy'],
      lipSync: { utteranceId: 'A', positionMs: 0, amplitudes } }, 1, 0)
    const frames = amplitudes.map((_, index) => sample(speech, index * 20))
    return { frames, blink: sample(speech, 4000) }
  }
  const yukari = render('yukari')
  const fallback = render()
  assert.deepEqual(yukari.frames.map(({ key }) => Number(key.split(':')[1])), [1, 2, 2, 1, 1, 2, 2, 2, 0])
  for (let index = 0; index < yukari.frames.length; index++) {
    const actual = yukari.frames[index].key.split(':')
    const expected = fallback.frames[index].key.split(':')
    assert.equal(actual[0], expected[0])
    assert.equal(actual[2], expected[2])
    assert.deepEqual(yukari.frames[index].motion, fallback.frames[index].motion)
  }
  const actualBlink = yukari.blink.key.split(':')
  const expectedBlink = fallback.blink.key.split(':')
  assert.equal(actualBlink[0], expectedBlink[0])
  assert.equal(actualBlink[2], expectedBlink[2])
  assert.deepEqual(yukari.blink.motion, fallback.blink.motion)
})

test('Other PSD characters keep the default mouth timing', () => {
  const amplitudes = [86, 166, 100, 100, 140, 141, 140, 141, 0]
  for (const character of ['tsumugi', 'zundamon', 'metan', undefined] as const) {
    const sample = createPsdAnimation(0, () => 0.5, () => true, character)
    const speech = acceptFrame({ sequence: 0 }, { generation: 1, sequence: 1, reactions: [],
      lipSync: { utteranceId: 'A', positionMs: 0, amplitudes } }, 1, 0)
    assert.deepEqual(amplitudes.map((_, index) => Number(sample(speech, index * 20).key.split(':')[1])),
      [1, 2, 1, 1, 1, 2, 1, 2, 0])
    const tracker = createPsdMouthStageTracker(character === 'yukari')
    assert.deepEqual([0.8, 0.12, 0.08, 0.08, 0.08, 0.3, 0].map(value =>
      advancePsdMouthStage(tracker, value, 30)), [2, 1, 1, 1, 0, 1, 0])
  }
})

const portraitCases = [
  {
    detect: detectNo7, brow: '眉', eye: '目', mouth: '口',
    blink: '*瞬き5', half: '*口パク3', open: '*口パク1', body: '体/頭と胴体',
    poses: [
      ['neutral', '*通常', ['*瞬き1'], '*口パク5'],
      ['happy', '*通常', ['*ニコッ'], '*にこっ'],
      ['thinking', '*おや？', ['*上見てる'], '*ふむ'],
      ['laugh', '*上げ眉', ['*＞＜'], '*にぱっ'],
      ['surprised', '*上げ眉', ['*丸目'], '*ポカン'],
      ['sad', '*困り', ['*涙目'], '*─'],
      ['worried', '*困り', ['*しょんぼり'], '*ふにゃ'],
      ['angry', '*怒り', ['*おこ'], '*ぷんぷん'],
      ['shy', '*困り', ['*あっち見1'], '*にんまり'],
    ],
  },
  {
    detect: detectZunko, brow: '!眉', eye: '!目', mouth: '!口',
    blink: '*閉じ目', half: '*お', open: '*あはー', body: '!体',
    poses: [
      ['neutral', '*普通眉', ['*基本'], '*ほほえみ'],
      ['happy', '*上がり眉', ['*にっこり'], '*ほほえみ'],
      ['thinking', '*普通眉', ['*上むき'], '*んむ'],
      ['laugh', '*上がり眉', ['*><'], '*あは'],
      ['surprised', '*上がり眉', ['*〇〇'], '*おおー'],
      ['sad', '*困り眉', ['*目そらし'], '*ん'],
      ['worried', '*困り眉', ['*目そらし'], '*えあー'],
      ['angry', '*怒り眉', ['*ジト目'], '*んむ'],
      ['shy', '*困り眉', ['*目そらし'], '*ほほえみ'],
    ],
  },
  {
    detect: detectMochiko, brow: '顔/眉毛', eye: '顔/目', mouth: '顔/口',
    blink: '*閉じ', half: '*ほ', open: '*笑顔　わはー', body: '服装/ノーマル/*b5_武器_ポーズ',
    poses: [
      ['neutral', '*喜', ['*喜楽'], '*ニコ'],
      ['happy', '*楽', ['*スマイル'], '*にんまり'],
      ['thinking', '*喜', ['*あっち'], '*むむむ'],
      ['laugh', '*楽', ['*＞＜'], '*笑顔　わはー'],
      ['surprised', '*ツッコミ', ['*びっくり'], '*びっくり'],
      ['sad', '*哀', ['*◯◯涙'], '*ぼー'],
      ['worried', '*哀', ['*ぐるぐる'], '*あわわ'],
      ['angry', '*怒', ['*喜楽'], '*ぐぬぬ'],
      ['shy', '*哀', ['*あっち'], '*ニコ'],
    ],
  },
  {
    detect: detectHau, brow: '!眉', eye: '!目', mouth: '!口',
    blink: '*閉じ', half: '*お', open: '*わあー', body: '*標準防護具/!基本',
    poses: [
      ['neutral', '*普通', ['*目セット/*基本白目', '*目セット/!黒目/*基本2'], '*ほほえみ'],
      ['happy', '*普通', ['*にっこり'], '*えへ'],
      ['thinking', '*普通', ['*目セット/*基本白目', '*目セット/!黒目/*目そらし1'], '*ん'],
      ['laugh', '*普通', ['*><'], '*わあー'],
      ['surprised', '*普通', ['*目セット/*見開き白目', '*目セット/!黒目/*カメラ目線1'], '*おわー'],
      ['sad', '*こまり', ['*目セット/*基本白目', '*目セット/!黒目/*目そらし2'], '*む'],
      ['worried', '*こまり', ['*目セット/*基本白目', '*目セット/!黒目/*ぐるぐる'], '*うへえー'],
      ['angry', '*おこ', ['*目セット/*基本白目', '*目セット/!黒目/*カメラ目線1'], '*むくー'],
      ['shy', '*こまり', ['*なごみ'], '*えへ'],
    ],
  },
] as const

for (const spec of portraitCases) {
  test(spec.detect.name + ' selects exact face layers in all 54 frames', () => {
    const { detect, brow, eye, mouth, blink, half, open, body, poses } = spec
    // Build a tiny PSD with the original hierarchy and default visibility.
    const children: Layer[] = []
    const add = (path: string, visible = false) => {
      let siblings = children
      const names = path.split('/')
      for (const name of names.slice(0, -1)) {
        let parent = siblings.find(l => l.name === name)
        if (!parent) {
          parent = { name, children: [], hidden: name === '表情' || name === '*いつもの服' }
          siblings.push(parent)
        }
        siblings = parent.children!
      }
      const name = names.at(-1)!
      if (!siblings.some(l => l.name === name)) siblings.push(raster(name, !visible))
    }
    add(body, true)
    if (detect === detectNo7) add('口/*口パク1', true)
    if (detect === detectZunko) {
      for (const path of ['!右腕/*基本', '!左腕/*基本', '!ほっぺ/*ほっぺ基本']) add(path, true)
      for (const path of ['!ほっぺ/*赤面', '涙', '汗', '!目/*(ず・　・だ):flipx']) add(path)
    }
    if (detect === detectMochiko) {
      for (const path of ['尻尾/*2', '武器/*カグツチ', '顔/表情/*邪悪']) add(path, true)
      add('顔/表情/*赤面')
      add('顔/表情/*涙')
    }
    if (detect === detectHau) {
      for (const path of ['*標準防護具/!右腕/*清潔', '*標準防護具/!左腕/*清潔',
        '*いつもの服/*基本', 'マスクとアイシールド', '!口/*えへ', '!眉/*おこ']) add(path, true)
    }
    for (const [expression, b, eyes, m] of poses) {
      add(brow + '/' + b, expression === 'neutral' && detect !== detectHau)
      for (const name of eyes) add(eye + '/' + name, expression === 'neutral')
      add(mouth + '/' + m, expression === 'neutral' && detect !== detectNo7 && detect !== detectHau)
    }
    add(eye + '/' + blink)
    add(mouth + '/' + half)
    add(mouth + '/' + open)
    if (detect === detectMochiko) {
      add('服装/私服/上着', true)
      children.find(l => l.name === '服装')!.children![1].hidden = true
    }
    const { layers, manifest, path } = fixture(children)
    if (detect === detectHau || detect === detectMochiko) {
      const choices = extractPsdOutfits(manifest)
      const hau = detect === detectHau
      assert.deepEqual(choices.map(c => c.label), hau ? ['標準防護具', 'いつもの服'] : ['ノーマル', '私服'])
      assert.equal(choices[0].groupId === null, hau)
      const changed = decodePsd(writePsd({ width: 2, height: 2, children }), choices[1].id)
      for (const [key, ids] of changed.frames) {
        const outside = (p: string) => !/^(服装|\*標準防護具|\*いつもの服)\//.test(p)
        assert.deepEqual(ids.map(path).filter(outside), layers(key).filter(outside))
        assert.deepEqual(ids.map(path).filter(p => !outside(p)), [hau ? '*いつもの服/*基本' : '服装/私服/上着'])
      }
    }
    for (const other of portraitCases) assert.equal(other.detect(manifest), other.detect === detect)
    for (const [expression, b, eyes, m] of poses) {
      for (const [stage, name] of [m, half, open].entries()) {
        for (const blinking of [true, false]) {
          const key = expression + ':' + stage + ':' + blinking
          const visible = layers(key)
          const parts = (parent: string) => visible.filter(p => p.startsWith(parent + '/')).sort()
          const keep = expression === 'happy' || expression === 'laugh' || eyes[0] === '*なごみ'
          assert.deepEqual(parts(eye), (blinking && !keep ? [blink] : eyes).map(n => eye + '/' + n).sort(), key)
          assert.deepEqual(parts(brow), [brow + '/' + b], key)
          assert.deepEqual(parts(mouth), [mouth + '/' + name], key)
          assert.ok(visible.includes(body))
          if (detect === detectZunko) {
            assert.deepEqual(parts('!ほっぺ'), [expression === 'shy' ? '!ほっぺ/*赤面' : '!ほっぺ/*ほっぺ基本'])
            assert.equal(visible.includes('涙'), expression === 'sad')
            assert.equal(visible.includes('汗'), expression === 'worried')
          }
          if (detect === detectMochiko) {
            assert.ok(visible.includes('尻尾/*2') && visible.includes('武器/*カグツチ'))
            assert.deepEqual(parts('顔/表情'), expression === 'sad' ? ['顔/表情/*涙'] : expression === 'shy' ? ['顔/表情/*赤面'] : [])
          }
          if (detect === detectHau) {
            assert.equal(visible.includes('マスクとアイシールド'), false)
            assert.deepEqual(parts('*いつもの服'), [])
            assert.equal(parts('*標準防護具').length, 3)
          }
        }
      }
    }
    const required = mouth + '/' + poses[0][3]
    const broken = structuredClone(manifest)
    broken.layers.find(l => path(l.id) === required)!.parentId = undefined
    assert.equal(detect(broken), false)
    const optional = eye + '/' + poses[1][2][0]
    manifest.layers = manifest.layers.filter(l => path(l.id) !== optional)
    assert.equal(detect(manifest), true)
    const rig = inferPsdRig(manifest)
    const selected = rig.selections.happy.map(l => manifest.layers.find(item => item.id === l)!.path.join('/'))
    assert.deepEqual(selected.filter(p => p.startsWith(eye + '/')).sort(), poses[0][2].map(n => eye + '/' + n).sort())
  })
}

test('PSD reads the latest base without restarting blink or speech clocks', () => {
  let enabled = true
  let base: 'worried' | 'shy' = 'worried'
  const sample = createPsdAnimation(0, () => 0, () => enabled, 'yukari', () => base)
  const state = acceptFrame({ sequence: 0 }, { sequence: 1, generation: 1, reactions: ['laugh'],
    lipSync: { utteranceId: 'a', positionMs: 0, amplitudes: Array(100).fill(255) } }, 1, 1900)
  assert.equal(sample(state, 1900).key, 'worried:2:false')
  base = 'shy'
  assert.equal(sample(state, 2800).key, 'laugh:2:false')
  assert.equal(sample(state, 3000).key, 'shy:2:true')
  enabled = false
  const nod = acceptFrame(state, { sequence: 2, generation: 1, reactions: ['happy'] }, 1, 3001, false)
  assert.equal(sample(nod, 3010).key, 'neutral:2:true')
  enabled = true
  assert.equal(sample(nod, 3020).key, 'shy:2:true')
})

test('an outfit clipped without a base is undrawable in both PSD manifests', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '服', children: [{ ...raster('*A'), clipping: true }, raster('*B')] }
  ] })
  const decoded = decodePsd(bytes)
  for (const manifest of [readPsdManifest(bytes), decoded.manifest]) {
    const orphan = manifest.layers.find(l => l.name === '*A')!
    assert.deepEqual([orphan.bounds.width, orphan.bounds.height], [0, 0])
    assert.equal(decoded.images.has(orphan.id), false)
    assert.deepEqual(extractPsdOutfits(manifest), [])
  }
})

test('descendants of an outfit group clipped without a base are undrawable', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '服', children: [
      { name: '*A', clipping: true, hidden: true, children: [
        { name: 'inner', children: [raster('orphan')] }
      ] },
      { name: '*B', children: [raster('cloth')] }
    ] }
  ] })
  const original = decodePsd(bytes)
  const changed = decodePsd(bytes, '["服","*A"]')
  for (const manifest of [readPsdManifest(bytes), changed.manifest]) {
    const orphan = manifest.layers.find(l => l.name === 'orphan')!
    assert.deepEqual([orphan.bounds.width, orphan.bounds.height], [0, 0])
    assert.equal(changed.images.has(orphan.id), false)
    assert.deepEqual(extractPsdOutfits(manifest), [])
  }
  assert.deepEqual(changed.frames, original.frames)
  for (const ids of changed.frames.values()) {
    assert.deepEqual(ids.map(id => changed.manifest.layers[id - 1].path), [['服', '*B', 'cloth']])
  }
})

test('a clipped group cannot supply drawable outfit descendants', () => {
  for (const withCloth of [false, true]) {
    const bytes = writePsd({ width: 2, height: 2, children: [
      { name: '服', children: [raster('*A'), {
        name: '*B', hidden: true, children: [
          raster('base', true), { name: 'clip', clipping: true, children: [raster('shine')] },
          ...(withCloth ? [raster('cloth')] : [])
        ]
      }] }
    ] })
    const original = decodePsd(bytes)
    const changed = decodePsd(bytes, '["服","*B"]')
    for (const manifest of [readPsdManifest(bytes), changed.manifest]) {
      const clip = manifest.layers.find(l => l.name === 'clip')!
      assert.equal(clip.clippingBase, manifest.layers.find(l => l.name === 'base')!.id)
      assert.equal(manifest.layers.find(l => l.name === 'shine')!.bounds.width, 1)
      assert.deepEqual(extractPsdOutfits(manifest).map(c => c.label), withCloth ? ['A', 'B'] : [])
    }
    assert.equal(changed.frames.size, 54)
    if (!withCloth) assert.deepEqual(changed.frames, original.frames)
    for (const [key, ids] of changed.frames) {
      assert.deepEqual(ids.map(id => changed.manifest.layers[id - 1].name), [withCloth ? 'cloth' : '*A'], key)
    }
  }
})

test('a forced radio sibling makes an outfit group ambiguous', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '服', children: [raster('*A', true), raster('*B', true), raster('!*C')] }
  ] })
  const original = decodePsd(bytes)
  const changed = decodePsd(bytes, '["服","*B"]')
  for (const manifest of [readPsdManifest(bytes), changed.manifest]) {
    assert.deepEqual(extractPsdOutfits(manifest), [])
  }
  assert.equal(changed.frames.size, 54)
  assert.deepEqual(changed.frames, original.frames)
  for (const [key, ids] of changed.frames) {
    assert.deepEqual(ids.map(id => changed.manifest.layers[id - 1].name), ['!*C'], key)
  }
})

test('an outfit override removes visible flipped siblings from all 54 frames', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '服', children: [
      raster('*A', true), raster('*B', true), raster('*A:flipx'), raster('!belt:flipx')
    ] }
  ] })
  const choices = extractPsdOutfits(readPsdManifest(bytes))
  assert.deepEqual(choices.map(c => c.label), ['A', 'B'])
  const original = decodePsd(bytes)
  const changed = decodePsd(bytes, choices[1].id)
  assert.equal(changed.frames.size, 54)
  for (const [key, ids] of changed.frames) {
    assert.deepEqual(original.frames.get(key)?.map(id => original.manifest.layers[id - 1].name),
      ['*A:flipx', '!belt:flipx'], key)
    assert.deepEqual(ids.map(id => changed.manifest.layers[id - 1].name), ['*B', '!belt:flipx'], key)
  }
})

test('an outfit override removes a flipped radio sibling with a different name', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '服', children: [
      raster('*A', true), raster('*B', true), raster('*C:flipx'), raster('尻尾:flipx')
    ] }
  ] })
  const choices = extractPsdOutfits(readPsdManifest(bytes))
  assert.deepEqual(choices.map(c => c.label), ['A', 'B'])
  const original = decodePsd(bytes)
  const changed = decodePsd(bytes, choices[1].id)
  assert.equal(changed.frames.size, 54)
  const names = (ids: number[]) => ids.map(id => changed.manifest.layers[id - 1].name)
  for (const [key, ids] of changed.frames) {
    assert.deepEqual(names(original.frames.get(key)!), ['*C:flipx', '尻尾:flipx'], key)
    assert.deepEqual(names(ids), ['*B', '尻尾:flipx'], key)
  }
})

test('Hau outfit override removes the visible flipped armor in all 54 frames', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '*標準防護具', children: [raster('!基本')] },
    { name: '*いつもの服', hidden: true, children: [raster('casual')] },
    { name: '*標準防護具:flipx', children: [raster('armor')] },
    group('!眉', '普通'), group('!口', 'ほほえみ', 'お', 'わあー'),
    { name: '!目', children: [
      { name: '*目セット', children: [raster('*基本白目'), group('!黒目', '基本2')] },
      raster('*閉じ', true)
    ] }
  ] })
  const original = decodePsd(bytes)
  assert.ok(detectHau(original.manifest))
  const choices = extractPsdOutfits(readPsdManifest(bytes))
  assert.deepEqual(choices.map(c => c.label), ['標準防護具', 'いつもの服'])
  const changed = decodePsd(bytes, choices[1].id)
  assert.equal(changed.frames.size, 54)
  const paths = (ids: number[]) => ids.map(id => original.manifest.layers[id - 1].path)
  for (const [key, ids] of changed.frames) {
    const before = paths(original.frames.get(key)!)
    assert.ok(before.some(path => path.join('/') === '*標準防護具:flipx/armor'), key)
    assert.deepEqual(paths(ids), [['*いつもの服', 'casual'],
      ...before.filter(path => path[0] !== '*標準防護具:flipx')], key)
  }
})

test('outfit overrides preserve flipped layers unrelated to radio and group choices', () => {
  for (const radio of [true, false]) {
    const a = radio ? '*A' : 'A'
    const b = radio ? '*B' : 'B'
    const bytes = writePsd({ width: 2, height: 2, children: [{ name: '服', children: [
      { name: a, hidden: radio, children: [raster('old')] },
      { name: b, hidden: true, children: [raster('new')] },
      raster(a + ':flipx'), raster('尻尾:flipx'),
    ] }] })
    const choices = extractPsdOutfits(readPsdManifest(bytes))
    assert.deepEqual(choices.map(c => c.label), ['A', 'B'])
    const original = decodePsd(bytes)
    const changed = decodePsd(bytes, choices[1].id)
    assert.equal(changed.frames.size, 54)
    const names = (ids: number[]) => ids.map(id => changed.manifest.layers[id - 1].name)
    for (const [key, ids] of changed.frames) {
      assert.deepEqual(names(original.frames.get(key)!),
        radio ? [a + ':flipx', '尻尾:flipx'] : ['old', a + ':flipx', '尻尾:flipx'], key)
      assert.deepEqual(names(ids), ['new', '尻尾:flipx'], key)
    }
  }
})

test('a radio heading or ancestor excludes outfits and overrides', () => {
  const headingBytes = writePsd({ width: 2, height: 2, children: [group('*服', 'A', 'B')] })
  assert.deepEqual(extractPsdOutfits(readPsdManifest(headingBytes)), [])
  assert.deepEqual(decodePsd(headingBytes, '["*服","*B"]').frames, decodePsd(headingBytes).frames)

  const standing = { name: '*立ち', children: [group('服', 'A', 'B')] }
  const seated = { name: '*座り', children: [raster('body')] }
  for (const nested of [false, true]) {
    const poses = [standing, seated]
    const children = nested ? [{ name: 'ポーズ', children: poses }] : poses
    const prefix = nested ? ['ポーズ'] : []
    const bytes = writePsd({ width: 2, height: 2, children })
    const original = decodePsd(bytes)
    for (const ids of original.frames.values()) {
      assert.deepEqual(ids.map(id => original.manifest.layers[id - 1].path), [[...prefix, '*座り', 'body']])
    }
    assert.deepEqual(extractPsdOutfits(readPsdManifest(bytes)), [])
    const outfit = JSON.stringify([...prefix, '*立ち', '服', '*B'])
    assert.deepEqual(decodePsd(bytes, outfit).frames, original.frames)

    poses.reverse()
    const standingBytes = writePsd({ width: 2, height: 2, children })
    assert.deepEqual(extractPsdOutfits(readPsdManifest(standingBytes)), [])
    const changed = decodePsd(standingBytes, outfit)
    assert.deepEqual(changed.frames, decodePsd(standingBytes).frames)
    assert.equal(changed.frames.size, 54)
    for (const ids of changed.frames.values()) {
      assert.deepEqual(ids.map(id => changed.manifest.layers[id - 1].path), [[...prefix, '*立ち', '服', '*A']])
    }
  }
})

test('mouth priority blocks outfit choices and overrides under a losing radio pose', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '*座り', children: [{ name: '口', children: [raster('閉')] }] },
    { name: '*立ち', children: [group('服', 'A', 'B')] }
  ] })
  const original = decodePsd(bytes)
  assert.equal(original.frames.size, 54)
  for (const [key, ids] of original.frames) {
    assert.deepEqual(ids.map(id => original.manifest.layers[id - 1].path), [['*座り', '口', '閉']], key)
  }
  assert.deepEqual(extractPsdOutfits(readPsdManifest(bytes)), [])
  assert.deepEqual(decodePsd(bytes, '["*立ち","服","*B"]').frames, original.frames)
})

test('outfits under a radio pose stay unchanged across mouth frames', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '*座り', children: [raster('口閉'), group('服', 'A', 'B')] },
    { name: '*立ち', children: [raster('口開', true)] }
  ] })
  assert.deepEqual(extractPsdOutfits(readPsdManifest(bytes)), [])
  const original = decodePsd(bytes)
  const changed = decodePsd(bytes, '["*座り","服","*B"]')
  assert.equal(changed.frames.size, 54)
  assert.deepEqual(changed.frames, original.frames)
  const paths = (ids: number[]) => ids.map(id => original.manifest.layers[id - 1].path)
  for (const [key, ids] of changed.frames) {
    const closed = key.split(':')[1] === '0'
    const standing = [['*立ち', '口開']]
    assert.deepEqual(paths(ids),
      closed ? [['*座り', '口閉'], ['*座り', '服', '*A']] : standing, key)
  }
})

test('an outfit outside the canvas is omitted and selection keeps the original frames', () => {
  const bytes = writePsd({ width: 2, height: 2, children: [
    { name: '服', children: [raster('*A'), { ...raster('*B', true), left: 4 }] }
  ] })
  const original = decodePsd(bytes)
  const changed = decodePsd(bytes, '["服","*B"]')
  assert.deepEqual(changed.frames, original.frames)
  assert.deepEqual(changed.images, original.images)
  for (const manifest of [readPsdManifest(bytes), changed.manifest]) {
    assert.deepEqual(manifest.layers.find(l => l.name === '*B')?.bounds,
      { left: 4, top: 0, width: 1, height: 1 })
    assert.deepEqual(extractPsdOutfits(manifest), [])
  }
})

test('outfit paths, sibling isolation, nested radios, hidden variants, forced parts and clips', () => {
  const children = [
    raster('body'),
    { name: 'Ａ/B', children: [group('!ＯｕｔｆｉｔＳ', 'same', 'blue')] },
    { name: '衣装', children: [
      { name: '*same', children: [raster('shirt')] },
      { name: '*blue', hidden: true, children: [
        raster('cloth'), { ...raster('highlight'), clipping: true },
        raster('hidden', true), { ...raster('orphan'), clipping: true },
        raster('!pin', true), raster('!pin:flipx', true),
        { name: 'folds', children: [raster('*a'), raster('*b'), raster('*c', true)] },
        { name: 'draft', hidden: true, children: [raster('!secret', true)] },
      ] },
      raster('*blue:flipx', true), raster('!belt'),
    ] }
  ]
  const bytes = writePsd({ width: 2, height: 2, children })
  const meta = readPsdManifest(bytes)
  const original = decodePsd(bytes)
  assert.deepEqual(meta, original.manifest)
  const choices = extractPsdOutfits(meta)
  assert.deepEqual(choices.map(c => JSON.parse(c.id)), [
    ['Ａ/B', '!ＯｕｔｆｉｔＳ', '*same'], ['Ａ/B', '!ＯｕｔｆｉｔＳ', '*blue'], ['衣装', '*same'], ['衣装', '*blue']
  ])
  assert.deepEqual(decodePsd(bytes, choices[3].id.toUpperCase()).frames, original.frames)
  const changed = decodePsd(bytes, choices[3].id)
  for (const ids of changed.frames.values()) {
    assert.deepEqual(ids.map(id => meta.layers[id - 1].name), ['body', '*same', 'cloth', 'highlight', '!pin', '*b', '!belt'])
  }
})

test('ambiguous, empty, facial, flipped and cross-clipped choices keep the original frames', () => {
  const pair = group('服', 'A', 'B')
  for (const invalid of [
    group('服', 'A', 'A'), group('服', 'A', 'B\t'), group('服', 'A', 'あ'.repeat(90)),
    group('服', 'A', '目'), group('服:flipx', 'A', 'B'), group('衣装一覧', 'A', 'B'),
    { name: '頭_上向き', children: [pair] }, { name: 'draft', hidden: true, children: [pair] },
    { name: '服', children: [raster('*A'), { name: '*B', hidden: true, children: [raster('empty', true)] }] },
    { name: '服', children: [raster('*A'), { ...raster('*B', true), clipping: true }] },
    { name: '服', children: [group('A', 'a'), group('B', 'b')] },
    { name: '服', children: [group('A', 'a'), { ...group('B', 'b'), hidden: true }, raster('extra')] },
    { name: '服', children: [group('*A', 'a'), { ...group('*B', '口'), hidden: true }] },
  ]) {
    const bytes = writePsd({ width: 2, height: 2, children: [raster('body'), invalid] })
    assert.deepEqual(extractPsdOutfits(readPsdManifest(bytes)), [], invalid.name)
    assert.deepEqual(decodePsd(bytes, '["服","*B"]').frames, decodePsd(bytes).frames)
  }
  const roots = [group('*標準防護具', 'a'), group('*いつもの服', 'b')]
  assert.deepEqual(extractPsdOutfits(fixture(roots).manifest), [])
})

test('manifest and decode share PSD limits', () => {
  const valid = writePsd({ width: 2, height: 2, children: [raster('body')] })
  for (const read of [readPsdManifest, decodePsd]) {
    for (const [offset, value] of [[4, 2], [22, 16], [24, 4], [18, 1]]) {
      const bytes = valid.slice(0)
      new DataView(bytes).setUint16(offset, value)
      assert.throws(() => read(bytes))
    }
    assert.throws(() => read(valid.slice(0, 25)))
    assert.throws(() => read(new ArrayBuffer(64 * 1024 * 1024 + 1)))
  }
})

test('nested outfits stay inside the outer choice and rig-owned slots cannot be replaced', () => {
  const children = [{ name: '衣装', children: [
    { name: '*summer', children: [group('服', 'white', 'blue')] },
    { name: '*winter', hidden: true, children: [raster('coat')] }
  ] }]
  const bytes = writePsd({ width: 2, height: 2, children })
  const { manifest, frames } = decodePsd(bytes)
  const choices = extractPsdOutfits(manifest)
  assert.deepEqual(choices.map(c => c.label), ['summer', 'winter'])
  const rig = inferPsdRig(manifest)
  const original = structuredClone(frames)
  const images = new Map(manifest.layers.map(l => [l.id, true]))
  rig.eyes.group = choices[0].layerId
  applyPsdOutfitOverride(manifest, rig, frames, choices[1].id, images)
  assert.deepEqual(frames, original)
  rig.eyes.group = null
  const coat = manifest.layers.find(l => l.name === 'coat')!.id
  rig.selections.happy.push(coat)
  applyPsdOutfitOverride(manifest, rig, frames, choices[1].id, images)
  assert.deepEqual(frames, original)
  rig.selections.happy.pop()
  images.delete(coat)
  applyPsdOutfitOverride(manifest, rig, frames, choices[1].id, images)
  assert.deepEqual(frames, original)
})

test('outfit IDs use the byte length of the exact JSON path', () => {
  const size = new TextEncoder().encode(JSON.stringify(['服', '*'])).length
  const name = '花'.repeat(80) + 'a'.repeat(256 - size - 240)
  const bytes = writePsd({ width: 2, height: 2, children: [group('服', 'one', name, name + 'a')] })
  assert.deepEqual(extractPsdOutfits(readPsdManifest(bytes)).map(c => c.label), ['one', name])
})

test('disposing PSD aborts the fetch, terminates the worker and closes late bitmaps', async t => {
  const previous = new Map(['Worker', 'fetch', 'cancelAnimationFrame'].map(key =>
    [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  t.after(() => {
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor)
      else Reflect.deleteProperty(globalThis, key)
    }
  })
  const bytes = new ArrayBuffer(32)
  const events: string[] = []
  let signal: AbortSignal
  let worker: Worker
  Object.assign(globalThis, {
    cancelAnimationFrame() {},
    fetch: async (_url: string, init: RequestInit) => {
      signal = init.signal!
      return { ok: true, arrayBuffer: async () => bytes }
    },
    Worker: class {
      postMessage(request: unknown, transfer: unknown[]) {
        worker = this as unknown as Worker
        assert.deepEqual(request, { bytes, psdOutfit: 'B' })
        assert.equal(transfer[0], bytes)
        events.push('start')
      }
      terminate() { events.push('terminate') }
    }
  })
  const model = { id: 'test', name: 'test', psd: 'test.psd', files: { 'test.psd': '' }, model3: '', moc: '', textures: [] }
  const dispose = mountPsdModel({} as HTMLCanvasElement, model, () => ({ sequence: 0 }),
    e => events.push(e), () => {}, () => true, 'metan', () => 'sad', 'B')
  await new Promise(resolve => setTimeout(resolve, 0))
  dispose()
  assert.equal(signal!.aborted, true)
  worker!.onmessage!(new MessageEvent('message', { data: {
    images: new Map([[1, { close: () => events.push('close') }]])
  } }))
  assert.deepEqual(events, ['start', 'terminate', 'close'])
})
