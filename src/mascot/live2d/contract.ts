import type { Rig } from './paramMapping';

export interface Model {
  kind?: "live2d" | "psd";
  psd?: string;
  id: string;
  name: string;
  model3: string;
  moc: string;
  textures: string[];
  files: Record<string, string>;
}

export interface ActiveModel {
  character: import('../../lib/ipc').MascotId;
  generation: number;
  sdkInstalled: boolean;
  model: Model | null;
  rig?: Rig;
}

export function assetUrl(path: string) {
  const base = navigator.userAgent.includes('Windows') ? 'http://live2d.localhost/' : 'live2d://localhost/';
  return base + path.split('/').map(encodeURIComponent).join('/');
}
