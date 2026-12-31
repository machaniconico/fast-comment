import type { ChannelConfig, ChannelOverrides, ChannelTtsVoice, ChannelsCommit, TtsEngineSpeaker } from './ipc';

import type { Engine } from './ttsEngines';
type BackendSelection = TtsBackend | readonly Engine[];
export type TtsBackend = 'bouyomi' | 'voicevox' | 'assistantSeika' | 'webSpeech' | 'none';

/**
 * ダイアログの状態。`voice` は選択肢の value(棒読みちゃんは数値入力なので number か、消すと null)。
 * 空文字・null・undefined は「全体に従う」。
 */
export interface OverridesForm {
  ttsDisabled: boolean;
  /** 効果音を鳴らさない(false だけを保存する。チェックなし = 全体に従う)。 */
  soundDisabled: boolean;
  seikaCid?: string;
  voices?: Partial<Record<Engine, string>>;
  voice: string | number | null | undefined;
}

export interface VoiceOption {
  value: string;
  label: string;
}

export interface VoiceSources {
  speakers?: TtsEngineSpeaker[];
  webVoices?: string[];
  /** 保存済みの声の value。一覧に無くても選択肢に残す。 */
  saved?: string;
}

/** ASCII 数字だけを受け付ける。先に Number() へ通すと上限超過の小数や極小の負数が丸められて通る。 */
export function parseCid(value: unknown): number | null {
  const s = String(value).trim();
  if (!/^\d+$/.test(s)) return null;
  const cid = Number(s);
  return cid <= 4294967295 ? cid : null;
}

export function validCid(value: unknown) {
  return value == null || String(value).trim() === '' || parseCid(value) !== null;
}

export const FOLLOW_GLOBAL_LABEL = '全体に従う';

function voiceValue(voice: ChannelTtsVoice | undefined, backend: TtsBackend): string {
  if (!voice) return '';
  if (backend === 'assistantSeika') return String(voice.assistantSeikaCid ?? '');
  if (backend === 'voicevox') return voice.voicevoxSpeaker === undefined ? '' : String(voice.voicevoxSpeaker);
  if (backend === 'bouyomi') return voice.bouyomiVoice === undefined ? '' : String(voice.bouyomiVoice);
  if (backend === 'webSpeech') return voice.webSpeechVoice ?? '';
  return '';
}

export function toFormState(overrides: ChannelOverrides | undefined, backend: BackendSelection): OverridesForm {
  return {
    ttsDisabled: overrides?.ttsEnabled === false,
    soundDisabled: overrides?.soundEnabled === false,
    ...(overrides?.ttsVoice?.assistantSeikaCid != null && { seikaCid: String(overrides.ttsVoice.assistantSeikaCid) }),
    voice: typeof backend === 'string' ? voiceValue(overrides?.ttsVoice, backend) : '',
    ...(typeof backend !== 'string' && {
      voices: Object.fromEntries(backend.map(key => [key, voiceValue(overrides?.ttsVoice, key)])),
    }),
  };
}

/** 空の声と「読む」(true)は送らない。他 backend の声は `prev` のまま残す。 */
export function fromFormState(
  form: OverridesForm,
  backend: BackendSelection,
  prev?: ChannelOverrides,
): ChannelOverrides {
  const out: ChannelOverrides = {};
  if (form.ttsDisabled) out.ttsEnabled = false;
  if (form.soundDisabled) out.soundEnabled = false;
  const voice: ChannelTtsVoice = { ...prev?.ttsVoice };
  // 単一方式の旧フォームでは CID だけ独立した欄だった。
  const fields: OverridesForm['voices'] = {};
  if (typeof backend === 'string') {
    if (backend !== 'none' && backend !== 'assistantSeika') fields[backend] = String(form.voice ?? '');
    if (form.seikaCid !== undefined) fields.assistantSeika = form.seikaCid;
  } else {
    for (const key of backend) fields[key] = form.voices?.[key] ?? '';
  }
  for (const [key, raw] of Object.entries(fields)) {
    if (key === 'assistantSeika') {
      if (!raw.trim()) delete voice.assistantSeikaCid;
      else {
        const cid = parseCid(raw);
        if (cid === null) throw new RangeError('AssistantSeika CID');
        voice.assistantSeikaCid = cid;
      }
    } else if (key === 'webSpeech') {
      if (raw.trim()) voice.webSpeechVoice = raw;
      else delete voice.webSpeechVoice;
    } else {
      const field = key === 'voicevox' ? 'voicevoxSpeaker' : 'bouyomiVoice';
      if (raw.trim() && Number.isInteger(Number(raw))) voice[field] = Number(raw);
      else delete voice[field];
    }
  }
  if (Object.keys(voice).length > 0) out.ttsVoice = voice;
  return out;
}

