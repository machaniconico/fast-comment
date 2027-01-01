import { expect, test, type Locator, type Page } from '@playwright/test'

const characters = {
  zundamon: 'ずんだもん',
  metan: '四国めたん',
  tsumugi: '春日部つむぎ',
  yukari: '結月ゆかり',
  no7: 'No.7',
  zunko: '東北ずん子',
  mochiko: 'もち子さん',
  hau: '雨晴はう',
} as const
type Character = keyof typeof characters
type Engine = 'voicevox' | 'bouyomi' | 'assistantSeika' | 'webSpeech'
type Invocation = { command: string, args: Record<string, unknown> }
type Deferred = { resolve: (value: unknown) => void, reject: (reason: unknown) => void }

const fixtureChannel = 'youtube:fixture'
const channelTitle = '受け入れ配信枠'
const initialVoices = { voicevoxSpeaker: 8, bouyomiVoice: 3, assistantSeikaCid: 0, webSpeechVoice: 'saved-web' }
const seikaLabel = /AssistantSeika URL|接続 URL|^URL$/i
const cidLabel = /Seika.*CID|^CID$/
const bouyomiLabel = /棒読み.*声質|^声質$/
const webLabel = /Web Speech.*音声/
const voicevoxLabel = /VOICEVOX.*話者/
const speakLabel = /テスト読み上げ|試しに読み上げ|読み上げテスト/
const accepted = '読み上げテストをキューに追加しました'

async function fixture(
  page: Page,
  options: {
    backend?: Engine | 'none',
    assignments?: Partial<Record<Character, Engine>>,
    enabled?: Character[],
    width?: number,
    theme?: 'light' | 'dark',
  } = {},
) {
  const base = process.env.FAST_COMMENT_SETTINGS_FIXTURE_URL
  if (!base) throw new Error('FAST_COMMENT_SETTINGS_FIXTURE_URL must point to the settings browser fixture')
  const { backend = 'voicevox', assignments = {}, enabled = [], width = 1080, theme = 'light' } = options
  page.setDefaultTimeout(5000)
  await page.setViewportSize({ width, height: 840 })
  await page.emulateMedia({ colorScheme: theme })
  await page.route('http://127.0.0.1:11180/**', route => route.fulfill({
    contentType: 'text/html', body: '<!doctype html>',
  }))
  const config = {
    tts: { backend, enabled: true, options: {
      voicevoxEngine: 'aivisSpeech',
      voicevoxUrl: 'http://127.0.0.1:10101', voicevoxSpeaker: 8,
      bouyomiHost: '127.0.0.1', bouyomiPort: 50001, bouyomiVoice: 3,
      assistantSeikaUrl: 'http://127.0.0.1:7180', assistantSeikaUsername: 'SeikaServerUser',
      assistantSeikaCid: 0, assistantSeikaEffects: { volume: 0 },
      webSpeechVoice: 'common-web', masterVolume: 1,
    } },
    mascot: { characters: Object.fromEntries(Object.keys(characters).map(key => {
      const id = key as Character
      return [id, {
        enabled: enabled.includes(id), showOnStartup: false, alwaysOnTop: true, flipX: false,
        ...(assignments[id] ? { ttsBackend: assignments[id] } : {}),
      }]
    })) },
    channels: [{
      key: fixtureChannel, platform: 'youtube', identifier: 'fixture', channelId: 'fixture',
      url: 'https://www.youtube.com/watch?v=fixture', title: channelTitle, enabled: true,
      overrides: { ttsVoice: initialVoices },
    }],
  }
  await page.addInitScript(config => Object.assign(window, { initialConfig: config }), config)
  await page.goto(new URL('?app', base).href)
  await expect(page.getByRole('tab', { name: '設定', exact: true })).toBeVisible()

  // Instrument the settings fixture's Tauri boundary. Keep the existing save,
  // cancel, preview and mascot flows running through the full App.
  await page.evaluate(({ accepted, fixtureChannel }) => {
    const win = window as any
    const invoke = win.__TAURI_INTERNALS__.invoke.bind(win.__TAURI_INTERNALS__)
    const calls: Invocation[] = []
    const probes: Deferred[] = []
    const speech: Deferred[] = []
    const heldPreviews: (() => void)[] = []
    const speakPreviews: unknown[] = []
    let acknowledgedPreview: unknown
    const controls = {
      calls, vox: [] as Deferred[], probes, speech, heldPreviews, speakPreviews,
      holdVox: false, holdPreview: false, holdSpeech: false, rejectSpeed: false,
    }
    win.__multiBackendTts = controls
    win.__TAURI_INTERNALS__.invoke = async (command: string, args: Record<string, any> = {}) => {
      calls.push({ command, args: structuredClone(args) })
      switch (command) {
        case 'probe_assistant_seika':
          return new Promise((resolve, reject) => probes.push({ resolve, reject }))
        case 'probe_tts_engine':
          if (controls.holdVox) return new Promise((resolve, reject) => controls.vox.push({ resolve, reject }))
          return { version: 'fixture', speakers: [{ id: 3, name: '長い話者名'.repeat(32), style: '標準' }] }
        case 'test_tts':
          speakPreviews.push(structuredClone(acknowledgedPreview))
          return controls.holdSpeech
            ? new Promise((resolve, reject) => speech.push({ resolve, reject }))
            : accepted
        case 'preview_config': {
          if (controls.rejectSpeed && args.patch.tts?.options?.voicevoxParams?.speedScale === 1.4) {
            throw { code: 'invalidTts', paths: ['tts.options.voicevoxParams.speedScale'] }
          }
          const result = await invoke(command, args)
          if (controls.holdPreview) await new Promise<void>(resolve => heldPreviews.push(resolve))
          acknowledgedPreview = result.appliedPatch
          return result
        }
        case 'set_channel_overrides': {
          const mock = win.mock
          if (args.baseRevision !== mock.revision) throw { code: 'revisionConflict' }
          if (args.key !== fixtureChannel) throw new Error('unexpected channel key')
          const channel = mock.saved.channels.find((item: { key: string }) => item.key === args.key)
          channel.overrides = structuredClone(args.overrides)
          return { revision: ++mock.revision, channels: structuredClone(mock.saved.channels) }
        }
        default: return invoke(command, args)
      }
    }
  }, { accepted, fixtureChannel })
}

function settings(page: Page) {
  return page.locator('#settings-tts')
}

async function openSettings(page: Page) {
  await page.getByRole('tab', { name: '設定', exact: true }).click()
  if (!await defaultBackend(page).isVisible()) {
    await settings(page).getByRole('button', { name: 'TTS（読み上げ）' }).click()
  }
  await expect(defaultBackend(page)).toBeVisible()
}

function defaultBackend(page: Page) {
  return settings(page).getByRole('combobox', { name: /バックエンド|読み上げ方式/ })
}

function assignment(page: Page, id: Character) {
  return settings(page).locator('#tts-assignment-' + id)
}

async function openTtsRow(page: Page, id: Character) {
  const toggle = settings(page).locator('#tts-toggle-' + id)
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click()
  return settings(page).locator(`[data-tts-character="${id}"]`)
}

async function assign(page: Page, id: Character, backend: string) {
  await openTtsRow(page, id)
  await assignment(page, id).selectOption(backend)
}

function savedAction(page: Page, name: RegExp) {
  return page.getByRole('button', { name }).filter({ visible: true })
}

