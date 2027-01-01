import { writePsd } from 'ag-psd'
import { expect, test, type Locator, type Page } from '@playwright/test'

const names = ['ずんだもん', '四国めたん', '春日部つむぎ', '結月ゆかり', 'No.7', '東北ずん子', 'もち子さん', '雨晴はう']
const chars = ['zundamon', 'metan', 'tsumugi', 'yukari', 'no7', 'zunko', 'mochiko', 'hau'] as const
const credential = 'acceptance-only: password '
const model = 'e965d07b-3775-45ee-ab47-78670d6e5f75'
const backendLabels = { voicevox: /VOICEVOX/, bouyomi: /棒読みちゃん/, assistantSeika: /AssistantSeika/, webSpeech: /Web Speech/, none: /なし|無効/ }
type Backend = keyof typeof backendLabels
type Invocation = { command: string, args: Record<string, unknown> }
type AudioObservation = { src: string, volume: number, plays: number }

let psdDependency: Promise<void> | undefined

async function preparePsdWorker(url: string) {
  // Vite discovers dependencies inside a Worker on first use. Wait for optimization
  // before opening the fixture so a dev-server reload cannot discard its settings state.
  const source = await fetch(new URL('/src/mascot/psd/decode.ts', url)).then(res => res.text())
  const dependency = source.match(/"([^"]*[/]ag-psd\.js\?[^"]+)"/)?.[1]
  if (!dependency) throw new Error('Vite did not resolve the PSD Worker dependency')
  const response = await fetch(new URL(dependency, url))
  if (!response.ok) throw new Error('Vite could not optimize the PSD Worker dependency')
  await response.arrayBuffer()
}

async function calls(page: Page, command?: string): Promise<Invocation[]> {
  return page.evaluate(command => {
    const fixture = (window as any).__yukariFixture
    return fixture.calls.filter((entry: Invocation) => !command || entry.command === command)
  }, command)
}

