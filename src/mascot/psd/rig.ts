export interface PsdLayerManifest {
  canvas: { w: number; h: number }
  /** Array order is bottom to top: the first layer is the lowest. */
  layers: Array<{
    id: number
    name: string
    path: string[]
    kind: 'group' | 'raster'
    radio: boolean
    forced: boolean
    defaultVisible: boolean
    clippingBase?: number
    parentId?: number
    bounds: { left: number; top: number; width: number; height: number }
    opacity: number
    blendMode: string
  }>
}

import {
  PSD_EXPRESSION_FALLBACK,
  type PsdEmotionExpression,
  type PsdExpression,
  type PsdSelections
} from './expressions.ts'
import { applyPsdRigPreset, detectHau } from './rigPresets.ts'

export type { PsdExpression, PsdSelections }

export interface PsdRig {
  version: 1
  selections: PsdSelections
  mouth: { group: number | null; closed: number | null; half: number | null; open: number | null }
  eyes: { group: number | null; closed: number | null; requireSelection?: boolean; closedShapes?: number[] }
}

export interface PsdFrame {
  blink: boolean
  mouthStage: PsdMouthStage
}

export type PsdMouthStage = 0 | 1 | 2

/**
 * Boundary i sits between stage i and stage i + 1. A stage rises at
 * `value >= rise` and falls at `value < fall`. `fall` below `rise` holds the
 * stage inside that band (hysteresis); equal values mean no width.
 */
export const PSD_MOUTH_STAGE_THRESHOLDS: ReadonlyArray<{ readonly rise: number; readonly fall: number }> = [
  { rise: 0.15, fall: 0.10 },
  { rise: 0.55, fall: 0.55 }
]

export const PSD_YUKARI_MOUTH_STAGE_THRESHOLDS: ReadonlyArray<{ readonly rise: number; readonly fall: number }> = [
  { rise: 0.15, fall: 0.10 },
  { rise: 0.55, fall: 0.52 }
]

export const PSD_YUKARI_MOUTH_OPEN_HOLD_MS = 24

export const resolvePsdMouthStage = (
  mouthOpen: number,
  previous: PsdMouthStage | null,
  thresholds = PSD_MOUTH_STAGE_THRESHOLDS
): PsdMouthStage => {
  const value = Number.isFinite(mouthOpen) ? mouthOpen : 0
  let stage = previous ?? 0
  while (stage < thresholds.length && value >= thresholds[stage].rise) stage += 1
  while (stage > 0 && value < thresholds[stage - 1].fall) stage -= 1
  return stage as PsdMouthStage
}

/**
 * A talking mouth stays open until its value has stayed below the closing
 * threshold this long, so a short dip between syllables does not flash the
 * closed mouth for a frame or two.
 */
export const PSD_MOUTH_CLOSE_HOLD_MS = 60
/** Lip sync sends 0 below its noise floor: silence and the end of speech close at once. */
export const PSD_MOUTH_SILENCE = 0.02

export interface PsdMouthStageTracker {
  stage: PsdMouthStage
  /** How long the value has wanted the closed stage, or null when it does not. */
  closingForMs: number | null
  yukari: boolean
  /** How long the mouth has stayed at the fully open stage. */
  openForMs: number
}

export const createPsdMouthStageTracker = (yukari = false): PsdMouthStageTracker => ({
  stage: 0, closingForMs: null, yukari, openForMs: 0
})

export const advancePsdMouthStage = (
  tracker: PsdMouthStageTracker,
  mouthOpen: number,
  deltaMs: number
): PsdMouthStage => {
  const value = Number.isFinite(mouthOpen) ? mouthOpen : 0
  const elapsed = Number.isFinite(deltaMs) ? Math.max(0, deltaMs) : 0
  const thresholds = tracker.yukari ? PSD_YUKARI_MOUTH_STAGE_THRESHOLDS : PSD_MOUTH_STAGE_THRESHOLDS
  if (value < PSD_MOUTH_SILENCE) {
    tracker.stage = 0
    tracker.closingForMs = null
    tracker.openForMs = 0
    return 0
  }
  const next = resolvePsdMouthStage(value, tracker.stage, thresholds)
  if (next === 0 && tracker.stage > 0) {
    tracker.openForMs = 0
    tracker.closingForMs = tracker.closingForMs === null ? 0 : tracker.closingForMs + elapsed
    // While the close is held, a fall from the open stage still shows the half one.
    tracker.stage = tracker.closingForMs >= PSD_MOUTH_CLOSE_HOLD_MS ? 0 : 1
    if (tracker.stage === 0) tracker.closingForMs = null
    return tracker.stage
  }
  tracker.closingForMs = null
  if (!tracker.yukari) {
    tracker.openForMs = 0
    tracker.stage = next
    return next
  }
  if (tracker.stage === 2 && next === 1) {
    tracker.openForMs += elapsed
    if (tracker.openForMs < PSD_YUKARI_MOUTH_OPEN_HOLD_MS) {
      tracker.stage = 2
      return 2
    }
    tracker.openForMs = 0
    tracker.stage = 1
    return 1
  }
  if (next === 2) {
    tracker.openForMs = tracker.stage === 2 ? tracker.openForMs + elapsed : 0
    tracker.stage = 2
    return 2
  }
  tracker.openForMs = 0
  tracker.stage = next
  return next
}