function tabs(page: Page) {
  return settings(page).getByRole('tablist', { name: '読み上げエンジン' })
}

function engineTab(page: Page, engine: Engine) {
  return tabs(page).locator('#tts-engine-tab-' + engine)
}

async function openEngine(page: Page, engine: Engine) {
  const panel = settings(page).locator('[data-tts-engine="' + engine + '"]')
  await expect(panel).toBeAttached()
  if (await tabs(page).isVisible()) {
    const tab = engineTab(page, engine)
    await expect(tab).toHaveAttribute('aria-controls', 'tts-engine-panel-' + engine)
    await expect(panel).toHaveAttribute('aria-labelledby', 'tts-engine-tab-' + engine)
    await tab.click()
    await expect(tab).toHaveAttribute('aria-selected', 'true')
    await expect(settings(page).getByRole('tabpanel')).toHaveCount(1)
  }
  await expect(panel).toBeVisible()
  return panel
}

function seikaPanel(page: Page) {
  return settings(page).locator('[data-tts-engine="assistantSeika"]')
}

async function calls(page: Page, command: string): Promise<Invocation[]> {
  return page.evaluate(command => (window as any).__multiBackendTts.calls
    .filter((event: Invocation) => event.command === command), command)
}

async function latestArgs(page: Page, command: string) {
  return (await calls(page, command)).at(-1)?.args
}

async function settleDeferred(
  page: Page, type: 'probes' | 'speech' | 'vox', index: number, value: unknown, reject = false,
) {
  await page.evaluate(async ({ type, index, value, reject }) => {
    const result: Deferred = (window as any).__multiBackendTts[type][index]
    if (reject) result.reject(value)
    else result.resolve(value)
    await new Promise(requestAnimationFrame)
  }, { type, index, value, reject })
}

async function assertUniqueIds(page: Page, controls: Locator) {
  const ids = (await controls.evaluateAll(elements => elements.map(element => element.id))).filter(Boolean)
  expect(await page.evaluate(ids => ids.filter(id => document.querySelectorAll('#' + CSS.escape(id)).length > 1), ids))
    .toEqual([])
}

async function mascotRow(page: Page, id: Character) {
  const section = page.locator('#settings-mascot')
  const row = section.locator(`[data-mascot-character="${id}"]`)
  if (!await row.isVisible()) await section.locator('.section-toggle').click()
  return row
}

async function openMascotSetup(page: Page) {
  const row = await mascotRow(page, 'yukari')
  const toggle = row.locator('#mascot-toggle-yukari')
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click()
  return row.locator('#setup-yukari')
}

async function openChannelDialog(page: Page, entry: 'settings' | 'chip') {
  const action = /この枠の設定|枠.*上書き|枠.*設定/
  if (entry === 'settings') {
    await page.getByRole('button', { name: action }).filter({ visible: true }).first().click()
  } else {
    await page.getByRole('tab', { name: /コメント/ }).first().click()
    const chip = page.getByRole('button', { name: new RegExp(channelTitle) }).first()
    await expect(chip).toBeVisible()
    const chipSettings = chip.locator('..').getByRole('button', { name: action })
    if (await chipSettings.isVisible()) {
      await chipSettings.click()
    } else {
      await chip.click({ button: 'right' })
      await page.getByRole('button', { name: action }).filter({ visible: true }).first().click()
    }
  }
  const dialog = page.getByRole('dialog').last()
  await expect(dialog).toBeVisible()
  return dialog
}

test('settings_tts_shows_one_panel_per_used_engine_and_restores_hidden_values', async ({ page }) => {
  await fixture(page, { backend: 'none', enabled: Object.keys(characters) as Character[] })
  await openSettings(page)
  const tts = settings(page)
  const seika = tts.getByLabel(seikaLabel)
  const bouyomi = tts.getByRole('spinbutton', { name: bouyomiLabel })
  const voxUrl = tts.getByLabel(/VOICEVOX.*URL|AivisSpeech.*URL/)
  const quick = tts.getByRole('button', { name: /接続.*モデル取得/ })
  await expect(page.getByLabel(seikaLabel)).toHaveCount(0)
  await expect(page.getByRole('spinbutton', { name: bouyomiLabel })).toHaveCount(0)
  await expect(voxUrl).toHaveCount(0)
  await expect(quick).toBeVisible()

  await expect(tabs(page)).toHaveCount(0)
  await expect(tts.locator('[data-tts-engine]')).toHaveCount(0)
  await expect(tts.locator('[data-tts-character]')).toHaveCount(8)
  await expect(tts.getByText(/設定するエンジンがありません/)).toBeVisible()

  // The compatibility quick setting stays at the default selector.
  await quick.click()
  await expect(defaultBackend(page).locator('optgroup option[value^="voicevox:"]').first()).toBeAttached()
  await defaultBackend(page).selectOption('assistantSeika')
  await expect(tabs(page)).toHaveCount(0)
  await expect(seika).toBeVisible()
  await expect(tts.locator('[role=tabpanel]')).toHaveCount(0)
  await expect(quick).toHaveCount(0)
  await expect(defaultBackend(page).locator('optgroup option[value^="voicevox:"]')).toHaveCount(0)
  await defaultBackend(page).selectOption('bouyomi')
  await expect(quick).toHaveCount(0)
  await expect(defaultBackend(page).locator('optgroup option[value^="voicevox:"]')).toHaveCount(0)
  await defaultBackend(page).selectOption('webSpeech')
  await expect(quick).toBeVisible()

  await assign(page, 'zundamon', 'assistantSeika')
  await assign(page, 'metan', 'bouyomi')
  await assign(page, 'tsumugi', 'assistantSeika')
  await assign(page, 'yukari', 'voicevox')
  await expect(tabs(page).getByRole('tab')).toHaveText(['Web Speech', 'AssistantSeika', '棒読みちゃん', 'VOICEVOX 系'])
  await expect(tts.locator('[role=tabpanel]')).toHaveCount(4)
  await expect(tts.getByLabel(webLabel)).toBeVisible()
  await expect(seika).toBeHidden()
  await openEngine(page, 'webSpeech')
  await openEngine(page, 'voicevox')
  await expect(voxUrl).toBeVisible()
  await expect(tts.getByText(/棒読みちゃん.*(重な|同時)|(?:重な|同時).*棒読みちゃん/)).toBeVisible()

  for (const id of Object.keys(characters) as Character[]) {
    const row = await openTtsRow(page, id)
    await expect(assignment(page, id)).toHaveAccessibleName(characters[id] + 'の割当')
    await expect(row.getByText(characters[id], { exact: true })).toHaveCount(1)
    if (id !== 'yukari') {
      await expect(row.getByRole('checkbox', { name: characters[id], exact: true })).toBeVisible()
      await expect(row.getByRole('combobox', { name: characters[id] + 'のVOICEVOX話者' })).toBeVisible()
      await expect(row.getByRole('button', { name: characters[id] + 'のVOICEVOX 話者確認' })).toBeVisible()
      await expect(row.getByRole('status', { name: characters[id] + 'の接続結果' })).toBeAttached()
    }
  }
  await expect(tts.getByRole('combobox', { name: /バックエンド|読み上げ方式/ })).toHaveCount(1)
  for (const id of ['zundamon', 'yukari'] as const) {
    const row = await openTtsRow(page, id)
    await expect(row.getByText(/共通.*声|共通.*話者|共通.*CID/).first()).toBeVisible()
  }

  await openEngine(page, 'assistantSeika')
  await seika.fill('http://127.0.0.1:7201')
  await openEngine(page, 'bouyomi')
  await bouyomi.fill('6')
  await openEngine(page, 'assistantSeika')
  await expect(seika).toHaveValue('http://127.0.0.1:7201')
  await openEngine(page, 'bouyomi')
  await expect(bouyomi).toHaveValue('6')
  await (await mascotRow(page, 'zundamon')).getByRole('checkbox', { name: /有効|ON/ }).uncheck()
  await expect(seika).toHaveCount(1)
  await (await mascotRow(page, 'tsumugi')).getByRole('checkbox', { name: /有効|ON/ }).uncheck()
  await expect(page.getByLabel(seikaLabel)).toHaveCount(0)
  await (await mascotRow(page, 'tsumugi')).getByRole('checkbox', { name: /有効|ON/ }).check()
  await openEngine(page, 'assistantSeika')
  await expect(seika).toHaveValue('http://127.0.0.1:7201')
  await (await mascotRow(page, 'metan')).getByRole('checkbox', { name: /有効|ON/ }).uncheck()
  await expect(page.getByRole('spinbutton', { name: bouyomiLabel })).toHaveCount(0)
  await expect(tts.locator('#bouyomi-voice')).toHaveCount(0)
  await expect(tts.getByText(/棒読みちゃん.*(?:重な|同時)/)).toHaveCount(0)
  await (await mascotRow(page, 'metan')).getByRole('checkbox', { name: /有効|ON/ }).check()
  await openEngine(page, 'bouyomi')
  await expect(bouyomi).toHaveValue('6')
  await assertUniqueIds(page, tts.locator('[id]'))
  await openEngine(page, 'assistantSeika')
  await tts.locator('#seika-cid-0').fill('-5')

  await (await openMascotSetup(page)).click()
  const dialog = page.getByRole('dialog', { name: '結月ゆかりのセットアップ' })
  await expect(dialog.getByText(/現在のバックエンド.*Seika.*使わない/)).toBeVisible()
  await expect(seikaPanel(page)).toHaveCount(0)
  await expect(dialog.getByLabel(seikaLabel)).toHaveValue('http://127.0.0.1:7201')
  await expect(dialog.locator('#seika-cid-0')).toHaveValue('-5')
  await assertUniqueIds(page, page.locator('#settings-tts [id], [role="dialog"] [id]'))
  await tts.getByRole('button', { name: '設定を確認' }).click()
  await expect(dialog.locator('#seika-cid-0')).toBeFocused()
  await dialog.getByRole('button', { name: '閉じる' }).click()
  await expect(page.locator('#setup-yukari')).toBeFocused()
  await expect(seika).toBeVisible()
  await expect(tts.locator('#seika-cid-0')).toHaveValue('-5')
  await page.locator('#setup-yukari').click()
  await openEngine(page, 'bouyomi')
  await dialog.getByRole('button', { name: '閉じる' }).click()
  await expect(bouyomi).toBeVisible()
})

