import type { AppConfig, TtsOptions, TtsDictEntry, VoicevoxEngineKind } from './ipc';
import {
  urlForEngineChange,
  buildVoicevoxParams,
  buildAutoSpeed,
  buildQueueLimits,
  kindTemplate,
  allTemplate,
  PARAM_RANGES,
  type VoicevoxParamKey,
} from './ttsSettings.ts';
import { sanitizeXPostNumbers } from './xAutopost.ts';
import fields from './previewFields.json' with { type: 'json' };

const MAX_LENGTH_DEFAULT = 140;
const DEFAULT_URL_VOICEVOX = 'http://127.0.0.1:50021';
const kinds = ['normal', 'superChat', 'membership', 'bits', 'gift', 'system'] as const;
type ReadKindKey = (typeof kinds)[number];
type TtsNumKey = {
  [K in keyof TtsOptions]-?: NonNullable<TtsOptions[K]> extends number ? K : never;
}[keyof TtsOptions];
type TtsBoolKey = {
  [K in keyof TtsOptions]-?: NonNullable<TtsOptions[K]> extends boolean ? K : never;
}[keyof TtsOptions];

function clampNumber(value: unknown, fallback: number, min: number, max: number): number {
  const n = typeof value === 'number' ? value : Number(value);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, n));
}

// Keep omission distinct from an explicit 100% (Bouyomi uses its own default).
export function masterVolumePatch(value: number): Patch {
  if (!Number.isFinite(value)) return {};
  return { tts: { options: { masterVolume: clampNumber(value, 1, 0, 1) } } };
}

function clampInt(value: unknown, fallback: number, min: number, max: number): number {
  return Math.trunc(clampNumber(value, fallback, min, max));
}

export function ttlMsFromSeconds(value: unknown): number {
  const n = typeof value === 'number' ? value : Number(value);
  if (!Number.isFinite(n) || n <= 0) return 12000;
  return clampInt(Math.round(n * 1000), 12000, 500, 600000);
}
function parseModerationText(value: string): string[] {
  return [
    ...new Set(
      value
        .split('\n')
        .map((s) => s.trim())
        .filter(Boolean),
    ),
  ];
}

function normalizeTtsDictionary(entries: TtsOptions['dictionary']): TtsDictEntry[] {
  return (entries ?? []).map((entry) => ({
    from: typeof entry.from === 'string' ? entry.from : '',
    to: typeof entry.to === 'string' ? entry.to : '',
    regex: entry.regex === true,
  }));
}

export function assignmentPatch(config: AppConfig) {
  return selectLeaves({ mascot: config.mascot }, path => path.endsWith('.ttsBackend'));
}

