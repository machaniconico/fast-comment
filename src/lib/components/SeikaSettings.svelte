<script lang="ts">
  import { probeAssistantSeika, type AppConfig, type SeikaSpeaker } from '../ipc';
  import { draft } from '../settingsDraft.svelte';
  import { parseCid, validCid } from '../channelOverrides';

  let { config = $bindable(), results = $bindable(), children, active = true, cidText = $bindable(), invalid, effectsInvalid }: {
    children?: import('svelte').Snippet;
    config: AppConfig;
    results: SeikaSpeaker[] | null;
    active?: boolean;
    cidText: string[];
    invalid: boolean;
    effectsInvalid: boolean;
  } = $props();
  const id = $props.id();
  const options = $derived(config.tts.options);
  const row = $derived(config.mascot.characters.yukari);
  const effects = [['speed','速度'],['volume','音量'],['pitch','音程'],['intonation','抑揚']] as const;
  let status = $state('');
  let checking = $state(false);
  let version = 0;
  const maxCid = 4294967295;
  type CidTarget = { assistantSeikaCid?: number | null };
  /** 無効な間(NaN)も表示する入力文字列。NaN を value に戻すと入力途中の欄が消える。 */
  function setCid(target: CidTarget, index: number, value: string) {
    cidText[index] = value;
    target.assistantSeikaCid = value === '' ? null : parseCid(value) ?? Number.NaN;
  }

  function stepCid(target: CidTarget, index: number, event: KeyboardEvent) {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing) return;
    const cid = target.assistantSeikaCid ?? 0;
    if (!Number.isFinite(cid)) return;
    event.preventDefault();
    const step = event.key === 'ArrowUp' ? 1 : -1;
    setCid(target, index, String(Math.min(maxCid, Math.max(0, cid + step))));
  }
  const connection = $derived([options.assistantSeikaUrl, options.assistantSeikaUsername, draft.seikaPassword]);
  $effect(() => {
    void active;
    void connection;
    status = '';
    checking = false;
    return () => { version++; };
  });
  async function probe() {
    const request = ++version;
    const current = connection;
    checking = true;
    results = null;
    status = '';
    try {
      const response = await probeAssistantSeika(options.assistantSeikaUrl, options.assistantSeikaUsername, draft.seikaPassword);
      if (request !== version || connection !== current) return;
      results = response?.speakers ?? [];
      status = results.length ? `話者を ${results.length} 件取得しました` : '話者がありません。音声製品を起動してください。';
    } catch (e) {
      if (request !== version || connection !== current) return;
      const messages: Record<string,string> = {
        invalidInput: 'ローカル HTTP の URL とユーザー名を確認してください。',
        authFailed: '認証に失敗しました。ユーザー名とパスワードを確認してください。',
        missingCredentials: 'パスワードが未設定です。',
        apiNotFound: 'HTTP 機能とポートを確認してください。',
        timeout: '応答がタイムアウトしました。',
        invalidResponse: '話者一覧を読み取れませんでした。',
        responseTooLarge: '話者一覧のサイズが上限を超えています。'
      };
      status = messages[(e as {code?:string})?.code ?? ''] ?? '接続できません。AssistantSeika の起動を確認してください。';
    } finally {
      if (request === version) checking = false;
    }
  }
</script>

