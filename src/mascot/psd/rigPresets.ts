import { PSD_EXPRESSIONS, type PsdExpression, type PsdSelections } from './expressions.ts'
import type { PsdLayerManifest, PsdRig } from './rig.ts'

type ManifestLayer = PsdLayerManifest['layers'][number]

const PRESET_GROUPS = ['眉', '目', '口', '顔色', '右腕', '左腕'] as const
type PresetGroup = (typeof PRESET_GROUPS)[number]

interface ZundamonChoice extends Record<PresetGroup, string[]> {
  /** Symbols to show (涙 / 汗). Every other symbol stays hidden. */
  記号: string[]
}

// Each name is a list of aliases in priority order.
export const ZUNDAMON_V3_TABLE: Record<PsdExpression, ZundamonChoice> = {
  neutral: { 眉: ['基本眉'], 目: ['基本目'], 口: ['ほほえみ'], 顔色: ['ほっぺ基本'], 右腕: ['横'], 左腕: ['基本'], 記号: [] },
  happy: { 眉: ['基本眉'], 目: ['細め目'], 口: ['ほほえみ'], 顔色: ['ほっぺ赤め'], 右腕: ['横'], 左腕: ['基本'], 記号: [] },
  thinking: { 眉: ['基本眉'], 目: ['基本目↑'], 口: ['んー'], 顔色: ['ほっぺ基本'], 右腕: ['基本'], 左腕: ['あごに指'], 記号: [] },
  sad: { 眉: ['困り眉'], 目: ['基本目'], 口: ['ん'], 顔色: ['ほっぺ基本'], 右腕: ['基本'], 左腕: ['基本'], 記号: ['涙'] },
  worried: { 眉: ['困り眉'], 目: ['基本目→'], 口: ['うへえ'], 顔色: ['ほっぺ基本'], 右腕: ['基本'], 左腕: ['基本'], 記号: ['汗'] },
  // The left arm 腕組み hides the right arm, so (非表示) is used here and nowhere else.
  angry: { 眉: ['怒り眉'], 目: ['ジト目'], 口: ['ん'], 顔色: ['ほっぺ基本'], 右腕: ['(非表示)'], 左腕: ['腕組み(右腕は非表示に)'], 記号: [] },
  shy: { 眉: ['困り眉'], 目: ['基本目←'], 口: ['ほほえみ'], 顔色: ['赤面'], 右腕: ['基本'], 左腕: ['口元'], 記号: [] },
  laugh: { 眉: ['上がり眉'], 目: ['^^'], 口: ['あは'], 顔色: ['ほっぺ赤め'], 右腕: ['横'], 左腕: ['腰'], 記号: [] },
  surprised: { 眉: ['上がり眉'], 目: ['基本目2'], 口: ['お'], 顔色: ['ほっぺ基本'], 右腕: ['横'], 左腕: ['基本'], 記号: [] }
}

// Symbol layers that no table row shows: 汗多め is too strong for a mild worry, 下眼瞼 changes the eye shape.
const UNUSED_SYMBOLS = ['汗多め', '下眼瞼']

const TSUMUGI_SINGLE_LAYER_GROUPS = ['まゆ', '口', 'ほっぺ', '右腕', '左腕'] as const
const TSUMUGI_GROUPS = [...TSUMUGI_SINGLE_LAYER_GROUPS, '目'] as const
type TsumugiChoice = Record<(typeof TSUMUGI_SINGLE_LAYER_GROUPS)[number], string> & {
  /** A standalone eye, or the white and pupil of 基本目セット. */
  目: [string] | [string, string]
  記号: string[]
}

