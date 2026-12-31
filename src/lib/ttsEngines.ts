import type { MascotId, MascotSlotConfig } from './ipc';
import type { TtsBackend } from './channelOverrides';

export type Engine = Exclude<TtsBackend, 'none'>;
type Slot = Pick<MascotSlotConfig, 'enabled' | 'ttsBackend'>;

export const names: Record<TtsBackend, string> = {
  voicevox: 'VOICEVOX 系', bouyomi: '棒読みちゃん', assistantSeika: 'AssistantSeika',
  webSpeech: 'Web Speech', none: 'OFF',
};

export function slotBackend(parent: TtsBackend, id: MascotId, row: Partial<Slot>): TtsBackend {
  if (row.ttsBackend) return row.ttsBackend;
  return id === 'yukari' && (parent === 'voicevox' || parent === 'bouyomi') ? 'assistantSeika' : parent;
}

// 表示用。既定が OFF でも有効な行の明示割当は編集できる。
export function usedEngines(parent: TtsBackend, rows: Partial<Record<MascotId, Slot>> = {}) {
  const used = new Set<Engine>();
  if (parent !== 'none') used.add(parent);
  for (const id of ['zundamon', 'metan', 'tsumugi', 'yukari'] as const) {
    const row = rows[id];
    if (!row?.enabled) continue;
    const engine = slotBackend(parent, id, row);
    if (engine !== 'none') used.add(engine);
  }
  return used;
}
