import type { Readable } from 'svelte/store';
import type { PollDisplaySettings, PollPreferences, PollSnapshot, PollStart } from './pollView';
/**
 * IPC layer between Tauri backend and Svelte UI.
 *
 * - listen('chat', ...) receives batched ChatMessage arrays from Rust.
 * - rAF batching: incoming messages are queued and flushed on the next
 *   animation frame to avoid blocking the main thread on high-frequency input.
 * - Safe to import in a plain browser (Tauri absent): all calls are no-ops.
 */

import type {
  AchievementCommitReply, AchievementDef, AchievementSubjectKind, AchievementList, AchievementSchema, AchievementUnlocked,
  ListenerTrophy, ChatMessage, ListenerDonation, ListenerRecord, ListenerUpdate, ModerationEvent, TtsVoiceOverride,
  TwitcastingMode, YoutubeReaction,
} from './types';
import { Channel, invoke as tauriInvoke } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';
import { getCurrentWindow, primaryMonitor } from '@tauri-apps/api/window';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import { createTtsAudioPlayer, type TtsAudioPayload } from './ttsAudio';
import type { CustomSound, SoundEffectsConfig } from './soundEffects';

// ---- Tauri availability guard ----
// @tauri-apps/api throws when window.__TAURI_INTERNALS__ is absent (browser dev).
export const isTauri = (): boolean =>
  typeof window !== 'undefined' && !!(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;

// ---- rAF batch queue ----
type BatchHandler = (messages: ChatMessage[]) => void;

type ModerationHandler = (events: ModerationEvent[]) => void;

let _batchHandler: BatchHandler | null = null;
let _pending: ChatMessage[] = [];
let _modHandler: ModerationHandler | null = null;
let _pendingMod: ModerationEvent[] = [];
let _rafId: number | null = null;
let _timerId: ReturnType<typeof setTimeout> | null = null;

function clearScheduled() {
  if (_rafId !== null) { cancelAnimationFrame(_rafId); _rafId = null; }
  if (_timerId !== null) { clearTimeout(_timerId); _timerId = null; }
}

function flush() {
  clearScheduled();
  // Order matters: chat first, then moderation, so a delete/ban that arrives in the same
  // frame as its target comment still marks it.
  if (_pending.length > 0 && _batchHandler) {
    const batch = _pending;
    _pending = [];
    _batchHandler(batch);
  }
  if (_pendingMod.length > 0 && _modHandler) {
    const events = _pendingMod;
    _pendingMod = [];
    _modHandler(events);
  }
}

function scheduleFlusher() {
  if (_rafId !== null || _timerId !== null) return;
  _rafId = requestAnimationFrame(flush);
  // 保険: WebViewが最小化/オクルージョンされ rAF が止まっても、タイマーで確実に flush する
  _timerId = setTimeout(flush, 250);
}

/**
 * Register the handler that receives flushed batches.
 * Called once from stores.ts initialisation.
 */
export function onChatBatch(handler: BatchHandler): void {
  _batchHandler = handler;
}

/** Register the handler that receives flushed platform moderation events (after chat). */
export function onModerationBatch(handler: ModerationHandler): void {
  _modHandler = handler;
}

export function offChatBatch(): void {
  _batchHandler = null;
  _pending = [];
  clearScheduled();
}

/**
 * Start listening to the 'chat' event from Tauri.
 * Returns an unlisten function; call it on component destroy.
 */
export async function startChatListener(): Promise<() => void> {
  if (!isTauri()) {
    console.info('[ipc] Tauri not detected — running in browser-only mode');
    return () => {};
  }
  const unlisten = await listen<ChatMessage[]>('chat', (event) => {
    _pending.push(...event.payload);
    scheduleFlusher();
  });
  return unlisten;
}

/**
 * Start listening to 'chat-moderation' (platform-side deletes / timeouts / bans, batched per
 * frame by Rust). Applied in the same rAF flush as chat. Returns an unlisten function.
 */
export async function startModerationListener(): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<ModerationEvent[]>('chat-moderation', (event) => {
    _pendingMod.push(...event.payload);
    scheduleFlusher();
  });
}

/**
 * Start listening to the 'tts-speak' event from Tauri and speak the payload
 * via the browser SpeechSynthesis API (WebSpeech backend).
 * Returns an unlisten function; call it on component destroy.
 * No-op when Tauri or speechSynthesis is unavailable.
 */
export async function startTtsSpeakListener(): Promise<() => void> {
  if (!isTauri()) return () => {};
  if (typeof window === 'undefined' || !('speechSynthesis' in window)) return () => {};
  const unlisten = await getCurrentWebviewWindow().listen<TtsSpeakPayload | string>('tts-speak', (event) => {
    const payload = typeof event.payload === 'string'
      ? { text: event.payload, rate: 1, pitch: 1, volume: 1, voice: '' }
      : event.payload;
    const text = payload.text;
    if (!text) return;
    try {
      const utterance = new SpeechSynthesisUtterance(text);
      utterance.rate = boundedNumber(payload.rate, 1, 0.5, 2);
      utterance.pitch = boundedNumber(payload.pitch, 1, 0, 2);
      utterance.volume = boundedNumber(payload.volume, 1, 0, 1);
      if (payload.voice) {
        const voice = window.speechSynthesis.getVoices().find((v) => v.name === payload.voice);
        if (voice) utterance.voice = voice;
      }
      window.speechSynthesis.speak(utterance);
    } catch (e) {
      console.warn('[ipc] speechSynthesis.speak failed', e);
    }
  });
  return unlisten;
}

/**
 * Start listening to the 'tts-cancel' event from Tauri and stop WebSpeech.
 * Returns an unlisten function; call it on component destroy.
 */
export async function startTtsCancelListener(): Promise<() => void> {
  if (!isTauri()) return () => {};
  if (typeof window === 'undefined' || !('speechSynthesis' in window)) return () => {};
  const unlisten = await listen('tts-cancel', () => {
    try {
      window.speechSynthesis.cancel();
    } catch (e) {
      console.warn('[ipc] speechSynthesis.cancel failed', e);
    }
  });
  return unlisten;
}

/**
 * Listen to 'tts-audio' (base64 WAV from the VOICEVOX backend) and play it in
 * order via a FIFO queue. 'tts-cancel' stops playback and clears the queue.
 * Returns an unlisten function. No-op outside Tauri.
 */
export async function startTtsAudioListener(volume: Readable<number>): Promise<() => void> {
  if (!isTauri()) return () => {};
  if (typeof window === 'undefined' || typeof Audio === 'undefined') return () => {};
  // Surface the first playback failure (autoplay block, decode error) through
  // the existing 'tts-notice' banner so a silent VOICEVOX is visible.
  let errorNotified = false;
  let playbackIpc = Promise.resolve();
  const player = createTtsAudioPlayer(() => new Audio(), undefined, () => {
    if (errorNotified) return;
    errorNotified = true;
    const notice: TtsNotice = {
      level: 'warn',
      message: 'VOICEVOX の音声を再生できませんでした（WebView の自動再生制限または音声データの異常）',
    };
    emit('tts-notice', notice).catch((e) => console.warn('[ttsAudio] notice emit failed', e));
  }, (playback) => {
    // Keep a terminal event ahead of the next item's start across async IPC calls.
    playbackIpc = playbackIpc
      .then(() => tauriInvoke<void>('mascot_tts_playback', { playback }))
      .catch((e) => console.warn('[ttsAudio] playback IPC failed', e));
  });
  // Register one at a time so a failure can release what was already registered.
  const unlisteners: Array<() => void> = [];
  try {
    unlisteners.push(volume.subscribe(player.setVolume));
    unlisteners.push(await getCurrentWebviewWindow().listen<string | TtsAudioPayload>('tts-audio', (event) => player.enqueue(event.payload)));
    unlisteners.push(await listen('tts-cancel', () => player.cancel()));
  } catch (e) {
    for (const un of unlisteners) un();
    player.cancel();
    throw e;
  }
  return () => {
    for (const un of unlisteners) un();
    player.cancel();
  };
}

