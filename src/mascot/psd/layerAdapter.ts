import type { PsdAssets } from './decode.ts'
import type { LayoutInset } from '../live2d/renderer'
import type { PsdMotion } from './runtime.ts'

function surface() {
  const context = document.createElement('canvas').getContext('2d')
  if (!context) throw new Error('Canvas 2D を初期化できません')
  return context
}

// Recompose only on a face change or resize. Breathing and nodding use one cached draw.
export function createLayerAdapter(canvas: HTMLCanvasElement, assets: PsdAssets,
  onResizeInset: (inset: LayoutInset) => void) {
  const output = canvas.getContext('2d')
  if (!output) throw new Error('Canvas 2D を初期化できません')
  const composite = surface(), clip = surface()
  const { manifest, images, frames } = assets
  const parts = manifest.layers.filter(layer => images.has(layer.id))
  const left = Math.max(0, Math.min(...parts.map(p => p.bounds.left)))
  const top = Math.max(0, Math.min(...parts.map(p => p.bounds.top)))
  const width = Math.min(manifest.canvas.w, Math.max(...parts.map(p => p.bounds.left + p.bounds.width))) - left
  const height = Math.min(manifest.canvas.h, Math.max(...parts.map(p => p.bounds.top + p.bounds.height))) - top
  if (width <= 0 || height <= 0) throw new Error('PSD の表示範囲に画像がありません')
  let cached = ''
  let scale = 1

  function paint(ctx: CanvasRenderingContext2D, layer: typeof parts[number], clipped = false) {
    const { bounds, id, opacity, blendMode } = layer
    ctx.globalAlpha = opacity
    ctx.globalCompositeOperation = clipped ? 'source-atop' : 'source-over'
    // Unsupported Photoshop blend modes leave source-over in place.
    if (!clipped && blendMode !== 'normal') {
      ctx.globalCompositeOperation = blendMode.replaceAll(' ', '-') as GlobalCompositeOperation
    }
    ctx.drawImage(images.get(id)!, (bounds.left - left) * scale, (bounds.top - top) * scale,
      bounds.width * scale, bounds.height * scale)
  }

  function compose(key: string) {
    const visible = new Set(frames.get(key))
    const layers = parts.filter(layer => visible.has(layer.id))
    const { width: w, height: h } = composite.canvas
    composite.clearRect(0, 0, w, h)
    for (const layer of layers) {
      if (layer.clippingBase !== undefined) continue
      const clips = layers.filter(item => item.clippingBase === layer.id)
      if (!clips.length) {
        paint(composite, layer)
        continue
      }
      if (clip.canvas.width !== w || clip.canvas.height !== h) {
        clip.canvas.width = w
        clip.canvas.height = h
      }
      clip.clearRect(0, 0, w, h)
      paint(clip, layer)
      for (const child of clips) paint(clip, child, true)
      composite.globalAlpha = 1
      composite.globalCompositeOperation = 'source-over'
      composite.drawImage(clip.canvas, 0, 0)
    }
    cached = key
  }

  return {
    draw(key: string, motion: PsdMotion) {
      const ratio = window.devicePixelRatio || 1
      const w = Math.round(canvas.clientWidth * ratio), h = Math.round(canvas.clientHeight * ratio)
      if (!w || !h) return
      if (!cached || canvas.width !== w || canvas.height !== h) {
        canvas.width = w
        canvas.height = h
        scale = 0.95 * Math.min(w / width, h / height)
        composite.canvas.width = Math.ceil(width * scale)
        composite.canvas.height = Math.ceil(height * scale)
        onResizeInset({
          right: Math.max(6, Math.round((w - width * scale) / (2 * ratio)) - 10),
          bottom: Math.max(6, Math.round(h * 0.02 / ratio) - 4)
        })
        cached = ''
      }
      if (cached !== key) compose(key)
      const dw = composite.canvas.width
      const dh = composite.canvas.height
      output.clearRect(0, 0, w, h)
      output.save()
      output.translate(w * (0.5 + motion.translateX), h * (0.98 + motion.translateY))
      output.scale(motion.scaleX, motion.scaleY)
      output.transform(1, 0, motion.skewX, 1, 0, 0)
      output.drawImage(composite.canvas, -dw / 2, -dh, dw, dh)
      output.restore()
    },
    dispose() {
      for (const target of [canvas, composite.canvas, clip.canvas]) target.width = target.height = 0
    }
  }
}