<fieldset>
  <legend>AssistantSeika 接続設定{#if invalid} 要確認{/if}</legend>
  {#if !draft.seikaConfigured}
    <div class="seika-guide" role="note">
      <strong>AssistantSeika 初回導入ガイド（VOICEROID2 連携）</strong>
      <ol>
        <li>AssistantSeika をインストールして起動し、「製品スキャン」で VOICEROID2（結月ゆかり）を認識させます。</li>
        <li>「HTTP機能」タブで任意のパスワード（ローカル接続用の合言葉）を設定し、HTTP 機能を ON にします。ポートは 7180、ユーザー名は SeikaServerUser のままで構いません。</li>
        <li>下の「パスワード」欄に同じ文字列を入力し、「接続確認・話者取得」で結月ゆかりの CID を選んで保存します。自動起動する場合は実行ファイルのパスも指定します。</li>
      </ol>
    </div>
  {/if}
  <div class="fields">
    <label>AssistantSeika URL<input id="seika-url" type="text" bind:value={options.assistantSeikaUrl} placeholder="http://localhost:7180" /></label>
    <label>ユーザー名<input id="seika-user" type="text" bind:value={options.assistantSeikaUsername} placeholder="SeikaServerUser" /></label>
    <label>パスワード<input type="password" autocomplete="new-password" value={draft.seikaPassword ?? ''}
      placeholder={draft.seikaPassword === '' ? '保存時に解除' : draft.seikaConfigured ? '設定済み（変更時のみ入力）' : '未設定'}
      oninput={e => draft.seikaPassword=e.currentTarget.value || undefined} /></label>
  </div>
  <div>
      <button type="button" disabled={checking} onclick={probe}>{checking ? '接続確認中…' : '接続確認・話者取得'}</button>
      {#if draft.seikaConfigured}
        <button type="button" onclick={() => draft.seikaPassword=draft.seikaPassword === '' ? undefined : ''}>{draft.seikaPassword === '' ? '解除を取り消す' : '認証を解除'}</button>
      {/if}
  </div>
  <p>接続先やユーザー名を変更した場合は、新しいパスワードと一緒に保存してから読み上げを試してください。</p>
  <div class="fields">
    <label for={id + '-seika'}>AssistantSeika.exe のパス
      <input id={id + '-seika'} type="text" autocorrect="off" spellcheck="false"
        aria-describedby={id + '-paths'} bind:value={options.assistantSeikaPath} />
    </label>
    <label for={id + '-voice'}>VOICEROID2（VoiceroidEditor.exe）のパス
      <input id={id + '-voice'} type="text" autocorrect="off" spellcheck="false"
        aria-describedby={id + '-paths'} bind:value={options.voiceroid2Path} />
    </label>
    <label for={id + '-ctl'}>SeikaCtl.exe のパス
      <input id={id + '-ctl'} type="text" autocorrect="off" spellcheck="false"
        aria-describedby={id + '-paths'} bind:value={options.seikaCtlPath} />
    </label>
  </div>
  <p id={id + '-paths'}>実行ファイルのフルパスを指定します。空欄のアプリは手動で起動してください。SeikaCtl.exe が空欄の場合は、指定した AssistantSeika.exe と同じフォルダーから自動検出します。設定は保存後に適用されます。</p>
  <div class="fields">
    {#each [options, row] as target, index}
      <label>{index ? '結月ゆかり' : '全体'} AssistantSeika CID
        <input id={'seika-cid-' + index} type="text" inputmode="numeric" role="spinbutton"
          aria-valuemin={0} aria-valuemax={maxCid}
          aria-valuenow={Number.isFinite(target.assistantSeikaCid) ? target.assistantSeikaCid : undefined}
          aria-valuetext={Number.isNaN(target.assistantSeikaCid) ? cidText[index] : undefined}
          placeholder={index ? '全体に従う' : '未選択'}
          value={Number.isNaN(target.assistantSeikaCid) ? cidText[index] : target.assistantSeikaCid ?? ''}
          oninput={e => setCid(target, index, e.currentTarget.value)}
          onkeydown={e => stepCid(target, index, e)} />
      </label>
    {/each}
  </div>
  <button type="button" onclick={() => row.assistantSeikaCid=null}>ゆかりの声を全体に従う</button>
  <p role="status">{status}</p>
  {#if results?.length}
    {#if [options.assistantSeikaCid,row.assistantSeikaCid].some(cid => cid != null && !results?.some(s => s.cid === cid))}
      <p>指定した CID は一覧にありません。現在の値は保持しています。</p>
    {/if}
    <div class="speakers">
      {#each results as speaker (speaker.cid)}
        <div><span>{speaker.name}{speaker.prod ? '（' + speaker.prod + '）' : ''} — CID {speaker.cid}</span>
          <button type="button" aria-label={speaker.name + 'を全体に設定'} onclick={() => options.assistantSeikaCid=speaker.cid}>全体に設定</button>
          <button type="button" aria-label={speaker.name + 'をゆかりに設定'} onclick={() => row.assistantSeikaCid=speaker.cid}>ゆかりに設定</button></div>
      {/each}
    </div>
  {/if}
  {#if !validCid(row.assistantSeikaCid) || !validCid(options.assistantSeikaCid)}<p role="alert">CID は 0〜4294967295 の整数です。</p>{/if}
  <details>
    <summary>合成時の効果{#if effectsInvalid} 要確認{/if}</summary>
    <p>空欄は製品の既定値</p>
    <div class="fields">
      {#each effects as [key,label]}
        <div class="effect">
          <label>{label}
            <!-- badInput では value が空文字になる。NaN の表示に空文字を使い、編集中の入力を上書きしない。 -->
            <input id={'seika-' + key} type="number" min="0" step="any" placeholder="既定"
              value={Number.isNaN(options.assistantSeikaEffects[key]) ? '' : options.assistantSeikaEffects[key] ?? null}
              oninput={e => {
                const input = e.currentTarget;
                options.assistantSeikaEffects[key] = input.value === '' && !input.validity.badInput ? null : input.valueAsNumber;
              }} />
          </label>
          <button type="button" aria-label={(key==='speed' ? '話速' : label)+'を既定に戻す'} onclick={() => options.assistantSeikaEffects[key]=null}>既定</button>
        </div>
      {/each}
    </div>
  </details>
  {@render children?.()}
</fieldset>
<style>
  summary {
    cursor: pointer; min-height: 28px; line-height: 28px; font-weight: 600;
    color: var(--tts-summary-accent, #7fc8ff);
    background: color-mix(in srgb, var(--tts-summary-accent, #7fc8ff) 12%, transparent);
    border: 1px solid color-mix(in srgb, var(--tts-summary-accent, #7fc8ff) 40%, transparent);
    border-radius: 4px;
    padding: 2px 8px;
    margin-block: 4px;
  }
  summary:hover, details[open] > summary {
    background: color-mix(in srgb, var(--tts-summary-accent, #7fc8ff) 20%, transparent);
  }
  .effect {display:grid;grid-template-columns:minmax(0,1fr) auto;gap:8px;align-items:end}
  fieldset { font-size:12px;line-height:1.35;overflow-wrap:anywhere;min-width:0; margin:6px 0; padding:8px 10px; border:1px solid color-mix(in srgb,currentColor 25%,transparent); border-radius:6px; }
  legend {font-weight:600;padding-inline:6px}
  .seika-guide {
    margin-bottom: 6px;
    padding: 6px 8px;
    border-radius: 4px;
    background: color-mix(in srgb, currentColor 6%, transparent);
    font-size: 12px;
    line-height: 1.4;
  }
  .seika-guide ol { margin: 3px 0 0; padding-inline-start: 1.5em; }
  .seika-guide li + li { margin-top: 2px; }
  .fields {display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,180px),1fr));gap:6px;align-items:end;margin-block:4px}
  label {display:grid;gap:3px;min-width:0}
  input,button {box-sizing:border-box;min-height:28px;max-width:100%;font:inherit;color:inherit;background:color-mix(in srgb,currentColor 6%,transparent);border:1px solid color-mix(in srgb,currentColor 60%,transparent);border-radius:4px;padding:3px 7px;min-width:28px}
  button {cursor:pointer;margin-inline-end:4px;padding:3px 8px;min-width:28px}
  button:disabled {cursor:default;opacity:.6}
  summary:focus-visible,button:focus-visible,input:focus-visible {outline:2px solid currentColor;outline-offset:2px}
  button:hover:not(:disabled) {background:color-mix(in srgb,currentColor 14%,transparent)}
  p {font-size:11px;margin:3px 0;line-height:1.35}
  .speakers {max-height:220px;overflow:auto}
  .speakers div {display:flex;gap:6px;flex-wrap:wrap;padding:4px 0;align-items:center}
  span {flex:1;overflow-wrap:anywhere}
</style>