async function fixture(page: Page, backend: Backend, enabled = true, seikaConfigured = false) {
  const url = process.env.FAST_COMMENT_SETTINGS_FIXTURE_URL
  if (!url) throw new Error('FAST_COMMENT_SETTINGS_FIXTURE_URL must point to the settings browser fixture')
  const config = {
    tts: { backend, enabled: true, options: {
      voicevoxUrl: 'http://127.0.0.1:50021', voicevoxSpeaker: 8,
      bouyomiHost: '127.0.0.1', bouyomiPort: 50001, bouyomiVoice: 3,
      assistantSeikaUrl: 'http://127.0.0.1:7180', assistantSeikaUsername: 'SeikaServerUser',
      assistantSeikaCid: 0, assistantSeikaEffects: { speed: null, volume: 0, pitch: null, intonation: null },
      masterVolume: 1,
    } },
    mascot: { expressionsEnabled: true, characters: Object.fromEntries(chars.map(character => [character, {
      enabled: character === 'yukari' && enabled,
      alwaysOnTop: true, flipX: false, showOnStartup: false,
    }])) },
    live2d: { modelIds: { zundamon: null, metan: null, tsumugi: null, yukari: null, no7: null, zunko: null, mochiko: null, hau: null } },
    channels: [{ key: 'youtube:fixture', platform: 'youtube', title: '受け入れ配信枠',
      overrides: { ttsVoice: { voicevoxSpeaker: 8, bouyomiVoice: 3, assistantSeikaCid: 0 } } }],
  }
  await (psdDependency ??= preparePsdWorker(url))
  const bytes = writePsd({ width: 2, height: 2, children: [] })
  await page.route(`http://live2d.localhost/models/${model}/fixture.psd`, route => route.fulfill({
    body: Buffer.from(bytes), contentType: 'application/octet-stream', headers: { 'access-control-allow-origin': '*' },
  }))
  await page.addInitScript(() => {
    const current = navigator.userAgent
    Object.defineProperty(navigator, 'userAgent', { get: () => current + ' Windows' })
  })
  await page.addInitScript(({ config, chars, model, seikaConfigured }) => {
    const win = window as any
    let revision = 1
    let epoch = 1
    let seq = 0
    let nextCallback = 0
    let nextListener = 0
    const callbacks = new Map<number, (value: any) => void>()
    const events = new Map<number, { name: string, callback: number }>()
    const invocations: Invocation[] = []
    const probes: { resolve: (value: unknown) => void, reject: (error: unknown) => void }[] = []
    const audio: { state: AudioObservation, element: EventTarget }[] = []
    const visibility: Record<string, boolean> = {}
    const models = [{ id: model, name: '結月ゆかり PSD fixture', kind: 'psd', psd: 'fixture.psd', files: { 'fixture.psd': 'fixture-digest' } }]
    const listener = {
      platform: 'youtube', authorId: 'viewer', authorName: '受け入れリスナー', displayName: '受け入れリスナー',
      ttsVoice: { voicevoxSpeaker: 8, bouyomiVoice: 3, webSpeechVoice: 'fixture-web', assistantSeikaCid: 0 },
    }
    const state = () => ({ config: structuredClone(config), revision, epoch,
      previewSync: { epoch, seq }, warnings: [], protectedOAuth: [], assistantSeikaPasswordConfigured: seikaConfigured })
    const snapshot = (character: typeof chars[number]) => ({
      character, ...(config.mascot.characters[character]), visible: visibility[character] ?? false, expressionsEnabled: true,
      expressionEpoch: 0, generation: 1, stateRevision: revision, modelId: config.live2d.modelIds[character],
    })
    const emit = (event: string, payload: unknown) => {
      for (const [id, entry] of events) {
        if (entry.name === event) callbacks.get(entry.callback)?.({ event, id, payload })
      }
    }
    win.__yukariFixture = { calls: invocations, config, audio, emit, probes, listener }
    win.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: (_event: string, id: number) => events.delete(id) }
    win.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
      transformCallback(callback: (value: unknown) => void, once: boolean) {
        const id = ++nextCallback
        callbacks.set(id, value => {
          if (once) callbacks.delete(id)
          callback(value)
        })
        return id
      },
      unregisterCallback: (id: number) => callbacks.delete(id),
      convertFileSrc: (path: string) => path,
      async invoke(command: string, args: Record<string, any> = {}) {
        invocations.push({ command, args: structuredClone(args) })
        switch (command) {
          case 'plugin:event|listen': {
            const id = ++nextListener
            events.set(id, { name: args.event, callback: args.handler })
            return id
          }
          case 'plugin:event|unlisten': events.delete(args.eventId); return null
          case 'get_config': return state()
          case 'update_config': {
            const input = structuredClone(args.newConfig)
            for (const key of ['assistantSeikaPath', 'voiceroid2Path', 'seikaCtlPath']) {
              if (typeof input.tts?.options?.[key] === 'string') input.tts.options[key] = input.tts.options[key].trim()
            }
            Object.assign(config, input)
            revision++
            return { ...state(), assistantSeikaPasswordConfigured: Boolean(args.assistantSeikaPassword) }
          }
          case 'preview_config':
            seq = args.seq
            return { epoch, seq, revision, appliedPatch: args.patch, warnings: [] }
          case 'clear_config_preview':
            seq = args.seq
            return { epoch, seq, revision, appliedPatch: {}, warnings: [] }
          case 'probe_assistant_seika': return new Promise((resolve, reject) => probes.push({ resolve, reject }))
          case 'probe_tts_engine': return { version: 'fixture', speakers: [{ id: 8, name: 'fixture VOICEVOX' }] }
          case 'mascot_snapshot': return { windows: chars.map(snapshot), voicevoxSpeakerIds: { zundamon: 3, metan: 2, tsumugi: 8, no7: 29, zunko: 107, mochiko: 20, hau: 10 } }
          case 'mascot_set_enabled': {
            const character = args.character as typeof chars[number]
            config.mascot.characters[character].enabled = args.enabled
            revision++
            return { revision, snapshot: snapshot(character) }
          }
          case 'mascot_set_visible': {
            const character = args.character as typeof chars[number]
            visibility[character] = args.visible
            revision++
            return snapshot(character)
          }
          case 'live2d_status': return { sdk: 'missing', models, modelIds: config.live2d.modelIds, knownModels: [] }
          case 'live2d_select_model': {
            config.live2d.modelIds[args.character as typeof chars[number]] = args.modelId
            revision++
            return { revision, modelIds: config.live2d.modelIds }
          }
          case 'list_listeners':
          case 'get_listeners': return [listener]
          case 'get_listener': return listener
          case 'set_listener_voice':
            Object.assign(listener, { ttsVoice: args.voice })
            emit('listener-updated', listener)
            return listener
          case 'set_channel_overrides':
            config.channels[0].overrides = args.overrides
            return { revision: ++revision, channels: config.channels }
          case 'get_comments':
          case 'list_comments': return []
          case 'tts_speak_text':
          case 'mascot_tts_playback': return null
          default: return undefined
        }
      }
    }
    win.Audio = class extends EventTarget {
      state: AudioObservation
      currentTime = 0
      duration = 1
      paused = true
      onplaying: (() => void) | null = null
      onended: (() => void) | null = null
      constructor(src = '') {
        super()
        this.state = { src, volume: 1, plays: 0 }
        audio.push({ state: this.state, element: this })
      }
      get volume() { return this.state.volume }
      set volume(value: number) { this.state.volume = value }
      get src() { return this.state.src }
      set src(value: string) { this.state.src = value }
      async play() {
        this.state.plays++
        this.paused = false
        this.dispatchEvent(new Event('playing'))
        this.onplaying?.()
      }
      pause() { this.paused = true }
      load() {}
    }
  }, { config, chars, model, seikaConfigured })
  await page.goto(url)
}