export const TSUMUGI_TABLE: Record<PsdExpression, TsumugiChoice> = {
  neutral: { まゆ: '普通眉', 目: ['白目基本', '基本'], 口: 'ほほえみ', ほっぺ: '基本', 右腕: '基本', 左腕: '基本', 記号: [] },
  happy: { まゆ: 'ごきげん眉', 目: ['にっこり'], 口: 'ほほえみ', ほっぺ: '赤面', 右腕: 'ピース', 左腕: '基本', 記号: [] },
  thinking: { まゆ: '普通眉', 目: ['上向き'], 口: 'むん', ほっぺ: '基本', 右腕: 'ゆびさし', 左腕: '基本', 記号: [] },
  sad: { まゆ: '困り眉', 目: ['白目基本', '目逸らし'], 口: 'む', ほっぺ: '青ざめ', 右腕: '基本', 左腕: '基本', 記号: ['なみだめ'] },
  worried: { まゆ: '困り眉', 目: ['白目基本', '目逸らし2'], 口: 'えあー', ほっぺ: '基本', 右腕: '基本', 左腕: '基本', 記号: ['汗'] },
  angry: { まゆ: 'おこ眉', 目: ['白目基本', 'カメラ目線'], 口: 'むん', ほっぺ: '基本', 右腕: 'ゆびさし', 左腕: '基本', 記号: [] },
  shy: { まゆ: '困り眉', 目: ['白目基本', '目逸らし'], 口: 'ほほえみ', ほっぺ: '赤面', 右腕: '基本', 左腕: '基本', 記号: ['汗'] },
  laugh: { まゆ: 'ごきげん眉', 目: ['><'], 口: 'わあーい', ほっぺ: '赤面', 右腕: 'ピース', 左腕: 'ピース', 記号: [] },
  surprised: { まゆ: 'ごきげん眉', 目: ['白目見開き', 'カメラ目線'], 口: 'おあー', ほっぺ: '基本', 右腕: '基本', 左腕: '基本', 記号: [] }
}

// Strip the PSDTool prefixes locally to avoid importing back from psdRig.ts.
// Keep flip suffixes so a mirrored alternative does not match the ordinary layer name.
const plainName = (layer: ManifestLayer): string => layer.name.trim().replace(/^[*!]+/u, '')

const isEffectivelyVisible = (layer: ManifestLayer, byId: Map<number, ManifestLayer>): boolean => {
  let current: ManifestLayer | undefined = layer
  const seen = new Set<number>()
  while (current) {
    if (!current.defaultVisible || seen.has(current.id)) return false
    seen.add(current.id)
    if (current.parentId === undefined) return true
    current = byId.get(current.parentId)
  }
  return false
}

const isDescendantOf = (layer: ManifestLayer, ancestor: number, byId: Map<number, ManifestLayer>): boolean => {
  let parent = layer.parentId
  const seen = new Set<number>()
  while (parent !== undefined && !seen.has(parent)) {
    if (parent === ancestor) return true
    seen.add(parent)
    parent = byId.get(parent)?.parentId
  }
  return false
}

const visibleGroups = (manifest: PsdLayerManifest): Map<string, ManifestLayer> => {
  const byId = new Map(manifest.layers.map((layer) => [layer.id, layer]))
  const groups = new Map<string, ManifestLayer>()
  for (const layer of manifest.layers) {
    if (layer.kind === 'group' && isEffectivelyVisible(layer, byId) && !groups.has(plainName(layer)))
      groups.set(plainName(layer), layer)
  }
  return groups
}

const childGroupId = (layers: ManifestLayer[], parentId: number, name: string): number | undefined =>
  layers.find((layer) => layer.parentId === parentId && layer.kind === 'group' && layer.name.trim() === name)?.id

export const detectSakamotoZundamonV3 = (manifest: PsdLayerManifest): boolean => {
  const groups = visibleGroups(manifest)
  if (!PRESET_GROUPS.every((name) => groups.has(name))) return false
  const rasters = new Set(manifest.layers.filter((layer) => layer.kind === 'raster').map(plainName))
  return ['ほあ', 'ほあー', '枝豆通常'].every((name) => rasters.has(name))
}

export const detectSakamotoTsumugi = (manifest: PsdLayerManifest): boolean => {
  const groups = visibleGroups(manifest)
  if (!TSUMUGI_GROUPS.every((name) => groups.has(name))) return false
  const layers = manifest.layers
  const rasters = new Set(layers.filter((layer) => layer.kind === 'raster').map(plainName))
  if (!['サイドテール', 'ほくろ', 'ごきげん眉', 'おこ眉'].every((name) => rasters.has(name))) return false
  const eyesGroup = groups.get('目')!
  if (eyesGroup.name.trim() !== '!目') return false
  const eyeSet = childGroupId(layers, eyesGroup.id, '*基本目セット')
  return eyeSet !== undefined && childGroupId(layers, eyeSet, '!黒目') !== undefined
}