export interface TtsNotice {
  level: 'info' | 'warn' | 'error';
  message: string;
}

export interface TtsQueueItem {
  id: string;
  preview: string;
}

export interface TtsQueueState {
  depth: number;
  paused: boolean;
  items: TtsQueueItem[];
}

export async function onTtsNotice(cb: (notice: TtsNotice) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  const unlisten = await listen<TtsNotice>('tts-notice', (event) => {
    cb(event.payload);
  });
  return unlisten;
}

export async function takeStartupConfigNotice(): Promise<TtsNotice | null> {
  return invoke<TtsNotice>('take_startup_config_notice');
}

export async function onTtsQueueState(cb: (state: TtsQueueState) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  const unlisten = await listen<TtsQueueState>('tts-queue-state', (event) => {
    cb(event.payload);
  });
  return unlisten;
}

/**
 * Listen to 'achievements' (AchievementUnlocked[], batched per frame by Rust).
 * Returns an unlisten function; no-op in browser-only mode.
 */
export async function onAchievements(cb: (unlocks: AchievementUnlocked[]) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  const unlisten = await listen<AchievementUnlocked[]>('achievements', (event) => {
    cb(event.payload);
  });
  return unlisten;
}

/**
 * Listen to 'keyword-effects' (KeywordEffect[], judged in Rust and batched per frame).
 * Returns an unlisten function; no-op in browser-only mode.
 */
export async function onKeywordEffects(cb: (effects: KeywordEffect[]) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  const unlisten = await listen<KeywordEffect[]>('keyword-effects', (event) => {
    cb(event.payload);
  });
  return unlisten;
}

/**
 * Listen to the 'stats' event from Tauri (StatsSnapshot, emitted ~1/s).
 * Returns an unlisten function; no-op in browser-only mode.
 */
export async function onStats(cb: (snapshot: StatsSnapshot) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  const unlisten = await listen<StatsSnapshot>('stats', (event) => {
    cb(event.payload);
  });
  return unlisten;
}

/**
 * Listen to frame-batched anonymous YouTube reaction increments.
 * The backend already merges all source updates that arrive within 16ms.
 */
export async function onYoutubeReactions(
  cb: (reactions: YoutubeReaction[]) => void
): Promise<() => void> {
  if (!isTauri()) return () => {};
  const unlisten = await listen<YoutubeReaction[]>('youtube-reactions', (event) => {
    cb(event.payload);
  });
  return unlisten;
}

export async function setAlwaysOnTop(value: boolean): Promise<void> {
  if (!isTauri()) return;
  try {
    await getCurrentWindow().setAlwaysOnTop(value);
  } catch (e) {
    console.warn('[ipc] setAlwaysOnTop failed', e);
  }
}

interface TtsSpeakPayload {
  text: string;
  rate: number;
  pitch: number;
  volume: number;
  voice: string;
}

function boundedNumber(value: unknown, fallback: number, min: number, max: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback;
  return Math.min(max, Math.max(min, value));
}

// ---- Tauri invoke helpers ----

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T | null> {
  if (!isTauri()) return null;
  return tauriInvoke<T>(cmd, args);
}

export type LaunchKind = 'exe' | 'url';

export interface LaunchItem {
  id: string;
  kind: LaunchKind;
  target: string;
  args: string[];
  enabled: boolean;
  label: string | null;
  hideWindow: boolean;
}

export interface StartupLaunchSettings {
  items: LaunchItem[];
  needsApproval: boolean;
  readError: string | null;
  failures: number;
}

export function getStartupLaunchSettings() {
  return invoke<StartupLaunchSettings>('get_startup_launch_settings');
}

export async function saveStartupLaunchSettings(items: LaunchItem[]) {
  await invoke<void>('save_startup_launch_settings', { items, confirmed: true });
}

export function onStartupLaunchFailure(handler: (failures: number) => void) {
  return listen<number>('startup-launch-failure', ({ payload }) => handler(payload));
}

// Config

// Mirror of Rust `TtsOptions` (src-tauri/src/config.rs), serde camelCase.
// All fields optional so partially-written configs deserialize cleanly and the
// UI can read individual keys without asserting the whole object is present.
export interface TtsDictEntry {
  from: string;
  to: string;
  regex?: boolean;
}

export interface TtsReadKinds {
  normal?: boolean;
  superChat?: boolean;
  membership?: boolean;
  bits?: boolean;
  gift?: boolean;
  system?: boolean;
}

/** Mirror of Rust `LogConfig` (config.rs). */
export interface LogConfig {
  enabled?: boolean;
  retentionDays?: number;
  includeHidden?: boolean;
}

export type VoicevoxEngineKind = 'voicevox' | 'aivisSpeech';

/** Mirror of Rust `VoicevoxParams`; null = leave the engine default. */
export interface VoicevoxParams {
  speedScale: number | null;
  pitchScale: number | null;
  intonationScale: number | null;
  volumeScale: number | null;
  prePhonemeLength: number | null;
  postPhonemeLength: number | null;
}

export interface TtsAutoSpeed {
  enabled: boolean;
  queueThreshold: number;
  perQueued: number;
  lengthThreshold: number;
  perTenChars: number;
  maxSpeed: number;
}

export interface TtsQueueLimits {
  maxPending: number;
  maxWaitSec: number;
}

export interface TtsTemplates {
  all: string;
  normal: string | null;
  superChat: string | null;
  membership: string | null;
  bits: string | null;
  gift: string | null;
  system: string | null;
}

export interface TtsEngineSpeaker {
  id: number;
  name: string;
  style: string;
}

export interface TtsEngineProbe {
  version: string;
  speakers: TtsEngineSpeaker[];
}

export interface SeikaSpeaker { cid: number; name: string; prod: string | null }
export function probeAssistantSeika(url: string, username: string, password?: string) {
  return invoke<{ speakers: SeikaSpeaker[] }>('probe_assistant_seika', {url,username,password});
}
export interface TtsOptions {
  assistantSeikaPath?: string;
  voiceroid2Path?: string;
  seikaCtlPath?: string;
  assistantSeikaUrl: string;
  assistantSeikaUsername: string;
  assistantSeikaEffects: Partial<Record<'speed' | 'volume' | 'pitch' | 'intonation', number | null>>;
  assistantSeikaCid?: number | null;
  masterVolume?: number;
  voicevoxEngine?: VoicevoxEngineKind;
  voicevoxAutoLaunch?: boolean;
  voicevoxParams?: VoicevoxParams;
  autoSpeed?: TtsAutoSpeed;
  queue?: TtsQueueLimits;
  templates?: TtsTemplates;
  bouyomiHost?: string;
  bouyomiPort?: number;
  bouyomiSpeed?: number;
  bouyomiVolume?: number;
  bouyomiTone?: number;
  bouyomiVoice?: number;
  bouyomiPath?: string;
  bouyomiLaunchElevated?: boolean;
  voicevoxUrl?: string;
  voicevoxSpeaker?: number;
  webSpeechRate?: number;
  webSpeechPitch?: number;
  webSpeechVolume?: number;
  webSpeechVoice?: string;
  readName?: boolean;
  omitUrl?: boolean;
  stripEmoji?: boolean;
  zundamonStyle?: boolean;
  maxLength?: number;
  dictionary?: TtsDictEntry[];
  nameFormat?: string;
  excludeUsers?: string[];
  readKinds?: TtsReadKinds;
  skipCommands?: boolean;
}

export interface BackupSettings {
  enabled: boolean;
  keep: number;
}

export interface BackupEntry {
  fileName: string;
  createdAtMs: number;
  size: number;
}