export interface PsdToolName {
  name: string
  radio: boolean
  forced: boolean
  flipX: boolean
  flipY: boolean
  modifiers: string[]
}

export const parsePsdToolName = (source: string): PsdToolName => {
  let name = source.trim()
  let radio = false
  let forced = false
  while (/^[*!]/u.test(name)) {
    radio ||= name[0] === '*'
    forced ||= name[0] === '!'
    name = name.slice(1)
  }
  const modifiers: string[] = []
  while (true) {
    const match = /:(flipxy|flipx|flipy)$/i.exec(name)
    if (!match) break
    modifiers.unshift(match[1].toLowerCase())
    name = name.slice(0, match.index)
  }
  return {
    name: name.trim(), radio, forced,
    flipX: modifiers.includes('flipx') || modifiers.includes('flipxy'),
    flipY: modifiers.includes('flipy') || modifiers.includes('flipxy'),
    modifiers
  }
}

type ManifestLayer = PsdLayerManifest['layers'][number]
const nameOf = (layer: ManifestLayer): string => parsePsdToolName(layer.name).name
const everyInChain = (
  layer: ManifestLayer, byId: Map<number, ManifestLayer>, accepts: (node: ManifestLayer) => boolean
): boolean => {
  let current: ManifestLayer | undefined = layer
  const seen = new Set<number>()
  while (current) {
    if (seen.has(current.id) || !accepts(current)) return false
    seen.add(current.id)
    if (current.parentId === undefined) return true
    current = byId.get(current.parentId)
  }
  return false
}
const isEffectivelyVisible = (layer: ManifestLayer, byId: Map<number, ManifestLayer>): boolean =>
  everyInChain(layer, byId, node => node.defaultVisible)
const MOUTH = /口|くち|mouth/iu
// Zundamon-style mouths are named by sound, not by a stage word. Whole-name match only, so "お" never
// hits "おはよう". By name meaning alone: 閉じ = hummed/closed (んー, むふ, むー); 半開き = short "ho"/"o"
// (ほあ, ほー, お); 開き = long open vowel (ほあー, んあー, あ, わー). "ほあー" is open, not closed: its
// "あー" is a held open vowel (the sizes of its layers agree, but the image itself is not checked).
// Each list is in preference order, so the pick does not depend on layer order.
const MOUTH_CLOSED_NAMES = ['んー', 'むふ', 'むー']
const MOUTH_HALF_NAMES = ['ほあ', 'ほー', 'お']
const MOUTH_OPEN_NAMES = ['ほあー', 'んあー', 'あー', 'あ', 'わー']
// NFKC folds half-width kana and "ｰ" into "ー"; katakana is folded to hiragana; "〜"/"～"/"~" are the same
// stretch mark in layer names; NFKC turns "～" into "~", so this runs after it.
const soundName = (layer: ManifestLayer): string =>
  nameOf(layer).normalize('NFKC').replace(/^[*!\s]+/u, '').trim().replace(/[〜～~]/gu, 'ー')
    .replace(/[\u30A1-\u30F6]/gu, (kana) => String.fromCharCode(kana.charCodeAt(0) - 0x60))