const applyZundamonPreset = (manifest: PsdLayerManifest, rig: PsdRig): PsdRig => {
  const layers = manifest.layers
  const byId = new Map(layers.map((layer) => [layer.id, layer]))
  const groups = visibleGroups(manifest)
  const groupIds = PRESET_GROUPS.map((name) => groups.get(name)!.id)
  // Symbols are added by the table row only; one saved as shown in the PSD must not stay in the base.
  // Besides the tear and the sweat the table uses, this covers the symbols no row uses (heavy sweat, lower lid).
  const symbolNames = new Set<string>([...UNUSED_SYMBOLS,
    ...PSD_EXPRESSIONS.flatMap((expression) => ZUNDAMON_V3_TABLE[expression].記号)])
  const base = layers.filter((layer) => layer.kind === 'raster' && isEffectivelyVisible(layer, byId) &&
    !symbolNames.has(plainName(layer)) && !groupIds.some((id) => isDescendantOf(layer, id, byId))).map((layer) => layer.id)
  const choose = (name: PresetGroup, aliases: string[]): number[] => {
    const group = groups.get(name)!
    const rasters = layers.filter((layer) => layer.kind === 'raster' && isDescendantOf(layer, group.id, byId))
    for (const alias of aliases) {
      const hit = rasters.find((layer) => plainName(layer) === alias)
      if (hit) return [hit.id]
    }
    // Not in this PSD: keep what the PSD itself shows in that group.
    return rasters.filter((layer) => isEffectivelyVisible(layer, byId)).map((layer) => layer.id)
  }
  const symbols = (names: string[]): number[] => names.flatMap((name) => {
    const hit = layers.find((layer) => layer.kind === 'raster' && plainName(layer) === name &&
      (layer.parentId === undefined || isEffectivelyVisible(byId.get(layer.parentId)!, byId)))
    return hit ? [hit.id] : []
  })
  const selections: Partial<PsdSelections> = {}
  for (const expression of PSD_EXPRESSIONS) {
    const row = ZUNDAMON_V3_TABLE[expression]
    selections[expression] = [
      ...base,
      ...PRESET_GROUPS.flatMap((name) => choose(name, row[name])),
      ...symbols(row.記号)
    ]
  }
  return { ...rig, selections: selections as PsdSelections }
}

const applyTsumugiPreset = (manifest: PsdLayerManifest, rig: PsdRig): PsdRig => {
  const layers = manifest.layers
  const byId = new Map(layers.map((layer) => [layer.id, layer]))
  const groups = visibleGroups(manifest)
  const groupIds = TSUMUGI_GROUPS.map((name) => groups.get(name)!.id)
  const symbolGroup = groups.get('表情記号')?.id
  if (symbolGroup !== undefined) groupIds.push(symbolGroup)
  const base = layers.filter((layer) => layer.kind === 'raster' && isEffectivelyVisible(layer, byId) &&
    !groupIds.some((id) => isDescendantOf(layer, id, byId))).map((layer) => layer.id)

  const raster = (parentId: number | undefined, name: string): number | null =>
    parentId === undefined ? null : layers.find((layer) => layer.parentId === parentId &&
      layer.kind === 'raster' && plainName(layer) === name)?.id ?? null
  const ids = (...items: Array<number | null>): number[] => items.filter((id) => id !== null)
  const eyesGroup = groups.get('目')!.id
  const eyeSet = childGroupId(layers, eyesGroup, '*基本目セット')!
  const pupils = childGroupId(layers, eyeSet, '!黒目')!
  const defaultRasters = (groupId: number): number[] => layers.filter((layer) =>
    layer.kind === 'raster' && isDescendantOf(layer, groupId, byId) && isEffectivelyVisible(layer, byId)
  ).map((layer) => layer.id)
  const choose = (groupId: number, name: string): number[] => {
    const hit = raster(groupId, name)
    return hit === null ? defaultRasters(groupId) : [hit]
  }
  const chooseEyes = (names: TsumugiChoice['目']): number[] => {
    if (names.length === 1) return choose(eyesGroup, names[0])
    const white = raster(eyeSet, names[0])
    const pupil = raster(pupils, names[1])
    return white === null || pupil === null ? defaultRasters(eyesGroup) : [white, pupil]
  }
  const mouthGroup = groups.get('口')!.id
  const selections = Object.fromEntries(PSD_EXPRESSIONS.map((expression) => {
    const row = TSUMUGI_TABLE[expression]
    return [expression, [
      ...base,
      ...TSUMUGI_SINGLE_LAYER_GROUPS.flatMap((name) => choose(groups.get(name)!.id, row[name])),
      ...chooseEyes(row.目),
      ...ids(...row.記号.map((name) => raster(symbolGroup, name)))
    ]]
  })) as PsdSelections
  return {
    ...rig,
    selections,
    mouth: {
      group: mouthGroup,
      closed: raster(mouthGroup, 'ほほえみ'),
      half: raster(mouthGroup, 'お'),
      open: raster(mouthGroup, 'わあーい')
    },
    eyes: { group: eyesGroup, closed: raster(eyesGroup, '閉じ') }
  }
}

