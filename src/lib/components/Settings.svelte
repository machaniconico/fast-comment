<script lang="ts">
  import { draft } from '../settingsDraft.svelte';
  import { assignmentPatch, buildSettingsCandidate, ttlMsFromSeconds, same } from '../settingsForm';
  import { onMount, onDestroy, untrack, tick } from 'svelte';
  import type {
    AppConfig, EffectRule, EffectsConfig, EffectTarget, GoalsConfig, InjectTestCommentOptions, TtsDictEntry, TtsOptions,
    TimerConfig, WelcomeConfig, YoutubeOauthStatus, TwitchOauthStatus, TwitchDeviceLogin, OAuthService,
    ConfigCommit, OAuthClientSaved, TtsDictionaryCommit, MascotId
  } from '../ipc';
  import {
    isTauri, mascotSetEnabled, getConfigSnapshot, setGoalsShowInApp, configChangedError, getObsUrl, getObsGoalsUrl, getObsTimerUrl, getObsPollUrl, exportCommentsCsv, injectTestComment, testKeywordEffect,
    setTtsPaused, clearTtsQueue, skipCurrentTts, probeTtsEngine, getYoutubeOauthStatus,
    connectYoutubeOauth, disconnectYoutubeOauth, getTwitchOauthStatus, beginTwitchLogin,
    awaitTwitchLogin, cancelTwitchLogin, disconnectTwitchOauth, getGoalSkinInfo, openUrl,
    getCommentLogDir, openCommentLogDir, openLicenseDoc, listListeners, deleteListener, resetAllListenerDonations
  } from '../ipc';
  import {
    urlForEngineChange,
    speakerLabel, PARAM_RANGES, type VoicevoxParamKey
  } from '../ttsSettings';
  import type { TemplateInfo, TtsEngineSpeaker, VoicevoxEngineKind } from '../ipc';
  import { applyDeleted } from '../templateCatalog';
  import { isListenerDeleted, safeAvatarUrl, type ListenerRecord, type ListenerUpdate } from '../types';
  import { ui, SETTINGS_ANCHOR_IDS } from '../ui.svelte';
  import { moderation } from '../moderation.svelte';
  import {
    theme,
    type AppearanceDensity,
    type AppearanceFontSize,
    type AppearanceTheme,
    type AppearanceTimeDisplay,
    type AppearanceViewerDisplay
  } from '../theme.svelte';
  import { buildCsv, store } from '../stores.svelte';
  import ConfigPortability from './ConfigPortability.svelte';
  import BackupPanel from './BackupPanel.svelte';
  import SoundEffectsSettings from './SoundEffectsSettings.svelte';
  import DanmakuSettings from './DanmakuSettings.svelte';
  import { characters, names, slotBackend, usedEngines, type Engine } from '../ttsEngines';
  import TtsTest from './TtsTest.svelte';
  import { validCid } from '../channelOverrides';
  import SeikaSettings from './SeikaSettings.svelte';
  import ChannelOverridesDialog from './ChannelOverridesDialog.svelte';
  import { setConfig, ttsSpeakText, type SeikaSpeaker } from '../ipc';
  let yukariSetup = $state(false);
  let seikaSpeakers = $state<SeikaSpeaker[] | null>(null);
  $effect(() => {
    void config?.tts.options.assistantSeikaUrl;
    void config?.tts.options.assistantSeikaUsername;
    void draft.seikaPassword;
    seikaSpeakers = null;
  });
  let channelEdit = $state<AppConfig['channels'][number]>();
  let manualOpen = $state(false);
  let manualText = $state('');
  async function toggleReading() {
    if (!draft.saved || draft.busy || draft.blocked) return;
    await draft.commitVolume();
    if (draft.busy) return;
    draft.busy = '読み上げを切り替え中…';
    try {
      // 未保存の声・認証情報は含めず、保存済みの親スイッチだけを更新する。
      const next = structuredClone(draft.saved);
      next.tts.enabled = next.tts.enabled === false;
      const result = await setConfig(next, draft.revision);
      if (!result) throw new Error();
      draft.receive(result);
    } catch {
      ui.showToast('読み上げを切り替えられませんでした。設定を確認してください。', 'error');
    } finally {
      draft.busy = '';
    }
  }
  async function manualSpeak() {
    try { await draft.flush(); await ttsSpeakText(manualText); }
    catch { ui.showToast('読み上げに失敗しました', 'error'); }
  }
  import MascotSettings from './MascotSettings.svelte';
  import ModerationPortability from './ModerationPortability.svelte';
  import TtsDictionaryPortability from './TtsDictionaryPortability.svelte';
  import ModerationTester from './ModerationTester.svelte';
  import TemplateEditor from './TemplateEditor.svelte';
  import XPostSettings from './XPostSettings.svelte';
  import TwitcastingSettings from './TwitcastingSettings.svelte';
  import IntegrationsSettings from './IntegrationsSettings.svelte';
  import StartupLaunchSettings from './StartupLaunchSettings.svelte';
  import AchievementsSettings from './AchievementsSettings.svelte';
  import SettingsSection from './SettingsSection.svelte';
  import { settingsCollapse } from '../settingsCollapse.svelte';
  import { DEFAULT_TWITCASTING_CALLBACK_PORT } from '../twitcasting';
  import { appUpdate } from '../appUpdate.svelte';
  import { configReloadMessage, configSync } from '../configSync.svelte';
  import { progressLabel, statusText } from '../appUpdate';

  interface Props {
    ttsPaused?: boolean;
    onConfigSaved?: (config: AppConfig, revision: number) => void;
    onStartupLaunchApprovalChanged?: (needsApproval: boolean) => void;
    focus?: 'all' | 'goals' | 'danmaku' | 'achievements';
  }

  let { ttsPaused = $bindable(false), onConfigSaved, onStartupLaunchApprovalChanged, focus = 'all' }: Props = $props();
  let localApiSettings: { refreshStatus: () => Promise<void> } | undefined = $state();

  function onThemeChange(event: Event) {
    theme.setTheme((event.currentTarget as HTMLSelectElement).value as AppearanceTheme);
  }

  function onFontSizeChange(event: Event) {
    theme.setFontSize((event.currentTarget as HTMLSelectElement).value as AppearanceFontSize);
  }

  function onDensityChange(event: Event) {
    theme.setDensity((event.currentTarget as HTMLSelectElement).value as AppearanceDensity);
  }

  function onTimeDisplayChange(event: Event) {
    theme.setTimeDisplay((event.currentTarget as HTMLSelectElement).value as AppearanceTimeDisplay);
  }

  function onViewerDisplayChange(event: Event) {
    theme.setViewerDisplay((event.currentTarget as HTMLSelectElement).value as AppearanceViewerDisplay);
  }

  // 外部サイトは既定ブラウザで開く。<a href> だと webview 自体が遷移してしまう。
  function openExternal(url: string) {
    void openUrl(url).catch((e) => console.warn('[Settings] open url failed', e));
  }

  function onWrapCommentsChange(event: Event) {
    theme.setWrapComments((event.currentTarget as HTMLInputElement).checked);
  }

  function onShowAvatarsChange(event: Event) {
    theme.setShowAvatars((event.currentTarget as HTMLInputElement).checked);
  }

  function onShowViewerBadgesChange(event: Event) {
    theme.setShowViewerBadges((event.currentTarget as HTMLInputElement).checked);
  }

  function onShowCommentMilestonesChange(event: Event) {
    theme.setShowCommentMilestones((event.currentTarget as HTMLInputElement).checked);
  }

  function onYoutubeMemberNameGreenChange(event: Event) {
    if (!config) return;
    config.ui.youtubeMemberNameGreen = (event.currentTarget as HTMLInputElement).checked;
  }

  function onTwitchNativeStyleChange(event: Event) {
    if (!config) return;
    config.ui.twitchNativeStyle = (event.currentTarget as HTMLInputElement).checked;
  }

  let config: AppConfig | null = $state(null);
  let obsBaseUrl: string = $state('');
  let obsGoalsBaseUrl: string = $state('');
  let obsTimerBaseUrl: string = $state('');
  let obsPollUrl = $state('');
  let copiedPollObs = $state(false);
  let copiedObs: boolean = $state(false);
  let copiedGiftObs: boolean = $state(false);
  let copiedDanmakuObs: boolean = $state(false);
  let copiedGoalsObs: boolean = $state(false);
  let copiedTimerObs: boolean = $state(false);
  let copiedCsvPath: boolean = $state(false);
  let goalSkinDirectory: string = $state('');
  let goalSkinFiles: string[] = $state([]);
  let goalSkinLoading: boolean = $state(false);
  let goalSkinError: string = $state('');

  // NG / highlight lists
  let ngWords: string[] = $state([]);
  let ngUsers: string[] = $state([]);
  let highlights: string[] = $state([]);
  let ngWordDraft: string = $state('');
  let ngUserDraft: string = $state('');
  let highlightDraft: string = $state('');

  // Template selection is persisted in config (config.obs.template); SPEC §10
  // mandates config as the single persistence source (no localStorage).
  // 候補は TemplateEditor が list_templates で取った ID(複製・削除の直後にも届く)。
  let templateIds: string[] = $state([]);

  // 目標バーの内蔵テンプレ。値は templates/<id>/ のディレクトリ名。
  const DEFAULT_GOALS_TEMPLATE = 'goals';
  const BUILTIN_GOALS_TEMPLATES: ReadonlyArray<{ id: string; label: string }> = [
    { id: 'goals', label: '標準' },
    { id: 'goals-neon', label: 'ネオン' },
    { id: 'goals-retro', label: 'レトロ' },
  ];
  // スキン(グラス等・自作PNG)は標準テンプレと、その複製でだけ効く。
  const SKINLESS_GOALS_TEMPLATES = new Set(['goals-neon', 'goals-retro']);

  function normalizeGoalsTemplate(value: unknown): string {
    if (typeof value !== 'string') return DEFAULT_GOALS_TEMPLATE;
    const v = value.trim();
    if (BUILTIN_GOALS_TEMPLATES.some((t) => t.id === v)) return v;
    // templates.rs の is_valid_template_name と同じ文法(ASCII 英数・-・_、1〜64 バイト)。
    if (/^custom:[A-Za-z0-9_-]{1,64}$/.test(v)) return v;
    return DEFAULT_GOALS_TEMPLATE;
  }

  // 一覧の取得に成功した後、選んでいたカスタムが無ければ(削除済みなど) 標準に戻す。
  // 取得前・失敗時(templateIds が空)は値を保つ。
  function dropMissingGoalsTemplate() {
    if (!config || templateIds.length === 0) return;
    const current = config.goals.template;
    if (current.startsWith('custom:') && !templateIds.includes(current)) {
      config.goals.template = DEFAULT_GOALS_TEMPLATE;
    }
  }

  const customGoalsTemplateIds = $derived.by(() => {
    const ids = templateIds.filter((id) => id.startsWith('custom:'));
    const current = config?.goals.template;
    // 一覧の取得前や、一覧に無いカスタムを選んでいる時も選択肢から消さない。
    if (typeof current === 'string' && current.startsWith('custom:') && !ids.includes(current)) {
      ids.unshift(current);
    }
    return ids;
  });

  function onTemplatesChange(list: TemplateInfo[], removedId?: string) {
    templateIds = list.map((t) => t.id);
    if (config && removedId !== undefined) {
      config.obs.template = applyDeleted(list, removedId, config.obs.template).current;
    }
    dropMissingGoalsTemplate();
  }

  let mascotSettings = $state<MascotSettings>();
  let mascotReloadVersion = $state(0);
  const mascotSectionVisible = $derived(focus === 'all' && (!settingsCollapse.enabled ||
    (settingsCollapse.query.trim() ? !!settingsCollapse.matches['settings-mascot'] : settingsCollapse.isOpen('settings-mascot'))));
  let pendingMascot = $state<{ character: MascotId; enabled: boolean } | null>(null);
  let mascotError = $state('');
  let saving: boolean = $state(false);
  let twitcastingPortInvalid = $state(false);
  let xPostPortInvalid = $state(false);
  const oauthConnecting = $state({ twitcasting: false, xPost: false });
  const oauthConfigRevision = $state({ twitcasting: 0, xPost: 0 });
  // フォームが基づく設定の revision。全体保存はこれを送り、古ければ Rust が拒否する。
  // 進めるのは get_config で丸ごと置き換えた時と、自分の書込の応答が基準 + 1 ちょうどの時だけ。
  let baseRevision: number | undefined;
  const reloading = $state({ all: 0, moderation: 0, twitcasting: 0, xPost: 0 });
  // 全体保存の応答はフォーム全体を置き換えるので、保存中も入力させない。
  const allFieldsLocked = $derived(saving || !!draft.busy || reloading.all > 0 || configSync.importing === 'all');
  const moderationFieldsLocked = $derived(reloading.moderation > 0 || configSync.importing === 'moderation');
  // 規則の保存が済み、再読込を待っている間は全体を読み直せる。
  const manualReloadDisabled = $derived(
    saving || allFieldsLocked || !!pendingMascot || configSync.importing === 'ttsDictionary'
      || (configSync.importing === 'moderation' && reloading.moderation === 0)
  );
  const localError = $derived.by(() => {
    const cidMessage = 'CID は 0〜4294967295 の整数です';
    if (!validCid(config?.tts.options.assistantSeikaCid)) return { path: 'assistantSeikaCid', message: cidMessage };
    if (!validCid(config?.mascot.characters.yukari.assistantSeikaCid)) {
      return { path: 'mascot.characters.yukari.assistantSeikaCid', message: cidMessage };
    }
    for (const [key, n] of Object.entries(config?.tts.options.assistantSeikaEffects ?? {})) {
      if (n != null && (!Number.isFinite(n) || n < 0 || (key === 'speed' && !n))) {
        return { path: 'assistantSeikaEffects.' + key, message: '速度は正の数、ほかの効果は 0 以上にしてください' };
      }
    }
  });
  const saveBlockedReason = $derived.by(() => {
    if (localError) return localError.message;
    if (pendingMascot) return 'マスコット設定を保存中です';
    if (configSync.reloadRequired) return configReloadMessage;
    if (configSync.importing) return '設定をインポート中です';
    if (configSync.reloading) return '設定を読み込み中です';
    if (twitcastingPortInvalid || xPostPortInvalid) return 'OAuth の待受ポートを確認してください';
    if (oauthConnecting.twitcasting || oauthConnecting.xPost) return 'OAuth の接続処理中です';
    return '';
  });
  let saveMsg: string = $state('');
  let saveWarned: boolean = $state(false);
  let exportingCsv: boolean = $state(false);
  let csvExportPath: string = $state('');
  let csvExportMsg: string = $state('');
  let injectingTestComment: boolean = $state(false);
  let testCommentMsg: string = $state('');

  type TestPlatform = InjectTestCommentOptions['platform'];
  type TestKind = NonNullable<InjectTestCommentOptions['kind']>;

  let testPlatform: TestPlatform = $state('youtube');
  let testName: string = $state('テスト太郎');
  let testText: string = $state('配信準備テストです');
  let testKind: TestKind = $state('normal');
  let testAmount: string = $state('500');
  let testCount: number = $state(1);

  // External API/chat credentials.
  let credTwitchOauth: string = $state('');
  let credTwitchUsername: string = $state('');
  let credTwitchClientId: string = $state('');
  let credTwitchClientSecret: string = $state('');
  let credYoutubeApiKey: string = $state('');
  let credYoutubeOauthClientId: string = $state('');
  let credXAuthToken: string = $state('');
  let credXCsrfToken: string = $state('');
  let youtubeOauthStatus: YoutubeOauthStatus | null = $state(null);
  let youtubeOauthBusy: boolean = $state(false);
  let youtubeOauthMsg: string = $state('');
  let youtubeOauthOk: boolean | null = $state(null);
  let twitchOauthStatus: TwitchOauthStatus | null = $state(null);
  let twitchLogin: TwitchDeviceLogin | null = $state(null);
  let twitchBusy: boolean = $state(false);
  let twitchMsg: string = $state('');
  let twitchOk: boolean | null = $state(null);
  let twitchCodeCopied: boolean = $state(false);
  // この画面が開始したログインの番号と破棄フラグ。古い await の結果で状態を更新しない。
  let twitchLoginAttempt = 0;
  let twitchLoginPending = false;
  let destroyed = false;

  // Scroll to settings section when the command palette sets a settingsAnchor.
  // Gate on `config`: the tts/obs/moderation sections live inside {#if config},
  // so a cold navigation from the comments tab mounts Settings while config is
  // still loading (null) and the target section is not yet in the DOM. We read
  // `config` (so it is tracked as a dependency) and bail without clearing the
  // anchor until config resolves; the effect then re-fires and the scroll lands.
  $effect(() => {
    settingsCollapse.enabled = focus === 'all';
    return () => {
      settingsCollapse.enabled = false;
      settingsCollapse.query = '';
    };
  });

  $effect(() => {
    const a = ui.settingsAnchor;
    if (!a) return;
    if (!config) return;
    const id = SETTINGS_ANCHOR_IDS[a];
    // 畳まれた節の中にある目標は、先にその節を開いてからスクロールする。
    const owner = document.getElementById(id)?.closest<HTMLElement>('[data-settings-section]');
    if (owner?.dataset.settingsSection) settingsCollapse.open(owner.dataset.settingsSection);
    void tick().then(() => requestAnimationFrame(() => {
      const target = document.getElementById(id);
      const container = target?.closest<HTMLElement>('.settings');
      if (!target || !container) return;

      // scrollIntoView also scrolls the document, which moves the fixed-height
      // app header outside the WebView with no visible way to scroll it back.
      // Move only the Settings pane and recover any document scroll left by an
      // older build.
      window.scrollTo(0, 0);
      const top =
        container.scrollTop
        + target.getBoundingClientRect().top
        - container.getBoundingClientRect().top
        - 12;
      container.scrollTo({ top: Math.max(0, top), behavior: 'smooth' });
    }));
    ui.clearSettingsAnchor();
  });

  // setTimeout handles (cleared on destroy)
  let saveMsgTimer: ReturnType<typeof setTimeout> | null = null;
  let copiedObsTimer: ReturnType<typeof setTimeout> | null = null;
  let copiedGiftObsTimer: ReturnType<typeof setTimeout> | null = null;
  let copiedDanmakuObsTimer: ReturnType<typeof setTimeout> | null = null;
  let copiedGoalsObsTimer: ReturnType<typeof setTimeout> | null = null;
  let copiedTimerObsTimer: ReturnType<typeof setTimeout> | null = null;
  let copiedCsvPathTimer: ReturnType<typeof setTimeout> | null = null;
  let testCommentMsgTimer: ReturnType<typeof setTimeout> | null = null;
  let ttsControlMsgTimer: ReturnType<typeof setTimeout> | null = null;

  // Bound proxies for TTS option fields
  // Rust default for tts.options.maxLength is 140 (config.rs default_max_read_len).
  // Initial/fallback must match so an unedited save does not silently change it.
  const MAX_LENGTH_DEFAULT = 140;
  let voicevoxSpeaker: number = $state(1);
  let maxLength: number = $state(MAX_LENGTH_DEFAULT);
  let stripEmoji: boolean = $state(true);
  let zundamonStyle: boolean = $state(false);
  let readName: boolean = $state(true);
  let bouyomiPath: string = $state('');
  let bouyomiLaunchElevated: boolean = $state(false);
  let webSpeechRate: number = $state(1);
  let webSpeechPitch: number = $state(1);
  let webSpeechVolume: number = $state(1);
  let webSpeechVoice: string = $state('');
  let ttsDictionary: TtsDictEntry[] = $state([]);
  const READ_KIND_LABELS: [ReadKindKey, string][] = [
    ['normal', '通常'], ['superChat', 'スーパーチャット'], ['membership', 'メンバー'],
    ['bits', 'ビッツ'], ['gift', 'ギフト'], ['system', 'システム']
  ];
  type ReadKindKey = 'normal' | 'superChat' | 'membership' | 'bits' | 'gift' | 'system';
  let nameFormat: string = $state('{name}');
  let excludeUsersText: string = $state('');
  let readKinds: Record<ReadKindKey, boolean> = $state({
    normal: true, superChat: true, membership: true, bits: true, gift: true, system: true
  });
  let skipCommands: boolean = $state(false);
  const DEFAULT_URL_VOICEVOX = 'http://127.0.0.1:50021';
  let voicevoxEngine: VoicevoxEngineKind = $state('voicevox');
  let voicevoxUrl: string = $state(DEFAULT_URL_VOICEVOX);
  let voicevoxAutoLaunch = $state(true);
  let probing: boolean = $state(false);
  let probeMsg: string = $state('');
  let probeOk: boolean | null = $state(null);
  let probeSpeakers: TtsEngineSpeaker[] = $state([]);
  let voicevoxMascotSpeakers: TtsEngineSpeaker[] = $state([]);
  const mascotSpeakers = $derived(voicevoxEngine === 'voicevox' ? probeSpeakers : voicevoxMascotSpeakers);
  let probingMascot: MascotId | null = $state(null);
  type MascotProbeResults = Partial<Record<MascotId, { speakerId: number; status: string }>>;
  let backendMascotProbeResults: MascotProbeResults = $state({});
  let voicevoxMascotProbeResults: MascotProbeResults = $state({});
  const mascotProbeResults = $derived(voicevoxEngine === 'voicevox' ? backendMascotProbeResults : voicevoxMascotProbeResults);
  const ttsBackendValue = $derived.by(() => {
    const backend = config?.tts.backend ?? 'none';
    return backend === 'voicevox' && probeSpeakers.some((sp) => sp.id === voicevoxSpeaker && sp.style)
      ? `voicevox:${voicevoxSpeaker}`
      : backend;
  });
  const PARAM_LABELS: [VoicevoxParamKey, string][] = [
    ['speedScale', '話速'], ['pitchScale', '音高'], ['intonationScale', '抑揚'],
    ['volumeScale', '音量'], ['prePhonemeLength', '開始無音(秒)'], ['postPhonemeLength', '終了無音(秒)']
  ];
  let vvParams: Record<VoicevoxParamKey, number | null> = $state({
    speedScale: null, pitchScale: null, intonationScale: null,
    volumeScale: null, prePhonemeLength: null, postPhonemeLength: null
  });
  let autoSpeedEnabled: boolean = $state(false);
  let autoQueueThreshold: number = $state(2);
  let autoPerQueued: number = $state(0.1);
  let autoLengthThreshold: number = $state(40);
  let autoPerTenChars: number = $state(0.05);
  let autoMaxSpeed: number = $state(1.6);
  let queueMaxPending: number = $state(64);
  let queueMaxWaitSec: number = $state(0);
  let templateAll: string = $state('{name} {text}');
  let templateOn: Record<ReadKindKey, boolean> = $state({
    normal: false, superChat: false, membership: false, bits: false, gift: false, system: false
  });
  let templateText: Record<ReadKindKey, string> = $state({
    normal: '', superChat: '', membership: '', bits: '', gift: '', system: ''
  });
  let logEnabled: boolean = $state(true);
  let logRetentionDays: number = $state(30);
  let logDir: string = $state('');
  let logMsg: string = $state('');
  let listenerQuery: string = $state('');
  let listenerRows: ListenerRecord[] = $state([]);
  let listenerLoading: boolean = $state(false);
  let listenerMsg: string = $state('');
  let listenerResetting = $state(false);
  let listenerResetMsg = $state('');
  let listenerSeq = 0;
  let ttsControlBusy: boolean = $state(false);
  let ttsControlMsg: string = $state('');
  let speechVoices: SpeechSynthesisVoice[] = $state([]);
  let speechVoicesListenerAttached: boolean = false;
  let obsTtlSeconds: number = $state(12);

  function hydrateConfig(nextConfig: AppConfig | null) {
    const previousBackend = config?.tts.backend;
    config = nextConfig;
    oauthConfigRevision.twitcasting += 1;
    oauthConfigRevision.xPost += 1;
    twitcastingPortInvalid = false;
    xPostPortInvalid = false;
    if (config) {
      config.tts.options.assistantSeikaEffects ??= {};
      config.backup ??= { enabled: true, keep: 10 };
      config.ui.showDonationPanel ??= false;
      config.ui.showFirstCommentPanel ??= false;
      applyModerationConfig(config.moderation);
      const previousEngine = voicevoxEngine;
      const previousUrl = voicevoxUrl;
      ({ ngWords, ngUsers, highlights, credTwitchOauth, credTwitchUsername, credTwitchClientId,
      credTwitchClientSecret, credYoutubeApiKey, credYoutubeOauthClientId, credXAuthToken, credXCsrfToken,
      voicevoxSpeaker, maxLength, stripEmoji, zundamonStyle, readName, bouyomiPath, bouyomiLaunchElevated,
      webSpeechRate, webSpeechPitch, webSpeechVolume, webSpeechVoice, ttsDictionary, nameFormat,
      excludeUsersText, readKinds, skipCommands, voicevoxEngine, voicevoxUrl, voicevoxAutoLaunch, vvParams, autoSpeedEnabled,
      autoQueueThreshold, autoPerQueued, autoLengthThreshold, autoPerTenChars, autoMaxSpeed, queueMaxPending,
      queueMaxWaitSec, templateAll, templateOn, templateText, logEnabled, logRetentionDays, obsTtlSeconds } = draft.form(config));
      const endpointChanged = previousEngine !== voicevoxEngine || previousUrl !== voicevoxUrl;
      if (endpointChanged) resetBackendProbe();
      if (endpointChanged || previousBackend === undefined ||
        (previousBackend !== 'voicevox' && config.tts.backend === 'voicevox')) autoProbeTtsEngine();
      normalizeObsConfig();
      normalizeGoalsConfig();
      normalizeTimerConfig();
      normalizeEffectsConfig();
      normalizeWelcomeConfig();
      normalizeParticipationConfig();
    }
  }

  function readForm() {
    return $state.snapshot({ assignments: assignmentPatch(config!), ngWords, ngUsers, highlights, credTwitchOauth, credTwitchUsername, credTwitchClientId,
      credTwitchClientSecret, credYoutubeApiKey, credYoutubeOauthClientId, credXAuthToken, credXCsrfToken,
      voicevoxSpeaker, maxLength, stripEmoji, zundamonStyle, readName, bouyomiPath, bouyomiLaunchElevated,
      webSpeechRate, webSpeechPitch, webSpeechVolume, webSpeechVoice, ttsDictionary, nameFormat,
      excludeUsersText, readKinds, skipCommands, voicevoxEngine, voicevoxUrl, voicevoxAutoLaunch, vvParams, autoSpeedEnabled,
      autoQueueThreshold, autoPerQueued, autoLengthThreshold, autoPerTenChars, autoMaxSpeed, queueMaxPending,
      queueMaxWaitSec, templateAll, templateOn, templateText, logEnabled, logRetentionDays, obsTtlSeconds });
  }

  function candidate() {
    return buildSettingsCandidate($state.snapshot(config!), readForm());
  }

  function showDraft() {
    if (!draft.candidate) return;
    hydrateConfig(structuredClone(draft.candidate));
    baseRevision = draft.revision;
    draft.begin(candidate());
  }

  async function changeGoals(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const checked = input.checked;
    input.checked = !checked;
    input.disabled = true;
    try {
      const commit = await setGoalsShowInApp(checked);
      if (commit) applyCommit(commit.revision, () => { if (config) config.goals.showInApp = commit.showInApp; });
    } catch { ui.showToast('目標の表示設定を保存できませんでした', 'error'); }
    finally { input.disabled = false; }
  }

  function applyModerationConfig(rules: AppConfig['moderation']) {
    bulk = {};
    if (config) config.moderation = rules;
    ngWords = normalizeModerationEntries(rules.ngWords);
    ngUsers = normalizeModerationEntries(rules.ngUsers);
    highlights = normalizeModerationEntries(rules.highlights);
  }

  /** 基準より新しい revision か。基準は単調増加で、それ以下の応答は何も反映しない。 */
  function newerThanBase(revision: number): boolean {
    if (revision > configSync.revision) configSync.revision = revision;
    return baseRevision === undefined || revision > baseRevision;
  }

  /** 自分が呼んだ書込の応答。基準 + 1 ちょうどなら書いた部分を反映して基準を進め、それより先なら読み直しを求める。 */
  function applyCommit(revision: number | null, apply: () => void, late = false) {
    if (revision === null || destroyed || !newerThanBase(revision)) return;
    // コマンドが settle した後に届いた接続系の通知は反映しない。基準より新しい保存なので読み直しを求める。
    if (!late && baseRevision !== undefined && revision === baseRevision + 1) {
      const before = candidate();
      apply();
      draft.commit(before, candidate(), revision);
      baseRevision = revision;
    } else {
      configSync.reloadRequired = true;
    }
  }

  async function reloadConfig(scope: 'all' | 'moderation' | readonly OAuthService[]): Promise<boolean> {
    if (destroyed) return false;

    const targets: readonly (keyof typeof reloading)[] = typeof scope === 'string' ? [scope] : scope;
    for (const target of targets) reloading[target] += 1;
    configSync.reloading += 1;

    let timeout: number | undefined;
    try {
      const deadline = new Promise<null>(resolve => {
        timeout = window.setTimeout(() => resolve(null), 10_000);
      });
      const snapshot = await Promise.race([getConfigSnapshot(), deadline]);
      if (destroyed) return false;
      if (!snapshot) {
        configSync.reloadRequired = true;
        return false;
      }
      const { config: saved, revision } = snapshot;
      const newer = newerThanBase(revision);

      if (scope === 'all') {
        if (newer) {
          draft.receive(snapshot);
          showDraft();
          baseRevision = draft.revision;
          onConfigSaved?.(saved, revision);
        }
        // 基準と同じ revision を読めたなら、フォームは保存済みの設定と揃っている。
        if (baseRevision === revision && revision >= configSync.revision) {
          configSync.reloadRequired = false;
          draft.refresh();
          mascotReloadVersion += 1;
        }
      } else if (newer) {
        // 部分読込では基準を進めない。基準より新しい保存があったので、全体の読み直しを求める。
        if (scope === 'moderation') applyModerationConfig(saved.moderation);
        else for (const service of scope) applySavedOAuthConfig(saved, service);
        configSync.reloadRequired = true;
      }
      return true;
    } catch {
      if (!destroyed) configSync.reloadRequired = true;
      return false;
    } finally {
      window.clearTimeout(timeout);
      for (const target of targets) reloading[target] -= 1;
      configSync.reloading -= 1;
    }
  }

  function reloadImportedConfig() {
    if (!manualReloadDisabled) return reloadConfig('all');
  }

  function onOAuthConnectingChange(service: OAuthService, connecting: boolean) {
    oauthConnecting[service] = connecting;
  }

  function applySavedOAuthConfig(saved: AppConfig, service: OAuthService) {
    applyOAuthClient(service, {
      clientId: (service === 'xPost' ? saved.credentials?.xPostClientId : saved.credentials?.twitcastingClientId) ?? null,
      callbackPort: (service === 'xPost' ? saved.xPost?.callbackPort : saved.twitcasting?.callbackPort) ?? 0,
    });
  }

  /** 保存済みの OAuth 項目(ClientID と待受ポート)をフォームへ写す。 */
  function applyOAuthClient(service: OAuthService, saved: OAuthClientSaved) {
    if (!config) return;
    const clientId = saved.clientId ?? undefined;
    if (service === 'xPost') {
      config.credentials = { ...config.credentials, xPostClientId: clientId };
      if (config.xPost) config.xPost.callbackPort = saved.callbackPort;
      xPostPortInvalid = false;
    } else {
      config.credentials = { ...config.credentials, twitcastingClientId: clientId };
      config.twitcasting = { ...(config.twitcasting ?? {}), callbackPort: saved.callbackPort };
      twitcastingPortInvalid = false;
    }
    oauthConfigRevision[service] += 1;
  }

  function onOAuthConfigSaved(service: OAuthService, commit: ConfigCommit<OAuthClientSaved>, late: boolean) {
    applyCommit(commit.revision, () => applyOAuthClient(service, commit), late);
  }

  onMount(async () => {
    void appUpdate.loadCurrentVersion();
    if (isTauri()) await reloadConfig('all');
    if (destroyed) return;
    refreshLogDir();
    try {
      youtubeOauthStatus = await getYoutubeOauthStatus();
      moderation.setYoutubeConnected(youtubeOauthStatus?.connected === true);
    } catch (e) {
      youtubeOauthMsg = e instanceof Error ? e.message : String(e);
      youtubeOauthOk = false;
    }

    await refreshTwitchOauth();

    const url = await getObsUrl();
    obsBaseUrl = url ?? 'http://127.0.0.1:11180/?template=default';
    obsGoalsBaseUrl = await getObsGoalsUrl();
    obsTimerBaseUrl = await getObsTimerUrl();
    obsPollUrl = await getObsPollUrl();
    await refreshGoalSkins();

    refreshSpeechVoices();
    if (typeof window !== 'undefined' && 'speechSynthesis' in window) {
      window.speechSynthesis.addEventListener('voiceschanged', refreshSpeechVoices);
      speechVoicesListenerAttached = true;
    }
  });

  onDestroy(() => {
    draft.seikaPassword = undefined;
    destroyed = true;
    if (twitchLoginPending) {
      twitchLoginPending = false;
      // 自分が開始したログイン待機を止め、Rust 側のポーリングを残さない。
      cancelTwitchLogin().catch(() => {});
    }
    draft.blocked = '';
    if (saveMsgTimer !== null) clearTimeout(saveMsgTimer);
    if (copiedObsTimer !== null) clearTimeout(copiedObsTimer);
    if (copiedGiftObsTimer !== null) clearTimeout(copiedGiftObsTimer);
    if (copiedDanmakuObsTimer !== null) clearTimeout(copiedDanmakuObsTimer);
    if (copiedGoalsObsTimer !== null) clearTimeout(copiedGoalsObsTimer);
    if (copiedEffectsObsTimer !== null) clearTimeout(copiedEffectsObsTimer);
    if (copiedTimerObsTimer !== null) clearTimeout(copiedTimerObsTimer);
    if (copiedCsvPathTimer !== null) clearTimeout(copiedCsvPathTimer);
    if (testCommentMsgTimer !== null) clearTimeout(testCommentMsgTimer);
    if (effectTestMsgTimer !== null) clearTimeout(effectTestMsgTimer);
    if (ttsControlMsgTimer !== null) clearTimeout(ttsControlMsgTimer);
    if (speechVoicesListenerAttached && typeof window !== 'undefined' && 'speechSynthesis' in window) {
      window.speechSynthesis.removeEventListener('voiceschanged', refreshSpeechVoices);
      speechVoicesListenerAttached = false;
    }
  });

  // Displayed OBS URL: base URL with the config template and appearance reflected in.
  const obsUrl = $derived.by(() => {
    return withTemplate(obsBaseUrl, config?.obs ?? null);
  });

  const giftObsUrl = $derived.by(() => {
    return withOnlyGift(obsUrl);
  });

  const danmakuObsUrl = $derived.by(() => {
    return withDanmaku(obsUrl, config?.obs ?? null);
  });

  // キーワードエフェクト用の OBS URL(`effects` テンプレート。推奨サイズ 1920x1080)。
  const effectsObsUrl = $derived.by(() => {
    try {
      const u = new URL(obsBaseUrl);
      u.search = '';
      u.searchParams.set('template', 'effects');
      return u.toString();
    } catch {
      return obsBaseUrl;
    }
  });
  let copiedEffectsObs: boolean = $state(false);
  let copiedEffectsObsTimer: ReturnType<typeof setTimeout> | null = null;
  function onCopyEffectsObs() {
    copyText(effectsObsUrl, () => {
      copiedEffectsObs = true;
      if (copiedEffectsObsTimer !== null) clearTimeout(copiedEffectsObsTimer);
      copiedEffectsObsTimer = setTimeout(() => { copiedEffectsObs = false; copiedEffectsObsTimer = null; }, 1500);
    });
  }

  const goalsObsUrl = $derived.by(() => {
    return withGoalsParams(obsGoalsBaseUrl, config?.obs ?? null, config?.goals ?? null);
  });

  const goalSkinOptions = $derived.by(() => {
    const current = config?.goals.skin;
    const files = [...goalSkinFiles];
    if (typeof current === 'string' && current.startsWith('png:')) {
      const currentFile = current.slice(4);
      if (currentFile && !files.includes(currentFile)) files.unshift(currentFile);
    }
    return files;
  });

  const timerObsUrl = $derived.by(() => {
    return withTimerParams(obsTimerBaseUrl, config?.obs ?? null);
  });

  function withTemplate(url: string, obs: AppConfig['obs'] | null): string {
    const name = (obs?.template || 'default').trim() || 'default';
    try {
      const u = new URL(url);
      u.searchParams.set('template', name);
      u.searchParams.set('max', String(clampInt(obs?.maxRows, 8, 1, 1000)));
      u.searchParams.set('ttl', String(obs ? ttlMsFromSeconds(obsTtlSeconds) : 12000));
      u.searchParams.set('font', String(clampInt(obs?.fontScalePct, 100, 50, 200)));
      u.searchParams.set('bg', String(clampInt(obs?.bgOpacityPct, 0, 0, 100)));
      u.searchParams.set('pos', obs?.position === 'top' ? 'top' : 'bottom');
      u.searchParams.set('icon', obs?.showPlatform === false ? '0' : '1');
      return u.toString();
    } catch {
      return url;
    }
  }

  function withOnlyGift(url: string): string {
    try {
      const u = new URL(url);
      u.searchParams.set('only', 'gift');
      return u.toString();
    } catch {
      return url;
    }
  }

  function withDanmaku(url: string, obs: AppConfig['obs'] | null): string {
    try {
      const u = new URL(url);
      // 弾幕 app.js が解釈するクエリのみ引き継ぐ。max は積み上げ式の maxRows(既定8)
      // 由来で、弾幕の「同時に流れる最大本数」(app.js 既定240)とは別概念。引き継ぐと
      // 弾幕が極端に少なくなる(=またスカスカ)ので除外し、app.js の既定240に任せる。
      const keepParams = new Set(['channel', 'dur', 'opacity', 'name', 'outline', 'only', 'ws']);
      const kept = new URLSearchParams();
      for (const [key, value] of u.searchParams.entries()) {
        if (keepParams.has(key)) kept.append(key, value);
      }
      if (!kept.has('ws')) {
        kept.set('ws', `${u.protocol === 'https:' ? 'wss:' : 'ws:'}//${u.host}/ws`);
      }
      u.search = '';
      u.searchParams.set('template', 'danmaku');
      u.searchParams.set('size', String(clampInt(obs?.danmakuFontSize, 30, 12, 96)));
      for (const [key, value] of kept.entries()) {
        u.searchParams.append(key, value);
      }
      return u.toString();
    } catch {
      return url;
    }
  }

  function withGoalsParams(
    url: string,
    obs: AppConfig['obs'] | null,
    goals: GoalsConfig | null,
  ): string {
    try {
      const u = new URL(url);
      u.searchParams.set('template', normalizeGoalsTemplate(goals?.template));
      u.searchParams.set('font', String(clampInt(obs?.fontScalePct, 100, 50, 200)));
      u.searchParams.set('bg', String(clampInt(obs?.bgOpacityPct, 0, 0, 100)));
      u.searchParams.set('pos', obs?.position === 'top' ? 'top' : 'bottom');
      u.searchParams.set(
        'layout',
        goals?.layout === 'vertical' || goals?.layout === 'grid' ? goals.layout : 'horizontal',
      );
      const customSkin = customGoalSkinFile(goals?.skin);
      if (customSkin) {
        u.searchParams.set('skin', 'custom');
        u.searchParams.set('image', `/skin/${customSkin}`);
      } else {
        u.searchParams.set(
          'skin',
          goals?.skin === 'solid' || goals?.skin === 'minimal' ? goals.skin : 'glass',
        );
        u.searchParams.delete('image');
      }
      return u.toString();
    } catch {
      return url;
    }
  }

  function withTimerParams(url: string, obs: AppConfig['obs'] | null): string {
    try {
      const u = new URL(url);
      u.searchParams.set('template', 'timer');
      u.searchParams.set('font', String(clampInt(obs?.fontScalePct, 100, 50, 200)));
      u.searchParams.set('bg', String(clampInt(obs?.bgOpacityPct, 0, 0, 100)));
      u.searchParams.set('pos', obs?.position === 'top' ? 'top' : 'bottom');
      return u.toString();
    } catch {
      return url;
    }
  }

  function refreshSpeechVoices() {
    if (typeof window === 'undefined' || !('speechSynthesis' in window)) {
      speechVoices = [];
      return;
    }
    speechVoices = window.speechSynthesis.getVoices();
  }

  function clampNumber(value: unknown, fallback: number, min: number, max: number): number {
    const n = typeof value === 'number' ? value : Number(value);
    if (!Number.isFinite(n)) return fallback;
    return Math.min(max, Math.max(min, n));
  }

  function clampInt(value: unknown, fallback: number, min: number, max: number): number {
    return Math.trunc(clampNumber(value, fallback, min, max));
  }

  function positiveInt(value: unknown, fallback: number): number {
    const n = typeof value === 'number' ? value : Number(value);
    if (!Number.isFinite(n) || n <= 0) return fallback;
    return Math.trunc(n);
  }

  function normalizeObsConfig() {
    if (!config) return;
    config.obs.template = (config.obs.template || 'default').trim() || 'default';
    config.obs.fontScalePct = clampInt(config.obs.fontScalePct, 100, 50, 200);
    config.obs.danmakuFontSize = clampInt(config.obs.danmakuFontSize, 30, 12, 96);
    config.obs.maxRows = clampInt(config.obs.maxRows, 8, 1, 1000);
    config.obs.ttlMs = positiveInt(config.obs.ttlMs, 12000);
    config.obs.bgOpacityPct = clampInt(config.obs.bgOpacityPct, 0, 0, 100);
    config.obs.position = config.obs.position === 'top' ? 'top' : 'bottom';
    config.obs.showPlatform = config.obs.showPlatform !== false;
  }

  function normalizeParticipationConfig() {
    if (!config) return;
    config.participation.enabled ??= false;
    config.participation.max = clampInt(config.participation.max, 0, 0, 4294967295);
  }

  function defaultGoals(): GoalsConfig {
    return {
      enabled: false,
      showInApp: false,
      layout: 'horizontal',
      skin: 'glass',
      template: DEFAULT_GOALS_TEMPLATE,
      showComments: true,
      showViewers: true,
      showLikes: true,
      showReactions: true,
      showDonation: true,
      showCommenters: true,
      showFirstComments: true,
      comments: 0,
      viewers: 0,
      likes: 0,
      reactions: 0,
      donation: 0,
      commenters: 0,
      firstComments: 0,
    };
  }

  function customGoalSkinFile(value: unknown): string | null {
    if (typeof value !== 'string') return null;
    const match = /^png:([^/\\]+\.png)$/i.exec(value);
    return match?.[1] ?? null;
  }

  async function refreshGoalSkins() {
    goalSkinLoading = true;
    goalSkinError = '';
    try {
      const info = await getGoalSkinInfo();
      goalSkinDirectory = info.directory;
      goalSkinFiles = info.files;
    } catch (e) {
      goalSkinError = e instanceof Error ? e.message : String(e);
    } finally {
      goalSkinLoading = false;
    }
  }

  function normalizeGoalsConfig() {
    if (!config) return;
    const editable = config as AppConfig & { goals?: Partial<GoalsConfig> };
    if (!editable.goals) editable.goals = defaultGoals();
    editable.goals.enabled = editable.goals.enabled === true;
    editable.goals.showInApp = editable.goals.showInApp === true;
    editable.goals.layout =
      editable.goals.layout === 'vertical' || editable.goals.layout === 'grid'
        ? editable.goals.layout
        : 'horizontal';
    editable.goals.skin =
      editable.goals.skin === 'solid'
      || editable.goals.skin === 'minimal'
      || customGoalSkinFile(editable.goals.skin)
        ? editable.goals.skin
        : 'glass';
    editable.goals.template = normalizeGoalsTemplate(editable.goals.template);
    dropMissingGoalsTemplate();
    editable.goals.showComments =
      typeof editable.goals.showComments === 'boolean'
        ? editable.goals.showComments
        : Number(editable.goals.comments) > 0;
    editable.goals.showViewers =
      typeof editable.goals.showViewers === 'boolean'
        ? editable.goals.showViewers
        : Number(editable.goals.viewers) > 0;
    editable.goals.showLikes =
      typeof editable.goals.showLikes === 'boolean'
        ? editable.goals.showLikes
        : Number(editable.goals.likes) > 0;
    editable.goals.showReactions =
      typeof editable.goals.showReactions === 'boolean'
        ? editable.goals.showReactions
        : Number(editable.goals.reactions) > 0;
    editable.goals.showDonation =
      typeof editable.goals.showDonation === 'boolean'
        ? editable.goals.showDonation
        : Number(editable.goals.donation) > 0;
    editable.goals.showCommenters =
      typeof editable.goals.showCommenters === 'boolean'
        ? editable.goals.showCommenters
        : Number(editable.goals.commenters) > 0;
    editable.goals.showFirstComments =
      typeof editable.goals.showFirstComments === 'boolean'
        ? editable.goals.showFirstComments
        : Number(editable.goals.firstComments) > 0;
    editable.goals.comments = clampInt(editable.goals.comments, 0, 0, 4294967295);
    editable.goals.viewers = clampInt(editable.goals.viewers, 0, 0, 4294967295);
    editable.goals.likes = clampInt(editable.goals.likes, 0, 0, 4294967295);
    editable.goals.reactions = clampInt(editable.goals.reactions, 0, 0, 4294967295);
    editable.goals.donation = clampInt(editable.goals.donation, 0, 0, 4294967295);
    editable.goals.commenters = clampInt(editable.goals.commenters, 0, 0, 4294967295);
    editable.goals.firstComments = clampInt(editable.goals.firstComments, 0, 0, 4294967295);
  }

  function defaultTimer(): TimerConfig {
    return { enabled: false, defaultDurationSec: 300, mode: 'countdown' };
  }

  function normalizeTimerConfig() {
    if (!config) return;
    const editable = config as AppConfig & { timer?: Partial<TimerConfig> };
    if (!editable.timer) editable.timer = defaultTimer();
    editable.timer.enabled = editable.timer.enabled === true;
    editable.timer.defaultDurationSec = clampInt(editable.timer.defaultDurationSec, 300, 1, 4294967295);
    editable.timer.mode = editable.timer.mode === 'elapsed' ? 'elapsed' : 'countdown';
  }

  function timerDefaultMinutes(): number {
    return Math.floor((config?.timer.defaultDurationSec ?? 300) / 60);
  }

  function timerDefaultSeconds(): number {
    return (config?.timer.defaultDurationSec ?? 300) % 60;
  }

  function setTimerDefaultDuration(minutes: number, seconds: number) {
    if (!config) return;
    const mins = clampInt(minutes, 5, 0, Math.floor(4294967295 / 60));
    const secs = clampInt(seconds, 0, 0, 59);
    config.timer.defaultDurationSec = Math.max(1, mins * 60 + secs);
  }

  function onTimerMinutesInput(event: Event) {
    setTimerDefaultDuration(Number((event.currentTarget as HTMLInputElement).value), timerDefaultSeconds());
  }

  function onTimerSecondsInput(event: Event) {
    setTimerDefaultDuration(timerDefaultMinutes(), Number((event.currentTarget as HTMLInputElement).value));
  }

  function defaultEffects(): EffectsConfig {
    return { enabled: false, rules: [] };
  }

  function normalizeEffectsConfig() {
    if (!config) return;
    const editable = config as AppConfig & { effects?: Partial<EffectsConfig> };
    if (!editable.effects) editable.effects = defaultEffects();
    editable.effects.enabled = editable.effects.enabled === true;
    editable.effects.rules = normalizeEffectRules(editable.effects.rules);
  }

  const EFFECT_ANIMATIONS: { value: string; label: string }[] = [
    { value: 'rain', label: '降る' },
    { value: 'burst', label: '弾ける' },
    { value: 'float', label: '浮かぶ' },
    { value: 'bounce', label: '跳ねる' },
    { value: 'spin', label: '回る' },
    { value: 'big', label: '中央に大きく' }
  ];
  const EFFECT_TARGETS: { value: EffectTarget; label: string }[] = [
    { value: 'app', label: 'アプリ' },
    { value: 'obs', label: 'OBS' },
    { value: 'both', label: '両方' }
  ];

  // 範囲の丸めは Rust(保存時)が正。ここは編集中の表示を壊さないための入力補正だけ。
  function normalizeEffectRules(rules: Partial<EffectRule>[] | undefined): EffectRule[] {
    return (rules ?? []).map((rule) => ({
      enabled: rule.enabled !== false,
      keyword: typeof rule.keyword === 'string' ? rule.keyword : '',
      emoji: typeof rule.emoji === 'string' ? rule.emoji : '',
      count: clampInt(rule.count, 12, 1, 50),
      target: rule.target === 'obs' || rule.target === 'both' ? rule.target : 'app',
      animation: EFFECT_ANIMATIONS.some((a) => a.value === rule.animation) ? (rule.animation as string) : 'float',
      durationMs: clampInt(rule.durationMs, 3000, 500, 15000),
      cooldownMs: clampInt(rule.cooldownMs, 2000, 0, 60000)
    }));
  }

  let effectTestMsg: string = $state('');
  let effectTestMsgTimer: ReturnType<typeof setTimeout> | null = null;

  async function onTestEffect(index: number) {
    if (!config) return;
    const rule = config.effects.rules[index];
    if (!rule) return;
    try {
      await testKeywordEffect(index, $state.snapshot(rule) as EffectRule);
      effectTestMsg = 'テストを送りました';
    } catch (e) {
      effectTestMsg = e instanceof Error ? e.message : String(e);
    }
    if (effectTestMsgTimer !== null) clearTimeout(effectTestMsgTimer);
    effectTestMsgTimer = setTimeout(() => { effectTestMsg = ''; effectTestMsgTimer = null; }, 2500);
  }

  function defaultWelcome(): WelcomeConfig {
    return {
      enabled: false,
      greeting: '{name} さん、いらっしゃい！',
      tts: false,
      emoji: '👋',
      count: 8
    };
  }

  function normalizeWelcomeConfig() {
    if (!config) return;
    const editable = config as AppConfig & { welcome?: Partial<WelcomeConfig> };
    if (!editable.welcome) editable.welcome = defaultWelcome();
    editable.welcome.enabled = editable.welcome.enabled === true;
    editable.welcome.greeting =
      typeof editable.welcome.greeting === 'string' && editable.welcome.greeting.trim() !== ''
        ? editable.welcome.greeting
        : '{name} さん、いらっしゃい！';
    editable.welcome.tts = editable.welcome.tts === true;
    editable.welcome.emoji =
      typeof editable.welcome.emoji === 'string' && editable.welcome.emoji.trim() !== ''
        ? editable.welcome.emoji.trim()
        : '👋';
    editable.welcome.count = clampInt(editable.welcome.count, 8, 0, 4294967295);
  }

  function addEffectRule() {
    if (!config) return;
    normalizeEffectsConfig();
    config.effects.rules = [
      ...config.effects.rules,
      { enabled: true, keyword: '', emoji: '🎉', count: 12, target: 'app', animation: 'float', durationMs: 3000, cooldownMs: 2000 }
    ];
  }

  function removeEffectRule(index: number) {
    if (!config) return;
    config.effects.rules = config.effects.rules.filter((_, i) => i !== index);
  }

  function normalizeTtsDictionary(entries: TtsOptions['dictionary']): TtsDictEntry[] {
    return (entries ?? []).map((entry) => ({
      from: typeof entry.from === 'string' ? entry.from : '',
      to: typeof entry.to === 'string' ? entry.to : '',
      regex: entry.regex === true
    }));
  }

  function hasTtsDictionaryEdits(): boolean {
    const saved = draft.saved?.tts.options.dictionary ?? [];
    return saved.length !== ttsDictionary.length || saved.some((entry, index) => {
      const draft = ttsDictionary[index];
      return entry.from !== draft.from || entry.to !== draft.to || !!entry.regex !== !!draft.regex;
    });
  }

  function addTtsDictionaryEntry() {
    ttsDictionary = [...ttsDictionary, { from: '', to: '', regex: false }];
  }

  function removeTtsDictionaryEntry(index: number) {
    ttsDictionary = ttsDictionary.filter((_, i) => i !== index);
  }

  function onTtsDictionaryImported({ revision, dictionary }: TtsDictionaryCommit) {
    if (revision === null || destroyed || !newerThanBase(revision)) return;
    // 取り込みの応答には保存済みの辞書全体があるので、他の設定に差分があっても辞書は反映できる。
    ttsDictionary = normalizeTtsDictionary(dictionary);
    if (config) config.tts.options.dictionary = dictionary;
    if (baseRevision !== undefined && revision === baseRevision + 1) {
      baseRevision = revision;
    } else {
      configSync.reloadRequired = true;
    }
  }

  function refreshLogDir() {
    getCommentLogDir().then((d) => (logDir = d), () => (logDir = ''));
  }

  async function onOpenLogDir() {
    logMsg = '';
    try {
      await openCommentLogDir();
    } catch (e) {
      logMsg = `フォルダを開けませんでした: ${String(e)}`;
    }
  }

  let licenseMsg: string = $state('');
  async function onOpenLicenseDoc(doc: 'thirdParty' | 'appLicense') {
    licenseMsg = '';
    try {
      await openLicenseDoc(doc);
    } catch (e) {
      licenseMsg = `ライセンス文書を開けませんでした: ${String(e)}`;
    }
  }

  const LISTENER_LIMIT = 200;
  let listenerSearched = $state(false);
  let listenerSeenSeq = 0;

  // Keep the table in sync with edits/deletes made in the UserCard (each event applied once).
  $effect(() => {
    const ev = store.lastListenerUpdate;
    untrack(() => {
      if (!ev || ev.seq <= listenerSeenSeq) return;
      listenerSeenSeq = ev.seq;
      // A search is in flight: its response may predate this event, so replay it afterwards.
      if (listenerLoading) pendingListenerUpdates.push(ev.update);
      listenerRows = applyListenerUpdate(listenerRows, ev.update);
    });
  });

  // Updates received while a search request is in flight (re-applied onto its response).
  let pendingListenerUpdates: ListenerUpdate[] = [];

  function applyListenerUpdate(rows: ListenerRecord[], u: ListenerUpdate): ListenerRecord[] {
    const same = (x: ListenerRecord) => x.platform === u.platform && x.authorId === u.authorId;
    if (!rows.some(same)) return rows;
    return isListenerDeleted(u) ? rows.filter((x) => !same(x)) : rows.map((x) => (same(x) ? (u as ListenerRecord) : x));
  }

  async function searchListeners() {
    const seq = ++listenerSeq;
    listenerLoading = true;
    listenerMsg = '';
    pendingListenerUpdates = [];
    try {
      const rows = await listListeners(listenerQuery.trim() || null, LISTENER_LIMIT);
      if (seq === listenerSeq) {
        listenerRows = pendingListenerUpdates.reduce(applyListenerUpdate, rows);
        pendingListenerUpdates = [];
        listenerSearched = true;
      }
    } catch (e) {
      if (seq === listenerSeq) listenerMsg = `取得に失敗: ${String(e)}`;
    } finally {
      if (seq === listenerSeq) listenerLoading = false;
    }
  }

  function listenerAvatar(r: ListenerRecord): string {
    return safeAvatarUrl(store.sessionCommentsOf(r.platform, r.authorId, 1)[0]?.author.avatarUrl) ?? '';
  }

  function openListener(r: ListenerRecord) {
    ui.openUserCard({
      platform: r.platform,
      authorId: r.authorId,
      name: r.name,
      avatarUrl: listenerAvatar(r) || undefined
    });
  }

  async function removeListener(r: ListenerRecord) {
    if (!window.confirm(`${r.nickname || r.name} の記録を削除しますか?`)) return;
    try {
      await deleteListener(r.platform, r.authorId);
      listenerRows = listenerRows.filter((x) => !(x.platform === r.platform && x.authorId === r.authorId));
    } catch (e) {
      listenerMsg = `削除に失敗: ${String(e)}`;
    }
  }

  async function resetListenerAmounts() {
    if (listenerResetting || !window.confirm('全リスナーの累計ギフト金額をリセットしますか？')) return;
    listenerResetting = true;
    listenerResetMsg = '';
    try {
      const count = await resetAllListenerDonations();
      listenerResetMsg = count === null
        ? '累計ギフト金額をリセットできませんでした'
        : count === 0
          ? 'リセットする累計ギフト金額はありません'
          : `${count} 人分の累計ギフト金額をリセットしました`;
    } catch {
      listenerResetMsg = '累計ギフト金額をリセットできませんでした';
    } finally {
      listenerResetting = false;
    }
  }

  function fmtListenerDate(ms: number): string {
    return ms ? new Date(ms).toLocaleString() : '-';
  }

  function parseModerationText(value: string): string[] {
    return [...new Set(value.split('\n').map((s) => s.trim()).filter(Boolean))];
  }

  function normalizeModerationEntries(entries: string[]): string[] {
    return parseModerationText(entries.join('\n'));
  }

  function isValidRegex(entry: string): boolean {
    try {
      new RegExp(entry);
      return true;
    } catch {
      return false;
    }
  }

  function addNgWord() {
    const entry = ngWordDraft.trim();
    if (!entry || ngWords.includes(entry)) return;
    ngWords = [...ngWords, entry];
    ngWordDraft = '';
  }

  function addNgUser() {
    const entry = ngUserDraft.trim();
    if (!entry || ngUsers.includes(entry)) return;
    ngUsers = [...ngUsers, entry];
    ngUserDraft = '';
  }

  function addHighlight() {
    const entry = highlightDraft.trim();
    if (!entry || highlights.includes(entry)) return;
    highlights = [...highlights, entry];
    highlightDraft = '';
  }

  function removeNgWord(index: number) {
    ngWords = ngWords.filter((_, i) => i !== index);
  }

  function removeNgUser(index: number) {
    ngUsers = ngUsers.filter((_, i) => i !== index);
  }

  function removeHighlight(index: number) {
    highlights = highlights.filter((_, i) => i !== index);
  }

  function addNgWordOnEnter(event: KeyboardEvent) {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    addNgWord();
  }

  function addNgUserOnEnter(event: KeyboardEvent) {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    addNgUser();
  }

  function addHighlightOnEnter(event: KeyboardEvent) {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    addHighlight();
  }

  let bulk = $state<Record<string,string>>({});
  function syncNgWordsFromTextarea(event: Event) {
    bulk.ngWords = (event.currentTarget as HTMLTextAreaElement).value;
    ngWords = parseModerationText(bulk.ngWords);
  }

  function syncNgUsersFromTextarea(event: Event) {
    bulk.ngUsers = (event.currentTarget as HTMLTextAreaElement).value;
    ngUsers = parseModerationText(bulk.ngUsers);
  }

  function syncHighlightsFromTextarea(event: Event) {
    bulk.highlights = (event.currentTarget as HTMLTextAreaElement).value;
    highlights = parseModerationText(bulk.highlights);
  }

  function fillRandomTestComment() {
    const samples = [
      { name: '初見です', text: '初見です、よろしくお願いします！' },
      { name: 'テスト花子', text: '目標ゲージとエフェクト確認中です' },
      { name: '配信チェック', text: '音声読み上げのテストコメントです' },
      { name: 'ナイス応援', text: 'いい感じ！そのままお願いします' }
    ];
    const index = Math.floor(Math.random() * samples.length);
    testName = samples[index].name;
    testText = samples[index].text;
  }

  function clearTestCommentMsgSoon() {
    if (testCommentMsgTimer !== null) clearTimeout(testCommentMsgTimer);
    testCommentMsgTimer = setTimeout(() => {
      testCommentMsg = '';
      testCommentMsgTimer = null;
    }, 3000);
  }

  async function onInjectTestComment() {
    if (injectingTestComment) return;
    injectingTestComment = true;
    testCommentMsg = '';
    const amountText = testAmount.trim();
    const parsedAmount = amountText === '' ? undefined : Number(amountText);
    const includeAmount =
      (testKind === 'superChat' || testKind === 'bits') &&
      typeof parsedAmount === 'number' &&
      Number.isFinite(parsedAmount);

    try {
      await injectTestComment({
        platform: testPlatform,
        name: testName,
        text: testText,
        kind: testKind,
        amount: includeAmount ? parsedAmount : undefined,
        count: clampInt(testCount, 1, 1, 20)
      });
      testCommentMsg = 'テストコメントを送信しました';
    } catch (e) {
      testCommentMsg = `送信に失敗しました: ${e instanceof Error ? e.message : String(e)}`;
    } finally {
      injectingTestComment = false;
      clearTestCommentMsgSoon();
    }
  }

  function clearTtsControlMsgSoon() {
    if (ttsControlMsgTimer !== null) clearTimeout(ttsControlMsgTimer);
    ttsControlMsgTimer = setTimeout(() => {
      ttsControlMsg = '';
      ttsControlMsgTimer = null;
    }, 3000);
  }

  async function onToggleTtsPaused() {
    if (ttsControlBusy) return;
    const nextPaused = !ttsPaused;
    ttsControlBusy = true;
    ttsControlMsg = '';
    try {
      await setTtsPaused(nextPaused);
      ttsPaused = nextPaused;
      ttsControlMsg = nextPaused ? '読み上げを一時停止しました' : '読み上げを再開しました';
    } catch (e) {
      ttsControlMsg = `操作に失敗しました: ${e instanceof Error ? e.message : String(e)}`;
    } finally {
      ttsControlBusy = false;
      clearTtsControlMsgSoon();
    }
  }

  async function onClearTtsQueue() {
    if (ttsControlBusy) return;
    ttsControlBusy = true;
    ttsControlMsg = '';
    try {
      await clearTtsQueue();
      ttsControlMsg = '読み上げキューを全消ししました';
    } catch (e) {
      ttsControlMsg = `全消しに失敗しました: ${e instanceof Error ? e.message : String(e)}`;
    } finally {
      ttsControlBusy = false;
      clearTtsControlMsgSoon();
    }
  }

  async function onSkipCurrentTts() {
    if (ttsControlBusy) return;
    ttsControlBusy = true;
    ttsControlMsg = '';
    try {
      await skipCurrentTts();
      ttsControlMsg = '現在の読み上げをスキップしました';
    } catch (e) {
      ttsControlMsg = `スキップに失敗しました: ${e instanceof Error ? e.message : String(e)}`;
    } finally {
      ttsControlBusy = false;
      clearTtsControlMsgSoon();
    }
  }

  let probeSeq = 0;
  let probeOrigin: 'panel' | 'quick' | 'row' = 'quick';
  let probeUrl = '';
  const currentRowProbeUrl = () => voicevoxEngine === 'voicevox' ? voicevoxUrl.trim() : DEFAULT_URL_VOICEVOX;

  function cancelTtsProbe() {
    probeSeq++;
    probing = false;
    probingMascot = null;
  }

  function resetBackendProbe() {
    if (probing && (probeOrigin !== 'row' || probeUrl !== currentRowProbeUrl())) cancelTtsProbe();
    probeSpeakers = [];
    backendMascotProbeResults = {};
    probeMsg = '';
    probeOk = null;
  }

  function autoProbeTtsEngine(retryFailedProbe = false) {
    if ((config?.tts.backend === 'voicevox' || retryFailedProbe) &&
        focus === 'all' && isTauri() && probeSpeakers.length === 0) {
      void runTtsProbe(true);
    }
  }

  function setTtsBackend(backend: AppConfig['tts']['backend']) {
    if (!config) return;
    config.tts.backend = backend;
    if (backend === 'voicevox') autoProbeTtsEngine();
  }

  function onTtsBackendChange(event: Event) {
    const select = event.currentTarget as HTMLSelectElement;
    rememberInitiator(select);
    const value = select.value;
    if (value.startsWith('voicevox:')) {
      voicevoxSpeaker = Number(value.slice('voicevox:'.length));
      setTtsBackend('voicevox');
    } else {
      setTtsBackend(value as AppConfig['tts']['backend']);
    }
    // 「VOICEVOX 系」を選んでも話者が設定済みならモデルの項目を表示する。
    select.value = ttsBackendValue;
  }

  function applyMascotVoice() {
    if (!config || allFieldsLocked) return;
    if (voicevoxEngine !== 'voicevox') {
      voicevoxUrl = urlForEngineChange(voicevoxUrl, 'voicevox');
      voicevoxEngine = 'voicevox';
      resetBackendProbe();
    }
    setTtsBackend('voicevox');
  }

  const engines = $derived.by(() => usedEngines(config?.tts.backend ?? 'none', config?.mascot.characters));
  const showVoicevox = $derived.by(() => config?.tts.backend !== 'assistantSeika' && config?.tts.backend !== 'bouyomi');
  const showRowVoices = $derived(showVoicevox || engines.has('voicevox'));
  const editable = $derived([...engines].filter(engine => engine !== 'assistantSeika' || !yukariSetup));
  const tabbed = $derived(editable.length > 1);
  let selected = $state<Engine>();
  let previousDefault: AppConfig['tts']['backend'] | undefined;
  let initiator: HTMLSelectElement | undefined;
  let expandedTts = $state<Partial<Record<MascotId, boolean>>>({});

  function toggleTtsRow(id: MascotId) {
    if (expandedTts[id] && document.getElementById('tts-detail-' + id)?.contains(document.activeElement)) {
      document.getElementById('tts-toggle-' + id)?.focus();
    }
    expandedTts[id] = !expandedTts[id];
  }

  function visibleControl(element: HTMLElement | null | undefined): element is HTMLElement {
    return !!element?.matches(':enabled') && element.getClientRects().length > 0;
  }
  // Shared between the inline editor and setup while a CID holds the invalid NaN sentinel.
  let cidText = $state(['', '']);

  // Keep the preferred Seika selection while its editor belongs to setup.
  const active = $derived(selected && editable.includes(selected) ? selected : editable[0]);
  $effect.pre(() => {
    const backend = config?.tts.backend;
    if (backend && backend !== previousDefault && backend !== 'none' && editable.includes(backend)) {
      selected = backend;
    } else if (!selected || !engines.has(selected)) {
      selected = editable[0];
    }
    previousDefault = backend;
  });

  function rememberInitiator(select: HTMLSelectElement) {
    initiator = select;
    void tick().then(() => { if (initiator === select) initiator = undefined; });
  }

  function navigateEngine(event: KeyboardEvent, index: number) {
    const count = editable.length;
    const positions: Record<string, number> = {
      ArrowLeft: (index + count - 1) % count, ArrowRight: (index + 1) % count,
      Home: 0, End: count - 1,
    };
    if (!Object.hasOwn(positions, event.key)) return;
    event.preventDefault();
    selected = editable[positions[event.key]];
    document.getElementById('tts-engine-tab-' + selected)?.focus();
  }

  $effect.pre(() => {
    // Capture before keyed DOM removal, including changes from asynchronous commits.
    const current = active;
    const multiple = tabbed;
    const rows = showRowVoices;
    const quick = showVoicevox;
    const source = initiator;
    const focused = document.activeElement;
    if (!(focused instanceof HTMLElement) || !focused.closest('#settings-tts')) return;
    const panel = focused.closest<HTMLElement>('[data-tts-engine]');
    const displaced = (panel && panel.dataset.ttsEngine !== current)
      || (focused.matches('[role=tab]') && (!multiple || focused.id !== 'tts-engine-tab-' + current))
      || (!rows && focused.matches('.row-voice, .row-probe'))
      || (quick && focused.matches('.panel-probe'))
      || (!quick && focused.id === 'tts-voicevox-probe');
    if (!displaced) return;
    const row = (source?.closest<HTMLElement>('[data-tts-character]') ??
      focused.closest<HTMLElement>('[data-tts-character]'))?.dataset.ttsCharacter;
    void tick().then(() => {
      if (destroyed || (document.activeElement !== document.body && document.activeElement !== focused)) return;
      if (focused.isConnected && focused.getClientRects().length && focused.tabIndex >= 0) return;
      const fallback = document.querySelector<HTMLElement>(
        '#settings-tts [role=tab][aria-selected=true], #settings-tts [data-tts-engine]:not([hidden]) :is(input,select):enabled'
      );
      const rowToggle = row ? document.getElementById('tts-toggle-' + row) : null;
      [source, rowToggle, fallback, document.getElementById('tts-backend')].find(visibleControl)?.focus();
    });
  });

  const locations: Record<string, [Engine, string, MascotId?]> = {
    assistantSeikaCid: ['assistantSeika', 'seika-cid-0'],
    'mascot.characters.yukari.assistantSeikaCid': ['assistantSeika', 'seika-cid-1'],
    assistantSeikaUrl: ['assistantSeika', 'seika-url'],
    assistantSeikaUsername: ['assistantSeika', 'seika-user'],
    bouyomiHost: ['bouyomi', 'tts-bouyomi-host'], bouyomiPort: ['bouyomi', 'tts-bouyomi-port'],
    bouyomiVoice: ['bouyomi', 'bouyomi-voice'], bouyomiPath: ['bouyomi', 'tts-bouyomi-path'],
    bouyomiLaunchElevated: ['bouyomi', 'tts-bouyomi-elevated'],
    webSpeechRate: ['webSpeech', 'tts-web-rate'], webSpeechPitch: ['webSpeech', 'tts-web-pitch'],
    webSpeechVolume: ['webSpeech', 'tts-web-volume'], webSpeechVoice: ['webSpeech', 'tts-web-voice'],
    voicevoxEngine: ['voicevox', 'tts-voicevox-engine'], voicevoxUrl: ['voicevox', 'tts-voicevox-url'],
    voicevoxSpeaker: ['voicevox', 'tts-voicevox-speaker'], voicevoxAutoLaunch: ['voicevox', 'tts-voicevox-auto-launch'],
    'autoSpeed.enabled': ['voicevox', 'tts-auto-enabled'],
    'autoSpeed.queueThreshold': ['voicevox', 'tts-auto-queue-threshold'],
    'autoSpeed.perQueued': ['voicevox', 'tts-auto-per-queued'],
    'autoSpeed.lengthThreshold': ['voicevox', 'tts-auto-length-threshold'],
    'autoSpeed.perTenChars': ['voicevox', 'tts-auto-per-ten-chars'],
    'autoSpeed.maxSpeed': ['voicevox', 'tts-auto-max-speed'],
    'queue.maxPending': ['voicevox', 'tts-queue-max-pending'],
    'queue.maxWaitSec': ['voicevox', 'tts-queue-max-wait'],
  };
  for (const [key] of PARAM_LABELS) locations['voicevoxParams.' + key] = ['voicevox', 'tts-vv-' + key];
  for (const key of ['speed', 'volume', 'pitch', 'intonation']) {
    locations['assistantSeikaEffects.' + key] = ['assistantSeika', 'seika-' + key];
  }
  const errorPath = $derived(localError?.path ?? draft.invalidPath.replace(/^tts\.options\./, ''));
  const locationInfo = $derived(Object.hasOwn(locations, errorPath) ? locations[errorPath] : undefined);
  const errorEngine = $derived(locationInfo?.[0]);
  const advancedError = $derived(/^(assistantSeikaEffects|voicevoxParams|autoSpeed|queue)\./.test(errorPath));
  const reachable = $derived(errorEngine && (editable.includes(errorEngine) || (errorEngine === 'assistantSeika' && yukariSetup))
    && (errorPath !== 'voicevoxAutoLaunch' || voicevoxEngine === 'voicevox'));

  $effect(() => {
    void yukariSetup;
    const input = reachable && locationInfo && document.getElementById(locationInfo[1]);
    if (!input) return;
    input.setAttribute('aria-invalid', 'true');
    input.setAttribute('aria-describedby', 'tts-error');
    return () => {
      input.removeAttribute('aria-invalid');
      input.removeAttribute('aria-describedby');
    };
  });

  async function revealError() {
    if (!locationInfo) return;
    const [engine, id, row] = locationInfo;
    const inSetup = engine === 'assistantSeika' && yukariSetup;
    const section = inSetup ? 'settings-mascot' : 'settings-tts';
    if (settingsCollapse.enabled && settingsCollapse.query.trim() && !settingsCollapse.matches[section]) {
      settingsCollapse.query = '';
    }
    settingsCollapse.open(section);
    if (inSetup) mascotSettings?.openRow('yukari');
    if (row) expandedTts[row] = true;
    if (editable.includes(engine)) selected = engine;
    await tick();
    const input = document.getElementById(id);
    for (let parent = input?.parentElement; parent; parent = parent.parentElement) {
      if (parent instanceof HTMLDetailsElement) parent.open = true;
    }
    input?.focus();
  }

  $effect.pre(() => {
    const available = { panel: active === 'voicevox' && !showVoicevox, quick: showVoicevox, row: showRowVoices };
    if (probing && !available[probeOrigin]) {
      cancelTtsProbe();
      if (probeOk === null) probeMsg = '';
    }
  });

  function changeAssignment(id: MascotId, select: HTMLSelectElement) {
    if (!config) return;
    rememberInitiator(select);
    config.mascot.characters[id].ttsBackend = (select.value || null) as Engine | null;
  }

  async function toggleMascotEnabled(character: MascotId, enabled: boolean, activateVoice = false) {
    if (!config || allFieldsLocked || pendingMascot) return;
    pendingMascot = { character, enabled };
    mascotError = '';
    try {
      const result = await mascotSetEnabled(character, enabled);
      if (!result) throw new Error('アプリに接続できません');
      applyCommit(result.revision, () => {
        if (config) config.mascot.characters[character].enabled = result.snapshot.enabled;
      });
      mascotSettings?.receive(result.snapshot);
      if (activateVoice && result.snapshot.enabled && !config.mascot.characters[character].ttsBackend) applyMascotVoice();
      if (!result.snapshot.enabled && result.snapshot.visible) {
        mascotError = 'OFF にしましたが、非表示にできませんでした。「非表示にする」を押してください。';
      }
    } catch (error) {
      mascotError = `マスコット設定を保存できませんでした（${String(error)}）`;
    } finally {
      pendingMascot = null;
    }
  }

  function onVoicevoxEngineChange(e: Event) {
    const next: VoicevoxEngineKind = (e.currentTarget as HTMLSelectElement).value === 'aivisSpeech' ? 'aivisSpeech' : 'voicevox';
    voicevoxUrl = urlForEngineChange(voicevoxUrl, next);
    voicevoxEngine = next;
    resetBackendProbe();
    autoProbeTtsEngine();
  }

  async function runTtsProbe(silent: boolean, mascot?: { id: MascotId; speakerId: number }, panel = false) {
    if (probing) return;
    probeOrigin = mascot ? 'row' : panel ? 'panel' : 'quick';
    const engine = mascot ? 'voicevox' : voicevoxEngine;
    const url = mascot ? currentRowProbeUrl() : voicevoxUrl.trim();
    probeUrl = url;
    const matchesBackend = () => engine === voicevoxEngine && url === voicevoxUrl.trim();
    function storeResult(speakers: typeof probeSpeakers, status: string) {
      const backend = matchesBackend();
      if (backend) probeSpeakers = speakers;
      else voicevoxMascotSpeakers = speakers;
      if (mascot) {
        const results = backend ? backendMascotProbeResults : voicevoxMascotProbeResults;
        results[mascot.id] = { speakerId: mascot.speakerId, status };
      }
    }
    probing = true;
    probingMascot = mascot?.id ?? null;
    if (!silent && matchesBackend()) {
      probeMsg = '接続中…';
      probeOk = null;
    }
    const seq = ++probeSeq;
    try {
      if (engine === 'voicevox') {
        await tick();
        if (destroyed || seq !== probeSeq) return;
        await draft.flush(false);
        if (destroyed || seq !== probeSeq) return;
      }
      const r = await probeTtsEngine(engine, url, !silent);
      if (destroyed || seq !== probeSeq) return;
      const seen = new Set<number>();
      const speakers = r.speakers.filter((sp) => {
        if (seen.has(sp.id)) return false;
        seen.add(sp.id);
        return true;
      });
      storeResult(speakers, mascot && !seen.has(mascot.speakerId) ? '話者なし' : '接続OK');
      if (!silent && matchesBackend()) {
        probeMsg = `接続OK · 話者 ${speakers.length} 件`;
        probeOk = true;
      }
    } catch {
      if (destroyed || seq !== probeSeq || silent) return;
      storeResult([], '未接続');
      if (matchesBackend()) {
        probeMsg = 'エンジンに接続できません';
        probeOk = false;
      }
    } finally {
      if (!destroyed && seq === probeSeq) {
        probingMascot = null;
        probing = false;
      }
    }
  }

  let draggingVolume = false;

  function finishVolumeDrag() {
    if (!draggingVolume) return;
    draggingVolume = false;
    if (draft.volumePendingFrom === 'settings') void draft.commitVolume();
  }

  async function onSave() {
    if (!config || saving || draft.volumePending || saveBlockedReason || draft.invalid || draft.oauthError || draft.busy) return;
    saving = true;
    saveMsg = '';
    saveWarned = false;
    try {
      if (saveBlockedReason) return;
      const result = await draft.saveDraft();
      if (!result && draft.error) throw new Error(draft.error);
      if (!result && draft.dirty) return;
      const warnings = result?.warnings ?? [];
      void localApiSettings?.refreshStatus();
      saveWarned = warnings.length > 0;
      try {
        youtubeOauthStatus = await getYoutubeOauthStatus();
        moderation.setYoutubeConnected(youtubeOauthStatus?.connected === true);
      } catch {
        // Saving succeeded; a credential-store status failure should not report save failure.
      }
      // client_id の変更で Twitch 側も未接続になり得るので、こちらも取り直す。
      await refreshTwitchOauth();
      if (result) onConfigSaved?.(result.config, result.revision);
      saveMsg = saveWarned ? `保存しました(警告: ${warnings.join(' / ')})` : '保存しました';
    } catch (e) {
      saveWarned = false;
      const message = e instanceof Error ? e.message : String(e);
      if (message === configChangedError) configSync.reloadRequired = true;
      saveMsg = `保存に失敗しました: ${message}`;
    } finally {
      saving = false;
    }
    if (saveMsgTimer !== null) clearTimeout(saveMsgTimer);
    saveMsgTimer = setTimeout(() => { saveMsg = ''; saveMsgTimer = null; }, saveWarned ? 8000 : 3000);
  }

  async function onConnectYoutubeOauth() {
    if (youtubeOauthBusy) return;
    const clientId = credYoutubeOauthClientId.trim();
    if (!clientId) {
      youtubeOauthMsg = 'OAuthクライアントIDを入力してください';
      youtubeOauthOk = false;
      return;
    }
    youtubeOauthBusy = true;
    youtubeOauthMsg = 'ブラウザでGoogleアカウントを選び、許可してください…';
    youtubeOauthOk = null;
    try {
      youtubeOauthStatus = await connectYoutubeOauth(clientId, (commit, late) => applyCommit(commit.revision, () => {
        if (config) config.credentials = { ...(config.credentials ?? {}), youtubeOauthClientId: commit.youtubeOauthClientId };
      }, late));
      moderation.setYoutubeConnected(youtubeOauthStatus?.connected === true);
      youtubeOauthMsg = 'Googleアカウントに接続しました';
      youtubeOauthOk = true;
    } catch (e) {
      youtubeOauthMsg = e instanceof Error ? e.message : String(e);
      youtubeOauthOk = false;
      try {
        youtubeOauthStatus = await getYoutubeOauthStatus();
        moderation.setYoutubeConnected(youtubeOauthStatus?.connected === true);
      } catch {
        // The original OAuth error is more useful than a follow-up status error.
      }
    } finally {
      youtubeOauthBusy = false;
    }
  }

  async function onDisconnectYoutubeOauth() {
    if (youtubeOauthBusy) return;
    youtubeOauthBusy = true;
    youtubeOauthMsg = '';
    youtubeOauthOk = null;
    try {
      youtubeOauthStatus = await disconnectYoutubeOauth();
      moderation.setYoutubeConnected(youtubeOauthStatus?.connected === true);
      youtubeOauthMsg = 'このPCのGoogle接続情報を削除しました';
      youtubeOauthOk = true;
    } catch (e) {
      youtubeOauthMsg = e instanceof Error ? e.message : String(e);
      youtubeOauthOk = false;
    } finally {
      youtubeOauthBusy = false;
    }
  }

  async function refreshTwitchOauth() {
    try {
      twitchOauthStatus = await getTwitchOauthStatus();
      moderation.setTwitchConnected(twitchOauthStatus?.connected === true);
    } catch (e) {
      twitchMsg = e instanceof Error ? e.message : String(e);
      twitchOk = false;
    }
  }

  async function onTwitchLogin() {
    if (twitchBusy || credTwitchClientId.trim() === '') return;
    twitchBusy = true;
    twitchMsg = '';
    twitchOk = null;
    twitchCodeCopied = false;
    const attempt = ++twitchLoginAttempt;
    const stale = () => destroyed || attempt !== twitchLoginAttempt;
    twitchLoginPending = true;
    try {
      const login = await beginTwitchLogin();
      if (stale()) return;
      twitchLogin = login;
      const status = await awaitTwitchLogin();
      // 接続状態は共有なので、画面が閉じた後でも Rust の結果に揃える。
      moderation.setTwitchConnected(status?.connected === true);
      if (stale()) return;
      twitchOauthStatus = status;
      twitchMsg = status?.connected ? 'Twitch に接続しました' : '';
      twitchOk = status?.connected ? true : null;
    } catch (e) {
      if (stale()) {
        // 取消で保存済みの認証が巻き戻ることがあるので、共有状態だけ取り直す。
        try {
          moderation.setTwitchConnected((await getTwitchOauthStatus())?.connected === true);
        } catch {
          // The component is gone; nothing to report.
        }
        return;
      }
      twitchMsg = typeof e === 'string' ? e : e instanceof Error ? e.message : String(e);
      twitchOk = false;
      await refreshTwitchOauth();
    } finally {
      if (attempt === twitchLoginAttempt) twitchLoginPending = false;
      if (!stale()) {
        twitchLogin = null;
        twitchBusy = false;
      }
    }
  }

  async function onCancelTwitchLogin() {
    try {
      await cancelTwitchLogin();
    } catch {
      // The pending await reports the final outcome.
    }
  }

  async function onDisconnectTwitchOauth() {
    if (twitchBusy) return;
    twitchBusy = true;
    twitchMsg = '';
    twitchOk = null;
    try {
      twitchOauthStatus = await disconnectTwitchOauth();
      moderation.setTwitchConnected(twitchOauthStatus?.connected === true);
      twitchMsg = 'このPCの Twitch 接続情報を削除しました';
      twitchOk = true;
    } catch (e) {
      twitchMsg = typeof e === 'string' ? e : e instanceof Error ? e.message : String(e);
      twitchOk = false;
      // keyring の削除に失敗してもアプリ内では切断済みなので、表示と共有状態を揃える。
      await refreshTwitchOauth();
    } finally {
      twitchBusy = false;
    }
  }

  function onCopyTwitchCode() {
    if (!twitchLogin) return;
    copyText(twitchLogin.userCode, () => {
      twitchCodeCopied = true;
      setTimeout(() => { twitchCodeCopied = false; }, 1500);
    });
  }

  function copyText(text: string, markCopied: () => void) {
    navigator.clipboard.writeText(text)
      .then(() => {
        markCopied();
      })
      .catch(() => { /* clipboard denied — do not show success */ });
  }

  function onCopyObs() {
    copyText(obsUrl, () => {
      copiedObs = true;
      if (copiedObsTimer !== null) clearTimeout(copiedObsTimer);
      copiedObsTimer = setTimeout(() => { copiedObs = false; copiedObsTimer = null; }, 1500);
    });
  }

  function onCopyGiftObs() {
    copyText(giftObsUrl, () => {
      copiedGiftObs = true;
      if (copiedGiftObsTimer !== null) clearTimeout(copiedGiftObsTimer);
      copiedGiftObsTimer = setTimeout(() => { copiedGiftObs = false; copiedGiftObsTimer = null; }, 1500);
    });
  }

  function onCopyDanmakuObs() {
    copyText(danmakuObsUrl, () => {
      copiedDanmakuObs = true;
      if (copiedDanmakuObsTimer !== null) clearTimeout(copiedDanmakuObsTimer);
      copiedDanmakuObsTimer = setTimeout(() => { copiedDanmakuObs = false; copiedDanmakuObsTimer = null; }, 1500);
    });
  }

  function onCopyGoalsObs() {
    copyText(goalsObsUrl, () => {
      copiedGoalsObs = true;
      if (copiedGoalsObsTimer !== null) clearTimeout(copiedGoalsObsTimer);
      copiedGoalsObsTimer = setTimeout(() => { copiedGoalsObs = false; copiedGoalsObsTimer = null; }, 1500);
    });
  }

  function onCopyTimerObs() {
    copyText(timerObsUrl, () => {
      copiedTimerObs = true;
      if (copiedTimerObsTimer !== null) clearTimeout(copiedTimerObsTimer);
      copiedTimerObsTimer = setTimeout(() => { copiedTimerObs = false; copiedTimerObsTimer = null; }, 1500);
    });
  }

  async function onExportCommentsCsv() {
    if (store.totalCount === 0 || exportingCsv) return;
    exportingCsv = true;
    csvExportMsg = '';
    csvExportPath = '';
    try {
      const path = await exportCommentsCsv(buildCsv());
      if (path) {
        csvExportPath = path;
        csvExportMsg = 'CSVを出力しました';
      } else {
        csvExportMsg = 'Tauri環境でのみCSV出力できます';
      }
    } catch (e) {
      csvExportMsg = `CSV出力に失敗しました: ${e instanceof Error ? e.message : String(e)}`;
    } finally {
      exportingCsv = false;
    }
  }

  function onCopyCsvPath() {
    if (!csvExportPath) return;
    copyText(csvExportPath, () => {
      copiedCsvPath = true;
      if (copiedCsvPathTimer !== null) clearTimeout(copiedCsvPathTimer);
      copiedCsvPathTimer = setTimeout(() => { copiedCsvPath = false; copiedCsvPathTimer = null; }, 1500);
    });
  }

  // 再入場時は最初の pre effect から保存済みのドラフトがあるため、全入力の初期化後に復元する。
  $effect.pre(() => {
    void draft.version;
    untrack(showDraft);
  });
  $effect.pre(() => {
    if (!config) return;
    const form = readForm();
    const source = $state.snapshot(config);
    const blocked = saveBlockedReason;
    untrack(() => {
      let next = buildSettingsCandidate(source,form);
      if (draft.capture(form,next)) next = buildSettingsCandidate(source,form);
      draft.edit(next, blocked);
    });
  });