// A character folder such as 四国めたん must never become the blink group.
const EYE = /目|^め$|eye/iu
const CLOSED = /閉|とじ|閉じ|close|shut/iu
const HALF = /半|なか|中|half/iu
const OPEN = /開|あけ|open/iu
// Words are matched on the layer name with the PSDTool prefix removed. Each addition below was read off
// the real Zundamon V3.2 layer names; the reason is next to it.
// ほほえみ/微笑 = a smiling mouth, にっこり = a smiling eye, ^^ = the happy closed-arc eye.
const HAPPY = /ごきげん眉|にこ|ニコ|笑|嬉|喜|happy|smile|ほほえみ|微笑|にっこり|\^\^/iu
const THINKING = /困|考|悩|thinking|think|worried/iu
const NEUTRAL = /通常|普通|ふつう|基本|標準|neutral|normal|default/iu
// あは = an open laughing mouth, >< = eyes squeezed shut in a big laugh.
const LAUGH = /大笑|爆笑|laugh|あは|></iu
// 〇〇/○○ = wide round eyes, 上がり眉 = raised brows, うわー/うわあ = a startled mouth.
const SURPRISED = /驚|びっくり|ビックリ|surprise|〇〇|○○|上がり眉|うわー|うわあ/iu
const SAD = /悲|泣|涙|sad|cry/iu
// 青ざめ = a pale face, 汗 = a sweat drop, うへえ/うへー = a groaning mouth. 汗多め (heavy sweat) is
// left out on purpose: it is too strong for a mild worry.
const WORRIED = /困|焦|worried|troubled|青ざめ|汗(?!多)|うへ[えー]/iu
// "むす" alone would match "むすめ"; "照" alone would match "照り" (shine).
const ANGRY = /おこ眉|怒|むすっ|ムスッ|angry/iu
// ほっぺ赤め = reddened cheeks, えへ = a bashful-laugh mouth.
const SHY = /照れ|てれ|テレ|恥|赤面|shy|ほっぺ赤め|えへ/iu
// Not covered on purpose (no single emotion fits, or they only look right with a specific rig):
// ジト目 (half-lidded), 枝豆萎え / 枝豆立ち (sprout posture), 下眼瞼 (lower lid), かげり (shadow),
// にやり (smirk), Δ, UU, なごみ目. They stay as the PSD's own default or in a preset table.
// Eyes that are already a closed shape; a blink must not swap them for the plain closed eye.
const CLOSED_SHAPE_EYE = /にっこり|\^\^|><|UU|なごみ|閉/u
const EMOTION_PATTERNS: ReadonlyArray<readonly [PsdEmotionExpression, RegExp]> = [
  ['laugh', LAUGH], ['surprised', SURPRISED], ['sad', SAD],
  ['worried', WORRIED], ['angry', ANGRY], ['shy', SHY]
]

