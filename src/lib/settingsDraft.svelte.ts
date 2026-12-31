import {
  clearConfigPreview,
  configChangedError,
  getConfigSnapshot,
  previewConfig,
  setConfig,
  setTtsMasterVolume,
  type AppConfig,
  type ConfigSnapshot,
  type PreviewToken,
  type UpdateConfigOutcome,
  type TtsDictEntry,
} from './ipc';
import { configSync } from './configSync.svelte';
import {
  applyPatch,
  diffSettings,
  hydrateForm,
  masterVolumePatch,
  type SettingsForm,
  projectPreview,
  same,
  selectLeaves,
  validObsPort,
  type Patch,
} from './settingsForm';
import {
  clampDanmakuSettings,
  loadDanmakuSettings,
  saveDanmakuSettings,
  type DanmakuSettings,
} from './danmaku';
import { store } from './stores.svelte';
import { ui } from './ui.svelte';

const volumePath = 'tts.options.masterVolume';
const withoutVolume = (patch: Patch) => selectLeaves(patch, (path) => path !== volumePath);
const empty = (patch: Patch) => !Object.keys(patch).length;
const mascotWindowToggle = /^mascot\.characters\.[^.]+\.(alwaysOnTop|flipX)$/;
const initialDanmaku = loadDanmakuSettings();
type Work = {
  token: PreviewToken;
  revision: number;
  retryStale: boolean;
} & PreviewRequest;
type PreviewRequest = {
  patch: Patch;
  mascotToggleVersions: Record<string, number>;
};
const emptyPreview: PreviewRequest = { patch: {}, mascotToggleVersions: {} };

