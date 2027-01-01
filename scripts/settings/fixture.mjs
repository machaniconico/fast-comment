import { listen } from '@tauri-apps/api/event';
import Shell from './SettingsHarness.svelte';
import { getConfigSnapshot } from '../../src/lib/ipc';
import { applyPatch } from '../../src/lib/settingsForm.ts';
import { mount } from 'svelte';
import DanmakuOverlay from '../../src/lib/components/DanmakuOverlay.svelte';
import App from '../../src/App.svelte';
import Settings from '../../src/lib/components/Settings.svelte';
import ConfigPortability from '../../src/lib/components/ConfigPortability.svelte';
import { configSync } from '../../src/lib/configSync.svelte';
import { theme } from '../../src/lib/theme.svelte';
import { store } from '../../src/lib/stores.svelte';
import { draft } from '../../src/lib/settingsDraft.svelte';

const characters = ['zundamon', 'metan', 'tsumugi', 'yukari', 'no7', 'zunko', 'mochiko', 'hau'];
const initial = applyPatch({
  channels: [],
  mascot: {
    characters: Object.fromEntries(characters.map(id => [id, { enabled: false, showOnStartup: false, alwaysOnTop: true, flipX: false }])),
    repeatMode: 'random', reactionMode: 'allVisible', expressionsEnabled: true,
  },
  live2d: { modelIds: { zundamon: null, metan: null, tsumugi: null, yukari: null, no7: null, zunko: null, mochiko: null, hau: null } },
  obs: { port: 11180, template: 'default', ttlMs: 12000 },
  goals: { enabled: true, showInApp: false },
  timer: {},
  effects: {},
  welcome: {},
  participation: {},
  tts: { backend: 'none', options: {} },
  moderation: { ngWords: [], ngUsers: [], highlights: [] },
  ui: { maxBuffer: 2000, notifySound: false, notifyVolume: 0.5 },
  soundEffects: {
    enabled: false, volume: 0.6, minIntervalMs: 300,
    superChat: { enabled: true, sound: 'builtin:coin', minJpy: 0 },
    bits: { enabled: true, sound: 'builtin:pop', minJpy: 0 },
    gift: { enabled: true, sound: 'builtin:bell', minJpy: 0 },
    membership: { enabled: true, sound: 'builtin:chime', minJpy: 0 },
    firstComment: { enabled: false, sound: 'builtin:pop', minJpy: 0 },
  },
  credentials: { twitcastingClientId: 'saved-tc', xPostClientId: 'saved-x' },
  twitcasting: { callbackPort: 39822 },
  xPost: {
    callbackPort: 47821, enabled: false, mode: 'intent', intentOpen: 'button',
    combine: false, template: '{title} {url}', cooldownSec: 60, maxPostsPerDay: 5,
  },
}, window.initialConfig ?? {});

const keys = { twitcasting: 'twitcastingClientId', xPost: 'xPostClientId' };