</script>

<div
  class="settings"
  data-theme={theme.resolved}
  class:focus-goals={focus === 'goals'}
  class:focus-danmaku={focus === 'danmaku'}
>
  <h2>{focus === 'goals' ? '目標設定' : focus === 'danmaku' ? '弾幕・OBS設定' : focus === 'achievements' ? '実績' : '設定'}</h2>

  {#if focus === 'achievements'}
  <!-- 実績だけの画面。実績は config に依存しないので、設定の取得に失敗しても描画し、再読み込みできるようにする。 -->
  <AchievementsSettings />
  {#if !config || configSync.reloadRequired}
  <div class="save-row">
    {#if saveBlockedReason}<span class="save-warn" role="status">{saveBlockedReason}</span>{/if}
    <button class="save-btn" onclick={reloadImportedConfig} disabled={manualReloadDisabled}>設定を再読み込み</button>
  </div>
  {/if}
  {:else}
  {#if focus === 'all'}
    <div class="settings-toolbar">
      <input
        type="search"
        class="settings-search"
        placeholder="設定を検索"
        aria-label="設定を検索"
        bind:value={settingsCollapse.query}
      />
      <button type="button" class="toolbar-btn" onclick={() => settingsCollapse.openAll()}>すべて開く</button>
      <button type="button" class="toolbar-btn" onclick={() => settingsCollapse.closeAll()}>すべて畳む</button>
    </div>
    {#if settingsCollapse.noMatch}<p class="hint" role="status">該当する設定はありません</p>{/if}
    <SettingsSection id="settings-startup-launch" title="起動時に開く">
      <StartupLaunchSettings onApprovalChanged={onStartupLaunchApprovalChanged} />
    </SettingsSection>
  {/if}
  <fieldset class="settings-fields" disabled={allFieldsLocked}>
  {#if config}
    {#snippet seikaSetup()}
      {#if config}
        {#if slotBackend(config.tts.backend, 'yukari', config.mascot.characters.yukari) !== 'assistantSeika'}
          <p>現在のバックエンドでは、ゆかりも AssistantSeika を使わない設定です。</p>
        {/if}
        <SeikaSettings bind:cidText bind:config bind:results={seikaSpeakers}
          invalid={errorEngine === 'assistantSeika'} effectsInvalid={errorEngine === 'assistantSeika' && advancedError} />
      {/if}
    {/snippet}
    <SettingsSection id="settings-mascot" title="マスコット（Live2D・PSD）">
      {#if mascotError}<p role="alert" class="save-warn">{mascotError}</p>{/if}
      <MascotSettings
        bind:this={mascotSettings}
        bind:yukariSetup
        {seikaSpeakers}
        {seikaSetup}
        {pendingMascot}
        sectionVisible={mascotSectionVisible}
        modelIds={config.live2d.modelIds}
        reloadVersion={mascotReloadVersion}
        {toggleMascotEnabled}
        bind:config={config.mascot}
        backend={config.tts.backend} {voicevoxEngine}
        onSelection={({ modelIds, revision }) => applyCommit(revision, () => { if (config) config.live2d.modelIds = modelIds; })}
        engineUrl={urlForEngineChange(voicevoxUrl, 'voicevox')}
        applyVoice={applyMascotVoice}
      />
    </SettingsSection>
  {/if}

  {#if config}
    {#snippet testPanel(engine: Engine, endpoint = '')}
      {#if config}
        <TtsTest active={active === engine} {config} {engine} {endpoint} {characters} paused={ttsPaused} />
      {/if}
    {/snippet}
  <SettingsSection id="settings-tts" title="TTS（読み上げ）">
    <div class="tts-compact">
      <div class="field-row tts-setup">
        <label for="tts-backend">バックエンド</label>
        <span class="hint">既定（未割当コメント・手動読み上げ）</span>
        <div class="tts-backend-controls">
          <select id="tts-backend" value={ttsBackendValue} onchange={onTtsBackendChange}
            onfocus={() => autoProbeTtsEngine(probeOk === false)} onpointerdown={() => autoProbeTtsEngine()} class="platform-select">
            <option value="none">読み上げ無効（OFF）</option>
            <option value="webSpeech">Web Speech（内蔵）</option>
            <option value="assistantSeika">AssistantSeika</option>
            <option value="bouyomi">棒読みちゃん</option>
            <option value="voicevox">VOICEVOX 系(VOICEVOX / AivisSpeech)</option>
            {#if showVoicevox && probeSpeakers.length > 0}
              <optgroup label="VOICEVOX モデル">
                {#each probeSpeakers as sp (sp.id)}
                  <option value={`voicevox:${sp.id}`}>{speakerLabel(sp)}</option>
                {/each}
              </optgroup>
            {/if}
          </select>
          {#if showVoicevox}
          <button type="button" id="tts-voicevox-probe" class="export-btn"
            onclick={() => runTtsProbe(false)} disabled={probing}>
            接続・モデル取得
          </button>
          {/if}
        </div>
        {#if showVoicevox}
        <p role="status" class="tts-probe-feedback"
          class:tts-test-result--ok={probeOk === true}
          class:tts-test-result--error={probeOk === false}>{probeMsg}</p>
        {/if}
        <div class="field-row">
          <label for="tts-master-volume">読み上げ音量</label>
          <input id="tts-master-volume" class="vol-slider" type="range" min="0" max="1" step="0.01"
            value={draft.masterVolume} aria-valuetext={draft.volumePercent}
            disabled={draft.volumeLocked}
            onpointerdown={(e) => {
              if (!draft.volumeLocked && e.button === 0) {
                draggingVolume = true;
                e.currentTarget.setPointerCapture(e.pointerId);
              }
            }}
            onpointerup={finishVolumeDrag} onlostpointercapture={finishVolumeDrag} onblur={finishVolumeDrag}
            oninput={(e) => draft.editVolume(e.currentTarget.valueAsNumber, 'settings', draggingVolume)} />
          <span class="hint-inline">{draft.volumePercent}</span>
        </div>
        <fieldset class="tts-mascot-voices">
          <legend>読み上げキャラクター</legend>
          {#each characters as mascot (mascot.id)}
            {@const { id, name } = mascot}
            {@const slot = config.mascot.characters[id]}
            {@const resolved = slotBackend(config.tts.backend, id, slot)}
            {@const enabled = pendingMascot?.character === id ? pendingMascot.enabled : slot.enabled}
            <div data-tts-character={id}>
              <div class="tts-row-summary">
                <span class="character-name" title={name}>{name}</span>
                {#if id === 'yukari'}
                  <span class="tts-static-state">{enabled ? 'ON' : 'OFF'}</span>
                {:else}
                  <label class="tts-mascot-check">
                    <input type="checkbox" class="chk" aria-label={name}
                      checked={enabled} aria-disabled={pendingMascot?.character === id}
                      disabled={allFieldsLocked || (!!pendingMascot && pendingMascot.character !== id)}
                      onchange={event => {
                        if (pendingMascot) event.currentTarget.checked = enabled;
                        else void toggleMascotEnabled(id, event.currentTarget.checked, true);
                      }} />
                    {enabled ? 'ON' : 'OFF'}
                  </label>
                {/if}
                <span class="tts-assigned">{names[resolved]}</span>
                <button type="button" class="copy-btn" id={'tts-toggle-' + id} aria-label={name + 'の詳細'}
                  aria-expanded={!!expandedTts[id]} aria-controls={'tts-detail-' + id}
                  onclick={() => toggleTtsRow(id)}>詳細</button>
              </div>
              <div id={'tts-detail-' + id} hidden={!expandedTts[id]}>
                <div class="tts-row-detail">
                  <label><span>割当</span>
                    <select aria-label={name + 'の割当'} class="platform-select" id={'tts-assignment-' + id} value={slot.ttsBackend ?? ''}
                      onchange={e => changeAssignment(id, e.currentTarget)}>
                      <option value="">既定に従う（{names[slotBackend(config.tts.backend, id, {})]}）</option>
                      {#each ['voicevox', 'bouyomi', 'assistantSeika', 'webSpeech'] as engine}
                        <option value={engine}>{names[engine as Engine]}</option>
                      {/each}
                    </select>
                    {#if id === 'yukari' && resolved === 'voicevox'}
                      <span class="hint">共通の話者を使います</span>
                    {:else if id !== 'yukari' && resolved === 'assistantSeika'}
                      <span class="hint">共通の CID を使います</span>
                    {:else if id === 'yukari' && resolved === 'assistantSeika'}
                      <span class="hint">{slot.assistantSeikaCid == null ? '共通の CID を使います' : `CID ${slot.assistantSeikaCid}`}</span>
                    {/if}
                  </label>
                  {#if mascot.id !== 'yukari' && showRowVoices}
                    {@const speakerId = slot.voicevoxSpeakerId ?? mascot.defaultSpeakerId}
                    {@const result = mascotProbeResults[mascot.id]}
                    {@const status = probingMascot === mascot.id ? '接続中…' : result?.speakerId === speakerId ? result.status : ''}
                    <label><span>VOICEVOX 話者</span>
                      <select class="platform-select row-voice" aria-label={`${mascot.name}のVOICEVOX話者`}
                        bind:value={() => slot.voicevoxSpeakerId ?? null, (value) => {
                          slot.voicevoxSpeakerId = value;
                          delete backendMascotProbeResults[mascot.id];
                          delete voicevoxMascotProbeResults[mascot.id];
                        }}>
                        <option value={null}>既定 (ID: {mascot.defaultSpeakerId})</option>
                        {#if slot.voicevoxSpeakerId != null && !mascotSpeakers.some(sp => sp.id === speakerId)}
                          <option value={speakerId}>設定済み (ID: {speakerId})</option>
                        {/if}
                        {#each mascotSpeakers as sp (sp.id)}
                          <option value={sp.id}>{speakerLabel(sp)}</option>
                        {/each}
                      </select>
                    </label>
                    <div class="tts-row-probe">
                      <button type="button" class="copy-btn row-probe" aria-label={`${mascot.name}の${engines.has('assistantSeika') ? 'VOICEVOX 話者確認' : '接続確認'}`}
                        onclick={() => runTtsProbe(false, { id: mascot.id, speakerId })} disabled={probing}>
                        接続確認
                      </button>
                      <span class="tts-mascot-probe-status" role="status" aria-label={`${mascot.name}の接続結果`}
                        class:tts-test-result--ok={status === '接続OK'}
                        class:tts-test-result--error={status === '話者なし' || status === '未接続'}>{status}</span>
                    </div>
                  {/if}
                </div>
              </div>
            </div>
          {/each}
          <p class="hint">既定が VOICEVOX 系または棒読みちゃんの場合、ゆかりの「既定に従う」は AssistantSeika になります。</p>
          {#if config.tts.backend === 'none' && engines.size}
            <p role="status">読み上げは OFF です。割当は保存されますが、読み上げません。</p>
          {/if}
          {#if engines.has('bouyomi') && engines.size > 1}
            <p>棒読みちゃんの発話は、ほかの音声と重なる場合があります。</p>
          {/if}
          {#if showRowVoices && voicevoxEngine === 'aivisSpeech'}
            <p class="hint">キャラクター別の話者設定は VOICEVOX で使います。</p>
          {/if}
        </fieldset>
        {#if errorEngine || (draft.invalid && draft.nativeGroup === 'tts')}
          <div class="tts-error">
            <span role="alert" id="tts-error">{errorEngine ? names[errorEngine] : '読み上げ'} の設定を確認してください。
              {localError?.message ?? draft.invalid}
              {#if errorEngine && !reachable}再選択して修正するか、変更を元に戻してください。{/if}
            </span>
            {#if reachable}<button type="button" class="copy-btn" onclick={revealError}>設定を確認</button>{/if}
          </div>
        {/if}
      </div>

      {#if mascotError}<p role="alert" class="save-warn">{mascotError}</p>{/if}
      <div class="tts-control-panel">
        <div class="field-row tts-control-row">
          <button
            type="button"
            class="export-btn"
            class:tts-paused={ttsPaused}
            onclick={onToggleTtsPaused}
            disabled={ttsControlBusy}
          >
            {ttsPaused ? '再開' : '一時停止'}
          </button>
          <button type="button" class="copy-btn" onclick={onClearTtsQueue} disabled={ttsControlBusy}>
            キュー全消し
          </button>
          <button type="button" class="copy-btn" onclick={onSkipCurrentTts} disabled={ttsControlBusy}>
            今のをスキップ
          </button>
          {#if ttsControlMsg}<span class="hint-inline">{ttsControlMsg}</span>{/if}
        </div>
        <p class="hint">
          一時停止中に届いたコメントは読み上げず破棄します。キュー全消し/スキップは未送出キューとWeb Speechの現在発話を止めます。VOICEVOX 系と AssistantSeika は再生中・合成中の1件も止められます。棒読みちゃんは送信済みの1件をアプリ側からキャンセルできません。
        </p>
      </div>

      <div class="field-row">
        {#each config.channels as channel}
          <button type="button" class="export-btn" onclick={() => channelEdit=channel}>{channel.identifier} の枠設定</button>
        {/each}
        <button type="button" class="export-btn" disabled={!!draft.busy || !!draft.blocked} aria-pressed={config.tts.enabled !== false} onclick={toggleReading}>読み上げ {config.tts.enabled === false ? 'OFF' : 'ON'}</button>
        <button class="export-btn" type="button" aria-expanded={manualOpen} onclick={() => manualOpen=!manualOpen}>手動読み上げ</button>
        {#if manualOpen}
          <label>読み上げ文 <input class="id-input" bind:value={manualText} /></label>
          <button class="export-btn" type="button" disabled={!manualText.trim()} onclick={manualSpeak}>読み上げ</button>
        {/if}
      </div>
      {#if channelEdit}
        <ChannelOverridesDialog channel={channelEdit} label={channelEdit.identifier} preview={config}
          onclose={() => channelEdit=undefined}
          onsaved={commit => applyCommit(commit.revision, () => { if(config) config.channels=commit.channels; })} />
      {/if}
      {#if tabbed}
        <div class="engine-tabs" role="tablist" aria-label="読み上げエンジン">
          {#each editable as engine, index (engine)}
            <button type="button" role="tab" id={'tts-engine-tab-' + engine}
              aria-controls={'tts-engine-panel-' + engine} aria-selected={active === engine}
              aria-describedby={errorEngine === engine ? 'tts-error' : undefined}
              tabindex={active === engine ? 0 : -1}
              onclick={() => selected = engine} onkeydown={event => navigateEngine(event, index)}>
              {names[engine]}
              {#if errorEngine === engine}<span aria-hidden="true">要確認</span>{/if}
            </button>
          {/each}
        </div>
      {:else if !editable.length}
        <p>{yukariSetup && engines.has('assistantSeika')
          ? 'AssistantSeika はゆかりのセットアップで編集中です'
          : '設定するエンジンがありません。既定を選ぶか、有効なキャラクターに割り当ててください。'}</p>
      {/if}
      {#each editable as engine (engine)}
        <div data-tts-engine={engine} id={'tts-engine-panel-' + engine} hidden={engine !== active}
          role={tabbed ? 'tabpanel' : undefined} aria-labelledby={tabbed ? 'tts-engine-tab-' + engine : undefined}>
          {#if engine === 'bouyomi'}
            <fieldset class="engine">
              <legend>棒読みちゃん{#if errorEngine === engine} 要確認{/if}</legend>
              <div class="field-row">
                <label for="tts-bouyomi-host">ホスト</label>
                <input id="tts-bouyomi-host" class="id-input" bind:value={config.tts.options.bouyomiHost} />
                <label for="tts-bouyomi-port">ポート</label>
                <input id="tts-bouyomi-port" type="number" class="num-input" min="1" max="65535" bind:value={config.tts.options.bouyomiPort} />
              </div>
              <div class="field-row">
                <label for="bouyomi-voice">棒読みちゃん声質</label>
                <input id="bouyomi-voice" type="number" step="1" min="-32768" max="32767" class="id-input" bind:value={config.tts.options.bouyomiVoice} placeholder="0 は棒読みちゃん既定" />
              </div>
              <div class="field-row bouyomi-path-row">
                <label for="tts-bouyomi-path">棒読みちゃん.exe パス（自動起動）</label>
                <input
                  id="tts-bouyomi-path"
                  type="text"
                  bind:value={bouyomiPath}
                  class="id-input path-input"
                />
              </div>
              <p class="hint">指定すると起動時に未起動なら自動で立ち上げます（空欄なら手動起動）</p>
              <div class="field-row">
                <label for="tts-bouyomi-elevated">管理者として起動する</label>
                <input
                  id="tts-bouyomi-elevated"
                  type="checkbox"
                  bind:checked={bouyomiLaunchElevated}
                  class="chk"
                />
                <span class="hint-inline">UAC確認が出ます</span>
              </div>
              <p class="hint">テスト読み上げでは自動起動しません。先に棒読みちゃんを起動してください。</p>
              {@render testPanel('bouyomi', JSON.stringify([config.tts.options.bouyomiHost, config.tts.options.bouyomiPort]))}
            </fieldset>
          {:else if engine === 'assistantSeika'}
            <SeikaSettings active={active === engine} bind:cidText bind:config bind:results={seikaSpeakers}
              invalid={errorEngine === 'assistantSeika'} effectsInvalid={errorEngine === 'assistantSeika' && advancedError}>
              {@render testPanel('assistantSeika', JSON.stringify([config?.tts.options.assistantSeikaUrl, config?.tts.options.assistantSeikaUsername]))}
            </SeikaSettings>
          {:else if engine === 'voicevox'}
            <fieldset class="engine">
              <legend>VOICEVOX / AivisSpeech{#if errorEngine === engine} 要確認{/if}</legend>
              <div class="field-row">
                <label for="tts-voicevox-engine">エンジン種別</label>
                <select id="tts-voicevox-engine" bind:value={voicevoxEngine} onchange={onVoicevoxEngineChange} class="platform-select">
                  <option value="voicevox">VOICEVOX</option>
                  <option value="aivisSpeech">AivisSpeech</option>
                </select>
              </div>
              {#if voicevoxEngine === 'voicevox'}
              <div class="field-row">
                <label for="tts-voicevox-auto-launch">起動時に VOICEVOX エンジンをバックグラウンド起動</label>
                <input id="tts-voicevox-auto-launch" type="checkbox" bind:checked={voicevoxAutoLaunch} class="chk" />
              </div>
              {/if}
              <div class="field-row">
                <label for="tts-voicevox-url">{voicevoxEngine === 'voicevox' ? 'VOICEVOX' : 'AivisSpeech'} エンジン URL</label>
                <input id="tts-voicevox-url" type="text" bind:value={voicevoxUrl} oninput={resetBackendProbe} class="id-input" />
              </div>
              {#if !showVoicevox}
                <button type="button" class="export-btn panel-probe" onclick={() => runTtsProbe(false, undefined, true)} disabled={probing}>接続・話者取得</button>
                <p role="status">{probeMsg}</p>
              {/if}
              {#if probeSpeakers.length > 0}
              <div class="field-row">
                <label for="tts-voicevox-speaker-select">話者一覧</label>
                <select id="tts-voicevox-speaker-select" class="platform-select voice-select" bind:value={voicevoxSpeaker}>
                  {#each probeSpeakers as sp (sp.id)}
                    <option value={sp.id}>{speakerLabel(sp)}</option>
                  {/each}
                </select>
              </div>
              {/if}
              <div class="field-row">
                <label for="tts-voicevox-speaker">VOICEVOX 話者ID</label>
                <input
                  id="tts-voicevox-speaker"
                  type="number"
                  min="0"
                  step="1"
                  bind:value={voicevoxSpeaker}
                  class="num-input"
                />
              </div>
              <details>
                <summary>詳細設定{#if errorEngine === 'voicevox' && advancedError} 要確認{/if}</summary>
                <h4>音声パラメーター</h4>
                {#each PARAM_LABELS as [key, label] (key)}
                <div class="field-row">
                  <label for={`tts-vv-${key}`}>{label}</label>
                  <input
                    id={`tts-vv-${key}`}
                    type="number"
                    min={PARAM_RANGES[key][0]}
                    max={PARAM_RANGES[key][1]}
                    step="0.01"
                    placeholder="エンジン既定"
                    bind:value={vvParams[key]}
                    class="num-input"
                  />
                  <span class="hint-inline">{PARAM_RANGES[key][0]}〜{PARAM_RANGES[key][1]}。空欄でエンジン既定</span>
                </div>
                {/each}
                {#if voicevoxEngine === 'aivisSpeech'}
                <p class="hint">AivisSpeech では音高と抑揚を変えると音質が劣化することがあります。</p>
                {/if}
                <h4>自動加速</h4>
                <div class="field-row">
                  <label for="tts-auto-enabled">自動加速を有効化</label>
                  <input id="tts-auto-enabled" type="checkbox" bind:checked={autoSpeedEnabled} class="chk" />
                  <span class="hint-inline">VOICEVOX 系のみ。Web Speech と棒読みちゃんには効きません</span>
                </div>
                <div class="field-row">
                  <label for="tts-auto-queue-threshold">待ち件数のしきい値</label>
                  <input id="tts-auto-queue-threshold" type="number" min="0" max="500" step="1" bind:value={autoQueueThreshold} class="num-input" />
                </div>
                <div class="field-row">
                  <label for="tts-auto-per-queued">1件あたりの加速</label>
                  <input id="tts-auto-per-queued" type="number" min="0" max="1" step="0.01" bind:value={autoPerQueued} class="num-input" />
                </div>
                <div class="field-row">
                  <label for="tts-auto-length-threshold">文字数のしきい値</label>
                  <input id="tts-auto-length-threshold" type="number" min="0" max="1000" step="1" bind:value={autoLengthThreshold} class="num-input" />
                  <span class="hint-inline">0 で文字数による加速なし</span>
                </div>
                <div class="field-row">
                  <label for="tts-auto-per-ten-chars">10文字あたりの加速</label>
                  <input id="tts-auto-per-ten-chars" type="number" min="0" max="1" step="0.01" bind:value={autoPerTenChars} class="num-input" />
                </div>
                <div class="field-row">
                  <label for="tts-auto-max-speed">最大話速</label>
                  <input id="tts-auto-max-speed" type="number" min="0.5" max="2" step="0.1" bind:value={autoMaxSpeed} class="num-input" />
                </div>
                <h4>待機上限</h4>
                <div class="field-row">
                  <label for="tts-queue-max-pending">最大待ち件数</label>
                  <input id="tts-queue-max-pending" type="number" min="1" max="500" step="1" bind:value={queueMaxPending} class="num-input" />
                  <span class="hint-inline">超えると古い順に捨てます</span>
                </div>
                <div class="field-row">
                  <label for="tts-queue-max-wait">最大待ち時間(秒)</label>
                  <input id="tts-queue-max-wait" type="number" min="0" max="86400" step="1" bind:value={queueMaxWaitSec} class="num-input" />
                  <span class="hint-inline">0 で無制限</span>
                </div>
              </details>
              {@render testPanel('voicevox', voicevoxEngine + voicevoxUrl)}
            </fieldset>
          {:else}
            <fieldset class="engine">
              <legend>Web Speech{#if errorEngine === engine} 要確認{/if}</legend>
              <div class="field-row">
                <label for="tts-web-rate">話速</label>
                <input
                  id="tts-web-rate"
                  type="number"
                  min="0.5"
                  max="2"
                  step="0.1"
                  bind:value={webSpeechRate}
                  class="num-input"
                />
              </div>
              <div class="field-row">
                <label for="tts-web-pitch">音程</label>
                <input
                  id="tts-web-pitch"
                  type="number"
                  min="0"
                  max="2"
                  step="0.1"
                  bind:value={webSpeechPitch}
                  class="num-input"
                />
              </div>
              <div class="field-row">
                <label for="tts-web-volume">音量の基準値</label>
                <input
                  id="tts-web-volume"
                  type="number"
                  min="0"
                  max="1"
                  step="0.1"
                  bind:value={webSpeechVolume}
                  class="num-input"
                />
              </div>
              <div class="field-row">
                <label for="tts-web-voice">Web Speech 音声</label>
                <select id="tts-web-voice" bind:value={webSpeechVoice} class="platform-select voice-select">
                  <option value="">ブラウザ既定</option>
                  {#if webSpeechVoice && !speechVoices.some(v => v.name === webSpeechVoice)}
                    <option value={webSpeechVoice}>{webSpeechVoice}</option>
                  {/if}
                  {#each speechVoices as voice (voice.voiceURI)}
                    <option value={voice.name}>{voice.name}{voice.lang ? ` (${voice.lang})` : ''}</option>
                  {/each}
                </select>
              </div>
              {@render testPanel('webSpeech')}
            </fieldset>
          {/if}
        </div>
      {/each}
    </div>

    <div class="field-row">
      <label for="tts-max-length">最大読み上げ文字数</label>
      <input
        id="tts-max-length"
        type="number"
        min="0"
        step="1"
        bind:value={maxLength}
        class="num-input"
      />
      <span class="hint-inline">（0で無制限）</span>
    </div>

    <div class="field-row">
      <label for="read-name">投稿者名も読み上げる</label>
      <input id="read-name" type="checkbox" bind:checked={readName} class="chk" />
      <span class="hint-inline">OFFでコメント本文のみ読み上げ</span>
    </div>
    <div class="field-row">
      <label for="strip-emoji">絵文字を除去</label>
      <input id="strip-emoji" type="checkbox" bind:checked={stripEmoji} class="chk" />
    </div>
    <div class="field-row">
      <label for="tts-zundamon-style">ずんだもん語尾に変換</label>
      <input id="tts-zundamon-style" type="checkbox" bind:checked={zundamonStyle} class="chk" aria-describedby="tts-zundamon-style-hint" />
      <span id="tts-zundamon-style-hint" class="hint-inline">ずんだもんが担当するコメント本文に適用します。全員 OFF のときは従来どおり全コメントが対象です。</span>
    </div>

    <div class="field-row">
      <label for="tts-name-format">名前の読み方</label>
      <input id="tts-name-format" type="text" bind:value={nameFormat} class="id-input" placeholder="{'{name}'}" />
      <span class="hint-inline">{'{name}'}=表示名(ニックネーム優先) / {'{rawName}'}=元の名前 / {'{label}'}=ラベル。例: {'{name}さん'}</span>
    </div>
    <div class="field-row">
      <label for="tts-template-all">テンプレート全体</label>
      <input id="tts-template-all" type="text" bind:value={templateAll} class="id-input" placeholder="{'{name} {text}'}" />
    </div>
    {#each READ_KIND_LABELS as [key, label] (key)}
    <div class="field-row">
      <label class="kind-check"><input id={`tts-template-on-${key}`} type="checkbox" bind:checked={templateOn[key]} class="chk" /> {label}を個別に指定</label>
      <input
        id={`tts-template-${key}`}
        type="text"
        bind:value={templateText[key]}
        disabled={!templateOn[key]}
        class="id-input"
        placeholder="{'{name} {text}'}"
      />
    </div>
    {/each}
    <p class="hint">
      {'{name}'}=名前の読み方を適用した結果 / {'{text}'}=整形済みの本文 / {'{paidText}'}=スパチャ等の金額表記。展開結果が空なら読みません。
    </p>
    <div class="field-row">
      <label for="tts-exclude-users">読み上げ除外ユーザー</label>
      <textarea id="tts-exclude-users" rows="3" bind:value={excludeUsersText} class="id-input"></textarea>
      <span class="hint-inline">1行1件</span>
    </div>
    <div class="field-row">
      <span class="kinds-label">読み上げる種別</span>
      {#each READ_KIND_LABELS as [key, label] (key)}
        <label class="kind-check"><input type="checkbox" bind:checked={readKinds[key]} class="chk" /> {label}</label>
      {/each}
    </div>
    <div class="field-row">
      <label for="tts-skip-commands">コマンドを読まない</label>
      <input id="tts-skip-commands" type="checkbox" bind:checked={skipCommands} class="chk" />
      <span class="hint-inline">「!」で始まるコメントをスキップ</span>
    </div>

    <fieldset class="dict-editor" disabled={configSync.importing === 'ttsDictionary'} aria-label="読み上げ辞書"
      aria-describedby={draft.invalidPath === 'tts.options.dictionary' ? 'dictionary-preview-error' : undefined}>
      {#if draft.invalidPath === 'tts.options.dictionary'}
        <p id="dictionary-preview-error" class="save-warn">置換前後の文字と正規表現を確認してください。</p>
      {/if}
      <div class="dict-header">
        <span>読み上げ辞書</span>
        <button type="button" class="copy-btn" onclick={addTtsDictionaryEntry} disabled={ttsDictionary.length >= 1000}>行追加</button>
      </div>
      <span id="dictionary-field-error" hidden>200文字以内で入力してください</span>
      {#if ttsDictionary.length === 0}
        <p class="hint">置換前と置換後を入力すると、読み上げ本文だけに上から順に適用されます。</p>
      {/if}
      {#each ttsDictionary as entry, index (entry)}
        {@const fromTooLong = Array.from(entry.from).length > 200}
        {@const toTooLong = Array.from(entry.to).length > 200}
        <div class="dict-row">
          <label for={`tts-dict-from-${index}`} class="dict-label">from</label>
          <input
            id={`tts-dict-from-${index}`}
            type="text"
            bind:value={entry.from}
            class="id-input dict-input"
            aria-invalid={fromTooLong}
            aria-describedby={fromTooLong ? 'dictionary-field-error' : undefined}
            title={fromTooLong ? '200文字以内で入力してください' : undefined}
            placeholder="置換前"
          />
          <label for={`tts-dict-to-${index}`} class="dict-label">to</label>
          <input
            id={`tts-dict-to-${index}`}
            type="text"
            bind:value={entry.to}
            class="id-input dict-input"
            aria-invalid={toTooLong}
            aria-describedby={toTooLong ? 'dictionary-field-error' : undefined}
            title={toTooLong ? '200文字以内で入力してください' : undefined}
            placeholder="置換後"
          />
          <label class="kind-check"><input type="checkbox" bind:checked={entry.regex} class="chk" /> 正規表現</label>
          <button type="button" class="copy-btn dict-delete" onclick={() => removeTtsDictionaryEntry(index)}>削除</button>
        </div>
      {/each}
    </fieldset>
    <TtsDictionaryPortability
      disabled={allFieldsLocked || configSync.reloadRequired}
      hasDictionaryEdits={hasTtsDictionaryEdits}
      onImported={onTtsDictionaryImported}
    />
  </SettingsSection>
  {/if}

  <SettingsSection id="settings-appearance" title="外観">
    <div class="field-row">
      <label for="appearance-theme">テーマ</label>
      <select id="appearance-theme" value={theme.theme} class="platform-select" onchange={onThemeChange}>
        <option value="dark">ダーク</option>
        <option value="light">ライト</option>
        <option value="auto">自動</option>
      </select>
    </div>
    <div class="field-row">
      <label for="appearance-font-size">文字サイズ</label>
      <select id="appearance-font-size" value={theme.fontSize} class="platform-select" onchange={onFontSizeChange}>
        <option value="s">小</option>
        <option value="m">中</option>
        <option value="l">大</option>
      </select>
    </div>
    <div class="field-row">
      <label for="appearance-density">表示密度</label>
      <select id="appearance-density" value={theme.density} class="platform-select" onchange={onDensityChange}>
        <option value="comfortable">標準</option>
        <option value="compact">コンパクト</option>
      </select>
    </div>
    <div class="field-row">
      <label for="appearance-time-display">時刻表示</label>
      <select
        id="appearance-time-display"
        value={theme.timeDisplay}
        class="platform-select"
        onchange={onTimeDisplayChange}
      >
        <option value="off">なし</option>
        <option value="minutes">時:分</option>
        <option value="seconds">時:分:秒</option>
      </select>
    </div>
    <div class="field-row">
      <label for="appearance-viewer-display">同接表示</label>
      <select id="appearance-viewer-display" value={theme.viewerDisplay} class="platform-select" onchange={onViewerDisplayChange}>
        <option value="rotate">配信ごとに切替</option>
        <option value="all">すべて表示</option>
      </select>
    </div>
    <div class="field-row">
      <label for="appearance-wrap-comments">コメントを折り返す</label>
      <input id="appearance-wrap-comments" type="checkbox" checked={theme.wrapComments} onchange={onWrapCommentsChange} />
    </div>
    <div class="field-row">
      <label for="appearance-show-viewer-badges">初回・常連表示</label>
      <input
        id="appearance-show-viewer-badges"
        type="checkbox"
        checked={theme.showViewerBadges}
        onchange={onShowViewerBadgesChange}
      />
    </div>
    <div class="field-row">
      <label for="appearance-show-avatars">アイコンを表示</label>
      <input
        id="appearance-show-avatars"
        type="checkbox"
        checked={theme.showAvatars}
        onchange={onShowAvatarsChange}
      />
    </div>
    <div class="field-row">
      <label for="appearance-show-comment-milestones">コメント達成表示</label>
      <input
        id="appearance-show-comment-milestones"
        type="checkbox"
        checked={theme.showCommentMilestones}
        onchange={onShowCommentMilestonesChange}
      />
    </div>
    <div class="field-row">
      <label for="appearance-youtube-member-name-green">YouTubeメンバー名を緑色にする</label>
      <input
        id="appearance-youtube-member-name-green"
        type="checkbox"
        checked={config?.ui.youtubeMemberNameGreen !== false}
        onchange={onYoutubeMemberNameGreenChange}
        class="chk"
      />
    </div>
    <div class="field-row">
      <label for="appearance-twitch-native-style">Twitch本家風表示</label>
      <input
        id="appearance-twitch-native-style"
        type="checkbox"
        checked={config?.ui.twitchNativeStyle !== false}
        onchange={onTwitchNativeStyleChange}
        class="chk"
      />
    </div>
  </SettingsSection>

  <SettingsSection id="settings-portability" title="設定のバックアップ/移行">
    <ConfigPortability
      onImported={() => reloadConfig('all')}
      onReload={reloadImportedConfig}
      disabled={manualReloadDisabled}
      reloading={reloading.all > 0}
    />
  </SettingsSection>

  {#if config}
    <SettingsSection id="settings-backup" title="自動バックアップ">
      <BackupPanel bind:settings={config.backup} />
    </SettingsSection>
  {/if}

  <SettingsSection id="settings-danmaku" title="弾幕（画面を流れるコメント）">
    <DanmakuSettings />
    {#if config}
      <div class="obs-label">OBS弾幕オーバーレイ用URL</div>
      <p class="hint">通常のコメント表示URLとは別に、OBSへブラウザソースとして追加してください。</p>
      <div class="field-row">
        <label for="obs-danmaku-font-size">OBS弾幕文字サイズ</label>
        <input
          id="obs-danmaku-font-size"
          type="number"
          min="12"
          max="96"
          step="1"
          bind:value={config.obs.danmakuFontSize}
          class="num-input"
        />
        <span class="hint-inline">px（12〜96）</span>
      </div>
      <div class="obs-row">
        <input type="text" value={danmakuObsUrl} readonly class="obs-input" />
        <button class="copy-btn" class:copied={copiedDanmakuObs} onclick={onCopyDanmakuObs}>
          {copiedDanmakuObs ? 'コピー済' : 'コピー'}
        </button>
      </div>
    {/if}
  </SettingsSection>

  {#if config}
  <SettingsSection id="settings-test" title="テスト">
    <div class="field-row">
      <label for="test-platform">プラットフォーム</label>
      <select id="test-platform" bind:value={testPlatform} class="platform-select">
        <option value="twitch">Twitch</option>
        <option value="youtube">YouTube</option>
        <option value="x">X</option>
      </select>
      <button type="button" class="copy-btn" onclick={fillRandomTestComment}>ランダム</button>
    </div>
    <div class="field-row">
      <label for="test-name">名前</label>
      <input
        id="test-name"
        type="text"
        bind:value={testName}
        class="id-input"
        placeholder="テスト太郎"
      />
    </div>
    <div class="field-row">
      <label for="test-text">本文</label>
      <input
        id="test-text"
        type="text"
        bind:value={testText}
        class="id-input"
        placeholder="テストコメントです"
      />
    </div>
    <div class="field-row">
      <label for="test-kind">種類</label>
      <select id="test-kind" bind:value={testKind} class="platform-select">
        <option value="normal">通常</option>
        <option value="superChat">Super Chat</option>
        <option value="membership">メンバーシップ</option>
        <option value="bits">Bits</option>
        <option value="gift">YouTubeギフト</option>
      </select>
      <label for="test-amount" class="compact-label">金額</label>
      <input
        id="test-amount"
        type="number"
        min="0"
        step="1"
        bind:value={testAmount}
        class="num-input"
        disabled={testKind !== 'superChat' && testKind !== 'bits'}
      />
      <label for="test-count" class="compact-label">連投数</label>
      <input
        id="test-count"
        type="number"
        min="1"
        max="20"
        step="1"
        bind:value={testCount}
        class="num-input"
      />
    </div>
    <div class="field-row">
      <button class="export-btn" onclick={onInjectTestComment} disabled={injectingTestComment}>
        {injectingTestComment ? '送信中...' : 'テストコメント送信'}
      </button>
      {#if testCommentMsg}<span class="hint-inline">{testCommentMsg}</span>{/if}
    </div>
  </SettingsSection>

  <SettingsSection id="settings-youtube-low-latency" title="YouTube低遅延受信">
    <p class="hint">
      Google CloudでYouTube Data API v3を有効にしたAPIキーを設定すると、公式streamListでコメントを低遅延受信します。
      未設定または公式接続に失敗した場合は、従来のInnerTube方式へ自動で切り替わります。
    </p>
    <div class="field-row">
      <label for="cred-youtube-api-key">YouTube Data APIキー</label>
      <input
        id="cred-youtube-api-key"
        type="password"
        bind:value={credYoutubeApiKey}
        class="id-input"
        placeholder="AIza...（任意）"
        autocomplete="off"
        spellcheck="false"
      />
    </div>
    <p class="hint">
      APIキーはこのPCのconfig.jsonに平文で保存されます。空欄のままでも従来方式で利用できます。
    </p>
  </SettingsSection>

  {/if}
  </fieldset>

  {#if config}
  <div class="settings-fields">
  <SettingsSection id="settings-posting" title="コメント投稿（送信）">
    <fieldset class="settings-fields" disabled={allFieldsLocked}>
    <p class="hint">
      コメント一覧の下にある「✍ 自分でコメントを投稿」から、配信チャットへ自分でコメントを送れます。
      YouTubeは接続した配信者アカウント、Twitchは設定したアカウントとして投稿されます。
    </p>

    <div class="youtube-oauth-card">
      <div class="oauth-card-head">
        <span class="credential-subhead">YouTube</span>
        <span
          class="oauth-status"
          class:oauth-status--connected={youtubeOauthStatus?.connected === true}
          class:oauth-status--unknown={youtubeOauthStatus === null}
        >
          <span class="oauth-status-dot" aria-hidden="true"></span>
          {youtubeOauthStatus?.connected
            ? `${youtubeOauthStatus.channelTitle ?? 'Google接続済み'} で投稿`
            : youtubeOauthStatus === null ? '確認中' : '未接続'}
        </span>
      </div>
      <div class="field-row oauth-client-row">
        <label for="cred-youtube-oauth-client-id">OAuthクライアントID</label>
        <input
          id="cred-youtube-oauth-client-id"
          type="text"
          bind:value={credYoutubeOauthClientId}
          disabled={youtubeOauthBusy}
          class="id-input"
          placeholder="xxxxx.apps.googleusercontent.com"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
        />
      </div>
      <div class="field-row oauth-actions">
        {#if youtubeOauthStatus?.connected}
          <button
            type="button"
            class="copy-btn oauth-disconnect-btn"
            onclick={onDisconnectYoutubeOauth}
            disabled={youtubeOauthBusy}
          >
            接続解除
          </button>
        {:else}
          <button
            type="button"
            class="export-btn youtube-connect-btn"
            onclick={onConnectYoutubeOauth}
            disabled={youtubeOauthBusy || credYoutubeOauthClientId.trim() === ''}
          >
            {youtubeOauthBusy ? '接続待ち…' : 'Googleに接続'}
          </button>
        {/if}
        {#if youtubeOauthMsg}
          <span
            class="oauth-result"
            class:oauth-result--ok={youtubeOauthOk === true}
            class:oauth-result--error={youtubeOauthOk === false}
            role="status"
            aria-live="polite"
          >{youtubeOauthMsg}</span>
        {/if}
      </div>
      <p class="hint">
        Google Cloudで「デスクトップアプリ」のOAuthクライアントを作成してIDを貼り付けます。
        投稿権限はブラウザで許可し、更新トークンはconfig.jsonではなくOSの資格情報ストアへ保存します。
      </p>
      <details class="oauth-setup">
        <summary>初回設定の手順</summary>
        <ol>
          <li>Google CloudでYouTube Data API v3を有効化</li>
          <li>OAuth同意画面を設定し、種類「デスクトップアプリ」のクライアントを作成</li>
          <li>クライアントIDを貼り付けて「Googleに接続」</li>
        </ol>
      </details>
    </div>

    <div class="credential-subhead twitch-credential-head">Twitch</div>
    <p class="hint">
      chat:edit 権限付きOAuthトークンと送信に使うユーザー名を設定します。
    </p>
    <div class="field-row">
      <label for="cred-twitch-username">Twitch アカウント名</label>
      <input
        id="cred-twitch-username"
        type="text"
        bind:value={credTwitchUsername}
        class="id-input"
        placeholder="送信に使うアカウント名"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
      />
    </div>
    <div class="field-row">
      <label for="cred-twitch-oauth">Twitch OAuth トークン</label>
      <input
        id="cred-twitch-oauth"
        type="password"
        bind:value={credTwitchOauth}
        class="id-input"
        placeholder="oauth:xxxxxxxx"
        autocomplete="off"
        spellcheck="false"
      />
    </div>
    <p class="hint">
      同接数の取得に使います。未設定でもチャット受信は動きますが、視聴者数は出ません。
    </p>
    <div class="field-row">
      <label for="cred-twitch-client-id">Twitch クライアントID</label>
      <input
        id="cred-twitch-client-id"
        type="text"
        bind:value={credTwitchClientId}
        class="id-input"
        placeholder="アプリのクライアントID"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
      />
    </div>
    <div class="field-row">
      <label for="cred-twitch-client-secret">Twitch クライアントシークレット</label>
      <input
        id="cred-twitch-client-secret"
        type="password"
        bind:value={credTwitchClientSecret}
        class="id-input"
        placeholder="アプリのクライアントシークレット"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
      />
    </div>
    <details class="oauth-setup">
      <summary>初回設定の手順</summary>
      <ol>
        <li>
          <button type="button" class="ext-link" onclick={() => openExternal('https://www.twitch.tv/settings/security')}>
            twitch.tv/settings/security
          </button>
          で二段階認証(2FA)を有効化する（未設定だとアプリ登録できません）
        </li>
        <li>
          <button type="button" class="ext-link" onclick={() => openExternal('https://dev.twitch.tv/console/apps')}>
            dev.twitch.tv/console/apps
          </button>
          を開き「アプリケーションを登録」
        </li>
        <li>名前: 全 Twitch アプリで重複しない名前（例: fast-comment-自分の名前）</li>
        <li>
          OAuth リダイレクト URL: <code>http://localhost:3000</code> を入力して「追加」
          （同接取得では使わないのでサーバーを立てる必要はありませんが、フォームの必須項目です）
        </li>
        <li>
          カテゴリー: 任意。クライアントタイプ: <strong>機密 (Confidential)</strong>
          ※公開 (Public) だとシークレットを発行できません。登録後に変更できないことがあるので、ここで必ず選んでください
        </li>
        <li>作成後「管理」を開き、クライアントIDをコピー。「新しい秘密鍵」でシークレットを生成してコピー（<strong>この場でしか見られません</strong>。無くしたら再生成）</li>
        <li>上の2欄に貼り付けて保存。Twitch チャンネルが自動で再接続し、20秒ごとに同接を取り始めます</li>
      </ol>
      <p class="hint">
        つまずいたときは <code>docs/TWITCH_VIEWER_COUNT.md</code> に詳しい手順とトラブルシュートがあります。
      </p>
    </details>
    <div class="youtube-oauth-card twitch-mod-card" id="settings-twitch-moderation">
      <div class="oauth-card-head">
        <span class="credential-subhead">Twitch モデレーション</span>
        <span
          class="oauth-status"
          class:oauth-status--connected={twitchOauthStatus?.connected === true}
          class:oauth-status--unknown={twitchOauthStatus === null}
        >
          <span class="oauth-status-dot" aria-hidden="true"></span>
          {twitchOauthStatus?.connected
            ? `${twitchOauthStatus.login ?? 'Twitch接続済み'} で操作`
            : twitchOauthStatus === null ? '確認中' : '未接続'}
        </span>
      </div>
      {#if twitchOauthStatus?.connected && !twitchOauthStatus.scopesOk}
        <p class="oauth-result oauth-result--error" role="alert">権限が不足しています。再ログインしてください</p>
      {/if}
      {#if twitchLogin}
        <div class="twitch-device-code">
          <span class="twitch-device-code-label">ブラウザで次のコードを入力してください</span>
          <div class="twitch-device-code-row">
            <code class="twitch-device-code-value">{twitchLogin.userCode}</code>
            <button type="button" class="copy-btn" onclick={onCopyTwitchCode}>{twitchCodeCopied ? 'コピーしました' : 'コピー'}</button>
          </div>
          <span class="hint">
            {twitchLogin.verificationUri} を開いて入力し、許可します(ブラウザは自動で開きます。約{Math.max(1, Math.round(twitchLogin.expiresInSecs / 60))}分以内)。
          </span>
        </div>
      {/if}
      <div class="field-row oauth-actions">
        {#if twitchBusy && twitchLogin}
          <button type="button" class="copy-btn oauth-disconnect-btn" onclick={onCancelTwitchLogin}>取消</button>
        {:else if twitchOauthStatus?.connected}
          <button type="button" class="export-btn youtube-connect-btn" onclick={onTwitchLogin} disabled={twitchBusy || credTwitchClientId.trim() === ''}>再ログイン</button>
          <button type="button" class="copy-btn oauth-disconnect-btn" onclick={onDisconnectTwitchOauth} disabled={twitchBusy}>切断</button>
        {:else}
          <button
            type="button"
            class="export-btn youtube-connect-btn"
            onclick={onTwitchLogin}
            disabled={twitchBusy || credTwitchClientId.trim() === ''}
          >
            {twitchBusy ? '準備中…' : 'Twitch にログイン'}
          </button>
        {/if}
        {#if credTwitchClientId.trim() === ''}
          <span class="oauth-result oauth-result--error">Twitch クライアントIDを入力してください</span>
        {:else if twitchMsg}
          <span
            class="oauth-result"
            class:oauth-result--ok={twitchOk === true}
            class:oauth-result--error={twitchOk === false}
            role="status"
            aria-live="polite"
          >{twitchMsg}</span>
        {/if}
      </div>
      <p class="hint">
        コメントの削除・タイムアウト・BANに使います。クライアントIDを保存してからログインしてください。
        必要な権限は moderator:manage:banned_users と moderator:manage:chat_messages です。
        Twitch 開発者コンソールで、既存アプリの Device Code Grant が使えることが前提です。
        更新トークンは config.json ではなく OSの資格情報ストアへ保存します。
      </p>
    </div>
    <div class="field-row">
      <label for="cred-x-auth-token">X auth_token</label>
      <input
        id="cred-x-auth-token"
        type="password"
        bind:value={credXAuthToken}
        class="id-input"
        placeholder="x.com の auth_token cookie"
        autocomplete="off"
        spellcheck="false"
      />
    </div>
    <div class="field-row">
      <label for="cred-x-csrf-token">X ct0</label>
      <input
        id="cred-x-csrf-token"
        type="password"
        bind:value={credXCsrfToken}
        class="id-input"
        placeholder="x.com の ct0 cookie"
        autocomplete="off"
        spellcheck="false"
      />
    </div>
    <p class="hint">
      X コメントにユーザー名を表示するには、x.com にログインしたブラウザで F12 → アプリケーション → Cookie → https://x.com を開き、auth_token と ct0 の値を貼り付けて保存してください（X チャンネルは自動で再接続されます）。未設定でもコメントは受信でき、「ユーザー1234」表示になるだけです。また、X チャンネルに @アカウント名 を指定すると、この cookie で配信開始を自動検知して接続します（cookie 未設定では自動検知できません）。
    </p>
    <p class="hint">
      ⚠ トークンはこの PC の config.json に平文で保存されます。共有 PC では取り扱いに注意してください。
    </p>
    </fieldset>
    <TwitcastingSettings
      clientId={config.credentials?.twitcastingClientId ?? ''}
      callbackPort={config.twitcasting?.callbackPort ?? DEFAULT_TWITCASTING_CALLBACK_PORT}
      mode={config.twitcasting?.mode ?? 'auto'}
      configRevision={oauthConfigRevision.twitcasting}
      {saving}
      {allFieldsLocked}
      configReloading={reloading.twitcasting > 0}
      onConnectingChange={(connecting) => onOAuthConnectingChange('twitcasting', connecting)}
      onConnectionSettled={async () => { await reloadConfig(['twitcasting']); }}
      onConfigSaved={(commit, late) => onOAuthConfigSaved('twitcasting', commit, late)}
      onModeChange={(mode) => {
        if (config) config.twitcasting = { callbackPort: DEFAULT_TWITCASTING_CALLBACK_PORT, ...config.twitcasting, mode };
      }}
      onCallbackPortChange={(port) => {
        twitcastingPortInvalid = port === null;
        if (config && port !== null) config.twitcasting = { ...(config.twitcasting ?? {}), callbackPort: port };
      }}
    />
  </SettingsSection>

  <SettingsSection id="settings-x-post" title="X への配信開始告知">
    {#if config.xPost}
      <XPostSettings
        xPost={config.xPost}
        clientId={config.credentials?.xPostClientId ?? ''}
        configRevision={oauthConfigRevision.xPost}
        {saving}
        {allFieldsLocked}
        configReloading={reloading.xPost > 0}
        onConnectingChange={(connecting) => onOAuthConnectingChange('xPost', connecting)}
        onConnectionSettled={async () => { await reloadConfig(['xPost']); }}
        onConfigSaved={(commit, late) => onOAuthConfigSaved('xPost', commit, late)}
        onModeSaved={(commit, late) => applyCommit(commit.revision, () => {
          if (config?.xPost) config.xPost.mode = commit.xPost.mode;
        }, late)}
        onCallbackPortChange={(port) => {
          xPostPortInvalid = port === null;
          if (config?.xPost && port !== null) config.xPost.callbackPort = port;
        }}
      />
    {/if}
  </SettingsSection>
  </div>
  {/if}

  <fieldset class="settings-fields" disabled={allFieldsLocked}>
  {#if config}
  <SettingsSection id="settings-comment-log" title="コメントログ">
    <div class="field-row">
      <label for="log-enabled">ログを保存する</label>
      <input id="log-enabled" type="checkbox" bind:checked={logEnabled} class="chk" />
    </div>
    <div class="field-row">
      <label for="log-retention">保持日数</label>
      <input id="log-retention" type="number" min="0" max="3650" step="1" bind:value={logRetentionDays} class="num-input" />
      <span class="hint-inline">（0で自動削除なし)</span>
    </div>
    <div class="field-row">
      <label for="log-dir">保存先</label>
      <input id="log-dir" type="text" readonly value={logDir} class="id-input" />
      <button type="button" class="copy-btn" onclick={onOpenLogDir}>フォルダを開く</button>
      {#if logMsg}<span class="hint-inline">{logMsg}</span>{/if}
    </div>
  </SettingsSection>

  <SettingsSection id="settings-listeners" title="リスナー管理">
    <div class="field-row">
      <input
        type="search"
        bind:value={listenerQuery}
        class="id-input"
        placeholder="名前・ニックネーム・ラベルで検索"
        aria-label="リスナー検索"
        onkeydown={(e) => { if (e.key === 'Enter') void searchListeners(); }}
      />
      <button type="button" class="copy-btn" onclick={searchListeners} disabled={listenerLoading}>検索</button>
      <button type="button" class="copy-btn" onclick={resetListenerAmounts} disabled={listenerResetting}>
        全員の金額をリセット
      </button>
    </div>
    {#if listenerResetMsg}<p class="hint" role="status">{listenerResetMsg}</p>{/if}
    {#if listenerMsg}<p class="hint">{listenerMsg}</p>{/if}
    {#if listenerRows.length > 0}
      <div class="listener-table-wrap">
        <table class="listener-table">
          <thead>
            <tr><th></th><th>名前</th><th>ニックネーム</th><th>ラベル</th><th>累計</th><th>最終来訪</th><th></th></tr>
          </thead>
          <tbody>
            {#each listenerRows as r (r.platform + ':' + r.authorId)}
              {@const av = listenerAvatar(r)}
              <tr
                class="listener-row"
                tabindex="0"
                role="button"
                onclick={() => openListener(r)}
                onkeydown={(e) => { if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); openListener(r); } }}
              >
                <td>
                  {#if av}<img class="listener-avatar" src={av} alt="" loading="lazy" referrerpolicy="no-referrer" />{/if}
                </td>
                <td>{r.name} <span class="hint-inline">{r.platform}</span></td>
                <td>{r.nickname ?? ''}</td>
                <td>{r.label ?? ''}</td>
                <td>{r.commentCount}</td>
                <td>{fmtListenerDate(r.lastSeenMs)}</td>
                <td>
                  <button type="button" class="copy-btn" onclick={(e) => { e.stopPropagation(); void removeListener(r); }}>削除</button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if listenerRows.length >= LISTENER_LIMIT}
        <p class="hint">先頭 {LISTENER_LIMIT} 件まで表示しています。検索語で絞り込んでください。</p>
      {/if}
    {:else if !listenerLoading}
      <p class="hint">
        {listenerSearched
          ? '該当するリスナーはいません。'
          : `検索すると記録済みのリスナーが表示されます(空欄で先頭 ${LISTENER_LIMIT} 件)。行クリックで詳細。`}
      </p>
    {/if}
  </SettingsSection>

  <!-- ── OBS URL ── -->
  <SettingsSection id="settings-integrations" title="ローカル API / Webhook">
    <IntegrationsSettings bind:this={localApiSettings} />
  </SettingsSection>

  <div class="achievements-wrap">
    <SettingsSection id="settings-achievements-group" title="実績"><AchievementsSettings /></SettingsSection>
  </div>

  <SettingsSection id="settings-obs" title="OBSオーバーレイ URL">
    <div class="field-row">
      <label for="obs-port">OBS 待受ポート（保存後に反映）</label>
      <input class="num-input" id="obs-port" type="number" min="1024" max="65535" step="1"
        bind:value={config.obs.port} aria-invalid={draft.portInvalid} aria-describedby="obs-port-error" />
      <span id="obs-port-error">{draft.portInvalid ? '1024〜65535 の整数を入力してください' : ''}</span>
    </div>
    <div class="field-row">
      <label for="obs-template">テンプレート</label>
      <input
        id="obs-template"
        type="text"
        list="obs-template-list"
        bind:value={config.obs.template}
        class="id-input"
        placeholder="default"
      />
      <datalist id="obs-template-list">
        {#each templateIds as id (id)}
          <option value={id}></option>
        {/each}
      </datalist>
    </div>
    <div class="field-row">
      <label for="obs-font-scale">フォント倍率</label>
      <input
        id="obs-font-scale"
        type="number"
        min="50"
        max="200"
        step="1"
        bind:value={config.obs.fontScalePct}
        class="num-input"
      />
      <span class="hint-inline">%</span>
    </div>
    <div class="field-row">
      <label for="obs-max-rows">最大表示行</label>
      <input
        id="obs-max-rows"
        type="number"
        min="1"
        max="1000"
        step="1"
        bind:value={config.obs.maxRows}
        class="num-input"
      />
    </div>
    <div class="field-row">
      <label for="obs-ttl-seconds">表示時間</label>
      <input
        id="obs-ttl-seconds"
        type="number"
        min="0.5"
        max="600"
        step="0.001"
        bind:value={obsTtlSeconds}
        class="num-input"
      />
      <span class="hint-inline">秒</span>
    </div>
    <div class="field-row">
      <label for="obs-bg-opacity">背景不透明度</label>
      <input
        id="obs-bg-opacity"
        type="number"
        min="0"
        max="100"
        step="1"
        bind:value={config.obs.bgOpacityPct}
        class="num-input"
      />
      <span class="hint-inline">%</span>
    </div>
    <div class="field-row">
      <label for="obs-position">表示位置</label>
      <select id="obs-position" bind:value={config.obs.position} class="platform-select">
        <option value="bottom">下</option>
        <option value="top">上</option>
      </select>
    </div>
    <div class="field-row">
      <label for="obs-show-platform">プラットフォーム表示</label>
      <input id="obs-show-platform" type="checkbox" bind:checked={config.obs.showPlatform} class="chk" />
    </div>
    <div class="obs-label">通常オーバーレイURL</div>
    <div class="obs-row">
      <input type="text" value={obsUrl} readonly class="obs-input" />
      <button class="copy-btn" class:copied={copiedObs} onclick={onCopyObs}>
        {copiedObs ? 'コピー済' : 'コピー'}
      </button>
    </div>
    <div class="obs-label">投げ銭専用オーバーレイURL</div>
    <div class="obs-row">
      <input type="text" value={giftObsUrl} readonly class="obs-input" />
      <button class="copy-btn" class:copied={copiedGiftObs} onclick={onCopyGiftObs}>
        {copiedGiftObs ? 'コピー済' : 'コピー'}
      </button>
    </div>
    <div class="obs-label">アンケート オーバーレイURL（推奨 800 × 600）</div>
    <div class="obs-row">
      <input type="text" value={obsPollUrl} readonly class="obs-input" aria-label="アンケート オーバーレイURL" />
      <button class="copy-btn" class:copied={copiedPollObs} onclick={() => copyText(obsPollUrl, () => { copiedPollObs = true; })}>
        {copiedPollObs ? 'コピー済' : 'コピー'}
      </button>
    </div>
    <div id="settings-obs-template-editor" class="template-editor-wrap">
      <h3>OBSテンプレート編集</h3>
      <TemplateEditor obsPort={draft.saved?.obs.port ?? config.obs.port} currentTemplate={config.obs.template} {onTemplatesChange} />
    </div>
  </SettingsSection>

  <!-- ── Goals ── -->
  <SettingsSection id="settings-goals" title="目標（Goals）">
    <div class="field-row">
      <label for="goals-enabled">目標ゲージを有効化</label>
      <input id="goals-enabled" type="checkbox" bind:checked={config.goals.enabled} class="chk" />
    </div>
    <div class="field-row">
      <label for="goals-show-in-app">アプリ内にも表示</label>
      <input id="goals-show-in-app" type="checkbox" checked={config.goals.showInApp} onchange={changeGoals} class="chk" />
    </div>
    <div class="field-row">
      <label for="goals-layout">OBSでの並び方</label>
      <select id="goals-layout" bind:value={config.goals.layout} class="platform-select">
        <option value="horizontal">横1列</option>
        <option value="vertical">縦1列</option>
        <option value="grid">2×2</option>
      </select>
    </div>
    <div class="field-row">
      <label for="goals-template">OBSテンプレート</label>
      <select id="goals-template" bind:value={config.goals.template} class="platform-select">
        {#each BUILTIN_GOALS_TEMPLATES as t (t.id)}
          <option value={t.id}>{t.label}</option>
        {/each}
        {#if customGoalsTemplateIds.length > 0}
          <optgroup label="カスタム">
            {#each customGoalsTemplateIds as id (id)}
              <option value={id}>{id.slice('custom:'.length)}</option>
            {/each}
          </optgroup>
        {/if}
      </select>
    </div>
    <p class="hint">
      カスタムは、テンプレートエディタで「標準」の goals を複製して編集した物を選べます。
    </p>
    <div class="field-row">
      <label for="goals-skin">OBSスキン</label>
      <select
        id="goals-skin"
        bind:value={config.goals.skin}
        class="platform-select"
        disabled={SKINLESS_GOALS_TEMPLATES.has(config.goals.template)}
        title={SKINLESS_GOALS_TEMPLATES.has(config.goals.template) ? 'ネオン・レトロはスキンを使いません' : undefined}
      >
        <option value="glass">グラス</option>
        <option value="solid">ソリッド</option>
        <option value="minimal">ミニマル</option>
        {#if goalSkinOptions.length > 0}
          <optgroup label="自作PNG">
            {#each goalSkinOptions as file (file)}
              <option value={`png:${file}`}>{file}</option>
            {/each}
          </optgroup>
        {/if}
      </select>
      <button type="button" class="copy-btn" onclick={refreshGoalSkins} disabled={goalSkinLoading}>
        {goalSkinLoading ? '読込中' : '再読込'}
      </button>
    </div>
    <p class="hint">
      自作スキンはPNGをskinフォルダへ入れて「再読込」してください。各ゲージの背景として使用します。
      推奨解像度は660×260px（透過PNG対応）です。
    </p>
    {#if goalSkinDirectory}
      <code class="skin-directory">{goalSkinDirectory}</code>
    {/if}
    {#if goalSkinError}
      <p class="inline-error">{goalSkinError}</p>
    {/if}
    <div class="field-row">
      <label for="goals-comments">コメント</label>
      <input
        id="goals-comments"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.goals.comments}
        class="num-input"
      />
      <label class="goal-visibility">
        <input type="checkbox" bind:checked={config.goals.showComments} class="chk" />
        表示
      </label>
    </div>
    <div class="field-row">
      <label for="goals-viewers">視聴者</label>
      <input
        id="goals-viewers"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.goals.viewers}
        class="num-input"
      />
      <label class="goal-visibility">
        <input type="checkbox" bind:checked={config.goals.showViewers} class="chk" />
        表示
      </label>
    </div>
    <div class="field-row">
      <label for="goals-likes">高評価</label>
      <input
        id="goals-likes"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.goals.likes}
        class="num-input"
      />
      <label class="goal-visibility">
        <input type="checkbox" bind:checked={config.goals.showLikes} class="chk" />
        表示
      </label>
    </div>
    <div class="field-row">
      <label for="goals-reactions">リアクション</label>
      <input
        id="goals-reactions"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.goals.reactions}
        class="num-input"
      />
      <label class="goal-visibility">
        <input type="checkbox" bind:checked={config.goals.showReactions} class="chk" />
        表示
      </label>
    </div>
    <div class="field-row">
      <label for="goals-donation">投げ銭(円)</label>
      <input
        id="goals-donation"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.goals.donation}
        class="num-input"
      />
      <label class="goal-visibility">
        <input type="checkbox" bind:checked={config.goals.showDonation} class="chk" />
        表示
      </label>
    </div>
    <div class="field-row">
      <label for="goals-commenters">コメントした人数</label>
      <input
        id="goals-commenters"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.goals.commenters}
        class="num-input"
      />
      <label class="goal-visibility">
        <input type="checkbox" bind:checked={config.goals.showCommenters} class="chk" />
        表示
      </label>
    </div>
    <div class="field-row">
      <label for="goals-first-comments">初見コメント</label>
      <input
        id="goals-first-comments"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.goals.firstComments}
        class="num-input"
      />
      <label class="goal-visibility">
        <input type="checkbox" bind:checked={config.goals.showFirstComments} class="chk" />
        表示
      </label>
    </div>
    <div class="obs-label">GoalsオーバーレイURL</div>
    <div class="obs-row">
      <input type="text" value={goalsObsUrl} readonly class="obs-input" />
      <button class="copy-btn" class:copied={copiedGoalsObs} onclick={onCopyGoalsObs}>
        {copiedGoalsObs ? 'コピー済' : 'コピー'}
      </button>
    </div>
    <p class="hint">コメント・視聴者・高評価・リアクション・投げ銭・コメントした人数・初見コメントの目標ゲージをOBSに表示します。高評価とリアクションはYouTubeのみです。投げ銭は実績のレート表で円に換算し、換算できない通貨は数えません。</p>
  </SettingsSection>

  <!-- ── Timer ── -->
  <SettingsSection id="settings-timer" title="タイマー">
    <div class="field-row">
      <label for="timer-enabled">タイマーを有効化</label>
      <input id="timer-enabled" type="checkbox" bind:checked={config.timer.enabled} class="chk" />
    </div>
    <div class="field-row">
      <label for="timer-default-minutes">既定時間</label>
      <input
        id="timer-default-minutes"
        type="number"
        min="0"
        step="1"
        value={timerDefaultMinutes()}
        class="num-input"
        oninput={onTimerMinutesInput}
      />
      <span class="hint-inline">分</span>
      <input
        id="timer-default-seconds"
        type="number"
        min="0"
        max="59"
        step="1"
        value={timerDefaultSeconds()}
        class="num-input"
        oninput={onTimerSecondsInput}
      />
      <span class="hint-inline">秒</span>
    </div>
    <div class="field-row">
      <label for="timer-mode">表示モード</label>
      <select id="timer-mode" bind:value={config.timer.mode} class="platform-select">
        <option value="countdown">カウントダウン</option>
        <option value="elapsed">経過時間</option>
      </select>
    </div>
    <div class="obs-label">TimerオーバーレイURL</div>
    <div class="obs-row">
      <input type="text" value={timerObsUrl} readonly class="obs-input" />
      <button class="copy-btn" class:copied={copiedTimerObs} onclick={onCopyTimerObs}>
        {copiedTimerObs ? 'コピー済' : 'コピー'}
      </button>
    </div>
    <p class="hint">タイマー/カウントダウンをOBSに表示します。</p>
  </SettingsSection>

  <!-- ── Effects ── -->
  <SettingsSection id="settings-effects" title="キーワードエフェクト">
    <div class="field-row">
      <label for="effects-enabled">エフェクトを有効化</label>
      <input id="effects-enabled" type="checkbox" bind:checked={config.effects.enabled} class="chk" />
    </div>
    <p class="hint">
      コメント本文にキーワードが含まれると、アプリ上とOBS(<code>effects</code>テンプレート)で短いアニメーションを表示します。
      YouTubeの匿名リアクションもアプリ上で表示します。履歴・テスト投入のコメントでは出ません。
    </p>
    <div class="obs-label">OBSエフェクト用URL(推奨サイズ 1920x1080)</div>
    <div class="obs-row">
      <input type="text" value={effectsObsUrl} readonly class="obs-input" />
      <button class="copy-btn" class:copied={copiedEffectsObs} onclick={onCopyEffectsObs}>
        {copiedEffectsObs ? 'コピー済' : 'コピー'}
      </button>
    </div>

    <div class="dict-editor">
      <div class="dict-header">
        <span>キーワードルール</span>
        <button type="button" class="copy-btn" onclick={addEffectRule}>行追加</button>
      </div>
      {#if config.effects.rules.length === 0}
        <p class="hint">コメント本文にキーワードが含まれると、指定した文字列を表示します(大文字小文字は区別しません)。</p>
      {/if}
      {#each config.effects.rules as rule, index (rule)}
        <div class="effect-row">
          <label for={`effect-keyword-${index}`} class="dict-label">keyword</label>
          <input
            id={`effect-keyword-${index}`}
            type="text"
            bind:value={rule.keyword}
            class="id-input dict-input"
            placeholder="キーワード"
          />
          <label for={`effect-emoji-${index}`} class="dict-label">表示物</label>
          <input
            id={`effect-emoji-${index}`}
            type="text"
            bind:value={rule.emoji}
            class="id-input effect-emoji-input"
            placeholder="🎉"
          />
          <label for={`effect-count-${index}`} class="dict-label">個数</label>
          <input
            id={`effect-count-${index}`}
            type="number"
            min="1"
            max="50"
            step="1"
            bind:value={rule.count}
            class="num-input"
          />
          <button type="button" class="copy-btn dict-delete" onclick={() => removeEffectRule(index)}>削除</button>
        </div>
        <div class="effect-row effect-row-sub">
          <label for={`effect-enabled-${index}`} class="dict-label">有効</label>
          <input id={`effect-enabled-${index}`} type="checkbox" bind:checked={rule.enabled} class="chk" />
          <label for={`effect-target-${index}`} class="dict-label">表示先</label>
          <select id={`effect-target-${index}`} bind:value={rule.target} class="platform-select">
            {#each EFFECT_TARGETS as t (t.value)}
              <option value={t.value}>{t.label}</option>
            {/each}
          </select>
          <label for={`effect-animation-${index}`} class="dict-label">アニメ</label>
          <select id={`effect-animation-${index}`} bind:value={rule.animation} class="platform-select">
            {#each EFFECT_ANIMATIONS as a (a.value)}
              <option value={a.value}>{a.label}</option>
            {/each}
          </select>
          <label for={`effect-duration-${index}`} class="dict-label">表示時間ms</label>
          <input
            id={`effect-duration-${index}`}
            type="number"
            min="500"
            max="15000"
            step="100"
            bind:value={rule.durationMs}
            class="num-input"
          />
          <label for={`effect-cooldown-${index}`} class="dict-label">間隔ms</label>
          <input
            id={`effect-cooldown-${index}`}
            type="number"
            min="0"
            max="60000"
            step="100"
            bind:value={rule.cooldownMs}
            class="num-input"
          />
          <button type="button" class="copy-btn" onclick={() => onTestEffect(index)}>テスト</button>
        </div>
      {/each}
      {#if effectTestMsg}
        <p class="hint" role="status">{effectTestMsg}</p>
      {/if}
      <p class="hint">
        アニメと表示時間はOBSのみに効きます。「間隔」は同じルールが続けて出るまでの最短時間です。
        「テスト」は保存前の内容を、間隔を無視して表示先へ1回流します。
      </p>
    </div>
  </SettingsSection>

  <!-- ── Welcome ── -->
  <SettingsSection id="settings-welcome" title="初見歓迎">
    <div class="field-row">
      <label for="welcome-enabled">有効化</label>
      <input id="welcome-enabled" type="checkbox" bind:checked={config.welcome.enabled} class="chk" />
    </div>
    <div class="field-row">
      <label for="welcome-greeting">挨拶テンプレ</label>
      <input
        id="welcome-greeting"
        type="text"
        bind:value={config.welcome.greeting}
        class="id-input"
        placeholder="{name} さん、いらっしゃい！"
      />
      <span class="hint-inline">{'{name}'} を名前に置換</span>
    </div>
    <div class="field-row">
      <label for="welcome-tts">挨拶を読み上げ</label>
      <input id="welcome-tts" type="checkbox" bind:checked={config.welcome.tts} class="chk" />
    </div>
    <div class="field-row">
      <label for="welcome-emoji">emoji</label>
      <input
        id="welcome-emoji"
        type="text"
        bind:value={config.welcome.emoji}
        class="id-input welcome-emoji-input"
        placeholder="👋"
      />
      <label for="welcome-count" class="compact-label">count</label>
      <input
        id="welcome-count"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.welcome.count}
        class="num-input"
      />
    </div>
  </SettingsSection>

  <!-- ── Participation ── -->
  <SettingsSection id="settings-participation" title="参加型">
    <div class="field-row">
      <label for="participation-enabled">参加管理を有効化</label>
      <input
        id="participation-enabled"
        type="checkbox"
        bind:checked={config.participation.enabled}
        class="chk"
      />
    </div>
    <div class="field-row">
      <label for="participation-keyword">キーワード</label>
      <input
        id="participation-keyword"
        type="text"
        bind:value={config.participation.keyword}
        class="id-input"
        placeholder="参加"
      />
    </div>
    <div class="field-row">
      <label for="participation-max">最大人数</label>
      <input
        id="participation-max"
        type="number"
        min="0"
        max="4294967295"
        step="1"
        bind:value={config.participation.max}
        class="num-input"
      />
      <span class="hint-inline">（0で無制限）</span>
    </div>
  </SettingsSection>

  <!-- ── Moderation ── -->
  <SettingsSection id="settings-moderation" title="モデレーション">
    <fieldset class="settings-fields" disabled={moderationFieldsLocked}>

    <div class="mod-list">
      <div class="mod-list-header">
        <span>NGワード（{ngWords.length}）</span>
        <span class="hint-inline">正規表現可</span>
      </div>
      {#if ngWords.length === 0}
        <p class="mod-empty">登録はありません</p>
      {/if}
      {#each ngWords as entry, index (entry)}
        <div class="mod-entry-row">
          <span class="mod-entry-text">{entry}</span>
          {#if !isValidRegex(entry)}
            <span class="mod-regex-warning" title="正規表現として無効" aria-label="正規表現として無効" role="img">⚠</span>
          {/if}
          <button type="button" class="copy-btn mod-delete" aria-label={`NGワード「${entry}」を削除`} onclick={() => removeNgWord(index)}>削除</button>
        </div>
      {/each}
      <div class="mod-add-row">
        <input
          type="text"
          bind:value={ngWordDraft}
          class="id-input mod-add-input"
          aria-label="NGワードを追加"
          placeholder="NG word"
          onkeydown={addNgWordOnEnter}
        />
        <button type="button" class="export-btn" onclick={addNgWord}>追加</button>
      </div>
    </div>

    <div class="mod-list">
      <div class="mod-list-header">
        <span>NGユーザー（{ngUsers.length}）</span>
        <span class="hint-inline">1行1ID</span>
      </div>
      {#if ngUsers.length === 0}
        <p class="mod-empty">登録はありません</p>
      {/if}
      {#each ngUsers as entry, index (entry)}
        <div class="mod-entry-row">
          <span class="mod-entry-text">{entry}</span>
          {#if !isValidRegex(entry)}
            <span class="mod-regex-warning" title="正規表現として無効" aria-label="正規表現として無効" role="img">⚠</span>
          {/if}
          <button type="button" class="copy-btn mod-delete" aria-label={`NGユーザー「${entry}」を削除`} onclick={() => removeNgUser(index)}>削除</button>
        </div>
      {/each}
      <div class="mod-add-row">
        <input
          type="text"
          bind:value={ngUserDraft}
          class="id-input mod-add-input"
          aria-label="NGユーザーを追加"
          placeholder="username123"
          onkeydown={addNgUserOnEnter}
        />
        <button type="button" class="export-btn" onclick={addNgUser}>追加</button>
      </div>
    </div>

    <div class="mod-list">
      <div class="mod-list-header">
        <span>ハイライト（{highlights.length}）</span>
        <span class="hint-inline">ユーザー名またはキーワード</span>
      </div>
      {#if highlights.length === 0}
        <p class="mod-empty">登録はありません</p>
      {/if}
      {#each highlights as entry, index (entry)}
        <div class="mod-entry-row">
          <span class="mod-entry-text">{entry}</span>
          {#if !isValidRegex(entry)}
            <span class="mod-regex-warning" title="正規表現として無効" aria-label="正規表現として無効" role="img">⚠</span>
          {/if}
          <button type="button" class="copy-btn mod-delete" aria-label={`ハイライト「${entry}」を削除`} onclick={() => removeHighlight(index)}>削除</button>
        </div>
      {/each}
      <div class="mod-add-row">
        <input
          type="text"
          bind:value={highlightDraft}
          class="id-input mod-add-input"
          aria-label="ハイライトを追加"
          placeholder="!command"
          onkeydown={addHighlightOnEnter}
        />
        <button type="button" class="export-btn" onclick={addHighlight}>追加</button>
      </div>
    </div>

    {#if draft.invalidPath.startsWith('moderation.')}
      <p id="moderation-preview-error" class="save-warn">変更した正規表現を確認してください。</p>
    {/if}
    <details class="mod-bulk-editor">
      <summary>一括編集（上級者向け）</summary>

      <h3>NGワード <span class="hint-inline">（1行1語、正規表現可）</span></h3>
      <textarea
        aria-invalid={draft.invalidPath === 'moderation.ngWords'}
        aria-describedby={draft.invalidPath === 'moderation.ngWords' ? 'moderation-preview-error' : undefined}
        value={bulk.ngWords ?? ngWords.join('\n')}
        rows={4}
        class="mod-area"
        placeholder="NG word&#10;bad_word"
        aria-label="NGワードを一括編集"
        oninput={syncNgWordsFromTextarea} onblur={() => delete bulk.ngWords}
      ></textarea>

      <h3>NGユーザー <span class="hint-inline">（1行1ID）</span></h3>
      <textarea
        aria-invalid={draft.invalidPath === 'moderation.ngUsers'}
        aria-describedby={draft.invalidPath === 'moderation.ngUsers' ? 'moderation-preview-error' : undefined}
        value={bulk.ngUsers ?? ngUsers.join('\n')}
        rows={3}
        class="mod-area"
        placeholder="username123"
        aria-label="NGユーザーを一括編集"
        oninput={syncNgUsersFromTextarea} onblur={() => delete bulk.ngUsers}
      ></textarea>

      <h3>ハイライト <span class="hint-inline">（ユーザー名またはキーワード）</span></h3>
      <textarea
        aria-invalid={draft.invalidPath === 'moderation.highlights'}
        aria-describedby={draft.invalidPath === 'moderation.highlights' ? 'moderation-preview-error' : undefined}
        value={bulk.highlights ?? highlights.join('\n')}
        rows={3}
        class="mod-area"
        placeholder="!command&#10;favorite_user"
        aria-label="ハイライトを一括編集"
        oninput={syncHighlightsFromTextarea} onblur={() => delete bulk.highlights}
      ></textarea>
    </details>

    <ModerationTester {ngWords} {ngUsers} {highlights} />

    </fieldset>
    <ModerationPortability
      onImported={(commit) => {
        applyCommit(commit.revision, () => {
          const confirmed = draft.saved?.moderation;
          const rules = commit.moderation;
          applyModerationConfig({
            ngWords: same(confirmed?.ngWords, rules.ngWords) ? ngWords : rules.ngWords,
            ngUsers: same(confirmed?.ngUsers, rules.ngUsers) ? ngUsers : rules.ngUsers,
            highlights: same(confirmed?.highlights, rules.highlights) ? highlights : rules.highlights,
          });
        });
        return reloadConfig('moderation');
      }}
      disabled={saving || allFieldsLocked}
    />
  </SettingsSection>

  <!-- ── Notification ── -->
  <SettingsSection id="settings-notify" title="通知">
    <div class="field-row">
      <label for="show-donation-panel">投げ銭を別タブで表示</label>
      <input
        id="show-donation-panel"
        type="checkbox"
        bind:checked={config.ui.showDonationPanel}
        class="chk"
      />
    </div>
    <div class="field-row">
      <label for="show-first-comment-panel">初見コメントを別タブで表示</label>
      <input
        id="show-first-comment-panel"
        type="checkbox"
        bind:checked={config.ui.showFirstCommentPanel}
        class="chk"
      />
    </div>
    <div class="field-row">
      <label for="notify-sound">ハイライトを効果音で通知</label>
      <input
        id="notify-sound"
        type="checkbox"
        bind:checked={config.ui.notifySound}
        class="chk"
      />
    </div>
    <div class="field-row">
      <label for="notify-volume">音量</label>
      <input
        id="notify-volume"
        type="range"
        min="0"
        max="1"
        step="0.05"
        bind:value={config.ui.notifyVolume}
        class="vol-slider"
        disabled={!config.ui.notifySound}
      />
      <span class="hint-inline">{Math.round(config.ui.notifyVolume * 100)}%</span>
    </div>
    <SoundEffectsSettings
      bind:value={config.soundEffects}
    />
  </SettingsSection>

  <!-- ── App update ── -->
  <SettingsSection id="settings-app-update" title="アプリの更新">
    <div class="field-row">
      <span>現在のバージョン: {appUpdate.currentVersion ? `v${appUpdate.currentVersion}` : '取得中...'}</span>
    </div>
    <div class="field-row">
      <button class="export-btn" onclick={() => void appUpdate.checkManually()} disabled={appUpdate.busy}>
        {appUpdate.phase === 'checking' ? '確認中...' : '更新を確認'}
      </button>
      {#if appUpdate.phase === 'available' || (appUpdate.phase === 'installError' && appUpdate.canInstall)}
        <button class="export-btn" onclick={() => void appUpdate.install()}>
          {appUpdate.canInstall ? '更新して再起動' : 'ダウンロードページを開く'}
        </button>
      {/if}
    </div>
    {#if appUpdate.phase !== 'idle'}
      <p class="hint" role="status" aria-live="polite">
        {statusText(appUpdate.phase, appUpdate.latestVersion, appUpdate.error)}
        {#if appUpdate.phase === 'downloading'}{progressLabel(appUpdate.progress)}{/if}
      </p>
    {/if}
    <p class="hint">起動時に自動で確認します（失敗しても通知しません）。更新すると接続中の配信は一度切れます。</p>
    <div class="field-row">
      <button class="export-btn" onclick={() => void onOpenLicenseDoc('thirdParty')}>第三者ライセンス</button>
      <button class="export-btn" onclick={() => void onOpenLicenseDoc('appLicense')}>本体のライセンス (MIT)</button>
      {#if licenseMsg}<span class="hint-inline" role="status">{licenseMsg}</span>{/if}
    </div>
  </SettingsSection>

  <!-- ── Export ── -->
  <SettingsSection id="settings-export" title="エクスポート">
    <div class="field-row">
      <button class="export-btn" onclick={onExportCommentsCsv} disabled={exportingCsv || store.totalCount === 0}>
        {exportingCsv ? 'CSV出力中...' : 'コメントログをCSV出力'}
      </button>
      <span class="hint-inline">保持中 {store.totalCount} 件</span>
    </div>
    {#if csvExportMsg}<p class="hint">{csvExportMsg}</p>{/if}
    {#if csvExportPath}
      <div class="obs-row csv-path-row">
        <input type="text" value={csvExportPath} readonly class="obs-input" />
        <button class="copy-btn" class:copied={copiedCsvPath} onclick={onCopyCsvPath}>
          {copiedCsvPath ? 'コピー済' : 'コピー'}
        </button>
      </div>
    {/if}
  </SettingsSection>

  {/if}

  <!-- ── Save ── -->
  {#if config || (configSync.reloadRequired && focus !== 'all')}
  <div class="save-row">
    <button class="save-btn" onclick={onSave} disabled={!config || saving || (draft.mascotPreview && !draft.dirty) || draft.volumePending || !!saveBlockedReason || !!draft.busy || !!draft.invalid || !!draft.oauthError}>
      {saving ? '保存中...' : '設定を保存'}
    </button>
    {#if saveBlockedReason}
      <span class="save-warn" role="status">{saveBlockedReason}</span>
      {#if configSync.reloadRequired && focus !== 'all'}
        <button class="save-btn" onclick={reloadImportedConfig} disabled={manualReloadDisabled}>設定を再読み込み</button>
      {/if}
    {:else if draft.invalid || draft.oauthError}
      <span class="save-warn">{draft.invalid || draft.oauthError}</span>
    {:else if saveMsg}
      <span class={saveWarned ? 'save-warn' : 'save-ok'}>{saveMsg}</span>
    {/if}
  </div>
  {/if}
  </fieldset>
  {/if}
</div>

<style>
  .settings {
    --settings-select-scheme: dark;
    --settings-select-bg: var(--bg-secondary, #252525);
    --settings-select-text: var(--text, #e0e0e0);
    padding: 12px 16px;
    overflow-y: auto;
    height: 100%;
    box-sizing: border-box;
  }

  .settings[data-theme='light'] {
    --settings-select-scheme: light;
    --settings-select-bg: var(--bg-secondary, #fff);
    --settings-select-text: var(--text, #20242a);
    --settings-mascot-check-text: #4a5568;
    --settings-mascot-check-hover: rgba(0,0,0,0.05);
    --settings-mascot-check-ring: #1976d2;
  }

  .settings :global(select),
  .settings :global(option),
  .settings :global(optgroup) {
    color-scheme: var(--settings-select-scheme);
    background-color: var(--settings-select-bg);
    color: var(--settings-select-text);
  }

  .settings-fields { display: contents; }

  .settings.focus-goals > .settings-fields > :global(section:not(#settings-goals)),
  .settings.focus-danmaku > .settings-fields > :global(section:not(#settings-danmaku)),
  .settings.focus-goals > .settings-fields > .achievements-wrap,
  .settings.focus-danmaku > .settings-fields > .achievements-wrap {
    display: none;
  }

  .settings:not(.focus-goals):not(.focus-danmaku) > .settings-fields > :global(#settings-goals),
  .settings:not(.focus-goals):not(.focus-danmaku) > .settings-fields > :global(#settings-danmaku) {
    display: none;
  }

  h2 {
    font-size: 15px;
    font-weight: 700;
    margin: 0 0 12px;
    color: #e0e0e0;
  }

  h3 {
    font-size: 12px;
    font-weight: 600;
    color: #9e9e9e;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    margin: 14px 0 6px;
  }

  .settings-toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-bottom: 8px;
  }

  .settings-search {
    flex: 1 1 160px;
    min-width: 0;
    background: rgba(255,255,255,0.07);
    border: 1px solid rgba(255,255,255,0.12);
    border-radius: 4px;
    color: #e0e0e0;
    padding: 5px 8px;
    font-size: 13px;
  }

  .toolbar-btn {
    background: rgba(255,255,255,0.07);
    border: 1px solid rgba(255,255,255,0.12);
    border-radius: 4px;
    color: #e0e0e0;
    padding: 5px 10px;
    font-size: 12px;
    cursor: pointer;
  }
  .toolbar-btn:hover { background: rgba(255,255,255,0.12); }

  .achievements-wrap :global(#settings-achievements > h3) { display: none; }

  .platform-select, .id-input, .obs-input, .num-input {
    border: 1px solid rgba(255,255,255,0.12);
    border-radius: 4px;
    padding: 5px 8px;
    font-size: 13px;
  }

  .id-input, .obs-input, .num-input {
    background: rgba(255,255,255,0.07);
    color: #e0e0e0;
  }

	  .platform-select { flex-shrink: 0; }
	  .voice-select { flex: 1 1 160px; min-width: 0; }
	  .id-input { flex: 1; }
  .path-input { min-width: min(100%, 260px); }
  .obs-input { flex: 1; font-size: 12px; }
  .num-input { width: 90px; }
  .chk { width: 16px; height: 16px; accent-color: #1976d2; }
  .vol-slider { flex: 1; max-width: 160px; accent-color: #1976d2; }
  .vol-slider:disabled { opacity: 0.4; }

  .copy-btn, .save-btn, .export-btn {
    border: none;
    border-radius: 4px;
    cursor: pointer;
    font-size: 12px;
    padding: 5px 10px;
    font-weight: 600;
    transition: opacity 0.15s;
  }

  .kinds-label { font-size: 13px; color: #ccc; min-width: 90px; }
  .kind-check { display: inline-flex; align-items: center; gap: 4px; font-size: 12px; color: #ccc; min-width: 0; }
  .listener-table-wrap { max-height: 320px; overflow: auto; margin-top: 6px; }
  .listener-table { width: 100%; border-collapse: collapse; font-size: 12px; color: #ddd; }
  .listener-table th, .listener-table td { text-align: left; padding: 3px 6px; border-bottom: 1px solid rgba(255,255,255,0.08); }
  .listener-row { cursor: pointer; }
  .listener-row:hover { background: rgba(255,255,255,0.06); }
  .listener-avatar { width: 24px; height: 24px; border-radius: 50%; object-fit: cover; vertical-align: middle; }
  .copy-btn { background: #37474f; color: #fff; min-width: 60px; }
  .copy-btn.copied { background: #2e7d32; }
  .save-btn { background: #1976d2; color: #fff; padding: 7px 18px; }
  .export-btn { background: #1976d2; color: #fff; padding: 7px 14px; }
  .save-btn:disabled, .export-btn:disabled, .copy-btn:disabled { opacity: 0.5; cursor: not-allowed; }
  .tts-paused { background: #2e7d32; }

  .youtube-oauth-card {
    position: relative;
    margin-top: 10px;
    padding: 10px 12px 11px;
    overflow: hidden;
    border: 1px solid rgba(255,255,255,0.1);
    border-radius: 5px;
    background: rgba(255,255,255,0.025);
  }

  .youtube-oauth-card::before {
    content: '';
    position: absolute;
    inset: 0 auto 0 0;
    width: 3px;
    background: #ff3d3d;
  }

  .oauth-card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }

  .credential-subhead {
    color: #e6e6e6;
    font-size: 12px;
    font-weight: 700;
    letter-spacing: 0.04em;
  }

  .twitch-mod-card { margin-top: 12px; }
  .twitch-device-code { display: flex; flex-direction: column; gap: 6px; margin: 8px 0; }
  .twitch-device-code-label { font-size: 12px; color: #bdbdbd; }
  .twitch-device-code-row { display: flex; align-items: center; gap: 10px; }
  .twitch-device-code-value {
    font-size: 26px;
    font-weight: 700;
    letter-spacing: 0.18em;
    padding: 4px 12px;
    background: #1e1e1e;
    border-radius: 6px;
    user-select: all;
  }

  .twitch-credential-head {
    margin-top: 13px;
  }

  .oauth-status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: #9e9e9e;
    font-size: 11px;
    font-weight: 600;
    min-width: 0;
    max-width: 62%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .oauth-status-dot {
    flex-shrink: 0;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: #757575;
    box-shadow: 0 0 0 2px rgba(117,117,117,0.16);
  }

  .oauth-status--connected { color: #81c784; }
  .oauth-status--connected .oauth-status-dot {
    background: #66bb6a;
    box-shadow: 0 0 0 2px rgba(102,187,106,0.18);
  }
  .oauth-status--unknown { color: #757575; }

  .oauth-client-row label { min-width: 126px; }
  .oauth-actions { min-height: 30px; }
  .youtube-connect-btn { background: #c62828; }
  .oauth-disconnect-btn { background: #4b3434; }

  .oauth-result {
    color: #bdbdbd;
    font-size: 11px;
  }
  .oauth-result--ok { color: #81c784; }
  .oauth-result--error { color: #ef9a9a; }

  .oauth-setup {
    margin-top: 7px;
    color: #8d8d8d;
    font-size: 11px;
  }

  .oauth-setup summary {
    width: fit-content;
    cursor: pointer;
    color: #a8a8a8;
  }

  .oauth-setup ol {
    margin: 6px 0 0;
    padding-left: 20px;
    line-height: 1.7;
  }

  .ext-link {
    padding: 0;
    border: none;
    background: none;
    color: #7fc8ff;
    font: inherit;
    text-decoration: underline;
    cursor: pointer;
  }

  .ext-link:hover {
    color: #a8dcff;
  }

  .oauth-setup code {
    padding: 1px 4px;
    border-radius: 3px;
    background: rgba(255,255,255,0.08);
    font-size: 0.95em;
  }

  .tts-control-panel {
    margin-top: 8px;
  }

  .tts-control-row {
    align-items: flex-start;
  }

  .dict-editor {
    margin-top: 10px;
  }

  fieldset.dict-editor {
    min-width: 0;
    margin: 10px 0 0;
    padding: 0;
    border: 0;
  }

  .dict-header {
    display: flex;
    align-items: center;
    gap: 10px;
    justify-content: space-between;
    color: #ccc;
    font-size: 13px;
    font-weight: 600;
  }

  .dict-row {
    display: grid;
    grid-template-columns: auto minmax(120px, 1fr) auto minmax(120px, 1fr) auto;
    gap: 6px;
    align-items: center;
    margin-top: 6px;
  }

  .effect-row {
    display: grid;
    grid-template-columns: auto minmax(120px, 1fr) auto minmax(70px, 120px) auto 90px auto;
    gap: 6px;
    align-items: center;
    margin-top: 6px;
  }

  .effect-row-sub {
    grid-template-columns: auto auto auto minmax(90px, 1fr) auto minmax(90px, 1fr) auto 90px auto 90px auto;
  }

  .dict-label {
    color: #9e9e9e;
    font-size: 11px;
    font-family: monospace;
  }

  .dict-input {
    min-width: 0;
  }

  .dict-input[aria-invalid="true"] {
    border-color: #ef9a9a;
  }

  .effect-emoji-input {
    min-width: 0;
  }

  .welcome-emoji-input {
    flex: 0 1 120px;
    min-width: 70px;
  }

  .dict-delete {
    background: #4e342e;
  }

  .obs-label {
    margin-top: 8px;
    color: #bdbdbd;
    font-size: 12px;
    font-weight: 600;
  }

  .obs-row {
    display: flex;
    gap: 6px;
    align-items: center;
  }

  .csv-path-row {
    margin-top: 6px;
  }

  .mod-area {
    width: 100%;
    background: rgba(255,255,255,0.05);
    border: 1px solid rgba(255,255,255,0.12);
    border-radius: 4px;
    color: #e0e0e0;
    font-size: 12px;
    padding: 6px 8px;
    resize: vertical;
    box-sizing: border-box;
    font-family: monospace;
  }

  .mod-list {
    margin-top: 10px;
  }

  .mod-list-header {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 10px;
    color: #ccc;
    font-size: 13px;
    font-weight: 600;
  }

  .mod-empty {
    color: #757575;
    font-size: 12px;
    margin: 6px 0 0;
  }

  .mod-entry-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto;
    gap: 6px;
    align-items: center;
    margin-top: 6px;
  }

  .mod-entry-text {
    min-width: 0;
    overflow-wrap: anywhere;
    color: #e0e0e0;
    font-family: monospace;
    font-size: 12px;
  }

  .mod-regex-warning {
    color: #ffca28;
    font-size: 13px;
    line-height: 1;
  }

  .mod-delete {
    background: #4e342e;
  }

  .mod-add-row {
    display: flex;
    gap: 6px;
    align-items: center;
    margin-top: 6px;
  }

  .mod-add-input {
    min-width: 0;
  }

  .mod-bulk-editor {
    margin-top: 12px;
  }

  .mod-bulk-editor summary {
    color: #bdbdbd;
    cursor: pointer;
    font-size: 12px;
    font-weight: 600;
  }

	  .field-row {
	    display: flex;
	    align-items: center;
	    gap: 10px;
	    margin-top: 6px;
	    flex-wrap: wrap;
	  }

  .field-row label {
    font-size: 13px;
    color: #ccc;
    min-width: 90px;
  }

  .field-row label.compact-label {
    min-width: auto;
  }

  /* Native Windows file inputs otherwise widen the dictionary grid at 320px. */
  .settings :global(#settings-tts .portability fieldset) { grid-template-columns: minmax(0, 1fr); }
  .settings :global(#settings-tts .portability input) { min-width: 0; max-width: 100%; box-sizing: border-box; }

  .engine, .tts-mascot-voices {
    min-width: 0;
    margin: 6px 0;
    padding: 8px 10px;
    border: 1px solid color-mix(in srgb, currentColor 25%, transparent);
    border-radius: 6px;
  }
  .engine legend, .tts-mascot-voices legend { font-weight: 600; padding-inline: 8px; }
  .tts-compact {
    --tts-summary-accent: #7fc8ff;
    font-size: 12px;
    line-height: 1.35;
    overflow-wrap: anywhere;
    color: var(--settings-select-text);
  }
  .tts-compact .field-row { gap: 8px; min-width: 0; }
  .tts-compact label { min-width: 0; color: inherit; font-size: 12px; }
  .settings[data-theme] .tts-compact :is(.hint, .hint-inline),
  .settings .tts-compact :is(.tts-probe-feedback, .tts-mascot-probe-status) {
    font-size: 11px;
    color: var(--settings-mascot-check-text, #ccc);
  }
  .tts-compact :is(button,select,input:not([type=checkbox]):not([type=range]),summary) {
    min-height: 28px;
    min-width: 28px;
    max-width: 100%;
    box-sizing: border-box;
    font-size: 12px;
  }
  .tts-compact :is(button,select,input:not([type=checkbox]):not([type=range])) { padding: 3px 7px; }
  .tts-compact button { padding: 3px 8px; }
  .settings .tts-compact :is(select,input:not([type=checkbox]):not([type=range]),.copy-btn,.export-btn) {
    border: 1px solid color-mix(in srgb, var(--settings-select-text) 60%, transparent);
  }
  .settings .tts-compact :global(button:is(:disabled,[aria-disabled=true])) {
    opacity: 1;
    background: transparent;
    color: var(--settings-mascot-check-text, #ccc);
    border-style: dashed;
    cursor: default;
  }
  .settings .tts-compact :global([aria-invalid=true][id]) { border-color: var(--tts-error, #ef9a9a); }
  .settings[data-theme='light'] .tts-compact { --tts-error: #a62222; }
  .settings[data-theme='light'] :is(.tts-compact, .settings-fields) { --tts-summary-accent: #1565c0; }
  .tts-compact :focus-visible {
    outline: 2px solid var(--settings-select-text);
    outline-offset: 2px;
    scroll-margin-block: 8px;
  }
  .engine label:has(+ .chk), .engine-tabs button, .engine summary { cursor: pointer; }
  .tts-compact .engine label:has(+ .chk) { display: flex; align-items: center; min-height: 28px; min-width: 28px; }
  .engine summary {
    line-height: 28px; font-weight: 600;
    color: var(--tts-summary-accent, #7fc8ff);
    background: color-mix(in srgb, var(--tts-summary-accent, #7fc8ff) 12%, transparent);
    border: 1px solid color-mix(in srgb, var(--tts-summary-accent, #7fc8ff) 40%, transparent);
    border-radius: 4px;
    padding: 2px 8px;
    margin-block: 4px;
  }
  .engine summary:hover, .engine details[open] > summary {
    background: color-mix(in srgb, var(--tts-summary-accent, #7fc8ff) 20%, transparent);
  }
  .engine h4 { margin: 12px 0 4px; color: inherit; }
  .engine-tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 8px;
    margin-block: 8px 6px;
    padding: 3px 8px;
    border-bottom: 1px solid color-mix(in srgb, currentColor 22%, transparent);
  }
  .engine-tabs button {
    font: inherit;
    padding: 3px 8px;
    color: inherit;
    background: transparent;
    border: 0;
    border-bottom: 3px solid transparent;
  }
  .engine-tabs button[aria-selected=true] { font-weight: 700; border-color: currentColor; }
  .engine-tabs span { margin-inline-start: 6px; font-size: 13px; }
  .engine-tabs button:hover, .tts-mascot-check:hover { background: color-mix(in srgb,currentColor 8%,transparent); }
  .tts-error { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .field-row.tts-setup { display: grid; grid-template-columns: minmax(0, 1fr); }
  .tts-backend-controls { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 8px; }
  .tts-setup select { width: 100%; text-overflow: ellipsis; }
  .tts-setup .tts-probe-feedback { margin: 0; }
  .tts-mascot-voices { margin: 0; }
  [data-tts-character] + [data-tts-character] { border-top: 1px solid color-mix(in srgb, currentColor 22%, transparent); }
  .tts-row-summary {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 47px 7.75em auto;
    align-items: center;
    gap: 5px;
    padding: 3px;
  }
  .character-name { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; font-weight: 600; }
  .tts-mascot-check, .tts-static-state { display: flex; align-items: center; gap: 4px; min-height: 28px; }
  .tts-static-state { padding-inline-start: 19px; }
  .tts-mascot-check { cursor: pointer; }
  .tts-mascot-check .chk { margin: 0; flex-shrink: 0; }
  .tts-mascot-check:has(.chk:is(:disabled,[aria-disabled="true"])) { cursor: default; opacity: 0.55; }
  .tts-row-summary button[aria-expanded="true"] {
    color: var(--settings-select-text);
    background: color-mix(in srgb, var(--tts-summary-accent) 12%, var(--settings-select-bg));
  }
  .tts-row-summary button[aria-expanded="true"]:hover {
    background: color-mix(in srgb, var(--tts-summary-accent) 18%, var(--settings-select-bg));
  }
  .tts-row-summary button[aria-expanded="true"]:active {
    background: color-mix(in srgb, var(--tts-summary-accent) 24%, var(--settings-select-bg));
  }
  .tts-row-detail {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 6px;
    padding: 4px 3px 8px;
    min-width: 0;
    align-items: end;
  }
  .tts-row-detail label { display: grid; gap: 4px; grid-template-columns: minmax(0, 1fr); }
  .tts-row-detail select { width: 100%; min-width: 0; text-overflow: ellipsis; }
  .tts-row-detail .hint { margin: 0; }
  .tts-row-probe { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  @media (min-width: 620px) {
    .tts-row-detail { grid-template-columns: repeat(2, minmax(0, 1fr)); align-items: start; }
    .tts-row-probe { grid-column: 2; }
  }
  @media (max-width: 460px) {
    .tts-backend-controls, .engine .field-row {
      display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px;
    }
    .engine .field-row :is(input:not([type=checkbox]), select) { width: 100%; }
  }

  .bouyomi-path-row {
    align-items: flex-start;
    flex-wrap: wrap;
  }

  .bouyomi-path-row label {
    min-width: 210px;
  }

  .hint { font-size: 11px; color: #757575; margin: 4px 0 0; }
  .hint-inline { font-size: 11px; color: #757575; font-weight: 400; text-transform: none; letter-spacing: 0; }
  .goal-visibility {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 72px;
    color: #bdbdbd;
    font-size: 12px;
    font-weight: 600;
    cursor: pointer;
    user-select: none;
  }
  .goal-visibility:focus-within {
    color: #ffffff;
  }
  .skin-directory {
    display: block;
    max-width: 100%;
    margin: 6px 0 10px;
    padding: 6px 8px;
    overflow-wrap: anywhere;
    border: 1px solid #383838;
    border-radius: 4px;
    color: #bdbdbd;
    background: #191919;
    font-size: 11px;
    user-select: text;
  }
  .settings .tts-compact .tts-test-result--ok { color: #81c784; }
  .settings .tts-compact .tts-test-result--error { color: var(--tts-error, #ef9a9a); }
  .settings[data-theme='light'] .tts-compact .tts-test-result--ok { color: #17642b; }

  .save-row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding-top: 12px;
  }

  /* 長い警告文でボタンが縮んで「設定を/保存」に割れないようにする */
  .save-row .save-btn { flex-shrink: 0; white-space: nowrap; }
  .save-ok { color: #66bb6a; font-size: 12px; }
  .save-warn { color: #ffb74d; font-size: 12px; min-width: 0; overflow-wrap: anywhere; }

  @media (max-width: 720px) {
    .dict-row {
      grid-template-columns: auto minmax(0, 1fr);
    }

    .effect-row,
    .effect-row-sub {
      grid-template-columns: auto minmax(0, 1fr);
    }

    .dict-delete {
      grid-column: 2;
      justify-self: flex-start;
    }
  }
</style>