export const applyPsdRigPreset = (manifest: PsdLayerManifest, rig: PsdRig, full = manifest): PsdRig => {
  if (detectSakamotoZundamonV3(manifest)) return applyZundamonPreset(manifest, rig)
  if (detectSakamotoTsumugi(manifest)) return applyTsumugiPreset(manifest, rig)
  const parts = yukariParts(manifest)
  if (parts) return applyYukariPreset(manifest, rig, parts)
  // Only exact path presets may reach into otherwise hidden folders.
  for (const preset of portraitPresets) {
    if (matchesPortrait(full, preset)) return applyPortrait(full, rig, preset)
  }
  return rig
}

type YukariPose = [brow: string | null, eye: string, mouth: string, cheek: string, decoration?: string]
export const YUKARI_V12_TABLE: Record<PsdExpression, YukariPose> = {
  neutral: ['普通眉','基本目','にっこり','ほっぺ基本'],
  happy: ['普通眉','にっこり目','にっこり（ω）','ほっぺ少し赤'],
  thinking: ['普通眉','上向き目','んむ','ほっぺ基本','？'],
  laugh: [null,'＞＜＋上がり眉','笑い（口開け大）','ほっぺ赤'],
  surprised: ['上がり眉','○○','おー','ほっぺ基本','びっくり'],
  sad: ['下がり眉','困り目','ん','ほっぺ基本','涙'],
  worried: ['困り眉','困り目','あわわ','ほっぺ基本','汗'],
  angry: [null,'怒り目＋上がり眉','んむむ','ほっぺ基本','怒り'],
  shy: [null,'なごみ目＋困り眉','にっこり','ほっぺ赤']
}

const YUKARI_CHEEK_NAMES = new Set(['ほっぺ基本', 'ほっぺ少し赤', 'ほっぺ赤'])

function yukariParts({ canvas, layers }: PsdLayerManifest) {
  if (canvas.w !== 1082 || canvas.h !== 1818) return
  const group = (name: string, parentId?: number) =>
    layers.find(l => l.parentId === parentId && l.kind === 'group' && l.name.trim() === name)?.id
  const topLevelPart = (name: string) => layers.some(l => l.parentId === undefined &&
    (l.kind === 'raster' || l.kind === 'group') && l.name.trim() === name)
  const face = group('!表情'), symbols = group('記号')
  if (!face || !symbols || !topLevelPart('!体') || !group('!服') || !topLevelPart('!もみあげ')) return
  const mouth = group('!口', face), both = group('!目＋眉', face)
  if (!mouth || !both) return
  const split = group('*目＋眉', both)
  if (!split) return
  const brow = group('!眉', split), eyes = group('!目', split)
  if (!brow || !eyes) return
  const basic = group('*基本目セット', eyes)
  if (!basic || !layers.some(l => l.parentId === basic && l.name.trim() === '*基本目') ||
      !layers.some(l => l.parentId === mouth && l.name.trim() === '*にっこり')) return
  return { face, symbols, mouth, both, brow, eyes, basic, cheek: group('!ほっぺ', face), effect: group('!エフェクト', both) }
}

export const detectSakamotoYukariV12 = (manifest: PsdLayerManifest) => !!yukariParts(manifest)