export function listBackups(): Promise<BackupEntry[] | null> {
  return invoke<BackupEntry[]>('list_backups');
}

export function getLastAutoBackupFailure(): Promise<string | null> {
  return invoke<string>('get_last_auto_backup_failure');
}

/** 自動作成の最後の失敗理由。成功したら null。 */
export async function onAutoBackupStatus(cb: (reason: string | null) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<string | null>('auto-backup-status', (event) => cb(event.payload));
}

export function createBackupNow(): Promise<boolean | null> {
  return invoke<boolean>('create_backup_now');
}

export function restoreBackup(fileName: string): Promise<void | null> {
  return invoke<void>('restore_backup', { fileName });
}

export function openBackupDir(): Promise<void | null> {
  return invoke<void>('open_backup_dir');
}

/** 同梱のライセンス文書を既定のアプリで開く(ファイルはバックエンド側で固定)。 */
export function openLicenseDoc(doc: 'thirdParty' | 'appLicense'): Promise<void | null> {
  return invoke<void>('open_license_doc', { doc });
}

export type RestoreFailureNotice = 'failed' | 'savesBlocked';

export function takeStartupRestoreFailure(): Promise<RestoreFailureNotice | null> {
  return invoke<RestoreFailureNotice>('take_startup_restore_failure');
}

export type MascotExpression = import('../mascot/psd/expressions').PsdExpression;
export type MascotId = typeof import('./ttsEngines').characters[number]['id'];

import type { Engine } from './ttsEngines';

export interface MascotSlotConfig {
  defaultExpression: MascotExpression;
  psdOutfit?: string | null;
  ttsBackend?: Engine | null;
  assistantSeikaCid?: number | null;
  enabled: boolean;
  showOnStartup: boolean;
  alwaysOnTop: boolean;
  flipX: boolean;
  voicevoxSpeakerId?: number | null;
}

export interface MascotConfig {
  characters: Record<MascotId, MascotSlotConfig>;
  repeatMode: 'random' | 'avoidConsecutive';
  reactionMode: 'allVisible' | 'speakerOnly';
  expressionsEnabled: boolean;
}

export interface Live2dConfig {
  modelIds: Record<MascotId, string | null>;
}

export interface MascotSnapshot {
  defaultExpression: MascotExpression;
  psdOutfit: string | null;
  character: MascotId;
  enabled: boolean;
  visible: boolean;
  alwaysOnTop: boolean;
  flipX: boolean;
  expressionsEnabled?: boolean;
  expressionEpoch?: number;
  modelId: string | null;
  stateRevision: number;
  generation: number;
}

export interface MascotEnabledCommit {
  revision: number | null;
  snapshot: MascotSnapshot;
}

export interface MascotOverview {
  windows: MascotSnapshot[];
  voicevoxSpeakerIds: Record<Exclude<MascotId, "yukari">, number>;
}

export interface AppConfig {
  mascot: MascotConfig;
  live2d: Live2dConfig;
  backup: BackupSettings;
  channels: ChannelConfig[];
  obs: {
    port: number;
    template: string;
    fontScalePct: number;
    danmakuFontSize: number;
    maxRows: number;
    ttlMs: number;
    bgOpacityPct: number;
    position: string;
    showPlatform: boolean;
  };
  goals: GoalsConfig;
  poll: PollPreferences;
  timer: TimerConfig;
  effects: EffectsConfig;
  welcome: WelcomeConfig;
  tts: { enabled?: boolean; backend: 'bouyomi' | 'assistantSeika' | 'voicevox' | 'webSpeech' | 'none'; options: TtsOptions };
  moderation: { ngWords: string[]; ngUsers: string[]; highlights: string[] };
  ui: {
    maxBuffer: number;
    youtubeMemberNameGreen: boolean;
    twitchNativeStyle: boolean;
    showDonationPanel: boolean;
    showFirstCommentPanel: boolean;
    notifySound: boolean;
    notifyVolume: number;
  };
  participation: ParticipationConfig;
  /** 種別ごとの効果音。Rust は常に送る。 */
  soundEffects: SoundEffectsConfig;
  log?: LogConfig;
  youtubeOverrides?: { apiKey?: string; clientVersion?: string; paths?: Record<string, string> };
  xOverrides?: { bearerToken?: string; endpoints?: Record<string, string> };
  // External API/chat credentials (Rust `CredentialsConfig`, serde camelCase).
  // Optional so older config.json without the field still deserializes cleanly.
  credentials?: {
    twitchOauth?: string;
    twitchUsername?: string;
    twitchClientId?: string;
    twitchClientSecret?: string;
    youtubeApiKey?: string;
    youtubeOauthClientId?: string;
    xAuthToken?: string;
    xCsrfToken?: string;
    // X 自動告知(API モード)用 Client ID。未設定なら省略。
    xPostClientId?: string;
    twitcastingClientId?: string;
  };
  // X 自動告知の設定(Rust `XPostConfig`)。古い config.json には無い。
  xPost?: XPostConfig;
  // ツイキャスのログイン設定(Rust `TwitcastingConfig`)。古い config.json には無い。
  twitcasting?: TwitcastingConfig;
}

export interface TwitcastingConfig {
  callbackPort: number;
  /** 取得経路。古い config.json には無い(未指定は auto)。 */
  mode?: TwitcastingMode;
}

export interface XPostConfig {
  enabled: boolean;
  mode: 'intent' | 'api';
  intentOpen: 'button' | 'auto';
  combine: boolean;
  youtubeOrientation?: 'horizontal' | 'vertical' | 'both';
  template: string;
  delaySecs: number;
  staleMinutes: number;
  cooldownMinutes: number;
  dailyLimit: number;
  callbackPort: number;
}

export interface YoutubeOauthStatus {
  configured: boolean;
  connected: boolean;
  channelTitle?: string | null;
}

/** Device Code Flow の案内。verificationUri をブラウザで開き、userCode を入力する。 */
export interface TwitchDeviceLogin {
  userCode: string;
  verificationUri: string;
  expiresInSecs: number;
}

export interface TwitchOauthStatus {
  configured: boolean;
  connected: boolean;
  login: string | null;
  scopesOk: boolean;
  pollsScopeOk: boolean;
}

export interface GoalsConfig {
  enabled: boolean;
  showInApp: boolean;
  layout: 'horizontal' | 'vertical' | 'grid';
  skin: 'glass' | 'solid' | 'minimal' | `png:${string}`;
  /** 内蔵 'goals' / 'goals-neon' / 'goals-retro' か 'custom:<name>'。 */
  template: string;
  showComments: boolean;
  showViewers: boolean;
  showLikes: boolean;
  showReactions: boolean;
  showDonation: boolean;
  showCommenters: boolean;
  showFirstComments: boolean;
  comments: number;
  viewers: number;
  likes: number;
  reactions: number;
  /** 投げ銭の円換算合計の目標(円)。 */
  donation: number;
  /** コメントした人数の目標。 */
  commenters: number;
  /** 初見コメント数の目標。 */
  firstComments: number;
}

export interface TimerConfig {
  enabled: boolean;
  defaultDurationSec: number;
  mode: string;
}

export type EffectTarget = 'app' | 'obs' | 'both';

export interface EffectRule {
  /** 規則ごとの有効/無効(無効でも「テスト」は押せる)。 */
  enabled: boolean;
  keyword: string;
  emoji: string;
  count: number;
  target: EffectTarget;
  /** OBS テンプレート `effects` のプリセット名。 */
  animation: string;
  durationMs: number;
  cooldownMs: number;
}

/** Rust が判定した 1 回分の演出(`keyword-effects` イベント、1 フレーム単位でバッチ)。 */
export interface KeywordEffect {
  ruleId: number;
  emoji: string;
  count: number;
  animation: string;
  durationMs: number;
}

