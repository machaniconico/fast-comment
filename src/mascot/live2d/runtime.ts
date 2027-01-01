import type { MascotExpression } from '../../lib/ipc';
import { recoverContext } from './contextRecovery';
import { loadCore } from './coreLoader';
import { assetUrl, type Model } from './contract';
import { mapParameters, type Animation, type Rig } from './paramMapping';
import type { LayoutInset } from './renderer';

export function mountModel(canvas: HTMLCanvasElement, model: Model, rig: Rig,
  animation: () => Animation, report: (message: string) => void, onLayout?: (inset: LayoutInset) => void,
  expressionsEnabled = () => true, defaultExpression: () => MascotExpression = () => 'neutral') {
  if (!__FC_LIVE2D_FRAMEWORK__) {
    report('CubismWebFramework 未同梱です。pnpm fetch:live2d を実行し、再ビルドしてください。');
    return;
  }
  return recoverContext(canvas, (signal) => {
    async function fetchAsset(path: string) {
      const response = await fetch(assetUrl('models/' + model.id + '/' + path), { signal });
      if (!response.ok) throw new Error('素材を読み込めません（' + path + '）');
      return response;
    }
    async function fetchPhysics(): Promise<ArrayBuffer | null> {
      try {
        const settings: { FileReferences?: { Physics?: unknown } } | null =
          await (await fetchAsset(model.model3)).json();
        const path = settings?.FileReferences?.Physics;
        if (typeof path !== 'string' || !Object.hasOwn(model.files, path)) return null;
        return await (await fetchAsset(path)).arrayBuffer();
      } catch {
        return null;
      }
    }
    async function start() {
      await loadCore();
      signal.throwIfAborted();
      const { draw } = await import('./renderer');
      const [moc, physics] = await Promise.all([
        fetchAsset(model.moc).then(response => response.arrayBuffer()),
        fetchPhysics(),
      ]);
      const images: ImageBitmap[] = [];
      try {
        for (const path of model.textures) {
          const blob = await (await fetchAsset(path)).blob();
          images.push(await createImageBitmap(blob, { premultiplyAlpha: 'premultiply' }));
          signal.throwIfAborted();
        }
        signal.throwIfAborted();
        draw(canvas, moc, images, physics, signal, rig, (now) => mapParameters(animation(), rig, now, expressionsEnabled(), defaultExpression()), report, onLayout);
      } finally {
        for (const image of images) image.close();
      }
    }
    void start().catch(error => { if (!signal.aborted) report(String(error)); });
  });
}