export const inferPsdRig = (manifest: PsdLayerManifest): PsdRig => {
  const byId = new Map(manifest.layers.map((layer) => [layer.id, layer]))
  // Hidden rasters and radio alternatives are selectable, but ordinary hidden folders stay closed.
  const layers = manifest.layers.filter(layer => everyInChain(layer, byId,
    node => node.kind !== 'group' || node.radio || node.defaultVisible))
  const inside = (layer: ManifestLayer, group: number | null): boolean => {
    if (group === null) return false
    let parent = layer.parentId
    const seen = new Set<number>()
    while (parent !== undefined && !seen.has(parent)) {
      if (parent === group) return true
      seen.add(parent)
      parent = byId.get(parent)?.parentId
    }
    return false
  }
  // A hidden radio group that carries its own eye or mouth group is another head pose. Poses such as
  // *頭_上向き / *頭_正面向き differ in posture, not in expression, so nothing under them is collected,
  // and their eye / mouth groups are never picked as the slots either.
  const alternativeHeads = layers.filter((layer) => layer.kind === 'group' && layer.radio &&
    !isEffectivelyVisible(layer, byId) && layers.some((other) => other.kind === 'group' &&
      (EYE.test(nameOf(other)) || MOUTH.test(nameOf(other))) && inside(other, layer.id)))
  const inAlternativeHead = (layer: ManifestLayer): boolean =>
    alternativeHeads.some((head) => inside(layer, head.id))
  // A group that is shown by default beats a hidden twin (another head pose has its own eyes and mouth).
  const matchingGroup = (pattern: RegExp, exact: RegExp): number | null => {
    const hits = layers.filter((layer) => layer.kind === 'group' && pattern.test(nameOf(layer)) &&
      !inAlternativeHead(layer) && everyInChain(layer, byId,
        node => parsePsdToolName(node.name).modifiers.length === 0))
    const visible = hits.filter(layer => isEffectivelyVisible(layer, byId))
    const candidates = visible.length ? visible : hits
    return (candidates.find(layer => exact.test(nameOf(layer))) ?? candidates[0])?.id ?? null
  }
  const mouthGroup = matchingGroup(MOUTH, /^(口|くち|mouth)$/iu)
  const eyesGroup = matchingGroup(EYE, /^(目|め|eyes?)$/iu)
  const mouthParts = layers.filter((layer) => layer.kind === 'raster' && !inAlternativeHead(layer) &&
    (inside(layer, mouthGroup) || (mouthGroup === null && MOUTH.test(nameOf(layer)))))
  // Like the preset name matching, keep directional alternatives out of the ordinary mouth slots.
  const mouthCandidates = mouthParts.filter(layer => everyInChain(layer, byId,
    node => parsePsdToolName(node.name).modifiers.length === 0))
  const eyeParts = layers.filter((layer) => layer.kind === 'raster' && !inAlternativeHead(layer) &&
    (inside(layer, eyesGroup) || (eyesGroup === null && EYE.test(nameOf(layer)))))
  const find = (parts: ManifestLayer[], pattern: RegExp): number | null =>
    parts.find((layer) => pattern.test(nameOf(layer)))?.id ?? null
  const bySound = (names: readonly string[], taken: Array<number | null>): number | null => {
    for (const name of names) {
      const hit = mouthCandidates.find((layer) => soundName(layer) === name && !taken.includes(layer.id))
      if (hit) return hit.id
    }
    return null
  }
  const wordClosed = find(mouthCandidates, CLOSED)
  const wordHalf = find(mouthCandidates, HALF)
  const wordOpen = find(mouthCandidates.filter((layer) => !HALF.test(nameOf(layer))), OPEN)
  const soundClosed = wordClosed ?? bySound(MOUTH_CLOSED_NAMES, [wordHalf, wordOpen])
  const half = wordHalf ?? bySound(MOUTH_HALF_NAMES, [soundClosed, wordOpen])
  const open = wordOpen ?? bySound(MOUTH_OPEN_NAMES, [soundClosed, half])
  const soundNamed = (layer: ManifestLayer): boolean => MOUTH_HALF_NAMES.includes(soundName(layer)) ||
    MOUTH_OPEN_NAMES.includes(soundName(layer))
  const mouth = {
    group: mouthGroup,
    closed: soundClosed ?? mouthCandidates.find((layer) => !OPEN.test(nameOf(layer)) && !HALF.test(nameOf(layer)) &&
      !soundNamed(layer) && layer.id !== half && layer.id !== open)?.id ?? null,
    half,
    open
  }
  const eyes = { group: eyesGroup, closed: find(eyeParts, CLOSED) }
  const slotIds = new Set<number>([mouth.closed, mouth.half, mouth.open, eyes.closed]
    .filter((id): id is number => id !== null))
  const isPart = (layer: ManifestLayer): boolean => mouthParts.includes(layer) || eyeParts.includes(layer)
  // Eye and mouth rasters can be emotion variants (にっこり, ほほえみ), but a name that is only neutral
  // (基本目 x 8) stays out: those are the PSD's own default and remain in the base when shown.
  const isCandidate = (layer: ManifestLayer): boolean => layer.kind === 'raster' &&
    layer.path[0] !== '記号' &&
    !slotIds.has(layer.id) && !inAlternativeHead(layer)
  const matchesCore = (layer: ManifestLayer): boolean => HAPPY.test(nameOf(layer)) ||
    THINKING.test(nameOf(layer)) || (!isPart(layer) && NEUTRAL.test(nameOf(layer)))
  const matchesEmotion = (layer: ManifestLayer): boolean =>
    EMOTION_PATTERNS.some(([, pattern]) => pattern.test(nameOf(layer)))
  const neutralParents = new Set(layers
    .filter((layer) => layer.kind === 'raster' && !slotIds.has(layer.id) && NEUTRAL.test(nameOf(layer)))
    .map((layer) => layer.parentId ?? -1))
  // A visible emotion-named layer with no neutral sibling (a blush, a shine)
  // is decoration: it stays in the base so every expression keeps it.
  // Decided before the core overlap check: "照れ笑い" also matches HAPPY.
  const staysInBase = (layer: ManifestLayer): boolean => matchesEmotion(layer) &&
    isEffectivelyVisible(layer, byId) && !neutralParents.has(layer.parentId ?? -1)
  const variants = layers.filter((layer) => isCandidate(layer) && !staysInBase(layer) &&
    (matchesCore(layer) || matchesEmotion(layer)))
  const base = layers.filter((layer) => layer.kind === 'raster' && isEffectivelyVisible(layer, byId) &&
    !mouthParts.includes(layer) && !variants.includes(layer) && layer.id !== eyes.closed &&
    !inAlternativeHead(layer)).map((layer) => layer.id)
  const variantGroups = new Map<number, ManifestLayer[]>()
  for (const layer of variants) {
    const key = layer.parentId ?? -1
    const group = variantGroups.get(key) ?? []
    group.push(layer)
    variantGroups.set(key, group)
  }
  const withVariants = (pattern: RegExp): number[] => {
    const result = [...base]
    const replacedParents = new Set<number>()
    const chosen = new Set<number>()
    const lost = new Set<number>()
    for (const [parentKey, group] of variantGroups) {
      const matching = pattern === NEUTRAL ? [] : group.filter((layer) => pattern.test(nameOf(layer)))
      const fallback = group.filter((layer) => NEUTRAL.test(nameOf(layer)) && isEffectivelyVisible(layer, byId))
      // An emotion variant replaces the radio sibling the PSD shows by default (基本目 -> にっこり), and
      // when the choice is a group (普通目 -> 黒目 vs 笑い目 -> にっこり) everything below that sibling.
      // Neutral and the fallback path keep it: the PSD default wins there.
      if (matching.length > 0) {
        replacedParents.add(parentKey)
        for (const layer of matching) chosen.add(layer.id)
      }
      result.push(...(matching.length > 0 ? matching : fallback).map((layer) => layer.id))
    }
    // A branch that holds a chosen variant is never replaced, so radio siblings that both carry one
    // (the resolver then keeps the default-visible one) do not remove each other's layers.
    const branches = new Set<number>()
    for (const id of chosen) {
      const seen = new Set<number>()
      for (let node = byId.get(id); node && !seen.has(node.id);
        node = node.parentId === undefined ? undefined : byId.get(node.parentId)) {
        seen.add(node.id)
        branches.add(node.id)
      }
    }
    for (const id of branches) {
      const node = byId.get(id)!
      if (!node.radio) continue
      for (const other of layers) {
        if (other.radio && other.id !== node.id && other.parentId === node.parentId && !branches.has(other.id)) {
          lost.add(other.id)
        }
      }
    }
    // Applied after every group is added, so a layer of a replaced branch listed after its variant
    // (a neutral fallback of another group) cannot bring that branch back.
    const underLost = (id: number): boolean => {
      const seen = new Set<number>()
      for (let node = byId.get(id); node && !seen.has(node.id);
        node = node.parentId === undefined ? undefined : byId.get(node.parentId)) {
        seen.add(node.id)
        if (lost.has(node.id)) return true
      }
      return false
    }
    return result.filter((id) => {
      if (chosen.has(id)) return true
      const sibling = byId.get(id)
      return !(sibling?.radio && replacedParents.has(sibling.parentId ?? -1)) && !underLost(id)
    })
  }
  const selections: PsdSelections = {
    neutral: withVariants(NEUTRAL), happy: withVariants(HAPPY), thinking: withVariants(THINKING)
  }
  // An emotion key exists only when some variant layer carries its name, so
  // the rounding target applies to every other emotion.
  for (const [emotion, pattern] of EMOTION_PATTERNS) {
    if (variants.some((layer) => pattern.test(nameOf(layer)))) selections[emotion] = withVariants(pattern)
  }
  const generic: PsdRig = {
    version: 1,
    selections,
    mouth, eyes
  }
  return applyPsdRigPreset({ ...manifest, layers }, generic, manifest)
}

