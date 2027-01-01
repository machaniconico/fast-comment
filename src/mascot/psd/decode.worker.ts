import { decodePsd, type PsdAssets } from './decode.ts'

self.onmessage = async ({ data }: MessageEvent<{ bytes: ArrayBuffer; psdOutfit: string | null }>) => {
  const bitmaps = new Map<number, ImageBitmap>()
  try {
    const { manifest, frames, images } = decodePsd(data.bytes, data.psdOutfit)
    const assets: PsdAssets = { manifest, frames, images: bitmaps }
    for (const [id, image] of images) {
      const pixels = new Uint8ClampedArray(image.data.buffer as ArrayBuffer, image.data.byteOffset, image.data.length)
      assets.images.set(id, await createImageBitmap(new ImageData(pixels, image.width, image.height)))
      images.delete(id)
    }
    self.postMessage(assets, { transfer: [...assets.images.values()] })
  } catch (cause) {
    bitmaps.forEach(bitmap => bitmap.close())
    self.postMessage({ error: String(cause) })
  }
}