test('settings_tts_keeps_default_and_assignment_edits_independent_across_save_and_discard', async ({ page }) => {
  await fixture(page, { assignments: { zundamon: 'bouyomi', yukari: 'voicevox' }, enabled: ['zundamon', 'yukari'] })
  await openSettings(page)
  await openTtsRow(page, 'zundamon')
  const row = assignment(page, 'zundamon')
  await expect(row).toBeVisible()
  const inherit = await row.getByRole('option', { name: /既定に従う/ }).getAttribute('value')
  expect(inherit).not.toBeNull()
  for (const id of Object.keys(characters) as Character[]) {
    const options = await assignment(page, id).locator('option').evaluateAll(elements =>
      elements.map(element => (element as HTMLOptionElement).value))
    expect(options.sort()).toEqual([inherit, 'assistantSeika', 'bouyomi', 'voicevox', 'webSpeech'].sort())
  }
  await row.selectOption(inherit!)
  await expect.poll(async () => (await latestArgs(page, 'preview_config'))?.patch).toMatchObject({
    mascot: { characters: { zundamon: { ttsBackend: null } } },
  })
  await expect(defaultBackend(page)).toHaveValue('voicevox')
  expect((await latestArgs(page, 'preview_config'))?.patch).not.toHaveProperty('tts')
  const cancelled = (await calls(page, 'clear_config_preview')).length
  await savedAction(page, /^取消$|^キャンセル$|^元に戻す$/).click()
  await expect.poll(async () => (await calls(page, 'clear_config_preview')).length).toBeGreaterThan(cancelled)
  await openSettings(page)
  await openTtsRow(page, 'zundamon')
  await expect(row).toHaveValue('bouyomi')
  await expect(defaultBackend(page)).toHaveValue('voicevox')

  await row.selectOption('assistantSeika')
  await defaultBackend(page).selectOption('none')
  await expect(defaultBackend(page).locator('option:checked')).toHaveText('読み上げ無効（OFF）')
  const status = settings(page).getByRole('status').filter({ hasText: /OFF/ })
  await expect(status).toContainText(/保存/)
  await expect(status).toContainText(/発話しない|読み上げません|読み上げは行われません/)
  await expect.poll(async () => (await latestArgs(page, 'preview_config'))?.patch).toMatchObject({ tts: { backend: 'none' } })
  const writes = async () => Promise.all(['preview_config', 'update_config', 'test_tts', 'probe_tts_engine']
    .map(async command => (await calls(page, command)).length))
  const before = await writes()
  await openEngine(page, 'voicevox')
  const panel = await openEngine(page, 'assistantSeika')
  await expect(panel.getByRole('button', { name: speakLabel })).toBeDisabled()
  expect(await writes()).toEqual(before)
  await expect(settings(page).getByLabel(seikaLabel)).toBeVisible()
  await expect(page.getByRole('spinbutton', { name: bouyomiLabel })).toHaveCount(0)
  await savedAction(page, /^保存$|^適用$/).press('Enter')
  await expect.poll(() => latestArgs(page, 'update_config')).toMatchObject({
    newConfig: {
      tts: { backend: 'none', options: { voicevoxEngine: 'aivisSpeech' } },
      mascot: { characters: { zundamon: { ttsBackend: 'assistantSeika' }, yukari: { ttsBackend: 'voicevox' } } },
    },
  })
  await expect.poll(() => page.evaluate(() => (window as any).mock.saved.tts.backend)).toBe('none')
  await page.getByRole('tab', { name: /コメント/ }).first().click()
  await openSettings(page)
  await expect(defaultBackend(page)).toHaveValue('none')
  await openTtsRow(page, 'zundamon')
  await openTtsRow(page, 'yukari')
  await expect(row).toHaveValue('assistantSeika')
  await expect(assignment(page, 'yukari')).toHaveValue('voicevox')
  await expect(status).toBeVisible()
})