/** 設定画面の「テスト」: 1 規則をクールダウン無視で 1 回、表示先(アプリ/OBS)へ流す。 */
export async function testKeywordEffect(index: number, rule: EffectRule): Promise<void> {
  if (!isTauri()) return;
  await invoke('test_keyword_effect', { index, rule });
}

export interface EffectsConfig {
  enabled: boolean;
  rules: EffectRule[];
}

export interface WelcomeConfig {
  enabled: boolean;
  greeting: string;
  tts: boolean;
  emoji: string;
  count: number;
}

export interface GoalsSnapshot {
  comments: number;
  viewers: number;
  likes: number;
  reactions: number;
  donation: number;
  commenters: number;
  firstComments: number;
}

export interface GoalsVisibilitySnapshot {
  comments: boolean;
  viewers: boolean;
  likes: boolean;
  reactions: boolean;
  donation: boolean;
  commenters: boolean;
  firstComments: boolean;
}

export interface ChannelTitle {
  platform: string;
  identifier: string;
  title: string;
}

export interface ChannelStatus {
  platform: string;
  identifier: string;
  title?: string | null;
  viewers?: number | null;
  viewersKind?: 'concurrent' | 'cumulative' | null;
  live?: boolean | null;
  notice?: string | null;
}

export interface StatsSnapshot {
  comments: number;
  viewers: number;
  viewersMax: number;
  likes: number;
  likesAvailable: boolean;
  reactions: number;
  reactionsAvailable: boolean;
  /** 投げ銭の円換算合計(円、切り捨て)。 */
  donation: number;
  /** コメントした人数(有効なチャンネルごとのユニーク発言者の和)。 */
  commenters: number;
  /** 初見コメント数(リスナー記録で初めてのコメント)。 */
  firstComments: number;
  goalsEnabled: boolean;
  goalsVisible: GoalsVisibilitySnapshot;
  goals: GoalsSnapshot;
  updatedAt: number;
  // Per-channel stream titles (currently YouTube only). Optional for backward
  // compatibility with older snapshots that don't carry it.
  channelTitles?: ChannelTitle[];
  channelStatus?: ChannelStatus[];
}

export interface TimerSnapshot {
  state: string;
  mode: string;
  durationSec: number;
  baseElapsedSec: number;
  runningSinceMs: number;
  updatedAt: number;
}

export interface ParticipationConfig {
  enabled: boolean;
  keyword: string;
  max: number;
}

export interface Participant {
  platform: string;
  userId: string;
  name: string;
  picked: boolean;
}

export interface ChannelConfig {
  title?: string;
  platform: 'twitch' | 'youtube' | 'x' | 'niconico' | 'twitcasting';
  identifier: string; // Twitch: channel name, YouTube: videoId, X: broadcast URL/ID, niconico: lv番組ID/URL, twitcasting: 配信者ID/URL
  enabled: boolean; // Rust ChannelConfig.enabled (serde default true)
  ownStream?: boolean; // 「自分の配信」の印(X 自動告知の対象)。serde default false
  overrides?: ChannelOverrides; // 枠ごとの上書き。無ければ全体に従う
}

/** Rust `ChannelTtsVoice`。backend ごとに該当の 1 つだけ使う。 */
export interface ChannelTtsVoice {
  assistantSeikaCid?: number | null;
  voicevoxSpeaker?: number;
  bouyomiVoice?: number;
  webSpeechVoice?: string;
}

/** Rust `ChannelOverrides`。`ttsEnabled` は false(この枠は読まない)だけ保存される。 */
export interface ChannelOverrides {
  ttsEnabled?: boolean;
  /** false だけを保存する(効果音を鳴らさない枠)。 */
  soundEnabled?: boolean;
  ttsVoice?: ChannelTtsVoice;
}

/** 行を書き換える IPC の応答(保存後の行一覧)。 */
export type ChannelsCommit = ConfigCommit<{ channels: ChannelConfig[] }>;

export interface InjectTestCommentOptions {
  platform: 'twitch' | 'youtube' | 'x' | 'niconico' | 'twitcasting';
  name: string;
  text: string;
  kind?: 'normal' | 'superChat' | 'membership' | 'bits' | 'gift';
  amount?: number;
  count?: number;
}

export interface UpdateStatus {
  updateAvailable: boolean;
  currentVersion: string;
  latestVersion: string;
  releaseUrl: string;
}

/**
 * 書込 IPC の応答。`revision` は保存後の設定 revision(保存しなかった時は null)、残りは書いた部分の
 * 正規化済みの値。画面は `revision` が自分の基準 + 1 ちょうどの時だけ反映して基準を進める。
 */
export type ConfigCommit<T> = T & { revision: number | null };

export interface OAuthClientSaved {
  clientId: string | null;
  callbackPort: number;
}

/** 接続系コマンドの保存通知。`late` はコマンドが settle した後に届いた(反映してはいけない)時に true。 */
export type ConfigSavedHandler<T> = (commit: ConfigCommit<T>, late: boolean) => void;

/** 接続コマンドが設定を保存した時に呼ばれる Channel。 */
function configSavedChannel<T>(handler: (commit: ConfigCommit<T>) => void): Channel<ConfigCommit<T>> | undefined {
  if (!isTauri()) return undefined;
  const channel = new Channel<ConfigCommit<T>>();
  channel.onmessage = handler;
  return channel;
}

/**
 * 接続系コマンドを呼ぶ。`onConfigSaved` の通知には、コマンドが settle した後に届いたかを添える
 * (settle 後の通知は反映せず、状態はコマンドの応答と、その後の再読込で決める)。
 */
async function invokeWithConfigSaved<T, C>(
  cmd: string,
  args: Record<string, unknown>,
  handler?: ConfigSavedHandler<C>,
): Promise<T | null> {
  let settled = false;
  const onConfigSaved = configSavedChannel<C>(commit => handler?.(commit, settled));
  try {
    return await invoke<T>(cmd, { ...args, onConfigSaved });
  } finally {
    settled = true;
  }
}

/** 設定と、その時点の revision(Rust 側で保存のたびに進む)。 */
export interface PreviewToken { epoch: number; seq: number }
export interface DanmakuPreview extends PreviewToken { settings: import('./danmaku').DanmakuSettings | null }
export interface PreviewReply extends PreviewToken { revision: number; appliedPatch: Record<string, unknown>; warnings: string[] }
export function previewConfig(
  token: PreviewToken,
  baseRevision: number,
  patch: Record<string, unknown>,
  mascotToggleVersions?: Record<string, number>,
) {
  return invoke<PreviewReply>('preview_config', { ...token, baseRevision, patch, mascotToggleVersions });
}
export function setTtsMasterVolume(token: PreviewToken, volume: number) {
  if (!Number.isFinite(volume)) throw new Error('invalidTts');
  return invoke<{ revision: number; masterVolume: number }>('set_tts_master_volume', { ...token, volume });
}
export function clearConfigPreview(token: PreviewToken) {
  return invoke<PreviewReply>('clear_config_preview', { ...token });
}
export function getDanmakuPreview() {
  return invoke<DanmakuPreview>('get_danmaku_preview');
}
export interface ConfigSnapshot {
  assistantSeikaPasswordConfigured?: boolean;
  previewSync?: { epoch: number; lastSeq: number; kind: string; changed: Record<string, number>; warnings: string[] };
  config: AppConfig;
  revision: number;
}

export async function getConfigSnapshot(): Promise<ConfigSnapshot | null> {
  return invoke<ConfigSnapshot>('get_config');
}

export async function getConfig(): Promise<AppConfig | null> {
  return (await getConfigSnapshot())?.config ?? null;
}

export async function exportCommentsCsv(csv: string): Promise<string | null> {
  return invoke<string>('export_comments_csv', { csv });
}