/**
 * Stale で読み直した後の入力。利用者の未保存の選択を新しい基準の上に載せ直す(もう一度保存すれば
 * それが新しい revision に対して保存される)。backend が変わった時は声の意味が変わるので声だけ基準に戻す。
 */
export function reapplyPendingForm(
  previousBase: OverridesForm,
  pending: OverridesForm,
  nextBase: OverridesForm,
  previous: boolean | BackendSelection, next?: BackendSelection,
): OverridesForm {
  const flags = {
    ttsDisabled: pending.ttsDisabled !== previousBase.ttsDisabled ? pending.ttsDisabled : nextBase.ttsDisabled,
    soundDisabled: pending.soundDisabled !== previousBase.soundDisabled ? pending.soundDisabled : nextBase.soundDisabled,
  };
  if (typeof previous === 'object' && typeof next === 'object') {
    const voices = { ...nextBase.voices };
    for (const key of next) {
      if (previous.includes(key) && pending.voices?.[key] !== previousBase.voices?.[key]) {
        voices[key] = pending.voices?.[key];
      }
    }
    return { ...nextBase, ...flags, voices };
  }
  const backendChanged = typeof previous === 'boolean' ? previous : previous !== next;
  const seikaCid = pending.seikaCid !== previousBase.seikaCid ? pending.seikaCid : nextBase.seikaCid;
  const voiceChanged = String(pending.voice ?? '') !== String(previousBase.voice ?? '');
  return {
    ...flags,
    ...(seikaCid !== undefined && { seikaCid }),
    voice: voiceChanged && !backendChanged ? pending.voice : nextBase.voice,
  };
}

/** 棒読みちゃんは番号入力(空 = 全体に従う、0 = 棒読みちゃん既定)なので選択肢は先頭だけ。範囲は Rust が検証する。 */
export function voiceOptions(backend: TtsBackend, sources: VoiceSources = {}): VoiceOption[] {
  const options: VoiceOption[] = [{ value: '', label: FOLLOW_GLOBAL_LABEL }];
  const seen = new Set<string>(['']);
  const add = (value: string, label: string) => {
    if (seen.has(value)) return;
    seen.add(value);
    options.push({ value, label });
  };
  if (backend === 'voicevox') {
    for (const s of sources.speakers ?? []) add(String(s.id), `${s.name}(${s.style})`);
    if (sources.saved) add(sources.saved, `話者 ${sources.saved}`);
  } else if (backend === 'webSpeech') {
    for (const name of sources.webVoices ?? []) add(name, name);
    if (sources.saved) add(sources.saved, sources.saved);
  }
  return options;
}

/** チップの印。読まない枠・効果音を切った枠だけ出す。 */
export function chipBadge(ch: ChannelConfig): string | null {
  const marks: string[] = [];
  if (ch.overrides?.ttsEnabled === false) marks.push('読まない');
  if (ch.overrides?.soundEnabled === false) marks.push('効果音なし');
  return marks.length > 0 ? marks.join('・') : null;
}

/** 行を書く IPC の応答で、画面の行を丸ごと置き換える(Rust が正規化した値が正)。 */
export function applyChannelsSaved(_local: ChannelConfig[], saved: Pick<ChannelsCommit, 'channels'>): ChannelConfig[] {
  return saved.channels.map((c) => ({ ...c }));
}

/** X/ニコ生は配信ごとに URL を貼る運用なので、同じプラットフォームの前の接続をすべて置き換える(1 回の保存)。 */
export function replacedChannelKeys(channels: ChannelConfig[], added: ChannelConfig): string[] {
  if (added.platform !== 'x' && added.platform !== 'niconico') return [];
  return channels
    .filter((c) => c.platform === added.platform && c.identifier !== added.identifier)
    .map((c) => `${c.platform}:${c.identifier}`);
}
