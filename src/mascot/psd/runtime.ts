import { assetUrl, type Model } from '../live2d/contract.ts'
import { mapParameters, DEFAULT_RIG, type Animation } from '../live2d/paramMapping.ts'
import type { LayoutInset } from '../live2d/renderer'
import type { MascotExpression, MascotId } from '../../lib/ipc.ts'
import type { PsdAssets } from './decode.ts'
import { createLayerAdapter } from './layerAdapter.ts'
import { advancePsdMouthStage, createPsdMouthStageTracker } from './rig.ts'

export interface PsdMotion {
  readonly scaleX: number
  readonly scaleY: number
  readonly translateX: number
  readonly translateY: number
  readonly skewX: number
}

const finiteOrZero = (value: number) => Number.isFinite(value) ? value : 0
const clamp01 = (value: number) => Math.min(1, Math.max(0, finiteOrZero(value)))
const clampSigned = (value: number) => Math.min(1, Math.max(-1, finiteOrZero(value)))
const wave = (time: number, period: number) => Math.sin((time % period) / period * 2 * Math.PI)

export function computePsdMotion(idleTimeSeconds: number, speechAmplitude: number, nodDegrees: number): PsdMotion {
  const time = Math.max(0, finiteOrZero(idleTimeSeconds))
  const idleMix = 0.81 * clamp01(time / 0.25)
  const secondary = wave(time, 7.1)
  const breath = (0.90 * wave(time, 3.6) + 0.10 * secondary) * idleMix
  const sway = (0.85 * wave(time, 4.8) - 0.15 * secondary) * idleMix
  const speech = clamp01(speechAmplitude)
  const nod = clampSigned(-nodDegrees / 13)
  const skewX = -(sway * (0.0024 + 0.0020 * idleMix))

  return {
    scaleX: 1 - breath * (0.0009 + 0.0005 * idleMix) + speech * 0.0015,
    scaleY: 1 + breath * (0.0013 + 0.0007 * idleMix) + speech * 0.0025,
    translateX: sway * (0.0015 + 0.0008 * idleMix),
    translateY: -(breath * (0.0004 + 0.0002 * idleMix) + speech * 0.0025) + nod * 0.004,
    skewX: skewX === 0 ? 0 : skewX,
  }
}

export function createPsdAnimation(start: number, random = Math.random, expressionsEnabled = () => true, character?: MascotId,
  defaultExpression: () => MascotExpression = () => 'neutral') {
  const mouth = createPsdMouthStageTracker(character === 'yukari')
  let previous = start
  const interval = () => 3000 + 2000 * random()
  let nextBlink = start + interval()
  return (animation: Animation, now: number) => {
    const { face, mouth: amplitude = 0, nod } = mapParameters(animation, DEFAULT_RIG, now, expressionsEnabled(), defaultExpression())
    const stage = advancePsdMouthStage(mouth, amplitude, now - previous)
    previous = now
    if (now >= nextBlink + 120) nextBlink = now + interval() - 120
    const blink = now >= nextBlink
    const motion = computePsdMotion(Math.max(0, (now - start) / 1000), amplitude, nod)
    return { key: `${face ?? 'neutral'}:${stage}:${blink}`, motion }
  }
}

export function mountPsdModel(canvas: HTMLCanvasElement, model: Model, getAnimation: () => Animation,
  onError: (message: string) => void, onResizeInset: (inset: LayoutInset) => void,
  expressionsEnabled = () => true, character?: MascotId,
  defaultExpression: () => MascotExpression = () => 'neutral', psdOutfit: string | null = null) {
  const controller = new AbortController()
  const { signal } = controller
  let worker: Worker | undefined
  let raf = 0
  let adapter: ReturnType<typeof createLayerAdapter> | undefined
  let assets: PsdAssets | undefined

  function dispose() {
    controller.abort()
    worker?.terminate()
    worker = undefined
    cancelAnimationFrame(raf)
    adapter?.dispose()
    assets?.images.forEach(bitmap => bitmap.close())
    assets = undefined
    adapter = undefined
  }
  function fail(error: unknown) {
    if (signal.aborted) return
    dispose()
    onError(`PSD を表示できません（${String(error)}）`)
  }
  async function start() {
    if (!model.psd || !Object.hasOwn(model.files, model.psd)) throw new Error('PSD が未登録です')
    const response = await fetch(assetUrl(`models/${model.id}/${model.psd}`), { signal })
    if (!response.ok) throw new Error('素材の取得または整合性確認に失敗しました')
    const bytes = await response.arrayBuffer()
    signal.throwIfAborted()
    worker = new Worker(new URL('./decode.worker.ts', import.meta.url), { type: 'module' })
    worker.onerror = event => fail(event.message)
    worker.onmessageerror = () => fail('デコード結果を受信できません')
    worker.onmessage = ({ data }: MessageEvent<PsdAssets | { error: string }>) => {
      worker?.terminate()
      worker = undefined
      if ('error' in data) return fail(data.error)
      assets = data
      if (signal.aborted) return dispose()
      try {
        adapter = createLayerAdapter(canvas, data, onResizeInset)
        const sample = createPsdAnimation(performance.now(), Math.random, expressionsEnabled, character, defaultExpression)
        function draw(now: number) {
          if (!adapter) return
          try {
            const { key, motion } = sample(getAnimation(), now)
            adapter.draw(key, motion)
            raf = requestAnimationFrame(draw)
          } catch (error) { fail(error) }
        }
        raf = requestAnimationFrame(draw)
      } catch (error) { fail(error) }
    }
    worker.postMessage({ bytes, psdOutfit }, [bytes])
  }
  void start().catch(fail)
  return dispose
}