function button(page: Page, name: string | RegExp) {
  return page.getByRole('button', { name })
}

async function openSettings(page: Page) {
  await button(page, /^設定$/).click()
}

async function selectBackend(page: Page, backend: Backend) {
  const select = page.getByRole('combobox', { name: /バックエンド|読み上げ方式/ })
  await select.selectOption(backend)
  await expect(select.locator('option:checked')).toHaveText(backendLabels[backend])
}

async function openEngine(page: Page, backend: Backend) {
  const tts = page.locator('#settings-tts')
  if (await tts.getByRole('tablist').isVisible()) await tts.locator('#tts-engine-tab-' + backend).click()
  await expect(tts.locator('[data-tts-engine="' + backend + '"]')).toBeVisible()
}

const setupDialog = (page: Page) => page.getByRole('dialog', { name: '結月ゆかりのセットアップ' })

function cid(page: Page | Locator) {
  return page.getByRole('spinbutton', { name: /AssistantSeika CID|Seika CID|^CID$/ })
}

function mascotRow(page: Page, character: typeof chars[number] = 'yukari') {
  return page.locator(`[data-mascot-character="${character}"]`)
}

async function openMascotRow(page: Page, character: typeof chars[number] = 'yukari') {
  const row = mascotRow(page, character)
  const toggle = row.locator('#mascot-toggle-' + character)
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click()
  return row
}

async function setup(page: Page) {
  await (await openMascotRow(page)).locator('#setup-yukari').click()
}
const urlInput = (page: Page | Locator) => page.getByLabel(/AssistantSeika URL|接続 URL|^URL$/i)
const username = (page: Page | Locator) => page.getByLabel(/ユーザー名/)
const password = (page: Page | Locator) => page.getByLabel(/パスワード/)
const bouyomiVoice = (page: Page) => page.getByRole('spinbutton', { name: /棒読み.*声質|^声質$/ })
const probeButton = (page: Page | Locator) => page.getByRole('button', { name: /接続確認/ })
const saveButton = (page: Page) => button(page, /^保存$|^適用$/)
const cancelButton = (page: Page) => button(page, /^取消$|^キャンセル$/)

async function resolveProbe(page: Page, request: number, payload: unknown, error = false) {
  await page.evaluate(({ request, payload, error }) => {
    const probe = (window as any).__yukariFixture.probes[request]
    if (error) probe.reject(payload)
    else probe.resolve(payload)
  }, { request, payload, error })
}

test('settings_yukari_shows_first_run_guide_after_enabling_without_moving_focus', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 840 })
  await fixture(page, 'voicevox', false)
  await openSettings(page)
  const enabled = page.getByRole('checkbox', { name: '結月ゆかりを有効にする' })
  const openGuide = button(page, '導入ガイドを開く')
  const dialog = setupDialog(page)
  await expect(openGuide).toHaveCount(0)

  await enabled.press('Space')
  await expect(enabled).toBeChecked()
  await expect(enabled).toBeFocused()
  const row = mascotRow(page)
  const visibilityToggle = row.locator('#mascot-visible-yukari')
  const toggle = row.locator('#mascot-toggle-yukari')
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await expect(openGuide).toBeHidden()
  await expect(visibilityToggle).toBeEnabled()
  await page.keyboard.press('Tab')
  await expect(visibilityToggle).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(toggle).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(openGuide).toBeVisible()
  await expect(dialog).toHaveCount(0)
  await openGuide.press('Enter')
  await expect(dialog).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(openGuide).toBeFocused()

  await openGuide.press('Enter')
  const guide = dialog.getByRole('note')
  await expect(guide).toBeVisible()
  await expect(guide).toContainText('AssistantSeika 初回導入ガイド（VOICEROID2 連携）')
  await expect(guide.getByRole('listitem')).toHaveCount(3)
  expect(await guide.evaluate(el => el.scrollWidth - el.clientWidth)).toBe(0)
  await expect(dialog.locator('summary')).toHaveText('合成時の効果')
  await toggle.evaluate((element: HTMLButtonElement) => element.click())
  await expect(toggle).toBeFocused()
  await expect(dialog).toHaveCount(0)
})