async function readLatest() {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      getConfigSnapshot(),
      new Promise<null>((resolve) => {
        timer = setTimeout(() => resolve(null), 10000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

const maxReceiptPolls = 3;
class ReceiptTimeout extends Error {}

// A timed-out response does not tell us whether Rust committed. Keep the
// original promise alive and consult the receipt without repeating the write.
async function withReceipt<T>(
  operation: Promise<T>,
  token: PreviewToken,
  kind: string,
  recover: (snapshot: ConfigSnapshot) => T,
  pending: () => void,
): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let done = false;
  const receipt = new Promise<T>((resolve, reject) => {
    let attempts = 0;
    async function poll() {
      if (done) return;
      pending();
      try {
        const snapshot = await readLatest();
        if (done) return;
        const sync = snapshot?.previewSync;
        if (snapshot && sync) {
          if (sync.epoch !== token.epoch || sync.lastSeq > token.seq) {
            reject(new Error('stalePreview'));
            return;
          }
          if (sync.lastSeq === token.seq && sync.kind === kind) {
            resolve(recover(snapshot));
            return;
          }
        }
      } catch {
        /* The original request can still settle. */
      }
      if (done) return;
      if (++attempts >= maxReceiptPolls) {
        reject(new ReceiptTimeout());
        return;
      }
      timer = setTimeout(poll, 2000);
    }
    timer = setTimeout(poll, 10000);
  });
  try {
    return await Promise.race([operation, receipt]);
  } finally {
    done = true;
    clearTimeout(timer);
  }
}

class SettingsDraft {
  saved = $state.raw<AppConfig | null>(null);
  candidate = $state.raw<AppConfig | null>(null);
  effective = $state.raw<AppConfig | null>(null);
  revision = $state(-1);
  version = $state(0);
  busy = $state('');
  blocked = $state('');
  error = $state('');
  warning = $state('');
  invalid = $state('');
  portInvalid = $derived(this.candidate !== null && !validObsPort(this.candidate.obs.port));
  edits = $state.raw<Patch>({});
  saveOnly = $state(false);
  danmaku = $state.raw(initialDanmaku);
  stored = $state.raw(initialDanmaku);
  localDirty = $derived(!same(this.danmaku, this.stored));
  oauthError = $state('');
  masterVolume = $derived(this.candidate?.tts.options.masterVolume ?? 1);
  volumePercent = $derived(Math.round(this.masterVolume * 100) + '%');
  volumePendingFrom = $state<'header' | 'settings' | null>(null);
  volumePending = $derived(this.volumePendingFrom !== null);
  volumeFailed = $state(false);
  volumeSaving = $state(false);
  volumeLocked = $derived(!this.saved || !!this.busy || !!configSync.importing || configSync.reloadRequired);
  volumeTimer?: ReturnType<typeof setTimeout>;
  seikaPassword = $state<string | undefined>();
  seikaConfigured = $state(false);
  dirty = $derived(this.seikaPassword !== undefined || this.volumeFailed || !empty(withoutVolume(this.edits)) || this.localDirty || !!this.invalid || !!this.oauthError);
  mascotToggleVersion = 0;
  touchedMascotToggles = $state.raw<ReadonlyMap<string, number>>(new Map());
  mascotPreview = $derived(this.touchedMascotToggles.size > 0);
  canRevert = $derived(this.dirty || this.mascotPreview);
  ports = $state<Record<string, string>>({});
  previous: AppConfig | null = null;
  raw: Patch = {};
  incomplete = '';
  form(config: AppConfig) {
    return applyPatch(hydrateForm(config), this.raw);
  }
  // Keep text and unfinished numeric inputs independently of the last
  // valid candidate (including disabled per-kind templates).
  capture(form: SettingsForm, next: AppConfig) {
    this.raw = diffSettings(hydrateForm(next), form);
    const invalid = Object.keys(this.raw).some((k) => this.raw[k] === undefined);
    this.incomplete = invalid ? '未入力の数値があります' : '';
    if (invalid && this.previous) {
      const last = hydrateForm(this.previous);
      for (const key of Object.keys(this.raw)) {
        if (this.raw[key] === undefined) Object.assign(form, { [key]: last[key as keyof SettingsForm] });
      }
    }
    return invalid;
  }
  epoch = 0;
  seq = 0;
  ackSeq = 0;
  previewTimeoutSeq = 0;
  pending?: Work;
  flight?: Promise<void>;
  timer?: ReturnType<typeof setTimeout>;
  since = 0;
  requested: PreviewRequest | null = emptyPreview;
  accepted: Patch = {};
  invalidPath = $state('');
  nativeError = '';
  nativeGroup = '';

  begin(form: AppConfig) {
    this.previous = form;
  }

  edit(next: AppConfig, blocked: string) {
    this.blocked = blocked;
    if (!this.saved || !this.previous || this.busy) return;
    const delta = withoutVolume(diffSettings(this.previous, next));
    this.previous = next;
    if (empty(delta)) {
      if (this.incomplete || this.invalid === '未入力の数値があります') this.refresh();
      return;
    }
    this.error = '';
    if (!this.nativeGroup || this.nativeGroup in delta) {
      this.invalidPath = this.nativeError = '';
      this.nativeGroup = '';
    }
    this.candidate = applyPatch(this.candidate, delta);
    this.edits = diffSettings(this.saved, this.candidate);
    const touched = new Map(this.touchedMascotToggles);
    const mascotDelta = selectLeaves({ mascot: delta.mascot }, (path) => {
      if (!mascotWindowToggle.test(path)) return false;
      touched.set(path, ++this.mascotToggleVersion);
      return true;
    });
    if (!empty(mascotDelta)) this.touchedMascotToggles = touched;
    this.refresh(!empty(mascotDelta));
  }

  editVolume(value: number, source: 'header' | 'settings', dragging: boolean) {
    if (!this.saved || !this.candidate || this.volumeLocked) return;
    const patch = masterVolumePatch(value);
    if (empty(patch)) return;
    this.resetVolume();
    this.candidate = applyPatch(this.candidate, patch);
    // Dragging should not diff unrelated configuration (including large dictionaries).
    const rest = withoutVolume(this.edits);
    this.edits = this.masterVolume === this.saved.tts.options.masterVolume ? rest : applyPatch(rest, patch);
    this.refresh();
    this.volumePendingFrom = source;
    if (!dragging) {
      this.volumeTimer = setTimeout(() => void this.commitVolume(), 250);
    }
  }

  resetVolume() {
    clearTimeout(this.volumeTimer);
    this.volumePendingFrom = null;
    this.volumeFailed = false;
  }

  async commitVolume() {
    if (!this.volumePending && !this.volumeFailed) return;
    if (this.volumeLocked) {
      this.resetVolume();
      this.volumeFailed = true;
      return;
    }
    this.resetVolume();
    // The save supersedes the queued token, but only clears the volume leaf.
    if (this.pending || this.flight) this.requested = null;
    this.cancel();
    this.volumeSaving = true;
    this.busy = '読み上げ音量を保存中…';
    const token = this.token();
    const volume = this.masterVolume;
    try {
      const result = await withReceipt(
        setTtsMasterVolume(token, volume),
        token,
        'masterVolume',
        (snapshot) => {
          this.receive(snapshot);
          return { revision: snapshot.revision, masterVolume: volume };
        },
        () => { this.busy = '音量の保存結果を同期中…'; },
      );
      if (!result) throw new Error();
      configSync.revision = Math.max(configSync.revision, result.revision);
      // A partial reply may have skipped other commits. Only merge a full read.
      if (this.revision < configSync.revision) {
        const snapshot = await readLatest();
        if (!snapshot || snapshot.revision < configSync.revision) throw new Error();
        this.receive(snapshot);
      }
    } catch (error) {
      if (error instanceof ReceiptTimeout) {
        if (token.epoch === this.epoch) this.volumeFailed = true;
        return;
      }
      // A lost reply may follow a successful write. Check the barrier before retrying.
      try {
        const snapshot = await readLatest();
        if (!snapshot || snapshot.revision < configSync.revision) throw new Error();
        this.receive(snapshot);
        const sync = snapshot.previewSync;
        if (token.epoch !== this.epoch ||
            (sync?.lastSeq === token.seq && sync.kind === 'masterVolume')) return;
      } catch {
        configSync.reloadRequired = true;
      }
      if (token.epoch === this.epoch) this.volumeFailed = true;
    } finally {
      this.busy = '';
      this.volumeSaving = false;
      if (this.volumeFailed) this.requested = null;
      this.refresh();
    }
  }

  // Only the leaves confirmed by the immediate command become part of the base.
  commit(before: AppConfig, after: AppConfig, revision: number) {
    if (!this.saved || revision <= this.revision) return;
    const patch = diffSettings(before, after);
    this.previous = after;
    this.receive({ config: applyPatch(this.saved, patch), revision }, { render: false, partial: true });
  }

  dictionary(dictionary: TtsDictEntry[], revision: number) {
    if (!this.saved || revision <= this.revision) return;
    const patch = { tts: { options: { dictionary } } };
    this.edits = selectLeaves(this.edits, (p) => p !== 'tts.options.dictionary');
    if (this.nativeGroup === 'tts') this.invalidPath = this.nativeError = this.nativeGroup = '';
    if (this.previous) this.previous = applyPatch(this.previous, patch);
    if (revision === this.revision + 1)
      this.receive({ config: applyPatch(this.saved, patch), revision }, { render: false, partial: true });
    else {
      this.candidate = applyPatch(this.candidate, patch);
      configSync.reloadRequired = true;
    }
  }

  imported() {
    this.resetVolume();
    // Until a fresh read succeeds, retain only the last confirmed display.
    this.cancel();
    this.touchedMascotToggles = new Map();
    this.edits = {};
    this.previous = null;
    this.raw = {};
    this.incomplete = '';
    this.candidate = this.effective = this.saved;
    this.danmaku = this.stored;
    this.ports = {};
    this.invalid = this.invalidPath = this.nativeError = this.oauthError = this.error = this.warning = '';
    configSync.reloadRequired = true;
  }

  receive(snapshot: ConfigSnapshot, { render = true, replace = false, partial = false } = {}) {
    const { config, revision, previewSync: sync } = snapshot;
    if (revision < this.revision || (sync && sync.epoch < this.epoch)) return;
    if (snapshot.assistantSeikaPasswordConfigured !== undefined) this.seikaConfigured = snapshot.assistantSeikaPasswordConfigured;
    const recovered = !partial && configSync.stalePreview &&
      revision > this.revision && revision >= configSync.revision;
    if (sync) {
      if (sync.epoch !== this.epoch) {
        this.epoch = sync.epoch;
        this.seq = this.ackSeq = this.previewTimeoutSeq = 0;
        replace = true;
      }
      this.seq = Math.max(this.seq, sync.lastSeq);
    }
    if (revision === this.revision && !replace) return;
    // Scoped commits can leave a preview active. Rebase even a pending
    // empty patch so reverting a field still clears the native preview.
    const rebasePreview = !replace &&
      (this.requested === null || this.pending || this.flight || !empty(this.accepted));
    this.cancel();
    if (replace) {
      this.seikaPassword = undefined;
      this.resetVolume();
      this.touchedMascotToggles = new Map();
      this.edits = {};
      this.danmaku = this.stored;
      this.ports = {};
      this.oauthError = this.invalidPath = this.nativeError = this.error = '';
      this.previous = null;
      this.raw = {};
      this.incomplete = '';
    } else if (this.saved) {
      const oldForm = hydrateForm(this.saved);
      const newForm = hydrateForm(config);
      for (const key of Object.keys(this.raw) as (keyof SettingsForm)[]) {
        if (!same(oldForm[key], newForm[key])) delete this.raw[key];
      }
      const changed = new Set<string>();
      selectLeaves(diffSettings(this.saved, config), (p) => {
        changed.add(p);
        return false;
      });
      const keep = (p: string) => !changed.has(p) && (sync?.changed?.[p] ?? -1) <= this.revision;
      this.touchedMascotToggles = new Map([...this.touchedMascotToggles].filter(([path]) => keep(path)));
      this.edits = selectLeaves(this.edits, (p) => {
        if (keep(p)) return true;
        if (p === volumePath) {
          this.resetVolume();
          return false;
        }
        this.warning = '別の操作で保存された項目を優先しました（' + p + '）';
        return false;
      });
    }
    this.saved = structuredClone(config);
    if (config.ui.maxBuffer > 0) store.setMaxBuffer(config.ui.maxBuffer);
    this.revision = revision;
    configSync.revision = Math.max(configSync.revision, revision);
    this.candidate = applyPatch(this.saved, this.edits);
    this.requested = recovered || rebasePreview ? null : emptyPreview;
    if (replace) this.accepted = {};
    if (this.nativeGroup && !(this.nativeGroup in this.edits))
      this.invalidPath = this.nativeError = this.nativeGroup = '';
    if (render) this.version++;
    if (recovered) configSync.reloadRequired = false;
    this.refresh();
  }

  setDanmaku(value: DanmakuSettings) {
    if (this.busy) return;
    this.danmaku = clampDanmakuSettings(value);
    this.refresh();
  }

  refresh(mascotTransition = false) {
    if (!this.saved) return;
    this.invalid =
      this.incomplete ||
      (this.portInvalid ? 'OBS 待受ポートは 1024〜65535 の整数で指定してください' : this.nativeError);
    let patch = projectPreview(this.edits);
    this.saveOnly = !same(patch, this.edits);
    if (this.mascotPreview) {
      // A replacement patch carries every touched toggle, including those
      // that have returned to the saved value.
      patch = applyPatch(patch, selectLeaves({ mascot: this.candidate?.mascot },
        (path) => this.touchedMascotToggles.has(path)));
    }
    this.effective = applyPatch(this.saved, patch);
    const { ui: prefs, soundEffects } = this.effective;
    store.setNotify(prefs.notifySound, prefs.notifyVolume);
    store.setTtsVolume(this.masterVolume);
    store.setSoundVolume(soundEffects?.volume ?? 0.6);
    if (this.localDirty) patch.danmaku = this.danmaku;
    const request = { patch, mascotToggleVersions: Object.fromEntries(this.touchedMascotToggles) };
    if (
      this.busy ||
      configSync.reloadRequired ||
      this.revision < configSync.revision ||
      same(request, this.requested)
    )
      return;
    this.requested = request;
    // A newer operation can reapply the same value even if an intermediate edit is coalesced.
    this.pending = { ...request, token: this.token(), revision: this.revision, retryStale: true };
    clearTimeout(this.timer);
    if (mascotTransition) {
      void this.send();
      return;
    }
    this.since ||= Date.now();
    this.timer = setTimeout(() => void this.send(), Math.min(120, 300 - (Date.now() - this.since)));
  }

  token() {
    return { epoch: this.epoch, seq: ++this.seq };
  }
  cancel() {
    clearTimeout(this.timer);
    this.pending = undefined;
    this.since = 0;
    this.seq++;
  }
  async send() {
    if (this.flight) return this.flight;
    if (this.busy || configSync.reloadRequired) return;
    const work = this.pending;
    if (!work) return;
    this.pending = undefined;
    clearTimeout(this.timer);
    this.since = 0;
    this.flight = this.submit(work);
    try {
      await this.flight;
    } finally {
      this.flight = undefined;
      if (this.pending) void this.send();
    }
  }
  async resyncPreview(revision: number, retryStale: boolean) {
    if (this.busy || configSync.reloadRequired) return;
    if (retryStale) {
      let rebased = false;
      configSync.reloading++;
      try {
        const snapshot = await readLatest();
        if (this.busy || configSync.reloadRequired) return;
        if (
          snapshot &&
          snapshot.revision >= Math.max(this.revision, configSync.revision) &&
          (snapshot.previewSync?.epoch ?? this.epoch) >= this.epoch
        ) {
          const sameRevision = snapshot.revision === this.revision;
          this.receive(snapshot);
          rebased = true;
          if (sameRevision || !this.pending) {
            // Retry from the synchronized barrier with a fresh patch and token.
            if (sameRevision) this.cancel();
            this.requested = null;
            this.refresh();
          }
        }
      } catch {
        // A concurrent receive may already have queued work on a newer base.
      } finally {
        configSync.reloading--;
      }
      if (this.busy || configSync.reloadRequired) return;
      const next = this.pending;
      if (next && next.revision >= configSync.revision && (rebased || next.revision > revision)) {
        next.retryStale = false;
        return;
      }
    }
    this.cancel();
    this.requested = null;
    configSync.requirePreviewReload();
  }

  async submit({ token, revision, patch, mascotToggleVersions, retryStale }: Work, retry = true): Promise<void> {
    const sameBase = () => token.epoch === this.epoch && revision === this.revision;
    const current = () => sameBase() && token.seq === this.seq;
    try {
      const result = await withReceipt(
        previewConfig(token, revision, patch, mascotToggleVersions),
        token,
        'preview',
        (snap) => ({
          ...token,
          revision: snap.revision,
          appliedPatch: patch,
          warnings: snap.previewSync?.warnings ?? [],
        }),
        () => {},
      );
      if (result && token.epoch === this.epoch && revision === this.revision && token.seq > this.ackSeq) {
        this.ackSeq = token.seq;
        this.accepted = result.appliedPatch;
      }
      if (!current() || !result || result.revision !== revision) return;

      if (retry) {
        this.invalidPath = this.nativeError = this.nativeGroup = '';
        if (!this.portInvalid && !this.incomplete) this.invalid = '';
      }
      if (result.warnings.length) this.warning = result.warnings.join(' / ');
    } catch (e) {
      const error = e as { code?: string; paths?: string[] };
      const reason = error?.code ?? (e instanceof Error ? e.message : String(e));
      if (reason === 'staleConfig' || reason === 'stalePreview' || reason === 'staleEpoch') {
        if (sameBase()) await this.resyncPreview(revision, retryStale);
        return;
      }
      if (!current()) return;
      if (e instanceof ReceiptTimeout) {
        this.previewTimeoutSeq = token.seq;
        this.requested = null;
        return;
      }
      const engineField = reason.startsWith('tts.options.assistantSeika') || reason === 'mascot.characters.yukari.assistantSeikaCid';
      this.invalidPath = error?.paths?.[0] ?? (engineField ? reason : '');
      if (reason === 'previewTooLarge') {
        this.warning = '設定が大きいため保存後に反映されます';
        return;
      }
      const groups: Record<string, string> = {
        invalidModeration: 'moderation',
        invalidTts: 'tts',
        invalidDictionary: 'tts',
        invalidObs: 'obs',
        invalidGoals: 'goals',
        invalidTimer: 'timer',
        invalidSound: 'soundEffects',
        invalidVolume: 'ui',
      };
      const group = engineField ? 'tts' : groups[reason] ?? '';
      if (!group && reason !== 'invalidPatch' && reason !== 'invalidDanmaku') {
        configSync.reloadRequired = true;
        this.error = '設定を同期できませんでした。設定を再読み込みしてください';
        this.requested = emptyPreview;
        return;
      }
      this.nativeGroup = group;
      this.nativeError =
        group === 'moderation'
          ? 'NG・ハイライトの正規表現を確認してください'
          : group === 'tts'
            ? '読み上げ設定と辞書を確認してください'
            : '入力内容を確認してください';
      this.invalid = this.nativeError;
      if (retry && group) {
        let fallback = { ...patch };
        delete fallback[group];
        if (this.accepted[group]) fallback[group] = this.accepted[group];
        if (group === 'tts') {
          fallback = applyPatch(withoutVolume(fallback), selectLeaves(patch, (p) => p === volumePath));
        }
        if (this.saved) this.effective = applyPatch(this.saved, fallback);
        await this.submit({ token: this.token(), revision, patch: fallback, mascotToggleVersions, retryStale }, false);
      }
    }
  }
  async flush(requireValid = true) {
    clearTimeout(this.timer);
    while ((this.pending || this.flight) && !this.busy && !configSync.reloadRequired) await this.send();
    if (this.previewTimeoutSeq !== 0 && this.previewTimeoutSeq === this.seq)
      throw new Error('設定のプレビュー結果を確認できませんでした');
    if (this.busy || configSync.reloadRequired || (requireValid && this.nativeError))
      throw new Error('設定を確認してください');
  }

  async reload() {
    try {
      const snapshot = await readLatest();
      if (!snapshot || snapshot.revision < configSync.revision) throw new Error();
      configSync.reloadRequired = false;
      this.receive(snapshot);
      this.refresh();
      this.error = '';
    } catch {
      configSync.reloadRequired = true;
    }
  }

  async saveDraft(): Promise<UpdateConfigOutcome | null> {
    if (
      this.revision < configSync.revision ||
      (this.mascotPreview && !this.dirty) ||
      this.volumePending ||
      this.busy ||
      this.blocked ||
      this.invalid ||
      this.oauthError ||
      configSync.reloadRequired ||
      configSync.importing ||
      configSync.reloading ||
      !this.candidate
    )
      return null;
    this.cancel();
    this.busy = '設定を保存中…';
    this.warning = this.error = '';
    let result: UpdateConfigOutcome | null = null;
    try {
      if (this.seikaPassword !== undefined || !empty(this.edits) || !this.localDirty) {
        // Keep defaults for legacy omitted fields, preserving all untouched persisted leaves.
        const config = applyPatch(this.previous ?? this.candidate, this.candidate as unknown as Patch);
        const token = this.token();
        result = await withReceipt(
          setConfig(config, this.revision, token, this.seikaPassword),
          token,
          'save',
          (snap) => ({ ...snap, warnings: snap.previewSync?.warnings ?? [], protectedOAuth: [] }),
          () => {
            this.busy = '保存結果を同期中…';
          },
        );
        if (!result) throw new Error('設定を保存できませんでした');
        this.seikaPassword = undefined;
        const local = this.danmaku;
        this.receive(
          this.revision > result.revision && this.saved
            ? { config: this.saved, revision: this.revision }
            : result,
          { replace: true },
        );
        this.danmaku = local;
        this.warning = result.warnings.join(' / ');
      }
      if (this.localDirty) {
        if (!saveDanmakuSettings(this.danmaku)) throw new Error('弾幕設定を保存できませんでした');
        this.stored = this.danmaku;
        await this.clear();
        this.resetVolume();
      }
      ui.showToast('設定を保存しました');
      return result;
    } catch (e) {
      const reason = e instanceof Error ? e.message : String(e);
      if (reason === configChangedError || reason === 'stalePreview') configSync.reloadRequired = true;
      this.error =
        reason === configChangedError || reason === '弾幕設定を保存できませんでした'
          ? reason
          : '設定を保存できませんでした';
      return null;
    } finally {
      this.busy = '';
      this.requested = result ? emptyPreview : null;
      this.refresh();
    }
  }

  async clear() {
    const token = this.token();
    const reply = await withReceipt(
      clearConfigPreview(token),
      token,
      'clear',
      (snap) => ({
        ...token,
        revision: snap.revision,
        appliedPatch: {},
        warnings: snap.previewSync?.warnings ?? [],
      }),
      () => {
        this.busy = '設定を同期中…';
      },
    );
    if (reply) this.touchedMascotToggles = new Map();
    return reply;
  }

  async discardDraft() {
    if (this.busy || this.volumePending || configSync.importing) return;
    this.cancel();
    this.busy = '設定を元に戻しています…';
    this.error = this.warning = '';
    try {
      const reply = await this.clear();
      if (!reply) throw new Error();
      this.resetVolume();
      this.seikaPassword = undefined;
      this.warning = reply.warnings.join(' / ');
      this.edits = {};
      this.previous = null;
      this.raw = {};
      this.incomplete = this.invalid = this.invalidPath = this.nativeError = this.nativeGroup = '';
      this.danmaku = this.stored;
      this.candidate = this.effective = this.saved;
      this.ports = {};
      this.oauthError = '';
      this.version++;
      this.refresh();
      const snapshot = await readLatest();
      if (!snapshot || snapshot.revision < configSync.revision) throw new Error();
      configSync.reloadRequired = false;
      this.receive(snapshot, { replace: true });
      ui.showToast('設定を元に戻しました');
    } catch (e) {
      if (e instanceof ReceiptTimeout) {
        this.requested = null;
        this.error = '設定を元に戻した結果を確認できませんでした';
        return;
      }
      this.error = '設定を同期できませんでした。設定を再読み込みしてください';
      configSync.reloadRequired = true;
    } finally {
      this.busy = '';
    }
  }
}
export const draft = new SettingsDraft();
