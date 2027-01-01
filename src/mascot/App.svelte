<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import type { MascotSnapshot } from '../lib/ipc';
  import { activeModel, mascotSnapshot, mascotWindowAction, onMascotFrame, onMascotState } from './ipc';

  import type { Model } from './live2d/contract';
  import { mountPsdModel } from './psd/runtime';
  import { mountModel } from './live2d/runtime';
  import { acceptFrame, DEFAULT_RIG, type Animation, type Rig } from './live2d/paramMapping';

  let model = $state.raw<Model | null>(null);
  let loadingModel = $state(false);
  let contextLost = $state(false);
  let canvas = $state<HTMLCanvasElement>();
  let message = $state('');
  let rig = $state.raw<Rig>(DEFAULT_RIG);
  let animation: Animation = { sequence: 0 };
  const defaultResizeInset = { right: 6, bottom: 6 };
  let resizeInset = $state.raw(defaultResizeInset);

  let snapshot = $state<MascotSnapshot>();
  const psdOutfit = $derived(snapshot?.psdOutfit ?? null);
  const defaultExpression = () => snapshot?.defaultExpression ?? 'neutral';

  $effect(() => {
    if (canvas && model) {
      const element = canvas;
      const expressionsEnabled = () => snapshot?.expressionsEnabled !== false;
      if (model.kind === 'psd') {
        const character = untrack(() => snapshot?.character);
        const dispose = mountPsdModel(element, model, () => animation,
          (reason) => { message = reason; }, (inset) => { resizeInset = inset; }, expressionsEnabled, character, defaultExpression, psdOutfit);
        return () => {
          resizeInset = defaultResizeInset;
          dispose();
        };
      }
      const lost = () => { contextLost = true; };
      const restored = () => { contextLost = false; };
      element.addEventListener('webglcontextlost', lost);
      element.addEventListener('webglcontextrestored', restored);
      const dispose = mountModel(element, model, rig, () => animation,
        (reason) => { message = reason; }, (inset) => { resizeInset = inset; }, expressionsEnabled, defaultExpression);
      return () => {
        element.removeEventListener('webglcontextlost', lost);
        element.removeEventListener('webglcontextrestored', restored);
        contextLost = false;
        resizeInset = defaultResizeInset;
        dispose?.();
      };
    }
  });
  let error = $state('');
  let touchInput = $state(false);
  let touchControls = $state(false);
  let blurred = $state(false);
  let touchControlsTimer: ReturnType<typeof setTimeout> | undefined;

  onMount(() => {
    let disposed = false;
    const unlisteners: (() => void)[] = [];
    function receive(next: MascotSnapshot) {
      if (disposed || (snapshot && next.stateRevision <= snapshot.stateRevision)) return;
      const redraw = next.generation !== snapshot?.generation;
      if (!redraw && (next.expressionsEnabled === false || next.expressionEpoch !== snapshot?.expressionEpoch)
        && animation.reaction && animation.reaction.value !== 'nod') {
        animation = { ...animation, reaction: undefined };
      }
      if (!redraw && model?.kind === 'psd' && next.psdOutfit !== snapshot?.psdOutfit) {
        // A failed decode removed the canvas. Recreate it for the new outfit.
        message = '';
      }
      snapshot = next;
      if (!redraw) return;
      animation = { sequence: 0 };
      model = null;
      if (!next.enabled || !next.visible || !next.modelId) {
        message = '';
        loadingModel = false;
        return;
      }
      message = '';
      loadingModel = true;
      void activeModel().then(active => {
        if (disposed || snapshot?.generation !== next.generation) return;
        if (active.character !== next.character || active.generation !== next.generation) return;
        const supported = active.model?.kind === 'psd' || active.sdkInstalled;
        if (!supported) message = '設定で Cubism Core を導入してください。';
        else if (!active.model) message = 'モデルが見つかりません。設定で選び直してください。';
        rig = active.rig ?? DEFAULT_RIG;
        model = supported ? active.model : null;
        loadingModel = false;
      }).catch(cause => {
        if (disposed || snapshot?.generation !== next.generation) return;
        message = String(cause);
        loadingModel = false;
      });
    }
    async function connect() {
      try {
        const stopFrames = await onMascotFrame((frame) => {
          if (!disposed && snapshot?.visible && snapshot.enabled && model && !message && !contextLost) {
            animation = acceptFrame(animation, frame, snapshot.generation, performance.now(),
              snapshot.expressionsEnabled !== false, snapshot.expressionEpoch);
          }
        });
        if (disposed) return stopFrames();
        unlisteners.push(stopFrames);
      } catch (cause) {
        if (disposed) return;
        console.warn('マスコットのアニメーションを購読できませんでした', cause);
      }
      try {
        const stopState = await onMascotState(receive);
        if (disposed) return stopState();
        unlisteners.push(stopState);
        receive(await mascotSnapshot());
      } catch (cause) {
        if (!disposed) error = `表示状態を取得できませんでした（${String(cause)}）`;
      }
    }
    function onWindowBlur() {
      blurred = true;
      const active = document.activeElement;
      if (active instanceof HTMLElement) active.blur();
      touchControls = false;
      clearTimeout(touchControlsTimer);
    }
    function onWindowFocus() {
      blurred = false;
    }
    window.addEventListener('blur', onWindowBlur);
    window.addEventListener('focus', onWindowFocus);
    unlisteners.push(() => window.removeEventListener('blur', onWindowBlur));
    unlisteners.push(() => window.removeEventListener('focus', onWindowFocus));
    void connect();
    return () => {
      disposed = true;
      clearTimeout(touchControlsTimer);
      for (const unlisten of unlisteners) unlisten();
    };
  });

  function showTouchControls(event: PointerEvent) {
    if (event.pointerType !== 'touch') return;
    touchInput = true;
    touchControls = true;
    clearTimeout(touchControlsTimer);
    touchControlsTimer = setTimeout(() => { touchControls = false; }, 3000);
  }

  async function act(action: Parameters<typeof mascotWindowAction>[0], edge?: 'SouthEast') {
    error = '';
    try {
      await mascotWindowAction(action, edge);
    } catch (cause) {
      error = `ウィンドウを操作できませんでした（${String(cause)}）`;
    }
  }

  function activateControl(event: MouseEvent & { currentTarget: HTMLButtonElement }, action: 'toggle_pin' | 'toggle_flip' | 'hide') {
    if (event.detail > 0) event.currentTarget.blur();
    void act(action);
  }