function applyYukariPreset({ layers }: PsdLayerManifest, rig: PsdRig, parts: NonNullable<ReturnType<typeof yukariParts>>): PsdRig {
  const { face, symbols, mouth, both, brow, eyes, basic, cheek, effect } = parts
  const byId = new Map(layers.map(l => [l.id, l]))
  const base = layers.filter(l => l.kind === 'raster' && isEffectivelyVisible(l, byId) &&
    !isDescendantOf(l, face, byId) && !isDescendantOf(l, symbols, byId)).map(l => l.id)
  const child = (parent: number | undefined, name: string) =>
    parent === undefined ? undefined : layers.find(l => l.parentId === parent && plainName(l) === name)
  const childGroup = (parent: number | undefined, name: string) =>
    parent === undefined ? undefined : layers.find(l => l.parentId === parent && l.kind === 'group' &&
      l.name.trim() === name)?.id
  const expand = (node?: ManifestLayer): number[] => {
    if (!node) return []
    if (node.kind === 'raster') return [node.id]
    return layers.filter(l => l.parentId === node.id && (l.defaultVisible || l.forced)).flatMap(expand)
  }
  const choose = (parent: number | undefined, name: string, fallback: string): number[] => {
    if (parent === undefined) return []
    for (const node of [child(parent, name), child(parent, fallback),
      layers.find(l => l.parentId === parent && l.defaultVisible)]) {
      const ids = expand(node)
      if (ids.length) return ids
    }
    return []
  }
  const chooseCheek = (expressionCheek: string): number[] => {
    if (cheek !== undefined) {
      const ids = choose(cheek, expressionCheek, 'ほっぺ基本')
      if (ids.length) return ids
    }
    const candidates = layers.filter(l => l.kind === 'raster' && l.parentId === face &&
      YUKARI_CHEEK_NAMES.has(plainName(l)))
    for (const name of [expressionCheek, 'ほっぺ基本']) {
      const hit = candidates.find(l => plainName(l) === name)
      if (hit) return [hit.id]
    }
    const visible = candidates.find(l => l.defaultVisible)
    return visible ? [visible.id] : []
  }
  const basicEffectGroup = childGroup(basic, '!目のエフェクト')
  const basicEffect = expand(child(basicEffectGroup, 'エフェクトなし'))
  const legacyEffect = expand(child(effect, 'エフェクトなし'))
  const selections = {} as PsdSelections
  for (const expression of PSD_EXPRESSIONS) {
    const [b, e, m, c, d] = YUKARI_V12_TABLE[expression]
    const combined = b === null ? expand(child(both, e)) : []
    const basicTableEye = e === '困り目' || e === '基本目'
    const directEye = expand(child(basicTableEye ? basic : eyes, e))
    const fallbackEye = directEye.length ? directEye : expand(child(basic, '基本目'))
    const usingCombined = combined.length > 0
    const eyeFromBasic = !usingCombined && (basicTableEye || directEye.length === 0)
    const eyeEffect = eyeFromBasic
      ? (basicEffectGroup !== undefined ? basicEffect : legacyEffect)
      : legacyEffect
    const eye = usingCombined ? combined : fallbackEye
    const decoration = d ? expand(child(d === '涙' ? both : d === '汗' ? face : symbols, d)) : []
    selections[expression] = [
      ...base, ...choose(mouth, m, 'にっこり'), ...chooseCheek(c),
      ...eyeEffect, ...decoration,
      ...(usingCombined ? combined : [
        ...choose(brow, b ?? '普通眉', '普通眉'), ...eye
      ])
    ]
  }
  const slot = (name: string) => child(mouth, name)?.id ?? null
  return { ...rig, selections,
    mouth: { group: mouth, closed: slot('にっこり'), half: slot('笑い（口開け小）') ?? slot('にっこり'), open: slot('笑い（口開け大）') },
    eyes: { group: eyes, closed: child(eyes, '閉じ目')?.id ?? null, requireSelection: true }
  }
}

// Exact PSDTool names, including prefixes and full-width spaces.
type PortraitPose = [brow: string, eye: string | [white: string, pupil: string], mouth: string]
interface Portrait {
  groups: string[]
  rasters: string[]
  brow: string
  eyes: string
  mouth: string
  speech: [half: string, open: string]
  blink: string
  closedShapes?: string[]
  poses: Record<PsdExpression, PortraitPose>
}

