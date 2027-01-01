import assert from 'node:assert/strict'
import test from 'node:test'
import { writePsd, type Layer } from 'ag-psd'
import { decodePsd, readPsdManifest } from './decode.ts'
import { extractPsdOutfits, inferPsdRig } from './rig.ts'
import { detectSakamotoTsumugi, detectSakamotoYukariV12, detectSakamotoZundamonV3 } from './rigPresets.ts'

const face = '!表情'
const eyeBrow = `${face}/!目＋眉`
const split = `${eyeBrow}/*目＋眉`
const brow = `${split}/!眉`
const eyes = `${split}/!目`
const basicEyes = `${eyes}/*基本目セット`
const mouth = `${face}/!口`
const cheek = `${face}/!ほっぺ`

function pixel(name: string, hidden = false, tint = 100): Layer {
  return {
    name, hidden,
    imageData: { width: 1, height: 1, data: new Uint8ClampedArray([tint, 80, 60, 255]) }
  }
}

function group(name: string, children: Layer[], hidden = false): Layer {
  return { name, children, hidden }
}

function choices(name: string, ...parts: string[]): Layer {
  return group(name, parts.map((part, index) => pixel(`*${part}`, index !== 0)))
}

function encode({
  width = 1082, height = 1818,
  omitted = [] as string[], hidden = [] as string[], children = yukariLayers()
} = {}) {
  function edit(layers: Layer[], parent = ''): Layer[] {
    return layers.flatMap(layer => {
      const path = parent ? `${parent}/${layer.name}` : layer.name!
      if (omitted.includes(path)) return []
      const result = { ...layer, hidden: hidden.includes(path) || layer.hidden }
      return [layer.children ? { ...result, children: edit(layer.children, path) } : result]
    })
  }

  return writePsd({ width, height, children: edit(children) })
}

function fixture(options?: Parameters<typeof encode>[0]) {
  return decodeFixture(encode(options))
}

function decodeFixture(bytes: ReturnType<typeof encode>) {
  const { manifest, frames } = decodePsd(bytes)
  const path = (id: number) => manifest.layers[id - 1].path.join('/')
  function frame(expression: string, stage = 0, blink = false) {
    const key = `${expression}:${stage}:${blink}`
    const ids = frames.get(key)
    assert.ok(ids, `missing frame ${key}`)
    return ids
  }
  const paths = (expression: string, stage = 0, blink = false) => frame(expression, stage, blink).map(path)
  return { manifest, path, frame, paths }
}

function yukariLayers(): Layer[] {
  return [
    group('!体', [pixel('体'), pixel('ニーハイ'), pixel('汗on体', true), pixel('インナー下')]),
    group('!服', [
      group('*全部セット', [pixel('上着'), pixel('スカート')]),
      group('*別衣装', [pixel('別衣装の上着')], true),
    ]),
    group(face, [
      group('!目＋眉', [
        group('*目＋眉', [
          choices('!眉', '普通眉', '上がり眉', '下がり眉', '困り眉'),
          group('!目', [
            choices('*基本目セット', '基本目', '困り目'),
            pixel('*にっこり目', true), pixel('*上向き目', true),
            pixel('*○○', true), pixel('*閉じ目', true),
          ]),
        ]),
        group('*＞＜＋上がり眉', [
          pixel('輪郭'), pixel('!線', true),
          pixel('*通常'), pixel('*別差分', true),
        ], true),
        pixel('*怒り目＋上がり眉', true), pixel('*なごみ目＋困り眉', true),
        choices('!エフェクト', 'エフェクトなし', '別エフェクト'),
        pixel('涙', true),
      ]),
      group('!口', [
        pixel('*にっこり'), pixel('*にっこり', true, 200), pixel('*にっこり(ω)', true),
        ...['にっこり（ω）', 'んむ', '笑い（口開け大）', 'おー', 'ん', 'あわわ', 'んむむ', '笑い（口開け小）'].map(
          name => pixel(`*${name}`, true)
        ),
      ]),
      choices('!ほっぺ', 'ほっぺ基本', 'ほっぺ少し赤', 'ほっぺ赤'),
      pixel('かげり'), pixel('汗'), pixel('よだれ'),
    ]),
    group('!もみあげ', [pixel('もみあげ'), pixel('髪アクセサリー')]),
    group('記号', [pixel('？'), pixel('びっくり', true), pixel('怒り', true)]),
    group('別の親', [pixel('*基本目', true), pixel('*にっこり', true), pixel('涙', true)], true),
  ]
}