export type OAuthService = 'xPost' | 'twitcasting';

export interface UpdateConfigOutcome {
  assistantSeikaPasswordConfigured?: boolean;
  epoch?: number;
  previewBarrier?: PreviewToken;
  warnings: string[];
  protectedOAuth: OAuthService[];
  /** 保存後の設定 revision。 */
  revision: number;
  /** 保存した正規化済みの設定全体。 */
  config: AppConfig;
}

/** Rust の `CONFIG_CHANGED_ERROR` と同じ文言。`baseRevision` が古くて保存されなかった。 */
export const configChangedError = '設定が別の操作で変更されました。読み直してから保存してください';

/**
 * 設定全体を保存する。`baseRevision` を渡すと、その後に別経路で保存されていた場合は
 * 保存せず `configChangedError` で拒否される。インポートは意図的な上書きなので渡さない。
 */
export async function setConfig(config: AppConfig, baseRevision?: number, previewBarrier?: PreviewToken, assistantSeikaPassword?: string): Promise<UpdateConfigOutcome | null> {
  return invoke<UpdateConfigOutcome>('update_config', { newConfig: config, baseRevision: baseRevision ?? null, previewBarrier, assistantSeikaPassword });
}

/** 書き出し用の設定。資格情報は Rust 側で消してある(`AppConfig` の全欄は揃わない)。 */
export type ExportedConfig = Record<string, unknown>;

export async function exportConfig(): Promise<ExportedConfig | null> {
  return invoke<ExportedConfig>('export_config');
}

/** 書き出した設定を読み込む。資格情報と X の接続先は Rust 側で今の値のままにし、X の自動告知は無効にする。 */
export async function importConfig(config: ExportedConfig): Promise<UpdateConfigOutcome | null> {
  return invoke<UpdateConfigOutcome>('import_config', { newConfig: config });
}

export async function setGoalsShowInApp(showInApp: boolean): Promise<ConfigCommit<{ showInApp: boolean }> | null> {
  return invoke<ConfigCommit<{ showInApp: boolean }>>('set_goals_show_in_app', { showInApp });
}

export type ModerationCommit = ConfigCommit<{ moderation: AppConfig['moderation'] }>;

export async function setModeration(moderation: AppConfig['moderation']): Promise<ModerationCommit> {
  if (!isTauri()) throw new Error('Tauri環境で開いてから再試行してください。');
  const commit = await invoke<ModerationCommit>('set_moderation', { moderation });
  if (!commit) throw new Error('Tauri環境で開いてから再試行してください。');
  return commit;
}

export type TtsDictionaryImportMode = 'append' | 'replace';

export type TtsDictionaryCommit = ConfigCommit<{
  dictionary: TtsDictEntry[];
  added: number;
  replaced: number;
  skippedDuplicate: number;
  rejected: { index: number; reason: string }[];
  rejectedCount: number;
  total: number;
}>;

export function exportTtsDictionary(): Promise<string | null> {
  return invoke<string>('export_tts_dictionary');
}

export function importTtsDictionary(raw: string, mode: TtsDictionaryImportMode): Promise<TtsDictionaryCommit | null> {
  return invoke<TtsDictionaryCommit>('import_tts_dictionary', { raw, mode });
}

export function importTtsDictionaryUrl(url: string, mode: TtsDictionaryImportMode): Promise<TtsDictionaryCommit | null> {
  return invoke<TtsDictionaryCommit>('import_tts_dictionary_url', { url, mode });
}

export async function setTtsPaused(paused: boolean): Promise<void> {
  await invoke<void>('set_tts_paused', { paused });
}

export async function getListener(platform: string, authorId: string): Promise<ListenerRecord | null> {
  return invoke<ListenerRecord | null>('get_listener', { platform, authorId });
}

export async function getListenerDonation(platform: string, authorId: string): Promise<ListenerDonation | null> {
  return invoke<ListenerDonation>('listener_donation', { platform, authorId });
}

export async function resetListenerDonation(platform: string, authorId: string): Promise<boolean> {
  return (await invoke<boolean>('reset_listener_donation', { platform, authorId })) ?? false;
}

export async function resetAllListenerDonations(): Promise<number | null> {
  return invoke<number>('reset_all_listener_donations');
}

export async function startListenerDonationChangedListener(handler: () => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen('listener-donation-changed', handler);
}

export async function updateListener(
  platform: string,
  authorId: string,
  nickname: string | null,
  label: string | null,
  memo: string | null,
  ttsMuted: boolean,
): Promise<ListenerRecord | null> {
  return invoke<ListenerRecord>('update_listener', { platform, authorId, nickname, label, memo, ttsMuted });
}

export async function listListeners(query: string | null, limit: number): Promise<ListenerRecord[]> {
  return (await invoke<ListenerRecord[]>('list_listeners', { query, limit })) ?? [];
}

export async function setListenerVoice(
  platform: string,
  authorId: string,
  voice: TtsVoiceOverride | null,
): Promise<ListenerRecord | null> {
  return invoke<ListenerRecord>('set_listener_voice', { platform, authorId, voice });
}

export async function getCommentLogDir(): Promise<string> {
  return (await invoke<string>('get_comment_log_dir')) ?? '';
}

export async function openCommentLogDir(): Promise<void> {
  await invoke<void>('open_comment_log_dir');
}

export async function deleteListener(platform: string, authorId: string): Promise<boolean> {
  return (await invoke<boolean>('delete_listener', { platform, authorId })) ?? false;
}

/** Subscribe to 'listener-updated' (record upsert or `{deleted: true}`). Returns unlisten. */
export async function startListenerUpdatedListener(handler: (u: ListenerUpdate) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<ListenerUpdate>('listener-updated', (event) => handler(event.payload));
}

/** Append a value to the moderation NG list (ngUsers / ngWords) in the config. */
/** 開いている設定画面には知らせない。古いフォームの全体保存は Rust が revision で拒否する。 */
export async function appendModerationValue(kind: 'ngUsers' | 'ngWords', value: string): Promise<void> {
  await invoke('append_moderation_value', { kind, value });
}

export async function getTtsQueueState(): Promise<TtsQueueState | null> {
  return invoke<TtsQueueState>('get_tts_queue_state');
}

export async function clearTtsQueue(): Promise<void> {
  await invoke<void>('clear_tts_queue');
}

export async function skipCurrentTts(): Promise<void> {
  await invoke<void>('skip_current_tts');
}

export async function ttsSpeakText(text: string): Promise<void> {
  await invoke<void>('tts_speak_text', { text });
}

export async function copyTextToClipboard(text: string): Promise<void> {
  if (isTauri()) {
    await invoke<void>('copy_text_to_clipboard', { text });
    return;
  }
  await navigator.clipboard.writeText(text);
}

export function probeBouyomi(host: string, port: number) {
  return invoke<void>('probe_bouyomi', { host, port });
}

export async function testTts(backend?: Engine, character?: MascotId): Promise<string> {
  const args = backend ? { backend, ...(character && { character }) } : undefined;
  return (await invoke<string>('test_tts', args)) ?? 'Tauri環境でのみテストできます';
}

export async function probeTtsEngine(engine: VoicevoxEngineKind, url: string, autoLaunch = true): Promise<TtsEngineProbe> {
  const res = await invoke<TtsEngineProbe>('probe_tts_engine', { engine, url, ...(!autoLaunch && engine === 'voicevox' && { autoLaunch }) });
  if (!res) throw new Error('Tauri環境でのみ接続テストできます');
  return res;
}

/** `replaces` の key の行をすべて外し、1 回の保存で置き換える(上書き設定は最初の行から Rust が引き継ぐ)。 */
export async function addChannel(channel: ChannelConfig, replaces: string | string[] = []): Promise<ChannelsCommit | null> {
  const keys = typeof replaces === 'string' ? [replaces] : replaces;
  return invoke<ChannelsCommit>('add_channel', { channel, replaces: keys.length ? keys : null });
}

