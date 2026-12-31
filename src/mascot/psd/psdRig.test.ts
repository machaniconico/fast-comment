import assert from 'node:assert/strict'
import test from 'node:test'
import { writePsd, type Layer } from 'ag-psd'
import { acceptFrame } from '../live2d/paramMapping.ts'
import { decodePsd } from './decode.ts'
import { inferPsdRig, advancePsdMouthStage, createPsdMouthStageTracker } from './rig.ts'
import { detectSakamotoTsumugi, detectSakamotoZundamonV3 } from './rigPresets.ts'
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