test('settings_tts_probe_and_speak_use_the_panel_target_and_ignore_late_results', async ({ page }) => {
  await fixture(page, { backend: 'webSpeech', enabled: ['yukari'], assignments: { yukari: 'assistantSeika' } })
  await openSettings(page)
  const panel = await openEngine(page, 'assistantSeika')
  const url = panel.getByLabel(seikaLabel)
  const probe = panel.getByRole('button', { name: /接続確認/ })
  await url.fill('http://127.0.0.1:7202')
  await probe.click()
  expect(await latestArgs(page, 'probe_assistant_seika')).toMatchObject({
    url: 'http://127.0.0.1:7202', username: 'SeikaServerUser',
  })
  await expect(probe).toBeDisabled()
  await url.fill('http://127.0.0.1:7203')
  await probe.click()
  expect(await latestArgs(page, 'probe_assistant_seika')).toMatchObject({ url: 'http://127.0.0.1:7203' })
  await settleDeferred(page, 'probes', 1, { speakers: [{ cid: 7, name: '新しい話者', prod: '製品' }] })
  await expect(panel.getByText(/新しい話者/)).toBeVisible()
  await settleDeferred(page, 'probes', 0, { speakers: [{ cid: 9, name: '古い話者', prod: null }] })
  await expect(page.getByText(/古い話者/)).toHaveCount(0)

  const target = panel.getByRole('combobox', { name: /対象|テスト.*声/ })
  await target.selectOption('yukari')
  await page.evaluate(() => { (window as any).__multiBackendTts.holdPreview = true })
  await url.fill('http://127.0.0.1:7204')
  await expect.poll(() => page.evaluate(() => (window as any).__multiBackendTts.heldPreviews.length)).toBeGreaterThan(0)
  const speak = panel.getByRole('button', { name: speakLabel })
  const canRequestWhilePreviewPending = await speak.isEnabled()
  if (canRequestWhilePreviewPending) {
    await speak.click()
    expect(await calls(page, 'test_tts')).toHaveLength(0)
  } else {
    await expect(speak).toBeDisabled()
  }
  await page.evaluate(() => {
    const fixture = (window as any).__multiBackendTts
    fixture.holdPreview = false
    fixture.heldPreviews.splice(0).forEach((release: () => void) => release())
  })
  if (!canRequestWhilePreviewPending) await speak.click()
  await expect.poll(() => latestArgs(page, 'test_tts')).toEqual({ backend: 'assistantSeika', character: 'yukari' })
  expect(await page.evaluate(() => (window as any).__multiBackendTts.speakPreviews.at(-1)))
    .toMatchObject({ tts: { options: { assistantSeikaUrl: 'http://127.0.0.1:7204' } } })
  await expect(panel.getByText(accepted, { exact: true })).toBeVisible()
  await target.selectOption({ label: '共通の声' })
  await speak.click()
  await expect.poll(() => latestArgs(page, 'test_tts')).toEqual({ backend: 'assistantSeika' })

  await probe.click()
  await page.evaluate(() => { (window as any).__multiBackendTts.holdSpeech = true })
  await speak.click()
  await expect.poll(() => page.evaluate(() => (window as any).__multiBackendTts.speech.length)).toBe(1)
  await openEngine(page, 'webSpeech')
  await openEngine(page, 'assistantSeika')
  await expect(probe).toBeEnabled()
  await expect(speak).toBeEnabled()
  await settleDeferred(page, 'probes', 2, { speakers: [{ cid: 5, name: '切替前の話者' }] })
  await settleDeferred(page, 'speech', 0, '切替前の失敗', true)
  await expect(panel.getByText(/切替前|接続確認中|キューに追加中/)).toHaveCount(0)
  await probe.click()
  await speak.click()
  await expect.poll(() => page.evaluate(() => (window as any).__multiBackendTts.speech.length)).toBe(2)
  await assign(page, 'yukari', 'webSpeech')
  await expect(settings(page).getByLabel(seikaLabel)).toHaveCount(0)
  await settleDeferred(page, 'probes', 3, { speakers: [{ cid: 5, name: '非表示後の話者' }] })
  await settleDeferred(page, 'speech', 1, '非表示後の読み上げ失敗', true)
  await assign(page, 'yukari', 'assistantSeika')
  await openEngine(page, 'assistantSeika')
  await expect(seikaPanel(page).getByLabel(seikaLabel)).toHaveValue('http://127.0.0.1:7204')
  await expect(page.getByText(/非表示後の話者/)).toHaveCount(0)
  await expect(page.getByText(/非表示後の読み上げ失敗/)).toHaveCount(0)
  expect(await calls(page, 'update_config')).toHaveLength(0)
})

test('settings_tts_retires_only_the_hidden_voicevox_probe', async ({ page }) => {
  await fixture(page, { backend: 'bouyomi', enabled: ['yukari'], assignments: { yukari: 'voicevox' } })
  await openSettings(page)
  const tts = settings(page)
  const vox = await openEngine(page, 'voicevox')
  await page.evaluate(() => { (window as any).__multiBackendTts.holdVox = true })
  const probe = vox.getByRole('button', { name: '接続・話者取得' })
  await probe.click()
  await expect(probe).toBeDisabled()
  await openEngine(page, 'bouyomi')
  await openEngine(page, 'voicevox')
  await expect(probe).toBeEnabled()
  await settleDeferred(page, 'vox', 0, { speakers: [{ id: 77, name: '古いモデル', style: '標準' }] })
  await expect(vox.locator('#tts-voicevox-speaker-select')).toHaveCount(0)

  const row = await openTtsRow(page, 'zundamon')
  await row.locator('.row-probe').click()
  await expect(row.getByRole('status')).toHaveText('接続中…')
  await row.locator('#tts-toggle-zundamon').click()
  await expect(row.locator('.tts-mascot-probe-status')).toBeHidden()
  await openEngine(page, 'bouyomi')
  await settleDeferred(page, 'vox', 1, { speakers: [{ id: 3, name: '行の話者', style: '標準' }] })
  await openTtsRow(page, 'zundamon')
  await expect(row.getByRole('status')).toHaveText('接続OK')
  await expect(row.locator('.row-voice')).toContainText('行の話者')

  await defaultBackend(page).selectOption('webSpeech')
  await tts.locator('#tts-voicevox-probe').click()
  await openEngine(page, 'voicevox')
  await settleDeferred(page, 'vox', 2, { speakers: [{ id: 8, name: '共通モデル', style: '標準' }] })
  await expect(defaultBackend(page)).toContainText('共通モデル')
  await expect(row.locator('.row-voice')).toContainText('行の話者')
  await assign(page, 'yukari', 'assistantSeika')
  await defaultBackend(page).selectOption('voicevox:8')
  await openEngine(page, 'assistantSeika')
  await defaultBackend(page).selectOption('voicevox:8')
  await expect(seikaPanel(page)).toBeVisible()
})