const no7: Portrait = {
  groups: ['眉'], rasters: ['体/頭と胴体', '目/*瞬き1', '口/*口パク5'],
  brow: '眉', eyes: '目', mouth: '口',
  speech: ['*口パク3', '*口パク1'], blink: '*瞬き5', closedShapes: ['*＞＜', '*ニコッ'],
  poses: {
    neutral: ['*通常', '*瞬き1', '*口パク5'],
    happy: ['*通常', '*ニコッ', '*にこっ'],
    thinking: ['*おや？', '*上見てる', '*ふむ'],
    laugh: ['*上げ眉', '*＞＜', '*にぱっ'],
    surprised: ['*上げ眉', '*丸目', '*ポカン'],
    sad: ['*困り', '*涙目', '*─'],
    worried: ['*困り', '*しょんぼり', '*ふにゃ'],
    angry: ['*怒り', '*おこ', '*ぷんぷん'],
    shy: ['*困り', '*あっち見1', '*にんまり'],
  }
}

const zunko: Portrait = {
  groups: ['!右腕', '!左腕'], rasters: ['!体', '!ほっぺ/*ほっぺ基本', '!眉/*普通眉', '!目/*基本', '!口/*ほほえみ'],
  brow: '!眉', eyes: '!目', mouth: '!口',
  speech: ['*お', '*あはー'], blink: '*閉じ目',
  poses: {
    neutral: ['*普通眉', '*基本', '*ほほえみ'],
    happy: ['*上がり眉', '*にっこり', '*ほほえみ'],
    thinking: ['*普通眉', '*上むき', '*んむ'],
    laugh: ['*上がり眉', '*><', '*あは'],
    surprised: ['*上がり眉', '*〇〇', '*おおー'],
    sad: ['*困り眉', '*目そらし', '*ん'],
    worried: ['*困り眉', '*目そらし', '*えあー'],
    angry: ['*怒り眉', '*ジト目', '*んむ'],
    shy: ['*困り眉', '*目そらし', '*ほほえみ'],
  }
}

const mochiko: Portrait = {
  groups: ['服装/ノーマル', '尻尾'], rasters: ['顔/眉毛/*喜', '顔/目/*喜楽', '顔/口/*ニコ'],
  brow: '顔/眉毛', eyes: '顔/目', mouth: '顔/口',
  speech: ['*ほ', '*笑顔　わはー'], blink: '*閉じ', closedShapes: ['*＞＜', '*スマイル'],
  poses: {
    neutral: ['*喜', '*喜楽', '*ニコ'],
    happy: ['*楽', '*スマイル', '*にんまり'],
    thinking: ['*喜', '*あっち', '*むむむ'],
    laugh: ['*楽', '*＞＜', '*笑顔　わはー'],
    surprised: ['*ツッコミ', '*びっくり', '*びっくり'],
    sad: ['*哀', '*◯◯涙', '*ぼー'],
    worried: ['*哀', '*ぐるぐる', '*あわわ'],
    angry: ['*怒', '*喜楽', '*ぐぬぬ'],
    shy: ['*哀', '*あっち', '*ニコ'],
  }
}

const hau: Portrait = {
  groups: [], rasters: ['*標準防護具/!基本', '!眉/*普通', '!口/*ほほえみ',
    '!目/*目セット/*基本白目', '!目/*目セット/!黒目/*基本2'],
  brow: '!眉', eyes: '!目', mouth: '!口',
  speech: ['*お', '*わあー'], blink: '*閉じ',
  poses: {
    neutral: ['*普通', ['*基本白目', '*基本2'], '*ほほえみ'],
    happy: ['*普通', '*にっこり', '*えへ'],
    thinking: ['*普通', ['*基本白目', '*目そらし1'], '*ん'],
    laugh: ['*普通', '*><', '*わあー'],
    surprised: ['*普通', ['*見開き白目', '*カメラ目線1'], '*おわー'],
    sad: ['*こまり', ['*基本白目', '*目そらし2'], '*む'],
    worried: ['*こまり', ['*基本白目', '*ぐるぐる'], '*うへえー'],
    angry: ['*おこ', ['*基本白目', '*カメラ目線1'], '*むくー'],
    shy: ['*こまり', '*なごみ', '*えへ'],
  }
}