</script>

<main class:touch-input={touchInput} class:touch-controls={touchControls} class:blurred
  onpointerdown={showTouchControls}
  onpointermove={(event) => {
    if (event.pointerType !== 'touch') {
      touchInput = false;
      blurred = false;
    }
  }}>
  <header>
    <div class="drag" role="presentation" title="ドラッグして移動"
      onpointerdown={(event) => { if (event.button === 0) void act('drag'); }}>
      <span aria-hidden="true">⠿</span>
    </div>
    <button type="button" aria-pressed={snapshot?.alwaysOnTop ?? false} disabled={!snapshot}
      onclick={(event) => activateControl(event, 'toggle_pin')}>最前面</button>
    <button type="button" aria-pressed={snapshot?.flipX ?? false} disabled={!snapshot}
      onclick={(event) => activateControl(event, 'toggle_flip')}>反転</button>
    <button type="button" onclick={(event) => activateControl(event, 'hide')}>非表示</button>
  </header>

  <div class="stage">
    {#if model && !message}
      {#key model.id + ':' + (model.kind ?? 'live2d')}
        <canvas bind:this={canvas} class:flipped={snapshot?.flipX} aria-label={model.name}></canvas>
      {/key}
    {/if}
  </div>

  <div class="messages">
    {#if contextLost}<p class="notice" role="status">WebGL の復帰を待っています…</p>{/if}
    {#if loadingModel}<p class="notice" role="status">モデルを読み込み中…</p>{/if}
    {#if snapshot?.enabled && snapshot.visible && ((!model && !loadingModel) || message)}
      <section class="notice" aria-labelledby="live2d-title">
        <h1 id="live2d-title">{model?.kind === 'psd' ? 'PSD を確認してください' : 'マスコットの設定が必要です'}</h1>
        <p>{message || '設定画面からマスコットの素材を選択してください。'}</p>
      </section>
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>

  <div class="resize" role="presentation" title="ドラッグしてサイズ変更"
    style:right={`${resizeInset.right}px`} style:bottom={`${resizeInset.bottom}px`}
    onpointerdown={(event) => { if (event.button === 0) void act('resize', 'SouthEast'); }}>
    <span aria-hidden="true"></span>
  </div>
</main>

<style>
  :global(html), :global(body) {
    margin: 0;
    background: transparent;
    color-scheme: dark;
    font-family: system-ui, sans-serif;
    color: #f8faff;
  }

  main {
    position: relative;
    height: 100dvh;
    padding: 0;
  }

  header {
    position: absolute;
    top: 6px;
    left: 50%;
    transform: translateX(-50%);
    box-sizing: border-box;
    width: fit-content;
    max-width: calc(100% - 12px);
    z-index: 2;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px;
    border-radius: 9px;
    background: #20272c;
    user-select: none;
  }

  header, .resize {
    opacity: 0;
    pointer-events: none;
  }
  main.touch-controls :is(header, .resize),
  main:has(:focus-visible) :is(header, .resize) {
    opacity: 1;
    pointer-events: auto;
  }
  @media (any-hover: hover) {
    main:not(.touch-input):not(.blurred):hover :is(header, .resize) {
      opacity: 1;
      pointer-events: auto;
    }
  }

  .drag {
    display: flex;
    align-items: center;
    align-self: stretch;
    padding-inline: 5px;
    cursor: grab;
    font-size: 0.75rem;
    white-space: nowrap;
    touch-action: none;
  }
  .drag:active { cursor: grabbing; }

  button {
    min-height: 28px;
    padding: 0 7px;
    border: 1px solid transparent;
    border-radius: 6px;
    background: transparent;
    color: inherit;
    font: inherit;
    font-size: 0.75rem;
    white-space: nowrap;
    cursor: pointer;
  }
  button:hover:not(:disabled) { background: #39454d; }
  button:active:not(:disabled) { background: #495a65; }
  button[aria-pressed="true"] { border-color: #a8d8a6; color: #c6eec2; }
  button:focus-visible { outline: 2px solid #a8d8a6; outline-offset: 1px; }
  button:disabled { opacity: 0.55; cursor: default; }

  @media (max-width: 220px) {
    header { gap: 2px; padding: 3px; max-width: calc(100% - 6px); }
    .drag { justify-content: center; min-width: 24px; padding-inline: 0; }
    button { padding-inline: 4px; }
  }
  @media (pointer: coarse) {
    button { min-height: 44px; }
    .messages { inset-block-start: 60px; }
  }

  canvas.flipped { transform: scaleX(-1); }
  .stage { position: relative; width: 100%; height: 100%; }
  canvas { position: absolute; inset: 0; width: 100%; height: 100%; }
  .messages {
    position: absolute;
    inset: 46px 0 30px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    pointer-events: none;
  }
  .notice, .error {
    box-sizing: border-box;
    width: min(calc(100% - 16px), 17rem);
    min-height: 0;
    padding: 12px;
    border: 1px solid #52615b;
    border-radius: 12px;
    background: #202923;
    overflow: auto;
    overflow-wrap: anywhere;
    pointer-events: auto;
  }
  h1 { margin: 0; font-size: 1rem; line-height: 1.5; }
  p { margin: 6px 0 0; font-size: 0.875rem; line-height: 1.6; }
  .error { margin: 0; }
  .error:only-child { margin-top: auto; }

  .resize {
    position: absolute;
    width: 24px;
    height: 24px;
    z-index: 2;
    display: grid;
    place-items: center;
    background: #20272c;
    border-radius: 6px;
    cursor: nwse-resize;
    touch-action: none;
  }
  .resize span {
    width: 9px;
    height: 9px;
    border-right: 2px solid #c6eec2;
    border-bottom: 2px solid #c6eec2;
  }
</style>