test('settings_tts_aivis_url_edits_preserve_default_voicevox_row_probes', async ({ page }) => {
  await fixture(page, { backend: 'bouyomi', enabled: ['zundamon'], assignments: { zundamon: 'voicevox' } })
  await openSettings(page)
  const vox = await openEngine(page, 'voicevox')
  const url = vox.getByLabel('AivisSpeech エンジン URL')
  const backendProbe = vox.getByRole('button', { name: '接続・話者取得' })
  const zundamon = await openTtsRow(page, 'zundamon')
  const metan = await openTtsRow(page, 'metan')
  await page.evaluate(() => { (window as any).__multiBackendTts.holdVox = true })

  await backendProbe.click()
  await settleDeferred(page, 'vox', 0, { speakers: [{ id: 8, name: 'Aivis話者' }] })
  await expect(vox.getByLabel('話者一覧')).toContainText('Aivis話者')

  await zundamon.locator('.row-probe').click()
  await expect.poll(() => latestArgs(page, 'probe_tts_engine')).toMatchObject({
    engine: 'voicevox', url: 'http://127.0.0.1:50021',
  })
  await settleDeferred(page, 'vox', 1, { speakers: [{ id: 3, name: '行のずんだもん' }] })
  await expect(zundamon.getByRole('status')).toHaveText('接続OK')

  await metan.locator('.row-probe').click()
  await expect.poll(async () => (await calls(page, 'probe_tts_engine')).length).toBe(3)
  await url.fill('http://127.0.0.1:10102')
  await expect(vox.getByLabel('話者一覧')).toHaveCount(0)
  await expect(vox.getByRole('status').first()).toBeEmpty()
  await expect(zundamon.getByRole('status')).toHaveText('接続OK')
  await expect(zundamon.locator('.row-voice')).toContainText('行のずんだもん')
  await expect(metan.getByRole('status')).toHaveText('接続中…')
  await settleDeferred(page, 'vox', 2, {
    speakers: [{ id: 3, name: '行のずんだもん' }, { id: 2, name: '行のめたん' }],
  })
  await expect(metan.getByRole('status')).toHaveText('接続OK')
  await expect(metan.locator('.row-voice')).toContainText('行のめたん')

  await backendProbe.click()
  expect(await latestArgs(page, 'probe_tts_engine')).toMatchObject({
    engine: 'aivisSpeech', url: 'http://127.0.0.1:10102',
  })
  await url.fill('http://127.0.0.1:10103')
  await expect(backendProbe).toBeEnabled()
  await settleDeferred(page, 'vox', 3, { speakers: [{ id: 9, name: '古いAivis話者' }] })
  await expect(vox.getByLabel('話者一覧')).toHaveCount(0)
  await expect(metan.getByRole('status')).toHaveText('接続OK')
})

test('settings_tts_channel_dialog_shows_all_used_voice_fields_and_preserves_hidden_ones', async ({ page }) => {
  await fixture(page, {
    backend: 'none', enabled: ['zundamon', 'metan', 'tsumugi'],
    assignments: { zundamon: 'bouyomi', metan: 'assistantSeika', tsumugi: 'voicevox' },
  })
  await openSettings(page)
  await openEngine(page, 'voicevox')
  const dialog = await openChannelDialog(page, 'settings')
  await expect(dialog.getByLabel(voicevoxLabel)).toHaveValue('8')
  await expect(dialog.getByLabel(bouyomiLabel)).toHaveValue('3')
  await expect(dialog.getByLabel(cidLabel)).toHaveValue('0')
  await expect(dialog.getByLabel(webLabel)).toHaveCount(0)
  await expect(dialog.getByRole('combobox', { name: /バックエンド|読み上げ方式/ })).toHaveCount(0)
  await dialog.getByLabel(cidLabel).fill('12')
  await dialog.getByRole('button', { name: /^保存$|^適用$/ }).click()
  await expect.poll(() => latestArgs(page, 'set_channel_overrides')).toMatchObject({
    key: fixtureChannel, baseRevision: expect.any(Number),
    overrides: { ttsVoice: { ...initialVoices, assistantSeikaCid: 12 } },
  })
  expect((await latestArgs(page, 'set_channel_overrides'))?.overrides).not.toHaveProperty('ttsBackend')

  // Leave a settings draft active when entering through the chip. Its changed
  // engine membership must affect the dialog without committing the settings.
  await assign(page, 'zundamon', 'webSpeech')
  await expect.poll(async () => (await latestArgs(page, 'preview_config'))?.patch).toMatchObject({
    mascot: { characters: { zundamon: { ttsBackend: 'webSpeech' } } },
  })
  const chipDialog = await openChannelDialog(page, 'chip')
  await expect(chipDialog.getByLabel(voicevoxLabel)).toHaveValue('8')
  await expect(chipDialog.getByLabel(cidLabel)).toHaveValue('12')
  await expect(chipDialog.getByLabel(webLabel)).toBeVisible()
  await expect(chipDialog.getByLabel(bouyomiLabel)).toHaveCount(0)
  await chipDialog.getByLabel(cidLabel).fill('0')
  await chipDialog.getByRole('button', { name: /^保存$|^適用$/ }).click()
  await expect.poll(() => latestArgs(page, 'set_channel_overrides')).toMatchObject({
    overrides: { ttsVoice: initialVoices },
  })
  expect(await calls(page, 'update_config')).toHaveLength(0)
})

async function tabTo(page: Page, target: Locator, key = 'Tab') {
  for (let count = 0; count < 100; count++) {
    if (await target.evaluate(element => document.activeElement === element)) return
    await page.keyboard.press(key)
  }
  await expect(target).toBeFocused()
}

