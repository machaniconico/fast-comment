import { readPsdManifest } from './decode'
import { extractPsdOutfits } from './rig'

self.onmessage = ({ data }: MessageEvent<ArrayBuffer>) => {
  try {
    const manifest = readPsdManifest(data)
    const outfits = extractPsdOutfits(manifest)
    const seen = new Set<string>()
    const duplicates = new Set<string>()
    for (const { label } of outfits) {
      if (seen.has(label)) duplicates.add(label)
      seen.add(label)
    }
    const paths = new Map(manifest.layers.map(({ id, path }) => [id, path]))
    self.postMessage(outfits.map(outfit => duplicates.has(outfit.label)
      ? { ...outfit, label: paths.get(outfit.layerId)?.join(' ／ ') ?? outfit.label }
      : outfit))
  } catch {
    self.postMessage(null)
  }
}