export function hydrateForm(config: AppConfig) {
  const readKinds = {} as Record<ReadKindKey, boolean>;
  const vvParams = {} as Record<VoicevoxParamKey, number | null>;
  const templateOn = {} as Record<ReadKindKey, boolean>;
  const templateText = {} as Record<ReadKindKey, string>;
  const obsTtlSeconds = (config.obs.ttlMs ?? 12000) / 1000;
  const { ngWords, ngUsers, highlights } = config.moderation;
  function ttsNum(key: TtsNumKey, fallback: number): number {
    const v = config?.tts.options?.[key];
    return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
  }
  function ttsBool(key: TtsBoolKey, fallback: boolean): boolean {
    const v = config?.tts.options?.[key];
    return typeof v === 'boolean' ? v : fallback;
  }
  const credTwitchOauth = config.credentials?.twitchOauth ?? '';
  const credTwitchUsername = config.credentials?.twitchUsername ?? '';
  const credTwitchClientId = config.credentials?.twitchClientId ?? '';
  const credTwitchClientSecret = config.credentials?.twitchClientSecret ?? '';
  const credYoutubeApiKey = config.credentials?.youtubeApiKey ?? '';
  const credYoutubeOauthClientId = config.credentials?.youtubeOauthClientId ?? '';
  const credXAuthToken = config.credentials?.xAuthToken ?? '';
  const credXCsrfToken = config.credentials?.xCsrfToken ?? '';
  const voicevoxSpeaker = ttsNum('voicevoxSpeaker', 1);
  const maxLength = ttsNum('maxLength', MAX_LENGTH_DEFAULT);
  const stripEmoji = ttsBool('stripEmoji', true);
  const zundamonStyle = ttsBool('zundamonStyle', false);
  const readName = ttsBool('readName', true);
  const bouyomiPath = config.tts.options.bouyomiPath ?? '';
  const bouyomiLaunchElevated = ttsBool('bouyomiLaunchElevated', false);
  const webSpeechRate = ttsNum('webSpeechRate', 1);
  const webSpeechPitch = ttsNum('webSpeechPitch', 1);
  const webSpeechVolume = ttsNum('webSpeechVolume', 1);
  const webSpeechVoice = config.tts.options.webSpeechVoice ?? '';
  const ttsDictionary = normalizeTtsDictionary(config.tts.options.dictionary);
  const nameFormat = config.tts.options.nameFormat ?? '{name}';
  const excludeUsersText = (config.tts.options.excludeUsers ?? []).join('\n');
  for (const k of kinds) readKinds[k] = config.tts.options.readKinds?.[k] !== false;
  const skipCommands = ttsBool('skipCommands', false);
  const o = config.tts.options;
  const engine = o.voicevoxEngine === 'aivisSpeech' ? 'aivisSpeech' : 'voicevox';
  const url = o.voicevoxUrl ?? DEFAULT_URL_VOICEVOX;
  const voicevoxEngine: VoicevoxEngineKind = engine;
  const voicevoxUrl = url;
  const voicevoxAutoLaunch = ttsBool('voicevoxAutoLaunch', true);
  for (const k of Object.keys(PARAM_RANGES) as VoicevoxParamKey[])
    vvParams[k] = o.voicevoxParams?.[k] ?? null;
  const autoSpeedEnabled = o.autoSpeed?.enabled ?? false;
  const autoQueueThreshold = o.autoSpeed?.queueThreshold ?? 2;
  const autoPerQueued = o.autoSpeed?.perQueued ?? 0.1;
  const autoLengthThreshold = o.autoSpeed?.lengthThreshold ?? 40;
  const autoPerTenChars = o.autoSpeed?.perTenChars ?? 0.05;
  const autoMaxSpeed = o.autoSpeed?.maxSpeed ?? 1.6;
  const queueMaxPending = o.queue?.maxPending ?? 64;
  const queueMaxWaitSec = o.queue?.maxWaitSec ?? 0;
  const templateAll = o.templates?.all ?? '{name} {text}';
  for (const k of kinds) {
    const t = o.templates?.[k] ?? null;
    templateOn[k] = t !== null;
    templateText[k] = t ?? '';
  }
  const logEnabled = config.log?.enabled !== false;
  const logRetentionDays = typeof config.log?.retentionDays === 'number' ? config.log.retentionDays : 30;
  return {
    assignments: assignmentPatch(config),
    ngWords,
    ngUsers,
    highlights,
    credTwitchOauth,
    credTwitchUsername,
    credTwitchClientId,
    credTwitchClientSecret,
    credYoutubeApiKey,
    credYoutubeOauthClientId,
    credXAuthToken,
    credXCsrfToken,
    voicevoxSpeaker,
    maxLength,
    stripEmoji,
    zundamonStyle,
    readName,
    bouyomiPath,
    bouyomiLaunchElevated,
    webSpeechRate,
    webSpeechPitch,
    webSpeechVolume,
    webSpeechVoice,
    ttsDictionary,
    nameFormat,
    excludeUsersText,
    readKinds,
    skipCommands,
    voicevoxEngine,
    voicevoxUrl,
    voicevoxAutoLaunch,
    vvParams,
    autoSpeedEnabled,
    autoQueueThreshold,
    autoPerQueued,
    autoLengthThreshold,
    autoPerTenChars,
    autoMaxSpeed,
    queueMaxPending,
    queueMaxWaitSec,
    templateAll,
    templateOn,
    templateText,
    logEnabled,
    logRetentionDays,
    obsTtlSeconds,
  };
}
export type SettingsForm = ReturnType<typeof hydrateForm>;