test('settings_yukari_hides_first_run_guide_when_seika_is_configured', async ({ page }) => {
  await fixture(page, 'voicevox', true, true)
  await openSettings(page)
  await expect(page.getByRole('checkbox', { name: '結月ゆかりを有効にする' })).toBeChecked()
  await openMascotRow(page)
  await expect(button(page, '導入ガイドを開く')).toHaveCount(0)
  await setup(page)
  const dialog = setupDialog(page)
  await expect(password(dialog)).toHaveAttribute('placeholder', '設定済み（変更時のみ入力）')
  await expect(dialog.getByRole('note')).toHaveCount(0)
})

test('settings_roundtrips_seika_drafts_without_serializing_the_password', async ({ browser }) => {
  for (const backend of ['assistantSeika', 'bouyomi'] as const) {
    const page = await browser.newPage()
    await fixture(page, backend)
    await openSettings(page)
    for (const name of names) await expect(page.locator('#settings-mascot').getByText(name, { exact: true })).toBeVisible()
    await openEngine(page, 'assistantSeika')
    await expect(cid(page).first()).toHaveValue('0')
    await page.locator('#settings-tts summary').filter({ hasText: '合成時の効果' }).click()
    await expect(page.getByLabel('速度', { exact: true })).toHaveValue('')
    await password(page).fill(credential)
    if (backend === 'bouyomi') {
      await openEngine(page, 'bouyomi')
      await bouyomiVoice(page).fill('5')
      await openEngine(page, 'assistantSeika')
    }
    await cid(page).first().fill('')
    const row = await openMascotRow(page)
    await row.getByLabel(/左右反転/).check()
    await row.getByLabel(/最前面/).uncheck()
    await probeButton(page).click()
    await expect.poll(async () => (await calls(page, 'probe_assistant_seika')).at(-1)?.args.password).toBe(credential)
    const request = (await calls(page, 'probe_assistant_seika')).length - 1
    await resolveProbe(page, request, { speakers: [] })
    await expect.poll(async () => (await calls(page, 'preview_config')).length).toBeGreaterThan(0)
    expect(JSON.stringify(await calls(page, 'preview_config'))).not.toContain(credential)
    expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain(credential)
    await cancelButton(page).click()
    await openSettings(page)
    await openEngine(page, 'assistantSeika')
    await expect(password(page)).toHaveValue('')
    await expect(cid(page).first()).toHaveValue('0')
    await openMascotRow(page)
    await expect(row.getByLabel(/左右反転/)).not.toBeChecked()
    if (backend === 'bouyomi') {
      await openEngine(page, 'bouyomi')
      await expect(bouyomiVoice(page)).toHaveValue('3')
      await openEngine(page, 'assistantSeika')
    }
    await password(page).fill(credential)
    await cid(page).first().fill('14')
    if (backend === 'bouyomi') {
      await openEngine(page, 'bouyomi')
      await bouyomiVoice(page).fill('5')
      await openEngine(page, 'assistantSeika')
    }
    await page.evaluate(() => {
      const { config, emit } = (window as any).__yukariFixture
      config.live2d.modelIds.metan = 'b5e82452-27a2-4a0e-8c2a-0452831793aa'
      emit('config-updated', { config: structuredClone(config), revision: 2 })
    })
    await saveButton(page).click()
    const save = (await calls(page, 'update_config')).at(-1)?.args
    expect(save?.assistantSeikaPassword).toBe(credential)
    expect(JSON.stringify(save?.newConfig)).not.toContain(credential)
    expect(save?.newConfig).toMatchObject({
      tts: { backend, options: { assistantSeikaCid: 14, ...(backend === 'bouyomi' ? { bouyomiVoice: 5 } : {}) } },
      live2d: { modelIds: { metan: 'b5e82452-27a2-4a0e-8c2a-0452831793aa' } },
    })
    expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain(credential)
    await page.close()
  }
})