const outfit = [
  '!体/体', '!体/ニーハイ', '!体/インナー下', '!服/*全部セット/上着',
  '!服/*全部セット/スカート', '!もみあげ/もみあげ', '!もみあげ/髪アクセサリー',
]
const underneath = (paths: string[], parent: string) => paths.filter(path => path.startsWith(`${parent}/`))
const clothing = (paths: string[]) => paths.filter(path => /^!(体|服|もみあげ)\//.test(path))

test('detects_sakamoto_yukari_v12_by_scoped_signature', async () => {
  for (const [filename, hidden] of [
    ['結月ゆかり.psd', []], ['renamed.psd', []],
    ['結月ゆかり.psd', [`${eyeBrow}/涙`, '記号/？']],
  ] as const) {
    const file = new File([encode({ hidden: [...hidden] })], filename)
    const { manifest, paths } = decodeFixture(await file.arrayBuffer())
    assert.ok(detectSakamotoYukariV12(manifest))
    assert.deepEqual(underneath(paths('neutral'), eyes), [`${basicEyes}/*基本目`])
    assert.deepEqual(underneath(paths('neutral'), '別の親'), [])
  }
  for (const options of [
    { width: 1081 }, { height: 1817 },
    { omitted: [`${basicEyes}/*基本目`] },
    { omitted: [`${mouth}/*にっこり`] },
    { omitted: [brow] },
  ]) {
    assert.ok(!detectSakamotoYukariV12(fixture(options).manifest), JSON.stringify(options))
  }

  const zundamon = fixture({ children: [
    choices('!眉', '基本眉', '上がり眉'), choices('!目', '基本目', '閉じ', '^^'),
    choices('!口', 'んー', 'ほあ', 'ほあー'), choices('!顔色', 'ほっぺ基本'),
    choices('!右腕', '横'), choices('!左腕', '基本'), pixel('枝豆通常'),
  ] })
  assert.ok(detectSakamotoZundamonV3(zundamon.manifest))
  assert.ok(!detectSakamotoYukariV12(zundamon.manifest))
  assert.deepEqual(underneath(zundamon.paths('laugh', 2, true), '!目'), ['!目/*^^'])

  const tsumugi = fixture({ children: [
    pixel('*体'), pixel('!サイドテール'), pixel('!ほくろ'),
    choices('!まゆ', '普通眉', 'ごきげん眉', 'おこ眉'),
    choices('!口', 'ほほえみ', 'お', 'わあーい', 'おあー', 'むん'),
    choices('!ほっぺ', '基本', '赤面'), choices('!右腕', '基本', 'ピース'), choices('!左腕', '基本'),
    group('!目', [
      group('*基本目セット', [pixel('*白目基本'), choices('!黒目', '基本', 'カメラ目線')]),
      pixel('*閉じ', true), pixel('*にっこり', true), pixel('*><', true), pixel('*上向き', true),
    ]),
  ] })
  assert.ok(detectSakamotoTsumugi(tsumugi.manifest))
  assert.ok(!detectSakamotoYukariV12(tsumugi.manifest))
  assert.deepEqual(underneath(tsumugi.paths('happy', 0, true), '!目'), ['!目/*にっこり'])

  const generic = fixture({ children: [pixel('体'), choices('!口', 'んー', 'ほあ', 'ほあー')] })
  assert.ok(!detectSakamotoYukariV12(generic.manifest))
  assert.deepEqual(generic.paths('neutral', 1), ['体', '!口/*ほあ'])
})

test('yukari_resolves_expressions_and_excludes_conflicting_radio_branches', () => {
  const { paths, frame, path, manifest } = fixture()
  const cases = [
    ['neutral', '普通眉', `${basicEyes}/*基本目`, 'にっこり', 'ほっぺ基本', []],
    ['happy', '普通眉', `${eyes}/*にっこり目`, 'にっこり（ω）', 'ほっぺ少し赤', []],
    ['thinking', '普通眉', `${eyes}/*上向き目`, 'んむ', 'ほっぺ基本', ['記号/？']],
    ['laugh', null, `${eyeBrow}/*＞＜＋上がり眉`, '笑い（口開け大）', 'ほっぺ赤', []],
    ['surprised', '上がり眉', `${eyes}/*○○`, 'おー', 'ほっぺ基本', ['記号/びっくり']],
    ['sad', '下がり眉', `${basicEyes}/*困り目`, 'ん', 'ほっぺ基本', [`${eyeBrow}/涙`]],
    ['worried', '困り眉', `${basicEyes}/*困り目`, 'あわわ', 'ほっぺ基本', [`${face}/汗`]],
    ['angry', null, `${eyeBrow}/*怒り目＋上がり眉`, 'んむむ', 'ほっぺ基本', ['記号/怒り']],
    ['shy', null, `${eyeBrow}/*なごみ目＋困り眉`, 'にっこり', 'ほっぺ赤', []],
  ] as const
  const decorations = ['記号/？', '記号/びっくり', '記号/怒り', `${eyeBrow}/涙`, `${face}/汗`, `${face}/かげり`, `${face}/よだれ`]
  for (const [expression, eyebrow, eye, staticMouth, cheeks, symbols] of cases) {
    const visible = paths(expression)
    assert.deepEqual(clothing(visible), outfit, expression)
    assert.deepEqual(underneath(visible, mouth), [`${mouth}/*${staticMouth}`], expression)
    assert.deepEqual(underneath(visible, cheek), [`${cheek}/*${cheeks}`], expression)
    assert.deepEqual(visible.filter(layer => decorations.includes(layer)), symbols, expression)
    assert.deepEqual(underneath(visible, `${eyeBrow}/!エフェクト`), [`${eyeBrow}/!エフェクト/*エフェクトなし`])
    assert.deepEqual(underneath(visible, brow), eyebrow ? [`${brow}/*${eyebrow}`] : [], expression)
    assert.deepEqual(underneath(visible, eyes), eyebrow ? [eye] : [], expression)
    const combined = visible.filter(layer => /^!表情\/!目＋眉\/\*(?!目＋眉\/)/.test(layer))
    assert.deepEqual(combined, eyebrow ? [] : expression === 'laugh'
      ? [`${eye}/輪郭`, `${eye}/!線`, `${eye}/*通常`]
      : [eye], expression)
  }
  const duplicates = manifest.layers.map((_, index) => index + 1).filter(id => path(id) === `${mouth}/*にっこり`)
  assert.equal(duplicates.length, 2)
  assert.deepEqual(frame('neutral').filter(id => duplicates.includes(id)), [duplicates[0]])
})

test('yukari_blinks_without_losing_brows_or_closed_shape', () => {
  const { paths } = fixture()
  for (const [expression, original] of [
    ['neutral', `${basicEyes}/*基本目`], ['sad', `${basicEyes}/*困り目`],
  ]) {
    const before = paths(expression, 0, false)
    const blinking = paths(expression, 0, true)
    assert.deepEqual(underneath(before, eyes), [original])
    assert.deepEqual(underneath(blinking, eyes), [`${eyes}/*閉じ目`])
    assert.deepEqual(blinking.filter(path => !path.startsWith(`${eyes}/`)), before.filter(path => !path.startsWith(`${eyes}/`)))
    assert.deepEqual(paths(expression, 0, false), before)
  }
  assert.ok(paths('sad', 0, true).includes(`${eyeBrow}/涙`))
  for (const expression of ['happy', 'laugh']) {
    const before = paths(expression, 0, false)
    assert.ok(before.includes(expression === 'happy' ? `${eyes}/*にっこり目` : `${eyeBrow}/*＞＜＋上がり眉/輪郭`))
    assert.deepEqual(paths(expression, 0, true), before)
    assert.deepEqual(paths(expression, 0, false), before)
  }
})

test('yukari_lip_sync_overrides_and_restores_expression_mouth', () => {
  const { manifest, path, paths } = fixture()
  const rig = inferPsdRig(manifest)
  assert.deepEqual([rig.mouth.closed, rig.mouth.half, rig.mouth.open].map(path),
    [`${mouth}/*にっこり`, `${mouth}/*笑い（口開け小）`, `${mouth}/*笑い（口開け大）`])
  for (const [expression, closed] of [['thinking', 'んむ'], ['laugh', '笑い（口開け大）']]) {
    const frames = [0, 1, 2, 0].map(stage => paths(expression, stage, false))
    assert.deepEqual(frames.map(frame => underneath(frame, mouth)), [
      [`${mouth}/*${closed}`], [`${mouth}/*笑い（口開け小）`],
      [`${mouth}/*笑い（口開け大）`], [`${mouth}/*${closed}`],
    ])
    assert.deepEqual(frames[3], frames[0])
  }
  const partial = fixture({ omitted: [`${mouth}/*笑い（口開け小）`] })
  assert.deepEqual(underneath(partial.paths('thinking', 1), mouth), [`${mouth}/*にっこり`])
  assert.deepEqual(underneath(partial.paths('thinking', 2), mouth), [`${mouth}/*笑い（口開け大）`])
  assert.deepEqual(underneath(partial.paths('thinking', 0), mouth), [`${mouth}/*んむ`])
})

test('yukari_degrades_optional_layers_without_switching_outfit', () => {
  const partial = fixture({ omitted: [
    '記号/？', `${cheek}/*ほっぺ少し赤`, `${eyeBrow}/*＞＜＋上がり眉`,
  ] })
  assert.ok(detectSakamotoYukariV12(partial.manifest))
  assert.deepEqual(underneath(partial.paths('thinking'), '記号'), [])
  assert.deepEqual(underneath(partial.paths('happy'), cheek), [`${cheek}/*ほっぺ基本`])
  assert.deepEqual(underneath(partial.paths('laugh'), brow), [`${brow}/*普通眉`])
  assert.deepEqual(underneath(partial.paths('laugh'), eyes), [`${basicEyes}/*基本目`])
  assert.deepEqual(underneath(partial.paths('laugh'), mouth), [`${mouth}/*笑い（口開け大）`])
  for (const expression of ['thinking', 'happy', 'laugh']) {
    assert.deepEqual(clothing(partial.paths(expression)), outfit)
  }
  const noSignature = fixture({ omitted: [`${basicEyes}/*基本目`] })
  assert.ok(!detectSakamotoYukariV12(noSignature.manifest))
  assert.deepEqual(clothing(noSignature.paths('neutral')), outfit)
  assert.deepEqual(underneath(noSignature.paths('angry'), '記号'), ['記号/？'])
})

function yukariV12Layers(): Layer[] {
  return [
    pixel('!体'),
    pixel('!もみあげ'),
    group('!服', [
      group('*全部セット', [pixel('上着'), pixel('スカート')]),
      group('*別衣装', [pixel('別衣装の上着')], true),
    ]),
    group(face, [
      group('!目＋眉', [
        group('*目＋眉', [
          choices('!眉', '普通眉', '上がり眉', '下がり眉', '困り眉'),
          group('!目', [
            group('*基本目セット', [
              pixel('*基本目'), pixel('*困り目', true),
              choices('!目のエフェクト', 'エフェクトなし', 'ハート'),
            ]),
            pixel('*にっこり目', true), pixel('*上向き目', true),
            pixel('*○○', true), pixel('*閉じ目', true),
          ]),
        ]),
        group('*＞＜＋上がり眉', [
          pixel('輪郭'), pixel('!線', true),
          pixel('*通常'), pixel('*別差分', true),
        ], true),
        pixel('*怒り目＋上がり眉', true), pixel('*なごみ目＋困り眉', true),
        pixel('涙', true),
      ]),
      group('!口', [
        pixel('*いー', true), pixel('*にっこり'),
        ...['にっこり（ω）', 'んむ', '笑い（口開け大）', 'おー', 'ん', 'あわわ', 'んむむ', '笑い（口開け小）'].map(
          name => pixel(`*${name}`, true)
        ),
      ]),
      pixel('*ほっぺ基本'),
      pixel('*ほっぺ少し赤', true),
      pixel('*ほっぺ赤', true),
      pixel('汗'), pixel('かげり'), pixel('よだれ'),
    ]),
    group('記号', [pixel('？'), pixel('びっくり', true), pixel('怒り', true)]),
  ]
}

function mapLayer(layers: Layer[], name: string, fn: (layer: Layer) => Layer): Layer[] {
  return layers.map(layer => {
    if (layer.name === name) return fn(layer)
    return layer.children ? { ...layer, children: mapLayer(layer.children, name, fn) } : layer
  })
}

test('yukari_v12_real_structure_detects_and_uses_nikkori_as_neutral_mouth', () => {
  const { manifest, paths } = fixture({ children: yukariV12Layers() })
  assert.ok(detectSakamotoYukariV12(manifest))
  const neutral = paths('neutral', 0, false)
  assert.deepEqual(underneath(neutral, mouth), [`${mouth}/*にっこり`])
  assert.ok(!neutral.includes(`${mouth}/*いー`))
  assert.deepEqual([0, 1, 2, 0].map(stage => underneath(paths('neutral', stage, false), mouth)), [
    [`${mouth}/*にっこり`], [`${mouth}/*笑い（口開け小）`],
    [`${mouth}/*笑い（口開け大）`], [`${mouth}/*にっこり`],
  ])
  for (const part of ['!体', '!もみあげ', '!服/*全部セット/上着', '!服/*全部セット/スカート']) {
    assert.ok(neutral.includes(part), part)
  }
})

test('yukari_v12_real_eyes_scope_effect_to_basic_set', () => {
  const { paths } = fixture({ children: yukariV12Layers() })
  const effect = `${basicEyes}/!目のエフェクト/*エフェクトなし`
  for (const [expression, eye] of [['neutral', '基本目'], ['sad', '困り目'], ['worried', '困り目']] as const) {
    const visible = paths(expression, 0, false)
    const visibleEyes = underneath(visible, eyes)
    assert.ok(visibleEyes.includes(`${basicEyes}/*${eye}`), expression)
    assert.ok(visibleEyes.includes(effect), expression)
    const blinking = paths(expression, 0, true)
    assert.deepEqual(underneath(blinking, eyes), [`${eyes}/*閉じ目`], expression)
    assert.ok(!blinking.some(path => path.startsWith(`${basicEyes}/!目のエフェクト`)), expression)
  }
  for (const [expression, eye] of [
    ['happy', `${eyes}/*にっこり目`],
    ['laugh', `${eyeBrow}/*＞＜＋上がり眉/輪郭`],
    ['angry', `${eyeBrow}/*怒り目＋上がり眉`],
    ['shy', `${eyeBrow}/*なごみ目＋困り眉`],
  ] as const) {
    const before = paths(expression, 0, false)
    assert.ok(before.includes(eye), expression)
    assert.ok(!before.some(path => path.startsWith(`${basicEyes}/`)), expression)
    assert.deepEqual(paths(expression, 0, true), before, expression)
  }
  const missingCombined = fixture({ children: yukariV12Layers(), omitted: [`${eyeBrow}/*＞＜＋上がり眉`] })
  const laugh = missingCombined.paths('laugh', 0, false)
  assert.ok(laugh.includes(`${basicEyes}/*基本目`))
  assert.ok(laugh.includes(effect))
})

test('yukari_v12_preserves_both_layers_of_the_neutral_cheek_group', () => {
  const children = mapLayer(yukariLayers(), '!ほっぺ', () =>
    group('!ほっぺ', [group('*ほっぺ基本', [pixel('左'), pixel('右')])]))
  const { paths } = fixture({ children })
  assert.deepEqual(underneath(paths('neutral'), cheek), [
    `${cheek}/*ほっぺ基本/左`, `${cheek}/*ほっぺ基本/右`,
  ])
})

test('yukari_v12_real_cheeks_and_effect_boundaries', () => {
  const bothLayouts = mapLayer(yukariV12Layers(), face, layer => ({
    ...layer,
    children: [...(layer.children ?? []), choices('!ほっぺ', 'ほっぺ基本', 'ほっぺ少し赤', 'ほっぺ赤')],
  }))
  const both = fixture({ children: bothLayouts })
  assert.ok(detectSakamotoYukariV12(both.manifest))
  for (const expression of ['neutral', 'happy']) {
    const cheekPaths = underneath(both.paths(expression), face).filter(path => /ほっぺ/.test(path))
    assert.equal(cheekPaths.length, 1, expression)
    assert.ok(cheekPaths[0].startsWith(`${cheek}/`), expression)
  }
  assert.deepEqual(underneath(both.paths('happy'), face).filter(path => /ほっぺ/.test(path)),
    [`${cheek}/*ほっぺ少し赤`])

  const noHappyCheek = fixture({ children: yukariV12Layers(), omitted: [`${face}/*ほっぺ少し赤`] })
  assert.deepEqual(underneath(noHappyCheek.paths('happy'), face).filter(path => /ほっぺ/.test(path)),
    [`${face}/*ほっぺ基本`])

  const noCheeks = fixture({ children: yukariV12Layers(), omitted: [
    `${face}/*ほっぺ基本`, `${face}/*ほっぺ少し赤`, `${face}/*ほっぺ赤`,
  ] })
  assert.ok(detectSakamotoYukariV12(noCheeks.manifest))
  for (const expression of ['neutral', 'happy']) {
    const facePaths = underneath(noCheeks.paths(expression), face)
    assert.ok(!facePaths.some(path => /ほっぺ|汗|かげり|よだれ/.test(path)), expression)
  }

  const noEffect = fixture({
    children: mapLayer(yukariV12Layers(), '!目のエフェクト', () =>
      group('!目のエフェクト', [pixel('*ハート')]))
  })
  assert.ok(detectSakamotoYukariV12(noEffect.manifest))
  const neutral = noEffect.paths('neutral', 0, false)
  assert.ok(neutral.includes(`${basicEyes}/*基本目`))
  assert.ok(!neutral.some(path => path.includes('!目のエフェクト')))
  assert.ok(!neutral.some(path => path.endsWith('*ハート')))
})

test('yukari_v12_real_requires_required_groups_not_rasters', () => {
  for (const name of ['!服', '!表情', '記号']) {
    const layers = yukariV12Layers().map(layer => layer.name === name ? pixel(name) : layer)
    assert.ok(!detectSakamotoYukariV12(fixture({ children: layers }).manifest), name)
  }
})

test('Yukari switches only the outfit across all expressions, blinks and speech stages', () => {
  const bytes = encode({ width: 2, height: 2 })
  const original = decodePsd(bytes)
  const choices = extractPsdOutfits(readPsdManifest(bytes))
  assert.deepEqual(choices, extractPsdOutfits(original.manifest))
  assert.deepEqual(choices.map(c => c.label), ['全部セット', '別衣装'])
  assert.deepEqual(decodePsd(bytes, 'unknown').frames, original.frames)
  const changed = decodePsd(bytes, choices[1].id)
  const path = (id: number) => original.manifest.layers[id - 1].path.join('/')
  assert.equal(changed.frames.size, 54)
  for (const [key, ids] of original.frames) {
    const next = changed.frames.get(key)!.map(path)
    assert.deepEqual(next.filter(p => p.startsWith('!服/')), ['!服/*別衣装/別衣装の上着'])
    assert.deepEqual(next.filter(p => !p.startsWith('!服/')), ids.map(path).filter(p => !p.startsWith('!服/')))
  }
  assert.ok(![...changed.images.keys()].map(path).some(p => p.startsWith('!服/*全部セット/')))
})