export function buildSettingsCandidate(source: AppConfig, form: SettingsForm): AppConfig {
  const config = applyPatch(structuredClone(source), form.assignments);
  let {
    ngWords,
    ngUsers,
    highlights,
    credTwitchOauth,
    credTwitchUsername,
    credTwitchClientId,
    credTwitchClientSecret,
    credYoutubeApiKey,
    credYoutubeOauthClientId,
    credXAuthToken,
    credXCsrfToken,
    voicevoxSpeaker,
    maxLength,
    stripEmoji,
    zundamonStyle,
    readName,
    bouyomiPath,
    bouyomiLaunchElevated,
    webSpeechRate,
    webSpeechPitch,
    webSpeechVolume,
    webSpeechVoice,
    ttsDictionary,
    nameFormat,
    excludeUsersText,
    readKinds,
    skipCommands,
    voicevoxEngine,
    voicevoxUrl,
    voicevoxAutoLaunch,
    vvParams,
    autoSpeedEnabled,
    autoQueueThreshold,
    autoPerQueued,
    autoLengthThreshold,
    autoPerTenChars,
    autoMaxSpeed,
    queueMaxPending,
    queueMaxWaitSec,
    templateAll,
    templateOn,
    templateText,
    logEnabled,
    logRetentionDays,
    obsTtlSeconds,
  } = form;
  config.moderation.ngWords = [...ngWords];
  config.moderation.ngUsers = [...ngUsers];
  config.moderation.highlights = [...highlights];
  const master = config.tts.options.masterVolume;
  if (master == null) delete config.tts.options.masterVolume;
  else if (Number.isFinite(master)) config.tts.options.masterVolume = clampNumber(master, 1, 0, 1);
  config.tts.options.voicevoxSpeaker = Number.isFinite(voicevoxSpeaker) ? Math.trunc(voicevoxSpeaker) : 1;
  config.tts.options.maxLength =
    Number.isFinite(maxLength) && maxLength >= 0 ? Math.trunc(maxLength) : MAX_LENGTH_DEFAULT;
  config.tts.options.stripEmoji = stripEmoji;
  config.tts.options.zundamonStyle = zundamonStyle;
  config.tts.options.readName = readName;
  config.tts.options.bouyomiPath = bouyomiPath.trim();
  config.tts.options.bouyomiLaunchElevated = bouyomiLaunchElevated;
  webSpeechRate = clampNumber(webSpeechRate, 1, 0.5, 2);
  webSpeechPitch = clampNumber(webSpeechPitch, 1, 0, 2);
  webSpeechVolume = clampNumber(webSpeechVolume, 1, 0, 1);
  webSpeechVoice = webSpeechVoice.trim();
  config.tts.options.webSpeechRate = webSpeechRate;
  config.tts.options.webSpeechPitch = webSpeechPitch;
  config.tts.options.webSpeechVolume = webSpeechVolume;
  config.tts.options.webSpeechVoice = webSpeechVoice;
  config.tts.options.nameFormat = nameFormat.trim() || '{name}';
  config.tts.options.excludeUsers = parseModerationText(excludeUsersText);
  config.tts.options.readKinds = { ...readKinds };
  config.tts.options.skipCommands = skipCommands;
  config.tts.options.voicevoxEngine = voicevoxEngine;
  config.tts.options.voicevoxAutoLaunch = voicevoxAutoLaunch;
  config.tts.options.voicevoxUrl = voicevoxUrl.trim() || urlForEngineChange('', voicevoxEngine);
  config.tts.options.voicevoxParams = buildVoicevoxParams(vvParams);
  config.tts.options.autoSpeed = buildAutoSpeed({
    enabled: autoSpeedEnabled,
    queueThreshold: autoQueueThreshold,
    perQueued: autoPerQueued,
    lengthThreshold: autoLengthThreshold,
    perTenChars: autoPerTenChars,
    maxSpeed: autoMaxSpeed,
  });
  config.tts.options.queue = buildQueueLimits(queueMaxPending, queueMaxWaitSec);
  config.tts.options.templates = {
    all: allTemplate(templateAll),
    normal: kindTemplate(templateOn.normal, templateText.normal),
    superChat: kindTemplate(templateOn.superChat, templateText.superChat),
    membership: kindTemplate(templateOn.membership, templateText.membership),
    bits: kindTemplate(templateOn.bits, templateText.bits),
    gift: kindTemplate(templateOn.gift, templateText.gift),
    system: kindTemplate(templateOn.system, templateText.system),
  };
  config.log = {
    ...config.log,
    enabled: logEnabled,
    retentionDays:
      Number.isFinite(logRetentionDays) && logRetentionDays >= 0 ? Math.trunc(logRetentionDays) : 30,
  };
  config.obs.ttlMs = ttlMsFromSeconds(obsTtlSeconds);
  if (config.ui) config.ui.notifyVolume = clampNumber(config.ui.notifyVolume, 0.5, 0, 1);
  if (config.soundEffects) config.soundEffects.volume = clampNumber(config.soundEffects.volume, 0.6, 0, 1);
  for (const [key, min, max] of [
    ['fontScalePct', 50, 200],
    ['danmakuFontSize', 12, 96],
    ['maxRows', 1, 1000],
    ['bgOpacityPct', 0, 100],
  ] as const) {
    const value = config.obs[key];
    if (typeof value === 'number') config.obs[key] = clampInt(value, min, min, max);
  }
  config.tts.options.dictionary = ttsDictionary;
  if (config.timer)
    config.timer.defaultDurationSec = clampInt(config.timer.defaultDurationSec, 300, 1, 4294967295);
  if (config.participation) config.participation.max = clampInt(config.participation.max, 0, 0, 4294967295);
  for (const k of [
    'comments',
    'viewers',
    'likes',
    'reactions',
    'donation',
    'commenters',
    'firstComments',
  ] as const)
    if (config.goals?.[k] != null) config.goals[k] = clampInt(config.goals[k], 0, 0, 4294967295);
  // 数値欄は u32。小数・負数のままだと設定全体の保存(デシリアライズ)が失敗する。
  if (config.xPost) config.xPost = sanitizeXPostNumbers(config.xPost);
  config.credentials = {
    twitchOauth: credTwitchOauth.trim(),
    twitchUsername: credTwitchUsername.trim(),
    twitchClientId: credTwitchClientId.trim(),
    twitchClientSecret: credTwitchClientSecret.trim(),
    youtubeApiKey: credYoutubeApiKey.trim(),
    youtubeOauthClientId: credYoutubeOauthClientId.trim(),
    xAuthToken: credXAuthToken.trim(),
    xCsrfToken: credXCsrfToken.trim(),
    // このフォームでは編集しない値(API モード用)。作り直しで消えないよう既存値を引き継ぐ。
    xPostClientId: config.credentials?.xPostClientId,
    twitcastingClientId: config.credentials?.twitcastingClientId,
  };
  return config;
}