test('settings_tts_assignment_is_keyboard_operable_at_320_and_460px', async ({ browser }, info) => {
  info.setTimeout(90000)
  for (const width of [320, 460]) {
    for (const theme of ['light', 'dark'] as const) {
      await test.step(width + 'px ' + theme, async () => {
        const page = await browser.newPage()
        try {
          await fixture(page, { width, theme, backend: 'webSpeech', enabled: ['yukari'] })
          await openSettings(page)
          const appearance = page.locator('#appearance-theme')
          if (!await appearance.isVisible()) {
            await page.getByRole('button', { name: '外観', exact: true }).click()
          }
          await appearance.selectOption(theme)
          await expect(page.locator('.app[data-theme="' + theme + '"]')).toBeVisible()
          const row = assignment(page, 'yukari')
          const tts = settings(page)
          const order = Object.keys(characters) as Character[]
          await expect(tts.locator('.tts-row-summary .character-name')).toHaveText(Object.values(characters))
          await expect(tts.locator('.tts-row-summary .tts-assigned')).toHaveText(order.map(() => 'Web Speech'))
          await expect(tts.locator('#tts-toggle-yukari')).toBeVisible()
          await expect(tts.locator('[data-tts-character=yukari] [type=checkbox]')).toHaveCount(0)
          await expect(tts.locator('[data-tts-character=yukari] .tts-static-state')).toHaveText('ON')
          await expect(tts.locator('[id^=tts-detail-][hidden]')).toHaveCount(8)
          await defaultBackend(page).focus()
          for (const id of order) {
            const toggle = tts.locator('#tts-toggle-' + id)
            await tabTo(page, toggle)
            await expect(assignment(page, id)).toBeHidden()
            await expect(toggle).toHaveAttribute('aria-controls', 'tts-detail-' + id)
            await page.keyboard.press(id === 'yukari' ? 'Space' : 'Enter')
            await expect(toggle).toBeFocused()
            await expect(toggle).toHaveAttribute('aria-expanded', 'true')
            await page.keyboard.press('Tab')
            await expect(assignment(page, id)).toBeFocused()
            await page.keyboard.press('Shift+Tab')
            await expect(toggle).toBeFocused()
          }
          await tts.locator('.row-probe').first().click()
          await expect(tts.locator('.row-voice').first()).toContainText('長い話者名')
          await tabTo(page, tts.locator('#tts-toggle-yukari'))
          await page.keyboard.press('Tab')
          await expect(row).toBeFocused()
          expect(await row.evaluate(element => element.matches(':focus-visible'))).toBe(true)

          const option = row.locator('option[value="assistantSeika"]')
          const index = await option.evaluate(element => (element as HTMLOptionElement).index)
          await page.keyboard.press('Home')
          for (let step = 0; step < index; step++) await page.keyboard.press('ArrowDown')
          await expect(row).toHaveValue('assistantSeika')
          await expect(row).toBeFocused()
          const web = engineTab(page, 'webSpeech')
          const seika = engineTab(page, 'assistantSeika')
          await tabTo(page, web)
          for (const [key, target] of [['ArrowLeft', seika], ['ArrowRight', web], ['End', seika], ['Home', web], ['ArrowRight', seika]] as const) {
            await page.keyboard.press(key)
            await expect(target).toBeFocused()
            await expect(target).toHaveAttribute('aria-selected', 'true')
            await expect(target).toHaveAttribute('tabindex', '0')
            await expect(tabs(page).locator('[tabindex="-1"]')).toHaveCount(1)
          }
          await page.keyboard.press('Shift+Tab')
          await expect(tabs(page).locator(':focus')).toHaveCount(0)
          await page.keyboard.press('Tab')
          await expect(seika).toBeFocused()
          await page.keyboard.press('Tab')
          await expect(seikaPanel(page).getByLabel(seikaLabel)).toBeFocused()
          const summary = seikaPanel(page).locator('summary')
          await tabTo(page, summary)
          await page.keyboard.press('Space')
          await expect(seikaPanel(page).getByLabel('速度')).toBeVisible()
          await page.keyboard.press('Enter')
          await expect(seikaPanel(page).getByLabel('速度')).toBeHidden()
          await checkLayout(page)
          const speak = seikaPanel(page).getByRole('button', { name: speakLabel })
          await tabTo(page, speak)
          const box = await speak.boundingBox()
          expect(box?.height).toBeGreaterThanOrEqual(28)
          const errors = await page.evaluate(width => {
            const selectors = ['html', 'body', '.app', '#settings-tts']
            return selectors.flatMap(selector => [...document.querySelectorAll<HTMLElement>(selector)]
              .filter(element => element.scrollWidth - element.clientWidth > 1 || element.getBoundingClientRect().right > width + 1)
              .map(element => element.tagName + ' ' + selector))
          }, width)
          expect(errors).toEqual([])
          await page.evaluate(() => { (window as any).__multiBackendTts.holdSpeech = true })
          await page.keyboard.press('Enter')
          await expect.poll(async () => (await calls(page, 'test_tts')).length).toBe(1)
          await page.keyboard.press('Enter')
          expect(await calls(page, 'test_tts')).toHaveLength(1)
          await settleDeferred(page, 'speech', 0, '読み上げテストを追加できませんでした', true)
          await expect(seikaPanel(page).getByText(/追加できませんでした/)).toBeVisible()
          await expect(speak).toBeEnabled()
          await tabTo(page, speak)
          await page.keyboard.press('Enter')
          await expect.poll(async () => (await calls(page, 'test_tts')).length).toBe(2)
          await settleDeferred(page, 'speech', 1, accepted)
          await expect(seikaPanel(page).getByText(accepted, { exact: true })).toBeVisible()
          await expect(speak).toBeFocused()

          // Change the effective assignment while the control that will be
          // removed has keyboard focus.
          await row.evaluate(element => {
            const select = element as HTMLSelectElement
            select.value = 'webSpeech'
            select.dispatchEvent(new Event('change', { bubbles: true }))
          })
          await expect(speak).toHaveCount(0)
          await expect(row).toBeFocused()
          const save = savedAction(page, /^保存$|^適用$/)
          await tabTo(page, save)
          await page.keyboard.press('Enter')
          await expect.poll(() => latestArgs(page, 'update_config')).toMatchObject({
            newConfig: { mascot: { characters: { yukari: { ttsBackend: 'webSpeech' } } } },
          })
          await checkMascotLayout(page)
        } finally {
          await page.close()
        }
      })
    }
  }
})

async function checkLayout(page: Page) {
  const tts = settings(page)
  await expect(tts.getByRole('tabpanel')).toHaveCount(1)
  const overflow = await tts.locator('[role=tablist], .tts-mascot-voices, [data-tts-character], [role=tabpanel]:visible')
    .evaluateAll(nodes => nodes.filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.outerHTML.slice(0, 90)))
  expect(overflow).toEqual([])
  const small = await tts.locator('[role=tab]:visible, .tts-mascot-check:visible, .tts-mascot-voices :is(select,button):visible, summary:visible, [role=tabpanel] :is(button,input,select):visible')
    .evaluateAll(nodes => nodes.filter(el => {
      const rect = el.getBoundingClientRect()
      return rect.width < 28 || rect.height < 28
    }).map(el => el.outerHTML.slice(0, 90)))
  expect(small).toEqual([])
}

async function checkMascotLayout(page: Page) {
  const section = page.locator('#settings-mascot')
  const row = await mascotRow(page, 'zundamon')
  await expect(section.locator('[data-mascot-character] .character-name')).toHaveText(Object.values(characters))
  await expect(section.locator('[id^=mascot-detail-][hidden]')).toHaveCount(8)
  const toggle = row.locator('#mascot-toggle-zundamon')
  await toggle.press('Space')
  await expect(toggle).toBeFocused()
  await expect(row.locator('#default-expression-zundamon')).toBeVisible()
  const overflow = await section.locator('[data-mascot-character], .slot-detail:visible')
    .evaluateAll(nodes => nodes.filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.outerHTML.slice(0, 90)))
  expect(overflow).toEqual([])
  const small = await section.locator('.slot :is(button, select, label.check):visible').evaluateAll(nodes =>
    nodes.filter(el => {
      const rect = el.getBoundingClientRect()
      return rect.width < 28 || rect.height < 28
    }).map(el => el.outerHTML.slice(0, 90)))
  expect(small).toEqual([])
  await toggle.press('Enter')
  await expect(row.locator('#default-expression-zundamon')).toBeHidden()
}

test('settings_tts_master_volume_uses_the_full_native_slider_track_at_100_percent', async ({ page }) => {
  await fixture(page)
  await openSettings(page)
  const volume = settings(page).getByRole('slider', { name: '読み上げ音量' })
  await expect(volume).toBeVisible()
  await expect(volume).toHaveValue('1')
  await expect(volume).toHaveAttribute('aria-valuetext', '100%')
  await expect(volume).toHaveCSS('padding-inline-start', '0px')
  await expect(volume).toHaveCSS('padding-inline-end', '0px')
  await expect(volume).toHaveCSS('border-inline-start-width', '0px')
  await expect(volume).toHaveCSS('border-inline-end-width', '0px')
})

test('settings_tts_aligns_character_columns_at_1080px', async ({ browser }) => {
  for (const theme of ['light', 'dark'] as const) {
    const page = await browser.newPage()
    await fixture(page, { width: 1080, theme, backend: 'webSpeech', enabled: ['yukari'], assignments: { yukari: 'assistantSeika' } })
    await openSettings(page)
    const appearance = page.locator('#appearance-theme')
    if (!await appearance.isVisible()) await page.getByRole('button', { name: '外観', exact: true }).click()
    await appearance.selectOption(theme)
    await expect(page.locator('.app[data-theme="' + theme + '"]')).toBeVisible()
    const tts = settings(page)
    await expect(tts.locator('[id^=tts-detail-][hidden]')).toHaveCount(8)
    for (const selector of ['.character-name', '.tts-assigned', '.tts-row-summary button']) {
      const xs = await tts.locator(selector).evaluateAll(nodes => nodes.map(el => [el.getBoundingClientRect().x, el.getBoundingClientRect().width].join()))
      expect(xs).toHaveLength(8)
      expect(new Set(xs).size).toBe(1)
    }
    const row = await openTtsRow(page, 'zundamon')
    await row.locator('.row-probe').click()
    await expect(row.getByLabel('割当', { exact: false })).toBeVisible()
    await expect(row.locator('.row-voice')).toBeVisible()
    await expect(tts.locator('[id^=tts-detail-][hidden]')).toHaveCount(7)
    await checkLayout(page)
    await checkMascotLayout(page)
    await page.close()
  }
})