// Tauri の Channel へ 1 件送る(各 Channel の最初のメッセージは index 0)。
function sendChannel(channel, message) {
  if (!channel) return;
  const deliver = () => mock.callbacks.get(Number(String(channel.toJSON()).split(':').at(-1)))?.({ index: 0, message });
  // 通知の配送だけを遅らせられる(保存とコマンドの応答は先に進む)。
  if (mock.holdConfigSaved) mock.heldConfigSaved.push(deliver);
  else deliver();
}
const mock = window.mock = {
  initial,
  sdk: 'missing',
  models: [],
  saved: structuredClone(initial),
  runtime: structuredClone(initial),
  sync: {epoch: 1, lastSeq: 0, kind: '', changed: {}, warnings: []},
  volumeWrites: [],
  previews: [], stalePreviews: [], barriers: [], heldPreviews: [], holdPreviews: false, patch: {},
  events: {}, fire(name, payload) { mock.callbacks.get(mock.events[name])?.({payload}); },
  // Rust の config_revision と同じく、保存に成功するたびに 1 進む。
  revision: 0,
  rejected: 0,
  writes: [],
  baseRevisions: [],
  reads: 0,
  status: {
    twitcasting: { clientId: 'saved-tc', configured: true, state: 'loggedOut' },
    xPost: { clientId: 'saved-x', configured: true, connected: false },
  },
  mascot: {
    windows: characters.map(character => ({ character, enabled: false, visible: false,
      alwaysOnTop: initial.mascot.characters[character].alwaysOnTop,
      flipX: initial.mascot.characters[character].flipX, expressionsEnabled: true, expressionEpoch: 0,
      modelId: null, generation: 0, stateRevision: 0 })),
    voicevoxSpeakerIds: { zundamon: 3, metan: 2, tsumugi: 8, no7: 29, zunko: 107, mochiko: 20, hau: 10 },
  },
  mascotToggles: new Map(),
  toggleMascotHeader(character, field) {
    const row = mock.mascot.windows.find(row => row.character === character);
    const value = !row[field];
    const memory = mock.mascotToggles.get(character + '.' + field);
    if (memory) memory.restore = value;
    publishMascot(row, { [field]: value });
  },
  voicevoxProbe: null,
  voicevoxRequests: [],
  openedUrl: null,
  readsToFail: 0,
  updateError: null,
  heldReads: [],
  holdReads: false,
  heldGoalsWrites: [],
  holdGoalsWrites: false,
  heldModerationWrites: [],
  holdModerationWrites: false,
  failModerationAppend: false,
  heldAppendNotices: [],
  holdAppendNotices: false,
  youtubeConnect: 'ok',
  heldUpdates: [],
  holdUpdates: false,
  heldConfigSaved: [],
  holdConfigSaved: false,
  login: {},
  cancels: [],
  callbacks: new Map(),
  listenerDonation: { totals: [], jpyEstimateMilli: null, unconvertible: [] },
  donationReads: 0,
  startupLaunch: { items: [], needsApproval: location.search === '?startup-launch-app', readError: null, failures: 0 },
  startupLaunchWrites: [],
  startupLaunchSaveError: null,
  configSync,
  flushPreview: () => draft.flush(),
  receiveSnapshot: snapshot => draft.receive(snapshot),
  appearance: () => theme.getSnapshot(),
  pushComment: comment => store.pushBatch([comment]),
  pushComments: comments => store.pushBatch(comments),
};

function publishMascot(row, changes) {
  Object.assign(row, changes);
  row.stateRevision++;
  mock.callbacks.get(mock.mascotListener)?.({ event: 'mascot-state', payload: structuredClone(row) });
}

function syncMascots(mode, previous = mock.saved, mascotToggleVersions = {}) {
  for (const row of mock.mascot.windows) {
    const saved = mock.saved.mascot.characters[row.character];
    const { enabled } = saved;
    const modelId = mock.saved.live2d.modelIds[row.character];
    const toggles = {};
    for (const field of ['alwaysOnTop', 'flipX']) {
      const key = row.character + '.' + field;
      const memory = mock.mascotToggles.get(key);
      toggles[field] = row[field];
      if (mode === 'preview') {
        const touched = Object.hasOwn(mock.patch.mascot?.characters?.[row.character] ?? {}, field);
        if (!touched) {
          if (memory) {
            mock.mascotToggles.delete(key);
            toggles[field] = memory.restore;
          }
          continue;
        }
        const value = mock.runtime.mascot.characters[row.character][field];
        const version = mascotToggleVersions['mascot.characters.' + key] ?? 0;
        if (value === memory?.preview && version === memory.version) continue;
        mock.mascotToggles.set(key, { preview: value, version, restore: memory?.restore ?? row[field] });
        toggles[field] = value;
      } else if (mode === 'clear' || mode === 'commit') {
        mock.mascotToggles.delete(key);
        if (saved[field] !== previous.mascot.characters[row.character][field]) {
          toggles[field] = saved[field];
        } else if (memory) {
          toggles[field] = memory.restore;
        }
      }
    }
    const redraw = row.enabled !== enabled || row.modelId !== modelId;
    if (!redraw && row.flipX === toggles.flipX && row.alwaysOnTop === toggles.alwaysOnTop) continue;
    if (redraw) row.generation++;
    publishMascot(row, { enabled, ...toggles, modelId, visible: enabled && row.visible });
  }
}

