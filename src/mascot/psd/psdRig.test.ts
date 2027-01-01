import assert from 'node:assert/strict'
import test from 'node:test'
import { writePsd, type Layer } from 'ag-psd'
import { acceptFrame } from '../live2d/paramMapping.ts'
import { decodePsd } from './decode.ts'
import { inferPsdRig, advancePsdMouthStage, createPsdMouthStageTracker } from './rig.ts'
import { detectNo7, detectZunko, detectMochiko, detectHau, detectSakamotoTsumugi, detectSakamotoZundamonV3 } from './rigPresets.ts'
import { computePsdMotion, createPsdAnimation } from './runtime.ts'

const raster = (name: string, hidden = false): Layer => ({
  name, hidden, imageData: { width: 1, height: 1, data: new Uint8ClampedArray([100, 80, 60, 255]) }
})
const group = (name: string, ...names: string[]): Layer => ({
  name, children: names.map((part, i) => raster('*' + part, i > 0))
})
function fixture(children: Layer[]) {
  const bytes = writePsd({ width: 2, height: 2, children })
  const { manifest, frames } = decodePsd(bytes)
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
    const { layers, manifest, path } = fixture(children)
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
