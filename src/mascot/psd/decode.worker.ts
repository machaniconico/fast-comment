import { decodePsd, type PsdAssets } from './decode.ts'

self.onmessage = async ({ data }: MessageEvent<ArrayBuffer>) => {
  try {
    const { manifest, frames, images } = decodePsd(data)
    const assets: PsdAssets = { manifest, frames, images: new Map() }
    for (const [id, image] of images) {
      const pixels = new Uint8ClampedArray(image.data.buffer as ArrayBuffer, image.data.byteOffset, image.data.length)
      assets.images.set(id, await createImageBitmap(new ImageData(pixels, image.width, image.height)))
      images.delete(id)
    }
    self.postMessage(assets, { transfer: [...assets.images.values()] })
  } catch (cause) {
    self.postMessage({ error: String(cause) })
  }
}