export async function removeChannel(key: string): Promise<void> {
  await invoke<void>('remove_channel', { key });
}

/** Local hide. `platform` / `channel` let Rust also remove it from opted-in OBS overlays. */
export async function hideMessage(id: string, platform?: string, channel?: string): Promise<void> {
  await invoke<void>('hide_message', { id, platform, channel });
}

export async function getObsUrl(template?: string): Promise<string | null> {
  return invoke<string>('get_obs_url', { template });
}

export async function getObsGoalsUrl(): Promise<string> {
  return (await invoke<string>('get_obs_goals_url')) ?? 'http://127.0.0.1:11180/?template=goals&ws=ws://127.0.0.1:11180/stats';
}

export async function getObsPollUrl(): Promise<string> {
  return (await invoke<string>('get_obs_poll_url')) ?? 'http://127.0.0.1:11180/?template=poll&ws=ws://127.0.0.1:11180/poll';
}

export function getPollState(): Promise<PollSnapshot | null> {
  return invoke<PollSnapshot>('poll_state');
}

export function startPoll(request: PollStart): Promise<PollSnapshot | null> {
  return invoke<PollSnapshot>('poll_start', { ...request });
}

export function stopPoll(): Promise<PollSnapshot | null> {
  return invoke<PollSnapshot>('poll_stop');
}

export function resetPoll(): Promise<PollSnapshot | null> {
  return invoke<PollSnapshot>('poll_reset');
}

export function setPollDisplay(settings: PollDisplaySettings): Promise<PollSnapshot | null> {
  return invoke<PollSnapshot>('poll_set_display', { ...settings });
}

export async function getObsTimerUrl(): Promise<string> {
  return (await invoke<string>('get_obs_timer_url')) ?? 'http://127.0.0.1:11180/?template=timer&ws=ws://127.0.0.1:11180/timer';
}

export async function controlTimer(action: string, durationSec?: number): Promise<void> {
  await invoke<void>('control_timer', { action, durationSec });
}

/** OBS テンプレート一覧の 1 件。id は内蔵 `<name>`、カスタム `custom:<name>`。 */
export interface TemplateInfo {
  id: string;
  name: string;
  kind: 'builtin' | 'custom';
  editable: boolean;
}

export async function listTemplates(): Promise<TemplateInfo[]> {
  return (await invoke<TemplateInfo[]>('list_templates')) ?? [];
}

export async function readTemplateFile(name: string, file: string): Promise<string> {
  return (await invoke<string>('read_template_file', { name, file })) ?? '';
}

export async function writeTemplateFile(name: string, file: string, contents: string): Promise<void> {
  await invoke<void>('write_template_file', { name, file, contents });
}

/** テンプレート `source`(ID)をカスタム `name` として複製し、新しい 1 件を返す。 */
export async function duplicateTemplate(source: string, name: string): Promise<TemplateInfo> {
  const res = await invoke<TemplateInfo>('duplicate_template', { source, name });
  if (!res) throw new Error('Tauri環境でのみ複製できます');
  return res;
}

/** カスタムテンプレート(ID)を削除する。内蔵は Err。 */
export async function deleteTemplate(id: string): Promise<void> {
  await invoke<void>('delete_template', { id });
}

/** zip 取り込みの結果。skipped は許可外などで取り込まなかったファイル名。 */
export interface TemplateImportResult {
  template: TemplateInfo;
  files: number;
  skipped: string[];
}

/** zip のバイト列を raw body で渡し、カスタム `name` として取り込む。失敗時は日本語のエラー文字列で reject。 */
export async function importTemplateZip(name: string, bytes: Uint8Array): Promise<TemplateImportResult> {
  if (!isTauri()) throw new Error('Tauri環境でのみ取り込めます');
  return tauriInvoke<TemplateImportResult>('import_template_zip', bytes, {
    headers: { 'x-template-name': name }
  });
}

/** カスタム効果音の一覧。 */
export async function listCustomSounds(): Promise<CustomSound[]> {
  return (await invoke<CustomSound[]>('list_custom_sounds')) ?? [];
}

/** 音声のバイト列を raw body で渡して取り込む。名前は表示用だけで、保存名は Rust が付ける。 */
export async function addCustomSound(name: string, bytes: Uint8Array): Promise<CustomSound> {
  if (!isTauri()) throw new Error('Tauri環境でのみ取り込めます');
  return tauriInvoke<CustomSound>('add_custom_sound', bytes, {
    headers: { 'x-sound-name': encodeURIComponent(name) },
  });
}

/** 再生用の中身。無い・読めない時は null。 */
export async function readCustomSound(id: string): Promise<{ mime: string; bytes: Uint8Array } | null> {
  if (!isTauri()) return null;
  try {
    const buffer = await tauriInvoke<ArrayBuffer>('read_custom_sound', { id });
    const bytes = new Uint8Array(buffer);
    return { mime: soundMime(bytes), bytes };
  } catch {
    return null;
  }
}

function soundMime(bytes: Uint8Array): string {
  const tag = (offset: number, text: string) => text.split('').every((c, i) => bytes[offset + i] === c.charCodeAt(0));
  if (tag(0, 'RIFF') && tag(8, 'WAVE')) return 'audio/wav';
  if (tag(0, 'OggS')) return 'audio/ogg';
  return 'audio/mpeg';
}

/** 削除する。設定は書き換えない(使っていた規則は保存時と再生時に既定音へ寄る)。 */
export async function removeCustomSound(id: string): Promise<boolean> {
  return (await invoke<boolean>('remove_custom_sound', { id })) ?? false;
}

export interface GoalSkinInfo {
  directory: string;
  files: string[];
}

export async function getGoalSkinInfo(): Promise<GoalSkinInfo> {
  return (await invoke<GoalSkinInfo>('get_goal_skin_info')) ?? { directory: '', files: [] };
}

export async function publishParticipationState(): Promise<void> {
  await invoke<void>('publish_participation_state');
}

export async function getParticipants(): Promise<Participant[] | null> {
  return invoke<Participant[]>('get_participants');
}

export async function pickNextParticipant(): Promise<Participant | null> {
  return invoke<Participant>('pick_next_participant');
}

export async function pickRandomParticipant(): Promise<Participant | null> {
  return invoke<Participant>('pick_random_participant');
}

export async function removeParticipant(platform: string, userId: string): Promise<void> {
  await invoke<void>('remove_participant', { platform, userId });
}

export async function clearParticipants(): Promise<void> {
  await invoke<void>('clear_participants');
}

export async function injectTestComment(opts: InjectTestCommentOptions): Promise<void> {
  await invoke<void>('inject_test_comment', { ...opts });
}

/**
 * Post a message to the live chat as the configured account.
 * Twitch sends via an authenticated one-shot IRC connection (Rust side).
 * YouTube sends through the official Data API using the connected Google account.
 * No-op in browser-only mode (Tauri absent).
 */
export async function sendChatMessage(
  platform: 'twitch' | 'youtube',
  channel: string,
  text: string,
): Promise<void> {
  await invoke<void>('send_chat_message', { platform, channel, text });
}

export async function getYoutubeOauthStatus(): Promise<YoutubeOauthStatus | null> {
  return invoke<YoutubeOauthStatus>('get_youtube_oauth_status');
}

export async function connectYoutubeOauth(
  clientId: string,
  onConfigSaved?: ConfigSavedHandler<{ youtubeOauthClientId: string }>,
): Promise<YoutubeOauthStatus> {
  return (await invokeWithConfigSaved<YoutubeOauthStatus, { youtubeOauthClientId: string }>(
    'connect_youtube_oauth', { clientId }, onConfigSaved,
  )) ?? {
    configured: false,
    connected: false,
    channelTitle: null,
  };
}