test('settings_tts_recovers_focus_after_tab_row_and_last_panel_removal', async ({ page }) => {
  await fixture(page, { backend: 'bouyomi', enabled: ['yukari'], assignments: { yukari: 'voicevox' } })
  await openSettings(page)
  await openTtsRow(page, 'yukari')
  const zundamon = await openTtsRow(page, 'zundamon')
  const row = assignment(page, 'yukari')
  const change = (control: Locator, value: string) => control.evaluate((element, value) => {
    const select = element as HTMLSelectElement
    select.value = value
    element.dispatchEvent(new Event('change', { bubbles: true }))
  }, value)
  await openEngine(page, 'voicevox')
  await change(row, '')
  await expect(row).toBeFocused()
  await row.selectOption('voicevox')
  await settings(page).locator('.row-voice').first().focus()
  await change(row, 'bouyomi')
  await expect(row).toBeFocused()
  await row.selectOption('voicevox')
  await openEngine(page, 'voicevox')
  await change(defaultBackend(page), 'none')
  await expect(tabs(page)).toHaveCount(0)
  await expect(defaultBackend(page)).toBeFocused()
  await settings(page).locator('#tts-voicevox-engine').focus()
  await change(row, '')
  await expect(settings(page).locator('[data-tts-engine]')).toHaveCount(0)
  await expect(row).toBeFocused()

  const toggle = settings(page).locator('#tts-toggle-yukari')
  await toggle.evaluate((element: HTMLButtonElement) => element.click())
  await expect(toggle).toBeFocused()
  await expect(row).toBeHidden()
  await defaultBackend(page).selectOption('bouyomi')
  await change(row, 'voicevox')
  await expect(zundamon.locator('.row-voice')).toBeVisible()
  await zundamon.locator('.row-voice').focus()
  await change(row, '')
  await expect(toggle).toBeFocused()

  const yukari = await mascotRow(page, 'yukari')
  await change(row, 'voicevox')
  await expect(zundamon.locator('.row-voice')).toBeVisible()
  await zundamon.locator('.row-voice').focus()
  await yukari.getByRole('checkbox', { name: /有効にする/ }).evaluate((element: HTMLInputElement) => element.click())
  await expect(zundamon.locator('#tts-toggle-zundamon')).toBeFocused()
})

test('settings_tts_reveals_invalid_advanced_fields_without_stealing_focus', async ({ page }) => {
  await fixture(page, { enabled: ['yukari'] })
  await openSettings(page)
  const tts = settings(page)
  const vox = await openEngine(page, 'voicevox')
  const speed = vox.locator('#tts-vv-speedScale')
  const save = savedAction(page, /^保存$|^適用$/)
  const reveal = tts.getByRole('button', { name: '設定を確認' })
  await expect(speed).toBeHidden()
  await vox.locator('summary').click()
  await speed.fill('1.3')
  const seika = await openEngine(page, 'assistantSeika')
  const effect = seika.getByLabel('速度')
  await expect(effect).toBeHidden()
  await seika.locator('summary').click()
  await effect.fill('0')
  await seika.locator('summary').click()
  await openEngine(page, 'voicevox')
  await expect(speed).toBeVisible()
  await expect(speed).toHaveValue('1.3')
  await expect(engineTab(page, 'voicevox')).toBeFocused()
  await expect(engineTab(page, 'assistantSeika')).toHaveAccessibleName('AssistantSeika')
  await expect(engineTab(page, 'assistantSeika')).toContainText('要確認')
  await expect(seika.locator('summary')).toContainText('要確認')
  await expect(save).toBeDisabled()
  await reveal.click()
  await expect(effect).toBeFocused()
  await expect(effect).toHaveAttribute('aria-invalid', 'true')
  await seika.getByRole('button', { name: '話速を既定に戻す' }).click()
  await expect(reveal).toHaveCount(0)
  await expect(tts.getByText(/要確認/)).toHaveCount(0)
  await openEngine(page, 'voicevox')
  await page.evaluate(() => { (window as any).__multiBackendTts.rejectSpeed = true })
  await speed.fill('1.4')
  await vox.locator('summary').click()
  await openEngine(page, 'assistantSeika')
  await expect(engineTab(page, 'voicevox')).toContainText('要確認')
  await expect(engineTab(page, 'assistantSeika')).toBeFocused()
  await expect(save).toBeDisabled()
  await reveal.click()
  await expect(speed).toBeFocused()
  await expect(speed).toHaveAttribute('aria-describedby', 'tts-error')
  await speed.fill('1.3')
  await expect(reveal).toHaveCount(0)
  await save.click()
  await expect.poll(() => latestArgs(page, 'update_config')).toMatchObject({
    newConfig: { tts: { options: { voicevoxParams: { speedScale: 1.3 } } } },
  })
})

test('settings_tts_preserves_malformed_cids_across_yukari_setup_handoffs', async ({ page }) => {
  await fixture(page, { backend: 'assistantSeika' })
  await openSettings(page)
  const seika = await openEngine(page, 'assistantSeika')
  const openSetup = (await openMascotSetup(page))
  const dialog = page.getByRole('dialog', { name: '結月ゆかりのセットアップ' })
  const globalCid = (panel: Locator) => panel.getByRole('spinbutton', { name: '全体 AssistantSeika CID' })
  const yukariCid = (panel: Locator) => panel.getByRole('spinbutton', { name: '結月ゆかり AssistantSeika CID' })
  const save = savedAction(page, /^保存$|^適用$/)

  await globalCid(seika).fill('')
  await globalCid(seika).pressSequentially('-')
  await openSetup.click()
  await expect(globalCid(dialog)).toHaveValue('-')
  await expect(dialog.getByRole('alert')).toContainText('CID は 0〜4294967295 の整数です')
  await expect(save).toBeDisabled()

  await globalCid(dialog).fill('0')
  await yukariCid(dialog).pressSequentially('1e')
  await dialog.getByRole('button', { name: '閉じる' }).click()
  await expect(yukariCid(seika)).toHaveValue('1e')
  await expect(seika.getByRole('alert')).toContainText('CID は 0〜4294967295 の整数です')
  await expect(save).toBeDisabled()
  expect(await calls(page, 'update_config')).toHaveLength(0)

  await yukariCid(seika).fill('11')
  await yukariCid(seika).press('ArrowUp')
  await expect(yukariCid(seika)).toHaveValue('12')
  await save.click()
  await expect.poll(() => latestArgs(page, 'update_config')).toMatchObject({
    newConfig: { mascot: { characters: { yukari: { assistantSeikaCid: 12 } } } },
  })
})