test('settings_yukari_setup_probes_draft_and_ignores_late_response', async ({ browser }) => {
  for (const backend of ['voicevox', 'bouyomi'] as const) {
    const page = await browser.newPage()
    await fixture(page, backend)
    await openSettings(page)
    await expect(page.locator('#settings-mascot').getByText(new RegExp(`^(?:${names.join('|')})$`))).toHaveText(names)
    await setup(page)
    await urlInput(setupDialog(page)).fill('http://127.0.0.1:7181')
    await username(setupDialog(page)).fill('draft-first')
    await password(setupDialog(page)).fill('old draft password')
    await probeButton(setupDialog(page)).click()
    await urlInput(setupDialog(page)).fill('http://127.0.0.1:7182')
    await username(setupDialog(page)).fill('draft-new')
    await password(setupDialog(page)).fill('new draft password')
    await probeButton(setupDialog(page)).click()
    expect((await calls(page, 'probe_assistant_seika')).map(call => call.args)).toEqual([
      { url: 'http://127.0.0.1:7181', username: 'draft-first', password: 'old draft password' },
      { url: 'http://127.0.0.1:7182', username: 'draft-new', password: 'new draft password' },
    ])
    await resolveProbe(page, 1, { speakers: [{ cid: 12, name: '新しい話者', prod: '製品' }] })
    await expect(setupDialog(page).getByText(/新しい話者/)).toBeVisible()
    await resolveProbe(page, 0, { speakers: [{ cid: 0, name: '古い話者', prod: null }] })
    await expect(setupDialog(page).getByText(/古い話者/)).toHaveCount(0)
    await expect(setupDialog(page).getByText(/未登録|一覧にありません/)).toBeVisible()
    await expect(cid(setupDialog(page)).first()).toHaveValue('0')
    for (const [result, label, failed] of [
      [{ speakers: [] }, /話者.*0件|話者.*ありません/, false],
      [{ code: 'authFailed', message: '認証に失敗しました' }, /認証に失敗/, true],
      [{ code: 'unavailable', message: '接続できません' }, /接続できません|接続失敗/, true],
    ] as const) {
      const index = (await calls(page, 'probe_assistant_seika')).length
      await probeButton(setupDialog(page)).click()
      await resolveProbe(page, index, result, failed)
      await expect(setupDialog(page).getByText(label)).toBeVisible()
      await expect(cid(setupDialog(page)).first()).toHaveValue('0')
    }
    await page.close()
  }
})

test('settings_yukari_preview_cancel_and_scoped_commits', async ({ page }) => {
  await fixture(page, 'voicevox', false)
  await openSettings(page)
  const row = mascotRow(page)
  await row.getByRole('checkbox', { name: /有効|ON/ }).check()
  await setup(page)
  await page.locator('#settings-mascot #model-yukari').selectOption(model)
  await expect.poll(async () => (await calls(page, 'mascot_set_enabled')).at(-1)?.args).toEqual({ character: 'yukari', enabled: true })
  await expect.poll(async () => (await calls(page, 'live2d_select_model')).at(-1)?.args).toEqual({ character: 'yukari', modelId: model })
  await row.getByLabel(/最前面/).uncheck()
  await row.getByLabel(/左右反転/).check()
  await expect(setupDialog(page).getByLabel('AssistantSeika.exe のパス')).toBeVisible()
  await expect(setupDialog(page).getByLabel('VOICEROID2（VoiceroidEditor.exe）のパス')).toBeVisible()
  await cid(setupDialog(page)).last().fill('19')
  await selectBackend(page, 'assistantSeika')
  await expect.poll(async () => (await calls(page, 'preview_config')).length).toBeGreaterThan(0)
  for (const call of await calls(page, 'preview_config')) {
    const patch = call.args.patch as { mascot?: { characters?: object } }
    expect(Object.keys(patch.mascot?.characters ?? {}).filter(id => id !== 'yukari')).toEqual([])
  }
  await cancelButton(page).click()
  await expect.poll(async () => (await calls(page, 'clear_config_preview')).length).toBeGreaterThan(0)
  await openSettings(page)
  await expect(row.getByRole('checkbox', { name: /有効|ON/ })).toBeChecked()
  await openMascotRow(page)
  await expect(row.locator('#model-yukari')).toHaveValue(model)
  await expect(row.locator('#outfit-status-yukari')).toHaveText('選べる衣装がありません（PSD の既定を使用）')
  await expect(row.getByLabel(/最前面/)).toBeChecked()
  await expect(row.getByLabel(/左右反転/)).not.toBeChecked()
  await expect(page.getByRole('combobox', { name: /バックエンド|読み上げ方式/ })).toHaveValue('voicevox')
})