export async function disconnectYoutubeOauth(): Promise<YoutubeOauthStatus> {
  return (await invoke<YoutubeOauthStatus>('disconnect_youtube_oauth')) ?? {
    configured: false,
    connected: false,
    channelTitle: null,
  };
}

export async function getTwitchOauthStatus(): Promise<TwitchOauthStatus | null> {
  return invoke<TwitchOauthStatus>('get_twitch_oauth_status');
}

/** Starts Device Code Flow and opens the verification page in the system browser. */
export async function beginTwitchLogin(): Promise<TwitchDeviceLogin | null> {
  return invoke<TwitchDeviceLogin>('begin_twitch_login');
}

/** Resolves when the device login completes, expires, or is cancelled. */
export async function awaitTwitchLogin(): Promise<TwitchOauthStatus | null> {
  return invoke<TwitchOauthStatus>('await_twitch_login');
}

export async function cancelTwitchLogin(): Promise<void> {
  await invoke<void>('cancel_twitch_login');
}

export async function disconnectTwitchOauth(): Promise<TwitchOauthStatus | null> {
  return invoke<TwitchOauthStatus>('disconnect_twitch_oauth');
}

/** Stream-side moderation. Rejects with `{code, message}` (see moderationActions.ts toModerationError). */
export async function moderateDeleteMessage(
  platform: string,
  channel: string,
  messageId: string,
  authorId: string,
): Promise<void> {
  await invoke<void>('moderate_delete_message', { platform, channel, messageId, authorId });
}

export async function moderateBanUser(
  platform: string,
  channel: string,
  authorId: string,
  durationSecs: number | null,
  reason: string | null,
): Promise<void> {
  await invoke<void>('moderate_ban_user', { platform, channel, authorId, durationSecs, reason });
}

export async function moderateUnbanUser(
  platform: string,
  channel: string,
  authorId: string,
): Promise<void> {
  await invoke<void>('moderate_unban_user', { platform, channel, authorId });
}

export async function checkForUpdate(): Promise<UpdateStatus | null> {
  return invoke<UpdateStatus>('check_for_update');
}

export async function openReleaseUrl(url: string): Promise<void> {
  if (!url) return;
  await invoke<void>('open_url', { url });
}

// ── Danmaku overlay window (透明・枠なし・クリック透過・最前面) ────────────────
// ニコ生風にコメントを画面へ流す別ウィンドウ。?window=danmaku で開き、
// main.ts が DanmakuOverlay だけを mount する。Rust の app.emit("chat") は
// 全ウィンドウ配信なので、このウィンドウも追加配線なしでコメントを受信できる。
const DANMAKU_LABEL = 'danmaku';

export async function isDanmakuOverlayOpen(): Promise<boolean> {
  if (!isTauri()) return false;
  const { WebviewWindow } = await import('@tauri-apps/api/webviewWindow');
  return (await WebviewWindow.getByLabel(DANMAKU_LABEL)) !== null;
}

export async function openDanmakuOverlay(): Promise<void> {
  if (!isTauri()) return;
  const { WebviewWindow } = await import('@tauri-apps/api/webviewWindow');
  if (await WebviewWindow.getByLabel(DANMAKU_LABEL)) return; // 既に開いている

  // プライマリモニタ全面を覆う(取得失敗時は 1920x1080 / 原点で代替)。
  // WebviewWindow の width/height/x/y は論理ピクセルなので scaleFactor で割る。
  let width = 1920;
  let height = 1080;
  let x = 0;
  let y = 0;
  try {
    const mon = await primaryMonitor();
    if (mon) {
      const sf = mon.scaleFactor || 1;
      width = Math.round(mon.size.width / sf);
      height = Math.round(mon.size.height / sf);
      x = Math.round(mon.position.x / sf);
      y = Math.round(mon.position.y / sf);
    }
  } catch (e) {
    console.warn('[danmaku] primaryMonitor failed; using fallback size', e);
  }

  const overlay = new WebviewWindow(DANMAKU_LABEL, {
    url: 'index.html?window=danmaku',
    transparent: true,
    decorations: false,
    alwaysOnTop: true,
    skipTaskbar: true,
    resizable: false,
    focus: false,
    shadow: false,
    width,
    height,
    x,
    y,
    title: 'fast-comment 弾幕',
  });

  await new Promise<void>((resolve, reject) => {
    overlay.once('tauri://created', () => resolve());
    overlay.once('tauri://error', (e) =>
      reject(new Error(`弾幕ウィンドウの生成に失敗: ${String((e as { payload?: unknown })?.payload ?? e)}`)),
    );
  });
}

export async function closeDanmakuOverlay(): Promise<void> {
  if (!isTauri()) return;
  const { WebviewWindow } = await import('@tauri-apps/api/webviewWindow');
  const existing = await WebviewWindow.getByLabel(DANMAKU_LABEL);
  if (existing) await existing.close();
}

/** トグル。新しい開閉状態(open=true)を返す。 */
export async function toggleDanmakuOverlay(): Promise<boolean> {
  if (!isTauri()) return false;
  if (await isDanmakuOverlayOpen()) {
    await closeDanmakuOverlay();
    return false;
  }
  await openDanmakuOverlay();
  return true;
}

export async function mascotSetEnabled(character: MascotId, enabled: boolean): Promise<MascotEnabledCommit | null> {
  return invoke<MascotEnabledCommit>('mascot_set_enabled', { character, enabled });
}

export async function mascotSetVisible(character: MascotId, visible: boolean): Promise<MascotSnapshot | null> {
  return invoke<MascotSnapshot>('mascot_set_visible', { character, visible });
}

export async function mascotSnapshot(): Promise<MascotOverview | null> {
  return invoke<MascotOverview>('mascot_snapshot');
}

export async function onMascotState(receive: (state: MascotSnapshot) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return getCurrentWebviewWindow().listen<MascotSnapshot>('mascot-state', ({ payload }) => receive(payload));
}

export async function openUrl(url: string): Promise<void> {
  if (!url) return;
  await invoke<void>('open_url', { url });
}

// ── X 自動告知(Intent モード) ─────────────────────────────────────────

/** 自動告知の状態(Rust `AutopostStatus`)。イベント `x-autopost-status` と起動時取得で同じ形。 */
export type XAutopostState =
  | 'idle'
  | 'pending'
  | 'awaitingApproval'
  | 'posting'
  | 'opened'
  | 'posted'
  | 'failed'
  | 'uncertain'
  | 'cancelled'
  | 'skipped';

export interface XAutopostStatus {
  state: XAutopostState;
  /** 描画済みの告知文面(猶予中・承認待ち・投稿後)。 */
  text?: string | null;
  /** 猶予が終わる時刻(epoch ms)。pending / awaitingApproval のみ。 */
  fireAtMs?: number | null;
  /** 承認待ちの失効時刻(epoch ms)。awaitingApproval のみ。 */
  expiresAtMs?: number | null;
  /** skipped / failed / cancelled の理由コード(stale・cooldown・Duplicate など)。 */
  reason?: string | null;
  tweetId?: string | null;
  /** 猶予中・承認待ちの告知の ID。取消・承認はこれを返し、別の告知に効かないようにする。 */
  id?: number | null;
  /** 再試行が実際に効く時だけ true(failed / uncertain)。 */
  canRetry?: boolean;
}

/** `preview_x_post` の結果。文字数は Rust 側で数える(UI は数えない)。 */
export interface XPostPreview {
  text: string;
  weightedLen: number;
  warnings: string[];
}

/** Rust `XPostError`。`invoke` の reject 値として届く。 */
export interface XPostErrorInfo {
  code: string;
  message: string;
}

export async function getXAutopostStatus(): Promise<XAutopostStatus | null> {
  return invoke<XAutopostStatus>('get_x_autopost_status');
}