export const resolvePsdVisibleLayers = (
  manifest: PsdLayerManifest,
  rig: PsdRig,
  frame: PsdFrame,
  expression: PsdExpression
): number[] => {
  const layers = manifest.layers
  const byId = new Map(layers.map((layer) => [layer.id, layer]))
  const fallback = PSD_EXPRESSION_FALLBACK[expression as PsdEmotionExpression]
  const chosen = rig.selections[expression] ?? rig.selections[fallback]
  const neutral = rig.selections.neutral
  const defaults = layers.filter((layer) => layer.kind === 'raster' && isEffectivelyVisible(layer, byId))
    .map((layer) => layer.id)
  const used = chosen?.length ? chosen : neutral?.length ? neutral : defaults
  const visible = new Set<number>(used)
  const isDescendantOf = (layer: ManifestLayer, ancestor: number): boolean => {
    let parent = layer.parentId
    const seen = new Set<number>()
    while (parent !== undefined && !seen.has(parent)) {
      if (parent === ancestor) return true
      seen.add(parent)
      parent = byId.get(parent)?.parentId
    }
    return false
  }
  const { closed: closedMouth, half: halfMouth, open: openMouth, group: mouthGroup } = rig.mouth
  for (const id of [closedMouth, halfMouth, openMouth]) if (id !== null) visible.delete(id)
  // A mouth raster in the selection that is not one of the three stage slots is the face's own
  // resting mouth (a smile, "ho"). It is drawn while the mouth is closed. A forced layer (a shadow) is
  // only decoration of the group, so it does not stand in for the mouth.
  const selectedMouth = mouthGroup === null ? [] : used.filter((id) => {
    const item = byId.get(id)
    return item !== undefined && item.kind === 'raster' && !item.forced && id !== closedMouth &&
      id !== halfMouth && id !== openMouth && isDescendantOf(item, mouthGroup)
  })
  const stage = frame.mouthStage
  const closedStage = stage === 0
  // A laugh can use its fully open talking mouth even while speech is silent.
  const laughMouth = expression === 'laugh' && openMouth !== null && chosen?.includes(openMouth)
    ? openMouth : null
  // An unset stage is drawn by the nearest set one (a rig with only a closed
  // layer must still show a mouth while talking).
  const mouth = closedStage ? (selectedMouth.length > 0 ? null : (laughMouth ?? closedMouth ?? halfMouth ?? openMouth))
    : stage === 1 ? (halfMouth ?? openMouth ?? closedMouth)
      : (openMouth ?? halfMouth ?? closedMouth)
  // While talking the stage slot replaces every other mouth, as a blink replaces the open eye. This holds
  // even when no stage slot is set: the selected resting mouth must not stay on a talking face.
  if (!closedStage && mouthGroup !== null) {
    for (const layer of layers) {
      if (layer.kind === 'raster' && !layer.forced && isDescendantOf(layer, mouthGroup)) visible.delete(layer.id)
    }
  }
  // PSDTool の口・閉じ目は単一ラスタまたは差分グループ。
  // グループ内の既定と強制表示を展開し、後段の radio 判定に渡す。
  const revealSlot = (id: number) => {
    visible.add(id)
    if (byId.get(id)?.kind !== 'group') return
    const pending = [id]
    const seen = new Set<number>()
    while (pending.length) {
      const parent = pending.pop()!
      if (seen.has(parent)) continue
      seen.add(parent)
      for (const layer of layers) {
        if (layer.parentId !== parent || !layer.defaultVisible) continue
        visible.add(layer.id)
        if (layer.kind === 'group') pending.push(layer.id)
      }
    }
  }
  if (mouth !== null) revealSlot(mouth)
  const { group: eyesGroup, closed: closedEye } = rig.eyes
  const hasEyes = eyesGroup !== null && closedEye !== null &&
    byId.get(eyesGroup)?.kind === 'group' && isDescendantOf(byId.get(closedEye)!, eyesGroup)
  let closedEyeRadio: number | null = null
  if (hasEyes) {
    let parent = byId.get(closedEye!)?.parentId
    const seen = new Set<number>()
    while (parent !== undefined && parent !== eyesGroup && !seen.has(parent)) {
      seen.add(parent)
      const ancestor = byId.get(parent)
      if (!ancestor) break
      if (ancestor.radio) {
        closedEyeRadio = parent
        break
      }
      parent = ancestor.parentId
    }
  }
  // A face whose eye is already a closed shape (^^, ><, なごみ) does not blink: swapping it
  // for the plain closed eye changes the shape completely. The shape may be named by
  // the raster or by a group between it and the eye group, and only the eye that is finally shown
  // counts, so it is judged on the resting result (a radio loser must not stop the blink).
  const shapeNamed = (item: ManifestLayer): boolean => {
    let node: ManifestLayer | undefined = item
    const seen = new Set<number>()
    while (node !== undefined && node.id !== eyesGroup && !seen.has(node.id)) {
      if (rig.eyes.closedShapes?.includes(node.id) || CLOSED_SHAPE_EYE.test(nameOf(node))) return true
      seen.add(node.id)
      node = node.parentId === undefined ? undefined : byId.get(node.parentId)
    }
    return false
  }
  const closedShapeEye = hasEyes && frame.blink &&
    resolvePsdVisibleLayers(manifest, rig, { ...frame, blink: false }, expression).some((id) => {
      const item = byId.get(id)
      return item !== undefined && item.kind === 'raster' && id !== closedEye && isDescendantOf(item, eyesGroup!) &&
        (closedEyeRadio === null || !isDescendantOf(item, closedEyeRadio)) && shapeNamed(item)
    })
  const blinking = hasEyes && frame.blink && !closedShapeEye &&
    (!rig.eyes.requireSelection || used.some(id => isDescendantOf(byId.get(id)!, eyesGroup)))
  if (hasEyes) {
    visible.delete(closedEye)
    if (blinking) {
      for (const layer of layers) {
        if (layer.kind === 'raster' && !layer.forced && layer.id !== closedEye && isDescendantOf(layer, eyesGroup))
          visible.delete(layer.id)
      }
      revealSlot(closedEye)
    }
  }
  const priorities = new Map<number, number>()
  // A forced layer never lifts the radio branch above it: it is always shown with its branch, so it
  // must not decide which branch wins (a forced white of the open eye must not beat the closed eye).
  for (const id of visible) priorities.set(id, byId.get(id)?.forced ? 0 : 1)
  if (mouth !== null) priorities.set(mouth, 2)
  if (hasEyes && blinking) priorities.set(closedEye, 2)
  if (hasEyes && !blinking) {
    // A selected closed-eye radio group may still be present after its raster is hidden.
    // Prefer the visible eye rasters so that group's empty branch cannot win the radio choice.
    for (const id of visible) {
      const layer = byId.get(id)
      if (layer?.kind === 'raster' && isDescendantOf(layer, eyesGroup!) &&
          (closedEyeRadio === null || !isDescendantOf(layer, closedEyeRadio))) priorities.set(id, 2)
    }
  }
  const addAncestors = (): void => {
    for (const id of [...visible]) {
      let parent = byId.get(id)?.parentId
      const seen = new Set<number>()
      while (parent !== undefined && byId.has(parent) && !seen.has(parent)) {
        visible.add(parent)
        priorities.set(parent, Math.max(priorities.get(parent) ?? 0, priorities.get(id) ?? 0))
        seen.add(parent)
        parent = byId.get(parent)?.parentId
      }
    }
  }
  addAncestors()
  // A forced layer cannot activate a hidden or unselected radio ancestor.
  for (const layer of layers) {
    if (!layer.forced) continue
    // Hidden flip variants are directional alternatives; forcing them would overlay both versions.
    if (layer.kind === 'raster' && !layer.defaultVisible &&
        parsePsdToolName(layer.name).modifiers.length > 0) continue
    let shown = true
    let parent = layer.parentId
    const seen = new Set<number>()
    while (parent !== undefined && !seen.has(parent)) {
      seen.add(parent)
      const ancestor = byId.get(parent)
      if (!ancestor) break
      if ((ancestor.radio || !ancestor.defaultVisible) && !visible.has(parent)) shown = false
      parent = ancestor.parentId
    }
    if (!shown) continue
    visible.add(layer.id)
    priorities.set(layer.id, 0)
  }
  addAncestors()
  // Same priority: the layer the PSD shows by default, then the later one.
  const radioByParent = new Map<number | undefined, ManifestLayer>()
  for (const layer of layers) {
    if (!layer.radio || !visible.has(layer.id)) continue
    const previous = radioByParent.get(layer.parentId)
    if (!previous) {
      radioByParent.set(layer.parentId, layer)
      continue
    }
    const next = priorities.get(layer.id) ?? 0
    const last = priorities.get(previous.id) ?? 0
    if (next > last || (next === last && (layer.defaultVisible || !previous.defaultVisible)))
      radioByParent.set(layer.parentId, layer)
  }
  const excluded = layers.filter((layer) => layer.radio && visible.has(layer.id) &&
    radioByParent.get(layer.parentId)?.id !== layer.id).map((layer) => layer.id)
  for (const layer of layers) if (excluded.some((id) => layer.id === id || isDescendantOf(layer, id)))
    visible.delete(layer.id)
  return layers.filter((layer) => visible.has(layer.id)).map((layer) => layer.id)
}

