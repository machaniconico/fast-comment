import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { MascotSnapshot } from '../lib/ipc';
import type { MascotFrame } from './live2d/paramMapping';

export function mascotSnapshot(): Promise<MascotSnapshot> {
  return invoke('mascot_snapshot');
}

export function onMascotState(receive: (state: MascotSnapshot) => void): Promise<() => void> {
  return getCurrentWebviewWindow().listen<MascotSnapshot>('mascot-state', ({ payload }) => receive(payload));
}

export function onMascotFrame(receive: (frame: MascotFrame) => void): Promise<() => void> {
  return getCurrentWebviewWindow().listen<MascotFrame>('mascot-frame', ({ payload }) => receive(payload));
}

type WindowAction = 'drag' | 'hide' | 'toggle_pin' | 'toggle_flip' | 'resize';

export function mascotWindowAction(action: WindowAction, edge?: 'SouthEast'): Promise<void> {
  return invoke('mascot_window_action', { action, edge });
}

// 対象は呼び出し元のウィンドウラベルから Rust が決定する。
export function activeModel() {
  return invoke<import('./live2d/contract').ActiveModel>('live2d_active_model');
}