export async function onXAutopostStatus(cb: (status: XAutopostStatus) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  const unlisten = await listen<XAutopostStatus>('x-autopost-status', (event) => cb(event.payload));
  return unlisten;
}

/** `id` はバナーに出ている告知の `XAutopostStatus.id`。 */
export async function cancelXAutopost(id: number): Promise<void> {
  await invoke<void>('cancel_x_autopost', { id });
}

/** `id` はバナーに出ている告知の `XAutopostStatus.id`。 */
export async function approveXAutopost(id: number): Promise<void> {
  await invoke<void>('approve_x_autopost', { id });
}

export async function retryXAutopost(): Promise<void> {
  await invoke<void>('retry_x_autopost');
}

/** 見本データでテンプレートを描画する。テンプレート不正時は `XPostErrorInfo` で reject。 */
export async function previewXPost(template: string): Promise<XPostPreview | null> {
  return invoke<XPostPreview>('preview_x_post', { template });
}

// ── X 自動告知(API モード) ────────────────────────────────────────────

/** Rust `XPostStatus`。API モードの接続状態。 */
export interface XPostStatus {
  clientId: string;
  configured: boolean;
  connected: boolean;
  username?: string | null;
  /** X Developer Console に登録するコールバック URL(`http://127.0.0.1:{port}/callback`)。 */
  callbackUrl: string;
  /** refresh 後の認証を保存できていない(アプリ終了までに保存できないと再ログインが必要)。 */
  unsavedToken: boolean;
}

/** `send_x_test_post` の結果。 */
export interface XTestPostResult {
  text: string;
  tweetId?: string | null;
}

export async function getXPostStatus(): Promise<XPostStatus | null> {
  return invoke<XPostStatus>('get_x_post_status');
}

/** Client ID とポートだけを保存し、ブラウザで X にログインする。失敗は `XPostErrorInfo` で reject。 */
export async function connectXPost(
  clientId: string,
  callbackPort: number,
  attempt: string,
  onConfigSaved?: ConfigSavedHandler<OAuthClientSaved>,
): Promise<XPostStatus | null> {
  return invokeWithConfigSaved<XPostStatus, OAuthClientSaved>(
    'connect_x_post', { clientId, callbackPort, attempt }, onConfigSaved,
  );
}

/** `attempt` の X ログインだけを取り消す(接続コマンドより先に届いても効く)。 */
export async function cancelXPostLogin(attempt: string): Promise<void> {
  await invoke<void>('cancel_x_post_login', { attempt });
}

/** OAuth ログインの試行 ID。接続と取消の対応づけに使う。 */
export function newOAuthAttempt(): string {
  return crypto.randomUUID();
}

/** X の許可を取り消し、この PC の保存を消す。API モードだった時は Intent モードへ戻る。 */
export async function disconnectXPost(
  onConfigSaved?: ConfigSavedHandler<{ xPost: Pick<XPostConfig, 'mode'> }>,
): Promise<XPostStatus | null> {
  return invokeWithConfigSaved<XPostStatus, { xPost: Pick<XPostConfig, 'mode'> }>('disconnect_x_post', {}, onConfigSaved);
}

/** テスト投稿(実際に公開され、課金される)。呼ぶ前に必ず確認を取る。 */
export async function sendXTestPost(): Promise<XTestPostResult | null> {
  return invoke<XTestPostResult>('send_x_test_post');
}

/** 行の「自分の配信」印だけを保存する(Source は再起動しない)。key は `${platform}:${identifier}`。 */
export async function setChannelOwnStream(key: string, own: boolean): Promise<ChannelsCommit | null> {
  return invoke<ChannelsCommit>('set_channel_own_stream', { key, own });
}

/** 行の上書きだけを保存する。`baseRevision` が古ければ `configChangedError` で拒否される。 */
export async function setChannelOverrides(
  key: string,
  overrides: ChannelOverrides,
  baseRevision: number,
): Promise<ChannelsCommit | null> {
  return invoke<ChannelsCommit>('set_channel_overrides', { key, overrides, baseRevision });
}


export async function getTwitcastingStatus(): Promise<import('./types').TwitcastingStatus | null> {
  return invoke<import('./types').TwitcastingStatus>('get_twitcasting_status');
}
export async function reloadTwitcastingStatus(): Promise<import('./types').TwitcastingStatus | null> {
  return invoke<import('./types').TwitcastingStatus>('reload_twitcasting_status');
}
export async function connectTwitcasting(
  clientId: string | undefined,
  callbackPort: number,
  attempt: string,
  onConfigSaved?: ConfigSavedHandler<OAuthClientSaved>,
): Promise<import('./types').TwitcastingStatus | null> {
  return invokeWithConfigSaved<import('./types').TwitcastingStatus, OAuthClientSaved>('connect_twitcasting', {
    clientId: clientId || null,
    callbackPort,
    attempt,
  }, onConfigSaved);
}
/** `attempt` のツイキャスログインだけを取り消す(接続コマンドより先に届いても効く)。 */
export async function cancelTwitcastingLogin(attempt: string): Promise<void> {
  await invoke<void>('cancel_twitcasting_login', { attempt });
}
export async function disconnectTwitcasting(): Promise<import('./types').TwitcastingStatus | null> {
  return invoke<import('./types').TwitcastingStatus>('disconnect_twitcasting');
}

// ── Achievements management (all aggregation/validation is done in Rust) ──
export async function listAchievements(): Promise<AchievementList | null> {
  return invoke<AchievementList>('list_achievements');
}

export async function achievementSchema(): Promise<AchievementSchema | null> {
  return invoke<AchievementSchema>('achievement_schema');
}

export async function commitAchievements(
  baseRevision: number,
  baseToken: string,
  enabled: boolean,
  achievements: AchievementDef[],
  rates: Record<string, number>,
  symbolOverrides: Record<string, string>,
): Promise<AchievementCommitReply | null> {
  return invoke<AchievementCommitReply>('commit_achievements', { baseRevision, baseToken, enabled, achievements, rates, symbolOverrides });
}

/** A fresh, unsaved achievement for `subject` with valid defaults; Rust assigns the id. */
export async function newAchievement(subject: AchievementSubjectKind): Promise<AchievementDef | null> {
  return invoke<AchievementDef | null>('new_achievement', { subject });
}

export async function duplicateAchievement(achievement: AchievementDef): Promise<AchievementDef | null> {
  return invoke<AchievementDef | null>('duplicate_achievement', { achievement });
}

export async function resetAchievementToPreset(id: string): Promise<AchievementDef | null> {
  return invoke<AchievementDef | null>('reset_achievement_to_preset', { id });
}

export async function listenerAchievements(platform: string, authorId: string): Promise<ListenerTrophy[]> {
  return (await invoke<ListenerTrophy[]>('listener_achievements', { platform, authorId })) ?? [];
}

export type Live2dModel = import('../mascot/live2d/contract').Model;

export interface Live2dStatus extends Live2dConfig {
  sdk: 'missing' | 'installed' | 'corrupt';
  models: Live2dModel[];
  knownModels: { source: string; path: string }[];
}

export interface ModelSelection extends Live2dConfig {
  warning?: string;
  revision: number | null;
}

export const live2dStatus = () => invoke<Live2dStatus>('live2d_status');
export const live2dInstallSdk = (consent: boolean) => invoke<void>('live2d_install_sdk', { consent });
export const live2dImportModel = (character: MascotId, path: string) => invoke<ModelSelection>('live2d_import_model', { character, path });
export const live2dSelectModel = (character: MascotId, modelId: string | null) => invoke<ModelSelection>('live2d_select_model', { character, modelId });
export const live2dDeleteModel = (modelId: string) => invoke<ModelSelection>('live2d_delete_model', { modelId });
