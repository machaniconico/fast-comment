<script lang="ts">
  import { onMount, tick } from 'svelte';
  import {
    isTauri, mascotSetVisible, mascotSnapshot, onMascotState, openUrl, probeTtsEngine,
    live2dStatus, live2dInstallSdk, live2dImportModel, live2dSelectModel, live2dDeleteModel,
    type Live2dStatus, type ModelSelection, type MascotConfig, type MascotSnapshot, type MascotId as Character
  } from '../ipc';

  import { draft } from '../settingsDraft.svelte';
  import { characters, names, slotBackend } from '../ttsEngines';
  import type { TtsBackend } from '../channelOverrides';
  const VOICEVOX_URL = 'https://voicevox.hiroshiba.jp/';
  const materials: Partial<Record<Character, { url: string; label: string; note: string }>> = {
    zundamon: {
      url: 'https://www.live2d.com/learn/sample/zundamon/',
      label: '公式サンプルずんだもんモデル配布ページ',
      note: '坂本アヒルさんのイラストを使ったLive2Dモデルです。利用条件は配布ページで確認できます。'
    },
    metan: {
      url: 'https://zunko.jp/',
      label: '東北ずん子・ずんだもんプロジェクト公式サイト',
      note: '公式BOOTHショップで四国めたんのLive2Dモデルを確認できます。'
    },
    yukari: {
      url: 'https://tachie.net/w/6FCV2yZAwe',
      label: '坂本アヒル式 結月ゆかり立ち絵素材 1.2',
      note: '配布条件を確認し、ZIP または PSD を取り込んでください。'
    },
    tsumugi: {
      url: 'https://booth.pm/items/8818575',
      label: 'KASUKABEproject公式BOOTH',
      note: '春日部つむぎのLive2Dモデルを無料で配布しています。'
    },
  };

  const ids = characters.map(({ id }) => id);
  const displayName = (id: Character) => characters.find(c => c.id === id)!.name;
  let {
    config = $bindable(), seikaSpeakers, seikaSetup, yukariSetup = $bindable(false), engineUrl, applyVoice, onSelection, backend, voicevoxEngine, pendingMascot, toggleMascotEnabled
  }: {
    config: MascotConfig;
    seikaSpeakers: import('../ipc').SeikaSpeaker[] | null;
    seikaSetup: import('svelte').Snippet;
    yukariSetup: boolean;
    pendingMascot: { character: Character; enabled: boolean } | null;
    toggleMascotEnabled: (character: Character, enabled: boolean) => void;
    engineUrl: string;
    onSelection: (commit: ModelSelection) => void;
    backend: TtsBackend;
    voicevoxEngine: 'voicevox' | 'aivisSpeech';
    applyVoice: () => void;
  } = $props();

  const assigned = $derived(ids.some(id => config.characters[id].ttsBackend != null));
  let snapshots = $state<Partial<Record<Character, MascotSnapshot>>>({});
  let speakerIds = $state<Partial<Record<Character, number>>>({});
  let updatingVisibility = $state<Character | null>(null);
  let windowError = $state('');
  let setup = $state<Character | null>(null);
  let profile = $derived(setup && characters.find(c => c.id === setup));
  let material = $derived(setup && materials[setup]);
  type Probe = { url: string; status: 'checking' | 'ready' | 'missing' | 'offline' };
  let results = $state<Partial<Record<Character, Probe>>>({});
  let result = $derived(setup ? results[setup] : undefined);
  let status = $derived(result?.url === engineUrl ? result.status : 'idle');
  let voiceMessage = $state('');

  const eula = 'https://www.live2d.com/eula/live2d-proprietary-software-license-agreement_jp.html';
  const frameworkLicense = "https://www.live2d.com/eula/live2d-open-software-license-agreement_jp.html";
  let assets = $state.raw<Live2dStatus | null>(null);
  let consent = $state(false);
  let path = $state('');
  let busy = $state(false);
  let problem = $state('');

  async function updateAssets(action?: () => Promise<ModelSelection | void | null>) {
    if (busy || !isTauri()) return;
    busy = true;
    problem = '';
    try {
      const commit = await action?.();
      if (commit) {
        onSelection(commit);
        problem = commit.warning ?? '';
      }
      assets = await live2dStatus();
    } catch (cause) {
      problem = String(cause);
      assets = await live2dStatus().catch(() => assets);
    } finally {
      busy = false;
    }
  }

  function openMaterial(event: MouseEvent) {
    if (!isTauri()) return;
    event.preventDefault();
    void openUrl((event.currentTarget as HTMLAnchorElement).href).catch(error => { problem = String(error); });
  }

  export function receive(next: MascotSnapshot | null) {
    if (!next) return;
    const current = snapshots[next.character];
    if (!current || next.stateRevision > current.stateRevision) snapshots[next.character] = next;
  }

  onMount(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    async function connect() {
      try {
        unlisten = await onMascotState((next) => { if (!disposed) receive(next); });
        if (disposed) {
          unlisten();
          return;
        }
        const initial = await mascotSnapshot();
        if (!disposed && initial) {
          speakerIds = initial.voicevoxSpeakerIds;
          initial.windows.forEach(receive);
        }
      } catch (error) {
        if (!disposed) windowError = `表示状態を取得できませんでした（${String(error)}）`;
      }
    }
    void connect();
    void updateAssets();
    return () => {
      disposed = true;
      unlisten?.();
    };
  });

  async function toggleVisible(character: Character) {
    if (updatingVisibility) return;
    updatingVisibility = character;
    windowError = '';
    try {
      receive(await mascotSetVisible(character, !snapshots[character]?.visible));
    } catch (error) {
      windowError = `${displayName(character)}の表示を切り替えられませんでした（${String(error)}）`;
    } finally {
      updatingVisibility = null;
    }
  }

  async function checkVoicevox() {
    const character = setup;
    if (!character || status === 'checking') return;
    if (speakerIds[character] === undefined) return;
    // Keep the original profiles' exact-name check. New profiles can have engine-specific names.
    const checkName = character === 'zundamon' || character === 'metan' || character === 'tsumugi';
    const url = engineUrl;
    results[character] = { url, status: 'checking' };
    const request = results[character];
    try {
      const { speakers } = await probeTtsEngine('voicevox', url);
      if (results[character] !== request) return;
      const found = speakers.some(({ id, name }) => id === speakerIds[character] &&
        (!checkName || name === displayName(character)));
      results[character] = { url, status: found ? 'ready' : 'missing' };
    } catch {
      if (results[character] === request) results[character] = { url, status: 'offline' };
    }
  }

  let setupPanel = $state<HTMLDivElement>();
  let guideButton = $state<HTMLButtonElement>();
  let openedFromGuide = false;
  async function toggleSetup(id: Character) {
    if (setup !== id) openedFromGuide = id === 'yukari' && document.activeElement === guideButton;
    setup = setup === id ? null : id;
    yukariSetup = setup === 'yukari';
    path = '';
    voiceMessage = '';
    if (setup && status === 'idle') void checkVoicevox();
    await tick();
    if (setup) setupPanel?.focus();
    else if (openedFromGuide && guideButton?.isConnected && !guideButton.disabled) guideButton.focus();
    else document.getElementById('setup-' + id)?.focus();
  }

  function assignedModel(id: Character) {
    const row = snapshots[id];
    return assets ? assets.modelIds[id] : row?.modelId;
  }

  function deleteModel(id: string) {
    const names = ids.filter(key => assignedModel(key) === id).map(displayName);
    if (confirm(`共有ライブラリから削除しますか？\n選択を解除するキャラ：${names.join('、') || 'なし'}`)) {
      void updateAssets(() => live2dDeleteModel(id));
    }
  }

  function openVoicevox(event: MouseEvent) {
    if (!isTauri()) return;
    event.preventDefault();
    void openUrl(VOICEVOX_URL).catch((error) => {
      voiceMessage = `公式サイトを開けませんでした（${String(error)}）`;
    });
  }