const portraitPresets = [no7, zunko, mochiko, hau]

// Resolve from the root, verifying every parent and the leaf type. A path
// string in the manifest alone cannot distinguish a group from a raster.
function part({ layers }: PsdLayerManifest, path: string, kind: ManifestLayer['kind'] = 'raster') {
  const parts = path.split('/')
  let parentId: number | undefined
  for (const [i, name] of parts.entries()) {
    const type = i === parts.length - 1 ? kind : 'group'
    const hit = layers.find(l => l.parentId === parentId && l.kind === type && l.name === name)
    if (!hit) return null
    parentId = hit.id
  }
  return parentId ?? null
}

function matchesPortrait(manifest: PsdLayerManifest, preset: Portrait) {
  return preset.groups.every(path => part(manifest, path, 'group') !== null) &&
    preset.rasters.every(path => part(manifest, path) !== null)
}

export const detectNo7 = (m: PsdLayerManifest) => matchesPortrait(m, no7)
export const detectZunko = (m: PsdLayerManifest) => matchesPortrait(m, zunko)
export const detectMochiko = (m: PsdLayerManifest) => matchesPortrait(m, mochiko)
export const detectHau = (m: PsdLayerManifest) => matchesPortrait(m, hau)

function applyPortrait(manifest: PsdLayerManifest, rig: PsdRig, preset: Portrait): PsdRig {
  const { layers } = manifest
  const byId = new Map(layers.map(l => [l.id, l]))
  const group = (path: string) => part(manifest, path, 'group')
  const raster = (path: string) => part(manifest, path)
  const { brow, eyes, mouth, poses } = preset
  const controlled = [group(brow), group(eyes), group(mouth)]
  const hidden = new Set<number | null>()
  if (preset === zunko) {
    controlled.push(group('!ほっぺ'))
    hidden.add(raster('涙'))
    hidden.add(raster('汗'))
  }
  if (preset === mochiko) controlled.push(group('顔/表情'))
  if (preset === hau) hidden.add(raster('マスクとアイシールド'))
  const base = layers.filter(l => l.kind === 'raster' && !hidden.has(l.id) && isEffectivelyVisible(l, byId) &&
    !controlled.some(id => id !== null && isDescendantOf(l, id, byId))).map(l => l.id)

  const [normalBrow, normalEye, normalMouth] = poses.neutral
  const slot = (name: string) => raster(mouth + '/' + name)
  const closed = slot(normalMouth)
  const eyeIds = (eye: PortraitPose[1]) => typeof eye === 'string'
    ? [raster(eyes + '/' + eye)]
    : [raster(eyes + '/*目セット/' + eye[0]), raster(eyes + '/*目セット/!黒目/' + eye[1])]
  const selections = {} as PsdSelections
  for (const expression of PSD_EXPRESSIONS) {
    const [b, e, m] = poses[expression]
    const selected = eyeIds(e)
    const ids = [
      ...base,
      raster(brow + '/' + b) ?? raster(brow + '/' + normalBrow),
      ...(selected.includes(null) ? eyeIds(normalEye) : selected),
      slot(m) ?? closed
    ]
    if (preset === zunko) {
      ids.push((expression === 'shy' ? raster('!ほっぺ/*赤面') : null) ?? raster('!ほっぺ/*ほっぺ基本'))
      if (expression === 'sad') ids.push(raster('涙'))
      if (expression === 'worried') ids.push(raster('汗'))
    }
    if (preset === mochiko) {
      if (expression === 'shy') ids.push(raster('顔/表情/*赤面'))
      if (expression === 'sad') ids.push(raster('顔/表情/*涙'))
    }
    selections[expression] = ids.filter(id => id !== null)
  }
  return {
    ...rig, selections,
    mouth: { group: group(mouth), closed, half: slot(preset.speech[0]) ?? closed, open: slot(preset.speech[1]) ?? closed },
    eyes: { group: group(eyes), closed: raster(eyes + '/' + preset.blink),
      closedShapes: preset.closedShapes?.map(name => raster(eyes + '/' + name)).filter(id => id !== null) }
  }
}