test('settings_seika_hybrid_shows_only_relevant_voice_fields', async ({ page }) => {
  await fixture(page, 'voicevox')
  await openSettings(page)
  for (const [backend, engine, useSeika] of [
    ['voicevox', /VOICEVOX.*話者/, true], ['bouyomi', /棒読み.*声質|^声質$/, true],
    ['assistantSeika', null, true], ['webSpeech', /Web Speech.*音声/, false], ['none', null, false],
  ] as const) {
    await selectBackend(page, backend)
    if (useSeika) {
      await openEngine(page, 'assistantSeika')
      await expect(urlInput(page).first()).toBeVisible()
    } else {
      await expect(urlInput(page)).toHaveCount(0)
      await setup(page)
      await expect(urlInput(setupDialog(page))).toBeVisible()
      await expect(setupDialog(page).getByText(/現在のバックエンド.*Seika.*使わない/)).toBeVisible()
      await setupDialog(page).getByRole('button', { name: /閉じる|戻る/ }).click()
    }
    if (engine) {
      await openEngine(page, backend)
      await expect(page.locator('[data-tts-engine="' + backend + '"]').getByLabel(engine).first()).toBeVisible()
      if (useSeika) await expect(urlInput(page)).toBeHidden()
    }
    if (backend === 'assistantSeika') await expect(bouyomiVoice(page)).toHaveCount(0)
    await button(page, /枠.*上書き|枠.*設定/).first().click()
    const dialog = page.getByRole('dialog', { name: 'この枠の設定' })
    if (engine) await expect(dialog.getByLabel(engine)).toBeVisible()
    if (useSeika) await expect(dialog.getByLabel(/Seika.*CID|^CID$/)).toHaveValue('0')
    else await expect(dialog.getByLabel(/Seika.*CID|^CID$/)).toHaveCount(0)
    if (backend === 'assistantSeika') {
      await expect(dialog.getByLabel(/VOICEVOX.*話者|棒読み.*声質/)).toHaveCount(0)
    }
    await dialog.getByRole('button', { name: /保存|適用/ }).click()
    expect((await calls(page, 'set_channel_overrides')).at(-1)?.args.overrides).toMatchObject({
      ttsVoice: { voicevoxSpeaker: 8, bouyomiVoice: 3, assistantSeikaCid: 0 },
    })
  }
  await selectBackend(page, 'bouyomi')
  await openEngine(page, 'assistantSeika')
  await expect(urlInput(page).first()).toBeVisible()
  await mascotRow(page)
    .getByRole('checkbox', { name: /有効|ON/ }).uncheck()
  await expect(urlInput(page)).toHaveCount(0)
  await expect(bouyomiVoice(page)).toBeVisible()
  await setup(page)
  await expect(urlInput(setupDialog(page))).toBeVisible()
  await expect(cid(setupDialog(page)).first()).toHaveValue('0')
  const audioControls = page.getByRole('slider', { name: /音量/ })
  await audioControls.first().fill('0.5')
  await expect.poll(async () => JSON.stringify(await calls(page, 'preview_config'))).toContain('masterVolume')
  await button(page, /手動読み上げ/).click()
  await page.getByRole('textbox', { name: /読み上げ(文|テキスト)/ }).fill('設定画面の手動読み上げ')
  await button(page, /^読み上げ$/).click()
  await expect.poll(async () => (await calls(page, 'tts_speak_text')).at(-1)?.args.text).toBe('設定画面の手動読み上げ')
  await button(page, /読み上げ.*ON|TTS.*ON/).first().click()
  await expect.poll(async () => JSON.stringify(await calls(page, 'update_config'))).toContain('"enabled":false')
})

test('tts_audio_seika_pcm_uses_shared_live_volume', async ({ page }) => {
  await fixture(page, 'assistantSeika')
  const wav = 'UklGRiYAAABXQVZFZm10IBAAAAABAAEAQB8AAIA+AAACABAAZGF0YQIAAAAAAA=='
  const otherWav = 'UklGRiYAAABXQVZFZm10IBAAAAABAAEAQB8AAIA+AAACABAAZGF0YQIAAAAAQA=='
  await page.evaluate(([one, two]) => {
    const { emit } = (window as any).__yukariFixture
    emit('tts-audio', { utteranceId: 'b5e82452-27a2-4a0e-8c2a-0452831793aa', wavBase64: one })
    emit('tts-audio', { utteranceId: 'e965d07b-3775-45ee-ab47-78670d6e5f75', wavBase64: two })
  }, [wav, otherWav])
  const audio = (): Promise<AudioObservation[]> => page.evaluate(() =>
    (window as any).__yukariFixture.audio.map((item: { state: AudioObservation }) => item.state)
  )
  await expect.poll(async () => (await audio()).map(item => [item.plays, item.volume])).toEqual([[1, 1]])
  const volume = page.getByRole('slider', { name: /読み上げ.*音量|TTS.*音量/ })
  await volume.fill('0')
  await expect.poll(async () => (await audio()).map(item => [item.plays, item.volume])).toEqual([[1, 0]])
  expect(await page.evaluate(() => (window as any).__yukariFixture.audio[0].element.paused)).toBe(false)
  await volume.fill('0.5')
  await expect.poll(async () => (await audio()).map(item => [item.plays, item.volume])).toEqual([[1, 0.5]])
  await page.evaluate(() => {
    const { element } = (window as any).__yukariFixture.audio[0]
    element.dispatchEvent(new Event('ended'))
    element.onended?.()
  })
  await expect.poll(async () => (await audio()).map(item => [item.plays, item.volume])).toEqual([[1, 0.5], [1, 0.5]])
  expect((await audio())[0].src).not.toBe((await audio())[1].src)
  expect(await calls(page, 'tts_speak_text')).toHaveLength(0)
  expect(await calls(page, 'test_tts')).toHaveLength(0)
})