</script>

<div class="mascot-settings">
  <p>ON のキャラからコメントごとに読み上げ担当を選びます。非表示でも抽選に参加します。</p>
  <div class="row">
    <label>読み上げ順
      <select bind:value={config.repeatMode}>
        <option value="random">ランダム</option>
        <option value="avoidConsecutive">同じキャラの連続を避ける</option>
      </select>
    </label>
    <label>リアクション対象
      <select bind:value={config.reactionMode}>
        <option value="allVisible">表示中の全員</option>
        <option value="speakerOnly">読み上げ担当のみ</option>
      </select>
    </label>
    <label class="check"><input type="checkbox" bind:checked={config.expressionsEnabled} />表情の変化を有効にする</label>
  </div>
  {#if config.reactionMode === 'speakerOnly'}
    <p>マスコットが全員 OFF、または読み上げが OFF のとき、コメントリアクションは表示されません。</p>
  {/if}
  {#if !assigned && (backend !== 'voicevox' || voicevoxEngine !== 'voicevox')}<p>読み上げ設定で選んだエンジンを使います。棒読みちゃん・AivisSpeech では、ゆかりだけ AssistantSeika を使います。</p>{/if}
  <p>キャラの ON/OFF とモデルの変更はすぐに保存されます。</p>
  {#each characters as { id, name } (id)}
    {@const snapshot = snapshots[id]}
    {@const selected = assignedModel(id)}
    <fieldset class="slot">
      <legend>{name}</legend>
      {#if assigned}
        {@const engine = slotBackend(backend, id, config.characters[id])}
        <p>読み上げ先　{engine === 'voicevox' ? (voicevoxEngine === 'voicevox' ? 'VOICEVOX' : 'AivisSpeech') : names[engine]}</p>
      {/if}
      {#if id === 'yukari' && (!assigned || slotBackend(backend, id, config.characters[id]) === 'assistantSeika')}
        {@const cid = config.characters.yukari.assistantSeikaCid}
        {@const voice = seikaSpeakers?.find(item => item.cid === cid)}
        <p>読み上げの声　{#if cid == null}全体に従う{:else if voice}{voice.name}{voice.prod ? '（' + voice.prod + '）' : ''} — CID {cid}{:else}CID {cid}{/if}</p>
      {/if}
      <div class="row">
        <label class="check">
          <input type="checkbox" aria-label={name + 'を有効にする'}
            checked={pendingMascot?.character === id ? pendingMascot.enabled : config.characters[id].enabled}
            disabled={!!pendingMascot}
            onchange={event => toggleMascotEnabled(id, event.currentTarget.checked)} />
          {config.characters[id].enabled ? 'ON' : 'OFF'}
        </label>
        <label class="check"><input type="checkbox" bind:checked={config.characters[id].showOnStartup} />起動時に表示</label>
        <label class="check"><input type="checkbox" bind:checked={config.characters[id].alwaysOnTop} />既定で最前面</label>
        <label class="check"><input type="checkbox" bind:checked={config.characters[id].flipX} />左右反転</label>
        <span role="status">{snapshot ? snapshot.visible ? snapshot.flipX ? '表示中（反転）' : '表示中' : '非表示' : '状態未取得'}</span>
        <button type="button" disabled={!!pendingMascot || !!updatingVisibility || !snapshot || (!snapshot.enabled && !snapshot.visible)}
          onclick={() => toggleVisible(id)}>{snapshot?.visible ? '非表示にする' : '表示する'}</button>
      </div>
      <div class="row">
        <label for={'model-' + id}>モデル</label>
        <select id={'model-' + id} disabled={busy || !assets} value={selected ?? ''}
          onchange={event => {
            const modelId = event.currentTarget.value || null;
            // 保存中も確定した選択を表示し、失敗時に未保存の値を残さない。
            event.currentTarget.value = selected ?? '';
            void updateAssets(() => live2dSelectModel(id, modelId));
          }}>
          <option value="">選択なし</option>
          {#if selected && !assets?.models.some(item => item.id === selected)}
            <option value={selected}>未登録のモデル</option>
          {/if}
          {#each assets?.models ?? [] as item}
            <option value={item.id}>{item.name}{item.kind === 'psd' ? ' [PSD]' : ''}（{item.id.slice(0, 8)}）</option>
          {/each}
        </select>
        {#if selected}<span>{assets?.models.find(item => item.id === selected)?.name}</span>{/if}
        <button type="button" id={'setup-' + id} aria-expanded={setup === id} disabled={busy}
          onclick={() => toggleSetup(id)}>{name} セットアップ</button>
      </div>
      {#if id === 'yukari' && config.characters.yukari.enabled && !draft.seikaConfigured}
        <div class="row seika-setup-hint">
          <p>結月ゆかり（VOICEROID2）を使うには AssistantSeika の導入と HTTP パスワード設定が必要です。</p>
          <button type="button" bind:this={guideButton} aria-expanded={setup === 'yukari'} disabled={busy}
            onclick={() => toggleSetup('yukari')}>導入ガイドを開く</button>
        </div>
      {/if}
    </fieldset>
  {/each}
  {#if windowError}<p class="error" role="alert">{windowError}</p>{/if}
  {#if busy}<p role="status">素材を処理しています…</p>{/if}
  {#if problem}<p class="error" role="alert">{problem}</p>{/if}

  {#if profile && setup}
    {@const character = setup}
    <div class="setup" role="dialog" bind:this={setupPanel} aria-label={profile.name + 'のセットアップ'} tabindex="-1"
      onkeydown={event => {
        if (event.key === 'Escape') {
          event.stopPropagation();
          void toggleSetup(character);
        }
      }}>
        <button type="button" onclick={() => toggleSetup(character)}>閉じる</button>
        <h3>{profile.name}のセットアップ</h3>
        {#if character === 'yukari'}
          <a href="https://wiki.hgotoh.jp/documents/tools/assistantseika/download/archive-001" target="_blank" rel="noopener noreferrer" onclick={openMaterial}>AssistantSeika のダウンロード</a>
          <p>対象の音声製品を起動し、AssistantSeika で HTTP 機能を有効にしてから話者を取得してください。</p>
          <p>棒読みちゃんの発話直後は、ゆかりの音声が重なる場合があります。</p>
          {@render seikaSetup()}
        {:else}
        <h3>VOICEVOX 音声</h3>
        <p role="status">
          {#if status === 'checking'}
            VOICEVOX に接続しています…
          {:else if status === 'ready'}
            接続OK（{profile.name}話者ID={speakerIds[character]}あり）
          {:else if status === 'missing'}
            接続OK（{profile.name}話者ID={speakerIds[character]}なし）
          {:else if status === 'offline'}
            未起動・未導入
          {:else}
            VOICEVOX の接続を確認してください。
          {/if}
        </p>
        <div class="row">
          {#if status === 'offline'}
            <a href={VOICEVOX_URL} target="_blank" rel="noopener noreferrer" onclick={openVoicevox}>
              VOICEVOX 公式ダウンロード
            </a>
          {/if}
          <button type="button" onclick={checkVoicevox} disabled={!speakerIds[character] || status === 'checking'}>
            {status === 'idle' ? '接続を確認' : '再確認'}
          </button>
        </div>

        <div class="row">
          <button type="button" onclick={() => {
            applyVoice();
            voiceMessage = '音声設定に反映しました。次回も使うには設定を保存してください。';
          }}>VOICEVOX を使う</button>
        </div>
        <p role="status">{voiceMessage}</p>
        {/if}

        <div class="material">
          <h3>Live2D・PSD 素材セットアップ</h3>
          <p>ダウンロードしたモデル（.psd / .model3.json / .zip）は fast-comment フォルダ内の models フォルダに入れると下の「自動検出したモデル」に表示されます。{#if character !== 'yukari'}VOICEVOX 本体は voice フォルダに配置して起動してください。{/if}</p>
          <p>PSD 立ち絵は Cubism Core なしで表示できます。8 bit RGB のレイヤー付き .psd（64 MiB まで）に対応しています。</p>
          {#if !__FC_LIVE2D_FRAMEWORK__}
            <p>このビルドにはLive2D 描画用の CubismWebFramework がありません。素材の登録は可能です。</p>
          {/if}
          <p role="status">Cubism Core 5-r.5 · {assets ? ({ missing: '未導入', installed: '導入済み', corrupt: '破損・再導入が必要' })[assets.sdk] : '未確認'}</p>
          {#if assets?.sdk !== 'installed'}
            <div class="row">
              <a href={eula} target="_blank" rel="noopener noreferrer" onclick={openMaterial}>Live2D 利用条件（EULA）</a>
              <a href={frameworkLicense} target="_blank" rel="noopener noreferrer" onclick={openMaterial}>Framework 利用条件</a>
              <label class="check"><input type="checkbox" bind:checked={consent} />利用条件に同意する</label>
            </div>
            <button type="button" disabled={!consent || busy || !isTauri()}
              onclick={() => updateAssets(() => live2dInstallSdk(consent))}>
              Cubism Core をダウンロード（または ai-teacher から引き継ぎ）
            </button>
          {/if}
          <div class="row">
            <h3>自動検出したモデル</h3>
            <button type="button" disabled={busy || !isTauri()} onclick={() => updateAssets()}>再検出</button>
          </div>
          {#each assets?.knownModels ?? [] as item}
            <div>
              <p>{item.source} · {item.path}</p>
              <button type="button" disabled={busy} onclick={() => updateAssets(() => live2dImportModel(character, item.path))}>このモデルを取り込む</button>
            </div>
          {:else}
            {#if assets}<p>導入済みのモデルは見つかりませんでした。</p>{/if}
          {/each}
          {#if material}
            <a href={material.url} target="_blank" rel="noopener noreferrer" onclick={openMaterial}>{material.label}</a>
            <p>{material.note}</p>
          {:else}
            <p>{profile.name}の素材の利用条件を確認し、ZIP または PSD を取り込んでください。</p>
          {/if}
          <label for="model-path">フォルダ、ZIP、.model3.json または .psd の絶対パス</label>
          <div class="row">
            <input id="model-path" type="text" placeholder="例 C:\素材\立ち絵.psd" bind:value={path} />
            <button type="button" disabled={busy || !path.trim() || !isTauri()} onclick={() => updateAssets(() => live2dImportModel(character, path))}>取り込む</button>
          </div>
          {#if assets?.models.length}
            <h3>共有ライブラリ</h3>
            {#each assets.models as item}
              <div class="row">
                <span>{item.name}{item.kind === 'psd' ? ' [PSD]' : ''}（{item.id.slice(0, 8)}）</span>
                <button type="button" disabled={busy} onclick={() => deleteModel(item.id)}>削除</button>
              </div>
            {/each}
          {/if}
        </div>
    </div>
  {/if}
</div>

<style>
  .mascot-settings, .setup {
    display: grid;
    gap: 8px;
    grid-template-columns: minmax(0, 1fr);
    min-width: 0;
  }

  .row { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .check { display: flex; align-items: center; gap: 6px; min-height: 32px; cursor: pointer; }
  .check input { width: 16px; height: 16px; flex: none; accent-color: #a8d8a6; }
  h3, p { margin: 0; font-size: inherit; line-height: 1.55; }
  p:empty { display: none; }
  .error { color: #ffbbbb; background: #462327; border-radius: 6px; padding: 8px; overflow-wrap: anywhere; }

  button, select {
    min-height: 36px;
    max-width: 100%;
    padding: 5px 10px;
    border: 1px solid #626e71;
    border-radius: 6px;
    background: var(--settings-select-bg, #282f33);
    color: var(--settings-select-text, #fff);
    font: inherit;
    cursor: pointer;
  }
  button:hover:not(:disabled), select:hover:not(:disabled), button[aria-expanded="true"] {
    background: #3a474e;
    color: #fff;
    border-color: currentColor;
  }
  button:active:not(:disabled) { background: #495a65; color: #fff; }
  button:disabled, select:disabled, input:disabled { opacity: 0.55; cursor: default; }
  :is(button, select, input, a):focus-visible {
    outline: 2px solid currentColor;
    outline-offset: 2px;
  }

  .slot { margin: 0; border: 0; border-top: 1px solid #626e71; padding: 4px 0 8px; min-width: 0; }
  legend { font-weight: 700; padding-right: 8px; }
  .slot .row + .row { margin-top: 6px; }
  .slot select { flex: 1 1 10rem; min-width: 0; }
  .seika-setup-hint { font-size: 12px; overflow-wrap: anywhere; }
  .setup {
    border: 1px solid #4f5b55;
    border-radius: 8px;
    background: #202923;
    color: #f6f8f6;
    padding: 12px;
  }
  a { color: #b9dfff; }
  a:hover { color: #fff; }
  #model-path { flex: 1; min-width: 0; padding: 8px; color: inherit; background: #161f1b; border: 1px solid #626e71; border-radius: 6px; }
  .material { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; overflow-wrap: anywhere; border-top: 1px solid #4f5b55; margin-top: 4px; padding-top: 10px; }
</style>
