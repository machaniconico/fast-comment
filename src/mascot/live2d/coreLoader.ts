import { assetUrl } from './contract';

let pending: Promise<void> | undefined;

export function loadCore() {
  return pending ??= new Promise<void>((resolve, reject) => {
    const script = document.createElement('script');
    script.crossOrigin = 'anonymous';
    script.src = assetUrl('sdk/core/live2dcubismcore.min.js');
    function fail() {
      pending = undefined;
      script.remove();
      reject(new Error('Cubism Core を読み込めません。設定から再導入してください。'));
    }
    script.onerror = fail;
    script.onload = () => 'Live2DCubismCore' in globalThis ? resolve() : fail();
    document.head.append(script);
  });
}