test('settings_listener_voice_shows_independent_seika_cid', async ({ page }) => {
  await fixture(page, 'bouyomi')
  await page.evaluate(() => {
    const { emit, listener } = (window as any).__yukariFixture
    emit('comment', { ...listener, id: 'user-card-test-comment', channelKey: 'youtube:fixture',
      kind: 'normal', text: 'リスナーカードを開くコメント' })
  })
  await page.getByText('受け入れリスナー', { exact: true }).first().click()
  const fields = [
    page.getByLabel(/VOICEVOX.*話者/), page.getByLabel(/棒読み.*声質/),
    page.getByLabel(/Web Speech.*音声/), cid(page),
  ]
  for (const field of fields) await expect(field).toBeVisible()
  const desired = ['11', '5', 'fixture-other-web', '0']
  const keys = ['voicevoxSpeaker', 'bouyomiVoice', 'webSpeechVoice', 'assistantSeikaCid']
  const expected = { voicevoxSpeaker: 8, bouyomiVoice: 3, webSpeechVoice: 'fixture-web', assistantSeikaCid: 0 }
  for (let index = 0; index < fields.length; index++) {
    const field = fields[index]
    const key = keys[index] as keyof typeof expected
    if (await field.evaluate(node => node.tagName === 'SELECT')) await field.selectOption(desired[index])
    else await field.fill(desired[index])
    await saveButton(page).last().click()
    Object.assign(expected, { [key]: index === 2 ? desired[index] : Number(desired[index]) })
    expect((await calls(page, 'set_listener_voice')).at(-1)?.args).toMatchObject({
      platform: 'youtube', authorId: 'viewer', voice: { ...expected },
    })
  }
  const before = (await calls(page, 'set_listener_voice')).length
  for (const bad of ['-1', '1.5', '4294967296']) {
    await cid(page).fill(bad)
    await expect(saveButton(page).last()).toBeDisabled()
    expect(await calls(page, 'set_listener_voice')).toHaveLength(before)
  }
  await cid(page).fill('')
  await saveButton(page).last().click()
  const voice = (await calls(page, 'set_listener_voice')).at(-1)?.args.voice
  expect(voice).toMatchObject({ voicevoxSpeaker: 11, bouyomiVoice: 5, webSpeechVoice: 'fixture-other-web' })
  expect((voice as Record<string, unknown>).assistantSeikaCid ?? null).toBeNull()
})

test('SEIKA-PATHS local paths stay in the draft until full save', async ({ page }) => {
  await fixture(page, 'assistantSeika')
  await openSettings(page)
  await openEngine(page, 'assistantSeika')
  const panel = page.locator('#settings-tts')
  const seika = panel.getByLabel('AssistantSeika.exe のパス', { exact: true })
  const voice = panel.getByLabel('VOICEROID2（VoiceroidEditor.exe）のパス', { exact: true })
  const path = '  C:\\音 声\\' + '長い名前 '.repeat(25) + '\\AssistantSeika.exe  '
  const editor = 'C:\\音声 製品\\VoiceroidEditor.exe'
  const ctl = panel.getByLabel('SeikaCtl.exe のパス', { exact: true })
  const control = '  C:\\別 フォルダー\\SeikaCtl.exe  '
  await expect(ctl).toHaveAccessibleDescription(/フルパス.*自動検出.*保存後/)
  for (const field of [seika, voice, ctl]) {
    await expect(field).toHaveValue('')
    await expect(field).toHaveAccessibleDescription(/空欄のアプリは手動.*保存後/)
  }
  await seika.fill(path)
  await voice.fill(editor)
  await ctl.fill(control)
  for (const width of [320, 1080]) {
    await page.setViewportSize({ width, height: 820 })
    for (const theme of ['light', 'dark']) {
      const appearance = page.locator('#appearance-theme')
      if (!await appearance.isVisible()) await button(page, /^外観$/).click()
      await appearance.selectOption(theme)
      await expect(page.locator('.settings[data-theme="' + theme + '"]')).toBeVisible()
      await seika.focus()
      await page.keyboard.press('Tab')
      await expect(voice).toBeFocused()
      await expect(voice).toHaveCSS('outline-style', 'solid')
      await page.keyboard.press('Tab')
      await expect(ctl).toBeFocused()
      await expect(ctl).toHaveCSS('outline-style', 'solid')
      const a = (await seika.boundingBox())!
      const b = (await voice.boundingBox())!
      for (const box of [a, b, (await ctl.boundingBox())!]) {
        expect(box.height).toBeGreaterThanOrEqual(28)
        expect(box.x).toBeGreaterThanOrEqual(0)
        expect(box.x + box.width).toBeLessThanOrEqual(width)
      }
      if (width === 320) expect(b.y).toBeGreaterThan(a.y)
      else expect(b.x).toBeGreaterThan(a.x)
    }
  }
  await probeButton(panel).click()
  await resolveProbe(page, 0, { speakers: [] })
  await panel.getByRole('button', { name: /テスト読み上げ|試しに読み上げ|読み上げテスト/ }).click()
  await expect.poll(async () => (await calls(page, 'test_tts')).length).toBe(1)
  expect(JSON.stringify(await calls(page))).not.toMatch(/assistantSeikaPath|voiceroid2Path|seikaCtlPath|launch_seika/)
  await cancelButton(page).click()
  await openSettings(page)
  await openEngine(page, 'assistantSeika')
  await expect(seika).toHaveValue('')
  await expect(voice).toHaveValue('')
  await expect(ctl).toHaveValue('')
  await seika.fill(path)
  await voice.fill(editor)
  await ctl.fill(control)
  await saveButton(page).click()
  await expect.poll(async () => (await calls(page, 'update_config')).at(-1)?.args.newConfig)
    .toMatchObject({ tts: { options: { assistantSeikaPath: path, voiceroid2Path: editor, seikaCtlPath: control } } })
  await openEngine(page, 'assistantSeika')
  await expect(seika).toHaveValue(path.trim())
  await expect(voice).toHaveValue(editor)
  await expect(ctl).toHaveValue(control.trim())
})