function selectModels(next) {
  const changed = characters.some(id => next[id] !== mock.saved.live2d.modelIds[id]);
  mock.saved.live2d.modelIds = next;
  if (changed) syncMascots();
  return { revision: changed ? ++mock.revision : null, modelIds: structuredClone(next) };
}

window.confirm = () => true;

if (window.__TAURI_INTERNALS__) {
  // 外部から注入された IPC で実コンポーネントを動かす。省略された旧設定だけを補う。
  const { invoke } = window.__TAURI_INTERNALS__;
  const complete = cfg => {
    const full = applyPatch(initial, cfg);
    full.channels = full.channels.map(ch => ({ ...ch, identifier: ch.identifier ?? ch.key?.split(':')[1] }));
    return full;
  };
  window.__TAURI_INTERNALS__.invoke = async (command,args) => {
    const result = await invoke(command,args);
    if (result?.channels) result.channels = complete({channels:result.channels}).channels;
    if (result?.config) result.config = complete(result.config);
    if (result?.previewSync) result.previewSync.lastSeq ??= result.previewSync.seq;
    if (result === undefined && ['listener_achievements','list_webhooks'].includes(command)) return [];
    if (result && ['get_listener','set_listener_voice'].includes(command)) result.nameHistory ??= [];
    return result;
  };

  await listen('config-updated', ({payload}) => draft.receive({...payload,config:complete(payload.config)}));


  draft.receive(await getConfigSnapshot());
  await store.init();
  mount(Shell, {target:document.body});
} else if (location.search === '?browser') {
  mount(ConfigPortability, { target: document.body });
} else if (location.search === '?browser-app') {
  // Tauri なしでアプリ全体を開く(get_config は null になる)。
  mount(App, { target: document.body });
} else {
  let nextCallback = 0;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener(event, id) {
      if (mock.events[event] === id) delete mock.events[event];
      mock.callbacks.delete(id);
    },
  };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
    transformCallback(callback) {
      const id = ++nextCallback;
      mock.callbacks.set(id, callback);
      return id;
    },
    unregisterCallback(id) { mock.callbacks.delete(id); },
    async invoke(command, args) {
      switch (command) {
        case 'plugin:event|unlisten': return;
        case 'plugin:event|listen':
          mock.events[args.event] = args.handler;
          if (args.event === 'mascot-state') mock.mascotListener = args.handler;
          return args.handler;
        case 'plugin:window|get_all_windows': return ['main'];
        case 'live2d_status': return structuredClone({
          sdk: mock.sdk, models: mock.models, modelIds: mock.saved.live2d.modelIds,
          knownModels: [{ source: 'ai-teacher', path: 'C:/models/zundamon.model3.json' }],
        });
        case 'live2d_install_sdk':
          if (args.consent !== true) throw Error('consent');
          mock.sdk = 'installed';
          return;
        case 'live2d_import_model': {
          if (args.path !== 'C:/models/zundamon.model3.json') throw Error('path');
          const modelId = '550e8400-e29b-41d4-a716-446655440000';
          mock.models.push({ name: 'zundamon', id: modelId });
          return selectModels({ ...mock.saved.live2d.modelIds, [args.character]: modelId });
        }
        case 'live2d_select_model':
          return selectModels({ ...mock.saved.live2d.modelIds, [args.character]: args.modelId });
        case 'live2d_delete_model':
          mock.models = mock.models.filter(m => m.id !== args.modelId);
          return selectModels(Object.fromEntries(Object.entries(mock.saved.live2d.modelIds)
            .map(([id, value]) => [id, value === args.modelId ? null : value])));
        case 'mascot_snapshot': return structuredClone(mock.mascot);
        case 'get_local_api_status':
          return { enabled: false, writesBlocked: false, hasToken: false, tokenError: null, notice: null, baseUrl: 'http://127.0.0.1:0' };
        case 'list_webhooks': return [];
        case 'mascot_set_enabled': {
          if (mock.mascotError) throw Error(mock.mascotError);
          const slot = mock.saved.mascot.characters[args.character];
          const changed = slot.enabled !== args.enabled;
          if (changed) {
            slot.enabled = args.enabled;
            mock.revision++;
            syncMascots();
          }
          const row = mock.mascot.windows.find(row => row.character === args.character);
          return { revision: changed ? mock.revision : null, snapshot: structuredClone(row) };
        }
        case 'mascot_set_visible': {
          const row = mock.mascot.windows.find(row => row.character === args.character);
          if (args.visible && !row.enabled) throw Error('disabled');
          row.visible = args.visible;
          row.generation++;
          row.stateRevision++;
          return structuredClone(row);
        }
        case 'open_url':
          mock.openedUrl = args.url;
          return null;
        case 'probe_tts_engine':
          mock.voicevoxRequests.push(args);
          if (!mock.voicevoxProbe) throw new Error('VOICEVOX is not running');
          return mock.voicevoxProbe;
        case 'get_startup_launch_settings': return structuredClone(mock.startupLaunch);
        case 'save_startup_launch_settings':
          mock.startupLaunchWrites.push(structuredClone(args));
          if (mock.startupLaunchSaveError) throw mock.startupLaunchSaveError;
          mock.startupLaunch = { ...mock.startupLaunch, items: structuredClone(args.items), needsApproval: false };
          return null;
        case 'listener_donation':
          mock.donationReads++;
          return structuredClone(mock.listenerDonation);
        case 'get_config': {
          mock.reads++;
          if (mock.readsToFail > 0) {
            mock.readsToFail--;
            throw new Error('config read failed');
          }
          const snapshot = { config: structuredClone(mock.saved), revision: mock.revision, previewSync: structuredClone(mock.sync) };
          return mock.holdReads
            ? new Promise(resolve => mock.heldReads.push(() => resolve(snapshot)))
            : snapshot;
        }
        case 'get_danmaku_preview':
          if (location.search === '?overlay-app') return new Promise(resolve=>{mock.overlayReply=resolve;});
          return {epoch:mock.sync.epoch,seq:mock.sync.lastSeq,settings:mock.patch.danmaku ?? null};
        case 'set_tts_master_volume': {
          const { epoch, seq, volume } = args;
          mock.volumeWrites.push(volume);
          if (epoch !== mock.sync.epoch || seq <= mock.sync.lastSeq) throw 'stalePreview';
          if (mock.failVolume && mock.loseVolumeReply) return new Promise(() => {});
          if (mock.failVolume) throw 'saveFailed';
          mock.saved.tts.options.masterVolume = volume;
          if (mock.patch.tts?.options) delete mock.patch.tts.options.masterVolume;
          mock.runtime = applyPatch(mock.saved, mock.patch);
          const revision = ++mock.revision;
          mock.sync.lastSeq = seq;
          mock.sync.kind = 'masterVolume';
          mock.sync.changed['tts.options.masterVolume'] = revision;
          mock.fire('config-revision-changed', { revision, epoch, scope: 'masterVolume' });
          if (mock.holdVolume) await new Promise(resolve => { mock.releaseVolume = resolve; });
          if (mock.loseVolumeReply) throw 'replyLost';
          return { revision, masterVolume: volume };
        }
        case 'preview_config':
        case 'clear_config_preview': {
          const {epoch,seq,patch = {}} = args;
          const stale = command === 'preview_config' && args.baseRevision !== mock.revision
            ? 'staleConfig'
            : epoch !== mock.sync.epoch || seq <= mock.sync.lastSeq ? 'stalePreview' : null;
          if (stale) {
            mock.stalePreviews.push({ reason: stale, baseRevision: args.baseRevision });
            throw stale;
          }
          if (mock.loseNextPreviewReply === command) {
            mock.loseNextPreviewReply = null;
            mock.lostPreviewArgs = structuredClone(args);
            return new Promise(() => {});
          }
          if (mock.invalidTts && patch.tts?.options?.readName === false) throw { code: 'invalidTts' };
          if (mock.previewError && patch.moderation) throw mock.previewError;
          mock.previews.push(structuredClone(args));
          mock.sync.lastSeq = seq;
          mock.sync.kind = args.patch ? 'preview' : 'clear';
          mock.patch = patch;
          mock.runtime = applyPatch(mock.saved,patch);
          syncMascots(mock.sync.kind, mock.saved, args.mascotToggleVersions);
          const reply = {epoch,seq,revision:mock.revision,appliedPatch:patch,warnings:[]};
          if (args.patch && mock.holdPreviews) await new Promise(resolve=>mock.heldPreviews.push(resolve));
          return reply;
        }
        case 'export_config': return structuredClone(mock.saved);
        case 'import_config':
        case 'update_config': {
          if (mock.updateError !== null) {
            if (command === 'update_config' && args.previewBarrier && mock.loseFailedUpdateReply)
              return new Promise(() => {});
            throw mock.updateError;
          }
          // Rust と同じく、基準 revision の照合を他の検証より先に行う。
          if (args.baseRevision != null && args.baseRevision !== mock.revision) {
            mock.rejected++;
            throw '設定が別の操作で変更されました。読み直してから保存してください';
          }
          const next = JSON.parse(JSON.stringify(args.newConfig));
          if (next.xPost?.mode === 'api' && !mock.status.xPost.connected) {
            throw 'API モードは X に接続してから選んでください';
          }
          if (next.log?.retentionDays > 3650) next.log.retentionDays = 3650;
          const protectedOAuth = [];
          for (const [service, id] of Object.entries(keys)) {
            if (typeof next[service].callbackPort !== 'number') {
              throw `設定の形式が不正です (項目 ${service}.callbackPort)`;
            }
            next[service].callbackPort = next[service].callbackPort < 1024
              ? initial[service].callbackPort : next[service].callbackPort;
            if (!mock.login[service]) continue;
            if (next[service].callbackPort !== mock.saved[service].callbackPort
                || next.credentials?.[id] !== mock.saved.credentials?.[id]) {
              next[service].callbackPort = mock.saved[service].callbackPort;
              (next.credentials ??= {})[id] = mock.saved.credentials[id];
              protectedOAuth.push(service);
            }
          }
          if (command === 'import_config') {
            mock.sync.epoch++;
            mock.sync.lastSeq = 0;
            mock.patch = {};
          }
          if (args.previewBarrier) {
            const {epoch,seq} = args.previewBarrier;
            if (epoch !== mock.sync.epoch || seq <= mock.sync.lastSeq) throw 'stalePreview';
            mock.barriers.push(args.previewBarrier);
            mock.sync.lastSeq = seq;
            mock.sync.kind = 'save';
            mock.patch = mock.patch.danmaku ? {danmaku:mock.patch.danmaku} : {};
          }
          if (mock.bindConflict) next.obs.port = mock.saved.obs.port;
          mock.runtime = applyPatch(next,mock.patch);
          mock.writes.push(next);
          mock.baseRevisions.push(args.baseRevision ?? null);
          const previous = mock.saved;
          mock.saved = next;
          syncMascots('commit', previous);
          const outcome = { warnings: mock.bindConflict ? ['OBS は現在のポートを維持します'] : [], protectedOAuth, revision: ++mock.revision, config: structuredClone(next) };
          if (mock.holdUpdates) await new Promise(resolve => mock.heldUpdates.push(resolve));
          return outcome;
        }
        case 'set_goals_show_in_app':
          if (mock.holdGoalsWrites) {
            await new Promise(resolve => mock.heldGoalsWrites.push(resolve));
          }
          mock.saved.goals.showInApp = args.showInApp;
          return { revision: ++mock.revision, showInApp: args.showInApp };
        case 'import_tts_dictionary':
          return mock.importTtsDictionary(args);
        case 'append_moderation_value':
        case 'set_moderation': {
          if (mock.holdModerationWrites) {
            await new Promise(resolve => mock.heldModerationWrites.push(resolve));
          }
          if (command === 'set_moderation') {
            mock.saved.moderation = structuredClone(args.moderation);
            return { revision: ++mock.revision, moderation: structuredClone(mock.saved.moderation) };
          }
          if (mock.failModerationAppend) throw new Error(args.value);
          const value = args.value.trim();
          const entries = mock.saved.moderation[args.kind];
          let revision = null;
          if (value && !entries.includes(value)) {
            entries.push(value);
            revision = ++mock.revision;
          }
          // 保存は済み、完了の通知(応答)だけを止められる。
          if (mock.holdAppendNotices) await new Promise(resolve => mock.heldAppendNotices.push(resolve));
          return { value: value || null, revision, moderation: structuredClone(mock.saved.moderation) };
        }
        case 'cancel_twitcasting_login':
        case 'cancel_x_post_login':
          mock.cancels.push({ command, attempt: args.attempt });
          return null;
        case 'connect_youtube_oauth': {
          if (mock.saved.credentials.youtubeOauthClientId !== args.clientId) {
            mock.saved.credentials.youtubeOauthClientId = args.clientId;
            sendChannel(args.onConfigSaved, { revision: ++mock.revision, youtubeOauthClientId: args.clientId });
          }
          if (mock.youtubeConnect === 'fail') throw 'Google の認可に失敗しました';
          if (mock.youtubeConnect === 'cancel') throw 'ログインを取り消しました';
          return { configured: true, connected: true, channelTitle: 'test-channel' };
        }
        case 'disconnect_x_post': {
          if (mock.saved.xPost.mode === 'api') {
            mock.saved.xPost.mode = 'intent';
            sendChannel(args?.onConfigSaved, { revision: ++mock.revision, xPost: { mode: 'intent' } });
          }
          mock.status.xPost = { ...mock.status.xPost, connected: false, username: null };
          return mock.status.xPost;
        }
        case 'add_channel':
          mock.saved.channels.push(args.channel);
          return { revision: ++mock.revision, channels: structuredClone(mock.saved.channels) };
        case 'get_twitcasting_status': return mock.status.twitcasting;
        case 'get_x_post_status': return mock.status.xPost;
        case 'connect_twitcasting':
        case 'connect_x_post': {
          const service = command === 'connect_twitcasting' ? 'twitcasting' : 'xPost';
          return new Promise((resolve, reject) => {
            mock.login[service] = {
              attempt: args.attempt,
              accept() {
                mock.saved[service].callbackPort = args.callbackPort;
                mock.saved.credentials[keys[service]] = args.clientId;
                // Rust の状態は保存済みの ClientID で答える。
                mock.status[service] = { ...mock.status[service], clientId: args.clientId };
                sendChannel(args.onConfigSaved, {
                  revision: ++mock.revision, clientId: args.clientId, callbackPort: args.callbackPort,
                });
              },
              finish(result) {
                delete mock.login[service];
                if (result instanceof Error) reject(result.message);
                else {
                  if (result) mock.status[service] = result;
                  resolve(result);
                }
              },
            };
          });
        }
        default: return null;
      }
    },
  };
  mount(location.search === '?overlay-app' ? DanmakuOverlay : ['?app', '?startup-launch-app'].includes(location.search) ? App : Settings, { target: document.body });
}