export interface PsdOutfit {
  id: string
  label: string
  groupId: number | null
  layerId: number
}

const outfitHeading = /^(服|服装|衣装|outfits?|costumes?)$/
const facialPart = /顔|表情|眉|まゆ|記号|頭|ほっぺ|face|expression|brow|symbol|head/iu
const hauOutfits = ['*標準防護具', '*いつもの服']
const defaultOutfitBranchRig: PsdRig = {
  version: 1, selections: { neutral: [], happy: [], thinking: [] },
  mouth: { group: null, closed: null, half: null, open: null }, eyes: { group: null, closed: null }
}

// Isolate the branch so only its root is lifted. Empty selections ask the
// existing resolver for PSD defaults, including radio and forced visibility.
function visibleOutfitLayers(manifest: PsdLayerManifest, branch: Map<number, number>,
  root: number, images?: ReadonlyMap<number, unknown>) {
  const byId = new Map(manifest.layers.map(l => [l.id, l]))
  const layers = manifest.layers.filter(l => branch.get(l.id) === root)
    .map(l => l.id === root ? { ...l, parentId: undefined, defaultVisible: true } : l)
  const visible = new Set(resolvePsdVisibleLayers({ ...manifest, layers }, defaultOutfitBranchRig,
    { mouthStage: 0, blink: false }, 'neutral'))
  const { w, h } = manifest.canvas
  // The compositor clips individual rasters. Descendants cannot draw independently
  // of a clipped group, even when the group's base is in the same outfit branch.
  const drawable = new Set(layers.filter(l => {
    const { left, top, width, height } = l.bounds
    return l.kind === 'raster' && visible.has(l.id) && l.opacity > 0 && (!images || images.has(l.id)) &&
      Math.min(w, left + width) > Math.max(0, left) &&
      Math.min(h, top + height) > Math.max(0, top) &&
      everyInChain(l, byId, node => node.kind !== 'group' || node.clippingBase === undefined)
  }).map(l => l.id))
  return layers.filter(l => drawable.has(l.id) &&
    (l.clippingBase === undefined || drawable.has(l.clippingBase)))
}

