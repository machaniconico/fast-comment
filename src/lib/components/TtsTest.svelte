<script lang="ts">
  import { tick } from 'svelte';
  import { probeBouyomi, testTts, type AppConfig, type MascotId } from '../ipc';
  import { draft } from '../settingsDraft.svelte';
  import { names, slotBackend, type Engine } from '../ttsEngines';

  let { active, config, engine, paused, characters, endpoint = '' }: {
    active: boolean;
    config: AppConfig;
    engine: Engine;
    paused: boolean;
    characters: readonly { id: MascotId; name: string }[];
    endpoint?: string;
  } = $props();
  const options = $derived(config.tts.options);
  const targets = $derived(characters.filter(({ id }) => {
    const row = config.mascot.characters[id];
    return row.enabled && slotBackend(config.tts.backend, id, row) === engine;
  }));
  const reason = $derived(config.tts.enabled === false || config.tts.backend === 'none'
    ? '読み上げが無効です' : paused ? '読み上げは一時停止中です' : '');
  let character = $state<MascotId | ''>('');
  let message = $state('');
  let busy = $state(false);
  let request = 0;
  $effect(() => {
    if (character && !targets.some(t => t.id === character)) character = '';
    void character;
    void active;
    if (engine === 'assistantSeika') void draft.seikaPassword;
    void endpoint;
    void reason;
    message = '';
    busy = false;
    return () => { request++; };
  });

  async function run(probe = false) {
    if (!active || busy || (!probe && reason)) return;
    const token = ++request;
    busy = true;
    message = probe ? '接続中…' : 'キューに追加中…';
    try {
      let result: string;
      if (probe) {
        await probeBouyomi(options.bouyomiHost ?? '127.0.0.1', options.bouyomiPort ?? 50001);
        result = '棒読みちゃんに接続できました';
      } else {
        await tick();
        await draft.flush();
        if (token !== request) return;
        result = await testTts(engine, character || undefined);
      }
      if (token === request) message = result;
    } catch (error) {
      if (token !== request) return;
      const detail = error instanceof Error ? error.message : String(error);
      message = detail === 'targetUnavailable' ? '対象のキャラと割当を確認してください' : detail;
    } finally {
      if (token === request) busy = false;
    }
  }
</script>

<div class="test">
  {#if engine === 'bouyomi'}
    <button type="button" aria-disabled={busy} onclick={() => run(true)}>棒読みちゃんに接続して確認</button>
  {/if}
  <label>{names[engine]}のテスト対象
    <select bind:value={character}>
      <option value="">共通の声</option>
      {#each targets as target (target.id)}
        <option value={target.id}>{target.name}の声</option>
      {/each}
    </select>
  </label>
  <button type="button" disabled={!!reason} aria-disabled={busy} onclick={() => run()}>テスト読み上げ</button>
  <span role="status">{message || reason}</span>
</div>

<style>
  .test { display:flex; flex-wrap:wrap; align-items:end; gap:6px; margin-block:6px; font-size:12px; line-height:1.35; }
  label { display:grid; gap:3px; min-width:0; }
  select, button { box-sizing:border-box; font:inherit; min-height:28px; min-width:28px; padding:3px 7px;
    border-radius:4px; color:inherit; border:1px solid color-mix(in srgb,currentColor 60%,transparent);
    background:color-mix(in srgb,currentColor 6%,transparent); cursor:pointer; }
  button { padding:3px 8px; }
  option { background:Canvas; color:CanvasText; }
  :is(button, select):focus-visible { outline:2px solid currentColor; outline-offset:2px; }
  button:is(:disabled,[aria-disabled=true]) { opacity:.65; cursor:default; }
  button:hover:not(:disabled,[aria-disabled=true]) { background:color-mix(in srgb,currentColor 14%,transparent); }
  span { flex-basis:100%; overflow-wrap:anywhere; }
  @media(max-width:460px) { .test { display:grid; grid-template-columns:minmax(0,1fr); } }
</style>
