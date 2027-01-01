import type { MascotId, MascotSlotConfig } from './ipc';
import type { TtsBackend } from './channelOverrides';

export const characters = [
  { id: 'zundamon', name: 'ずんだもん', defaultSpeakerId: 3 },
  { id: 'metan', name: '四国めたん', defaultSpeakerId: 2 },
  { id: 'tsumugi', name: '春日部つむぎ', defaultSpeakerId: 8 },
  { id: 'yukari', name: '結月ゆかり' },
  { id: 'no7', name: 'No.7', defaultSpeakerId: 29 },
  { id: 'zunko', name: '東北ずん子', defaultSpeakerId: 107 },
  { id: 'mochiko', name: 'もち子さん', defaultSpeakerId: 20 },
  { id: 'hau', name: '雨晴はう', defaultSpeakerId: 10 },
] as const;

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
  for (const { id } of characters) {
    const row = rows[id];
    if (!row?.enabled) continue;
    const engine = slotBackend(parent, id, row);
    if (engine !== 'none') used.add(engine);
  }
  return used;
}