// Keep the whole sibling set even when an individual path cannot be saved.
// Otherwise switching away from an invalid default would leave it on screen.
function outfitGroups(manifest: PsdLayerManifest) {
  const { layers } = manifest
  const byId = new Map(layers.map(l => [l.id, l]))
  const paths = new Map<string, number>()
  for (const l of layers) {
    const path = JSON.stringify(l.path)
    paths.set(path, (paths.get(path) ?? 0) + 1)
  }
  const groups: { choices: PsdOutfit[]; branch: Map<number, number> }[] = []
  const occupied = new Set<number>()
  const normal = (l: ManifestLayer) => !parsePsdToolName(l.name).modifiers.length
  const safe = (l: ManifestLayer) => {
    const name = nameOf(l).normalize('NFKC')
    return !facialPart.test(name) && !EYE.test(name) && !MOUTH.test(name)
  }
  const encoder = new TextEncoder()

  function add(roots: ManifestLayer[], groupId: number | null, siblings: ManifestLayer[]) {
    if (roots.length < 2) return
    const branch = new Map<number, number>()
    const names = new Set(roots.map(nameOf))
    const radioGroup = groupId !== null && roots[0].radio
    const flipped = siblings.filter(l => !l.forced && !normal(l) && l.radio === roots[0].radio &&
      (radioGroup || names.has(nameOf(l))))
    for (const root of [...roots, ...flipped]) branch.set(root.id, root.id)
    for (const l of layers) {
      const parent = l.parentId === undefined ? undefined : branch.get(l.parentId)
      if (parent !== undefined) branch.set(l.id, parent)
    }
    for (const l of layers) {
      if (branch.has(l.id) && !safe(l)) return
      if (l.clippingBase !== undefined && branch.get(l.id) !== branch.get(l.clippingBase)) return
    }
    const choices: PsdOutfit[] = []
    for (const root of roots) {
      const id = JSON.stringify(root.path)
      const label = nameOf(root)
      if (!label || paths.get(id) !== 1 || root.path.some(part => /\p{Cc}/u.test(part)) ||
          encoder.encode(id).length > 256) continue
      if (!visibleOutfitLayers(manifest, branch, root.id).length) continue
      choices.push({ id, label, groupId, layerId: root.id })
    }
    if (choices.length < 2) return
    groups.push({ choices, branch })
    for (const id of branch.keys()) occupied.add(id)
  }

  if (detectHau(manifest)) {
    const siblings = layers.filter(l => l.parentId === undefined)
    const roots = siblings.filter(l => hauOutfits.includes(l.name))
    if (roots.length === 2 && roots.every(l => l.kind === 'group')) add(roots, null, siblings)
  }
  for (const heading of layers) {
    if (heading.kind !== 'group' || occupied.has(heading.id) ||
        !outfitHeading.test(nameOf(heading).normalize('NFKC').toLowerCase()) ||
        !everyInChain(heading, byId, l => l.defaultVisible && normal(l) && safe(l) && !l.radio)) continue
    const direct = layers.filter(l => l.parentId === heading.id)
    if (direct.some(l => l.forced && l.radio)) continue
    const ordinary = direct.filter(normal)
    if (!ordinary.every(safe)) continue
    const children = ordinary.filter(l => !l.forced)
    const radios = children.filter(l => l.radio)
    if (radios.length) add(radios, heading.id, direct)
    else if (children.every(l => l.kind === 'group') && children.filter(l => l.defaultVisible).length === 1)
      add(children, heading.id, direct)
  }
  return groups
}

