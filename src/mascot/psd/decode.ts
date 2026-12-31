import { initializeCanvas, readPsd, type Layer, type PixelData } from 'ag-psd'
import { inferPsdRig, parsePsdToolName, resolvePsdVisibleLayers, type PsdLayerManifest } from './rig.ts'
import { PSD_EXPRESSIONS } from './expressions.ts'

initializeCanvas(
  () => { throw new Error('PSD の Canvas 変換は未対応です') },
  (width, height) => ({ width, height, data: new Uint8ClampedArray(width * height * 4) }) as ImageData
)

export function decodePsd(bytes: ArrayBuffer) {
  const header = new DataView(bytes)
  if (bytes.byteLength < 26 || header.getUint32(0) !== 0x38425053 || header.getUint16(4) !== 1 ||
      header.getUint16(12) < 3 || header.getUint16(12) > 16) throw new Error('PSD ヘッダが不正です')
  if (header.getUint16(22) !== 8 || header.getUint16(24) !== 3) throw new Error('8 bit RGB の PSD が必要です')
  const w = header.getUint32(18), h = header.getUint32(14)
  if (!w || !h || w > 8192 || h > 8192 || w * h > 32 * 1024 * 1024) throw new Error('PSD の画像サイズが範囲外です')
  const psd = readPsd(bytes, {
    useImageData: true, skipThumbnail: true, skipCompositeImageData: true, skipLinkedFilesData: true,
    totalMemoryLimit: 512 * 1024 * 1024
  })
  const manifest: PsdLayerManifest = { canvas: { w, h }, layers: [] }
  const images = new Map<number, PixelData>()
  function visit(children: Layer[], path: string[], parentId?: number, opacity = 1) {
    let base: number | undefined
    for (const source of children) {
      const id = manifest.layers.length + 1
      if (id > 512) throw new Error('PSD のレイヤー数は 512 枚までです')
      const name = source.name ?? `Layer ${id}`
      const { radio, forced } = parsePsdToolName(name)
      const left = source.left ?? 0, top = source.top ?? 0
      const image = source.imageData
      const layer = {
        id, name, parentId, path: [...path, name], radio, forced, defaultVisible: !source.hidden,
        bounds: { left, top, width: image?.width ?? 0, height: image?.height ?? 0 },
        opacity: opacity * (source.opacity ?? 1), blendMode: source.blendMode ?? 'normal',
        clippingBase: source.clipping ? base : undefined
      }
      manifest.layers.push({ ...layer, kind: source.children ? 'group' : 'raster' })
      if (source.children) visit(source.children, layer.path, id, layer.opacity)
      else {
        if (!source.clipping) base = id
        if (!image || !image.width || !image.height || (source.clipping && !base)) continue
        const mask = source.mask
        if (mask?.imageData && !mask.disabled) {
          const m = mask.imageData
          for (let y = 0; y < image.height; ++y) {
            const my = y + top - (mask.top ?? top)
            for (let x = 0; x < image.width; ++x) {
              const mx = x + left - (mask.left ?? left)
              const alpha = mx >= 0 && mx < m.width && my >= 0 && my < m.height
                ? m.data[(my * m.width + mx) * 4] : mask.defaultColor ?? 0
              image.data[(y * image.width + x) * 4 + 3] *= alpha / 255
            }
          }
        }
        images.set(id, image)
      }
    }
  }
  visit(psd.children ?? [], [])
  if (!images.size) throw new Error('描画できる画像レイヤーがありません')
  const rig = inferPsdRig(manifest)
  const frames = new Map<string, number[]>()
  const used = new Set<number>()
  for (const expression of PSD_EXPRESSIONS) {
    for (const mouthStage of [0, 1, 2] as const) {
      for (const blink of [false, true]) {
        const ids = resolvePsdVisibleLayers(manifest, rig, { mouthStage, blink }, expression)
          .filter(id => images.has(id))
        frames.set(`${expression}:${mouthStage}:${blink}`, ids)
        for (const id of ids) used.add(id)
      }
    }
  }
  for (const id of images.keys()) if (!used.has(id)) images.delete(id)
  return { manifest, frames, images }
}

export interface PsdAssets {
  manifest: PsdLayerManifest
  frames: Map<string, number[]>
  images: Map<number, ImageBitmap>
}