test('settings_tts_reveals_yukari_effects_inside_a_collapsed_mascot_section', async ({ page }) => {
  await fixture(page, { backend: 'assistantSeika' })
  await openSettings(page)
  await (await openMascotSetup(page)).click()
  const dialog = page.getByRole('dialog', { name: '結月ゆかりのセットアップ' })
  const summary = dialog.locator('summary').filter({ hasText: '合成時の効果' })
  const speed = dialog.getByLabel('速度', { exact: true })
  await summary.click()
  await speed.fill('0')
  await summary.click()
  const toggle = page.locator('#settings-mascot .section-toggle')
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await expect(speed).toBeHidden()

  await settings(page).getByRole('button', { name: '設定を確認' }).click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  await expect(speed).toBeVisible()
  await expect(speed).toBeFocused()
  await expect(speed).toHaveAttribute('aria-invalid', 'true')
})

test('settings_tts_blocks_save_for_malformed_number_input_in_each_seika_effect', async ({ page }) => {
  await fixture(page, { backend: 'assistantSeika' })
  await openSettings(page)
  const seika = await openEngine(page, 'assistantSeika')
  const summary = seika.locator('summary').filter({ hasText: '合成時の効果' })
  const save = savedAction(page, /^保存$|^適用$/)
  await summary.click()
  const speed = seika.getByLabel('速度', { exact: true })
  await speed.fill('1.25')
  for (const label of ['速度', '音量', '音程', '抑揚']) {
    const input = seika.getByLabel(label, { exact: true })
    const original = await input.inputValue()
    await input.fill('1')
    await input.press('End')
    await input.press('e')
    await expect(input).toHaveValue('')
    await expect.poll(() => input.evaluate((element: HTMLInputElement) => element.validity.badInput)).toBe(true)
    await expect(summary).toContainText('要確認')
    await expect(input).toHaveAttribute('aria-invalid', 'true')
    await expect(save).toBeDisabled()
    expect(await calls(page, 'update_config')).toHaveLength(0)
    await input.fill(original)
    await expect(summary).not.toContainText('要確認')
    await expect(save).toBeEnabled()
  }
  await save.click()
  await expect.poll(() => latestArgs(page, 'update_config')).toMatchObject({
    newConfig: { tts: { options: { assistantSeikaEffects: { speed: 1.25, volume: 0 } } } },
  })
})

test('settings_tts_reveals_yukari_speed_hidden_by_search', async ({ page }) => {
  await fixture(page, { backend: 'assistantSeika' })
  await openSettings(page)
  await (await openMascotSetup(page)).click()
  const dialog = page.getByRole('dialog', { name: '結月ゆかりのセットアップ' })
  await dialog.locator('summary').filter({ hasText: '合成時の効果' }).click()
  const speed = dialog.getByLabel('速度', { exact: true })
  await speed.fill('0')
  const search = page.getByRole('searchbox', { name: '設定を検索' })
  await search.fill('未割当コメント')
  await expect(page.locator('#settings-mascot')).toBeHidden()
  await settings(page).getByRole('button', { name: '設定を確認' }).click()
  await expect(search).toHaveValue('')
  await expect(speed).toBeVisible()
  await expect(speed).toBeFocused()
})

test('settings_tts_keeps_reset_volume_after_config_update', async ({ page }) => {
  await fixture(page, { backend: 'assistantSeika' })
  await openSettings(page)
  const seika = await openEngine(page, 'assistantSeika')
  await seika.locator('summary').filter({ hasText: '合成時の効果' }).click()
  const volume = seika.getByLabel('音量', { exact: true })
  const save = savedAction(page, /^保存$|^適用$/)
  await expect(volume).toHaveValue('0')
  await volume.fill('1')
  await volume.press('End')
  await volume.press('e')
  await expect(volume).toHaveAttribute('aria-invalid', 'true')
  await expect(save).toBeDisabled()
  await seika.getByRole('button', { name: '音量を既定に戻す' }).click()
  await expect(save).toBeEnabled()
  await page.evaluate(() => {
    const { mock } = window as any
    mock.saved.tts.options.bouyomiPort = 50002
    mock.receiveSnapshot({ config: structuredClone(mock.saved), revision: ++mock.revision, previewSync: mock.sync })
  })
  await expect(volume).not.toHaveAttribute('aria-invalid', 'true')
  await save.click()
  await expect.poll(() => latestArgs(page, 'update_config')).toMatchObject({
    newConfig: { tts: { options: { bouyomiPort: 50002, assistantSeikaEffects: { volume: null } } } },
  })
})

test('settings_tts_routes_pending_row_probe_to_matching_voicevox_endpoint', async ({ page }) => {
  await fixture(page, { backend: 'bouyomi', enabled: ['zundamon'], assignments: { zundamon: 'voicevox' } })
  await openSettings(page)
  const vox = await openEngine(page, 'voicevox')
  const row = await openTtsRow(page, 'zundamon')
  await page.evaluate(() => { (window as any).__multiBackendTts.holdVox = true })
  await row.locator('.row-probe').click()
  await expect.poll(() => latestArgs(page, 'probe_tts_engine')).toMatchObject({
    engine: 'voicevox', url: 'http://127.0.0.1:50021',
  })
  await vox.getByLabel('エンジン種別').selectOption('voicevox')
  await expect(vox.getByLabel('VOICEVOX エンジン URL')).toHaveValue('http://127.0.0.1:50021')
  await settleDeferred(page, 'vox', 0, { speakers: [{ id: 3, name: '行のずんだもん' }] })
  await expect(row.getByRole('status')).toHaveText('接続OK')
  await expect(row.locator('.row-voice')).toContainText('行のずんだもん')
  await expect(vox.getByLabel('話者一覧')).toContainText('行のずんだもん')
})

test('settings_tts_keeps_pending_voicevox_row_probe_when_switching_to_aivis', async ({ page }) => {
  await fixture(page, { enabled: ['zundamon'] })
  await openSettings(page)
  const tts = settings(page)
  const vox = await openEngine(page, 'voicevox')
  const engine = vox.getByLabel('エンジン種別')
  const row = await openTtsRow(page, 'zundamon')
  const rowProbe = row.locator('.row-probe')
  const backendFeedback = tts.locator('.tts-probe-feedback')

  await engine.selectOption('voicevox')
  await expect(vox.getByLabel('VOICEVOX エンジン URL')).toHaveValue('http://127.0.0.1:50021')
  await expect(rowProbe).toBeEnabled()
  await page.evaluate(() => { (window as any).__multiBackendTts.holdVox = true })
  const priorProbes = (await calls(page, 'probe_tts_engine')).length
  await rowProbe.click()
  await expect.poll(async () => (await calls(page, 'probe_tts_engine'))[priorProbes]?.args).toMatchObject({
    engine: 'voicevox', url: 'http://127.0.0.1:50021',
  })

  await engine.selectOption('aivisSpeech')
  await expect(vox.getByLabel('AivisSpeech エンジン URL')).toHaveValue('http://127.0.0.1:10101')
  await expect(row.getByRole('status')).toHaveText('接続中…')
  await settleDeferred(page, 'vox', 0, { speakers: [{ id: 3, name: '行のずんだもん', style: '標準' }] })

  await expect(row.getByRole('status')).toHaveText('接続OK')
  await expect(row.locator('.row-voice option[value="3"]')).toHaveText(/行のずんだもん/)
  await expect(backendFeedback).toBeEmpty()
  await expect(backendFeedback).not.toHaveClass(/tts-test-result--(?:ok|error)/)
  await expect(vox.getByLabel('話者一覧')).toHaveCount(0)
})