export type Patch = Record<string, unknown>;
const record = (v: unknown): v is Patch => !!v && typeof v === 'object' && !Array.isArray(v);

// Invalid numeric drafts use NaN, while null explicitly restores the default.
export function same(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((value, i) => same(value, b[i]));
  }
  if (!record(a) || !record(b)) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every(key => Object.hasOwn(b, key) && same(a[key], b[key]));
}

export function diffSettings(before: unknown, after: unknown): Patch {
  const result: Patch = {};
  if (!record(after)) return result;
  for (const [key, value] of Object.entries(after)) {
    const prev = record(before) ? before[key] : undefined;
    if (record(value)) {
      const child = diffSettings(prev, value);
      if (Object.keys(child).length) result[key] = child;
    } else if (!same(prev, value)) result[key] = value;
  }
  return result;
}

export function applyPatch<T>(base: T, patch: Patch): T {
  const out: Patch = { ...(base as Patch) };
  for (const [key, value] of Object.entries(patch)) {
    if (key === '__proto__') continue;
    out[key] = record(value) ? applyPatch(out[key], value) : value;
  }
  return out as T;
}

export function selectLeaves(
  patch: Patch,
  keep: (path: string, value: unknown) => boolean,
  prefix = '',
): Patch {
  const out: Patch = {};
  for (const [key, value] of Object.entries(patch)) {
    const path = prefix ? prefix + '.' + key : key;
    if (record(value)) {
      const child = selectLeaves(value, keep, path);
      if (Object.keys(child).length) out[key] = child;
    } else if (keep(path, value)) out[key] = value;
  }
  return out;
}

const live = new Set(
  Object.entries(fields).flatMap(([parent, keys]) => keys.split(' ').map((key) => parent + '.' + key)),
);
export function projectPreview(changes: Patch) {
  const projected = selectLeaves(changes, (path, value) => live.has(path) && value !== undefined);
  for (const [path, keys] of [
    ['effects.rules', 'enabled keyword emoji count target animation durationMs cooldownMs'],
    ['tts.options.dictionary', 'from to regex'],
  ]) {
    const parts = path.split('.');
    const key = parts.pop()!;
    let parent: unknown = projected;
    for (const part of parts) parent = record(parent) ? parent[part] : null;
    if (record(parent) && Array.isArray(parent[key])) {
      const allowed = new Set(keys.split(' '));
      parent[key] = parent[key].map((row) =>
        selectLeaves(row, (k, v) => allowed.has(k) && !Array.isArray(v)),
      );
    }
  }
  return projected;
}
export function validObsPort(port: number) {
  return Number.isInteger(port) && port >= 1024 && port <= 65535;
}