test('new mascot model selections survive preview cancellation independently', async ({ page }) => {
  await fixture(page, 'voicevox', false)
  await openSettings(page)
  for (const character of chars.slice(4)) {
    const row = await openMascotRow(page, character)
    await row.getByLabel(/を有効にする/).check()
    await row.locator('#model-' + character).selectOption(model)
    await expect.poll(async () => (await calls(page, 'live2d_select_model')).at(-1)?.args).toEqual({ character, modelId: model })
    await row.getByLabel(/左右反転/).check()
    await row.getByLabel(/最前面/).uncheck()
    await expect.poll(async () => (await calls(page, 'preview_config')).at(-1)?.args.patch).toMatchObject({
      mascot: { characters: { [character]: { flipX: true, alwaysOnTop: false } } },
    })
  }
  await cancelButton(page).click()
  await openSettings(page)
  for (const character of chars.slice(4)) {
    const row = await openMascotRow(page, character)
    await expect(row.getByLabel(/左右反転/)).not.toBeChecked()
    await expect(row.getByLabel(/最前面/)).toBeChecked()
    await expect(row.getByLabel(/を有効にする/)).toBeChecked()
    await expect(row.locator('#model-' + character)).toHaveValue(model)
  }
})

test('mascot summary visibility toggle switches state without opening details', async ({ page }) => {
  await fixture(page, 'voicevox')
  await openSettings(page)
  const row = mascotRow(page, 'yukari')
  const toggle = row.locator('#mascot-visible-yukari')
  const detailToggle = row.locator('#mascot-toggle-yukari')
  const status = row.getByRole('status').first()
  await expect(detailToggle).toHaveAttribute('aria-expanded', 'false')
  await expect(status).toHaveText('非表示')
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await expect(toggle).toHaveAttribute('aria-label', '結月ゆかりを表示する')
  await expect(toggle).toBeEnabled()

  await toggle.click()
  await expect(status).toHaveText('表示中')
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await expect(toggle).toHaveAttribute('aria-label', '結月ゆかりを非表示にする')
  await expect(detailToggle).toHaveAttribute('aria-expanded', 'false')
  await expect(row.locator('#mascot-detail-yukari')).toBeHidden()
  await expect.poll(async () => (await calls(page, 'mascot_set_visible')).at(-1)?.args).toEqual({ character: 'yukari', visible: true })

  await toggle.click()
  await expect(status).toHaveText('非表示')
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await expect(toggle).toHaveAttribute('aria-label', '結月ゆかりを表示する')
  await expect.poll(async () => (await calls(page, 'mascot_set_visible')).at(-1)?.args).toEqual({ character: 'yukari', visible: false })

  const offRow = mascotRow(page, 'zundamon')
  const offToggle = offRow.locator('#mascot-visible-zundamon')
  await expect(offRow.getByRole('status').first()).toHaveText('非表示')
  await expect(offToggle).toBeDisabled()
  await expect(offToggle).toHaveAttribute('aria-pressed', 'false')
})