export function extractPsdOutfits(manifest: PsdLayerManifest): PsdOutfit[] {
  const choices = new Map(outfitGroups(manifest).flatMap(g => g.choices).map(c => [c.layerId, c]))
  return manifest.layers.flatMap(l => choices.get(l.id) ?? [])
}

// The original rig has already generated all poses. Replace only the clothing
// subtree, resolving its own radio/forced layers once, outside the frame loop.
export function applyPsdOutfitOverride(manifest: PsdLayerManifest, rig: PsdRig,
  frames: Map<string, number[]>, outfit: string, images: ReadonlyMap<number, unknown>) {
  const group = outfitGroups(manifest).find(g => g.choices.some(c => c.id === outfit))
  if (!group) return
  const { branch, choices } = group
  const { layerId: root } = choices.find(c => c.id === outfit)!
  const { mouth, eyes } = rig
  const slots = [mouth.group, mouth.closed, mouth.half, mouth.open, eyes.group, eyes.closed, ...(eyes.closedShapes ?? [])]
  if (slots.some(id => id !== null && branch.has(id))) return
  // A part switched by an expression (including preset symbols) is not clothing.
  const neutral = new Set(rig.selections.neutral)
  for (const selection of Object.values(rig.selections)) {
    const pose = new Set(selection)
    for (const id of branch.keys()) if (neutral.has(id) !== pose.has(id)) return
  }
  const selected = visibleOutfitLayers(manifest, branch, root, images)
  if (!selected.length) return
  for (const [key, ids] of frames) {
    const keep = new Set(ids.filter(id => !branch.has(id)))
    for (const l of selected) keep.add(l.id)
    frames.set(key, manifest.layers.filter(l => keep.has(l.id)).map(l => l.id))
  }
}
