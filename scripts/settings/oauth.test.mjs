import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { createServer as createHttpServer } from 'node:http';
import { chromium, devices } from 'playwright';
import { createServer } from 'vite';
import { SETTINGS_OPEN_KEY, SETTINGS_SECTION_IDS, serializeOpenIds } from '../../src/lib/settingsOpen.ts';

const vite = await createServer({ server: { middlewareMode: true, hmr: false } });
const server = createHttpServer(vite.middlewares);
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
after(async () => {
  await vite.close();
  await new Promise(resolve => server.close(resolve));
});
const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL });
after(() => browser.close());
const fixture = new URL('/scripts/settings/fixture.html', 'http://127.0.0.1:' + server.address().port);

async function withSettings(t, run, mode = 'settings', initialConfig) {
  const page = await browser.newPage();
  await page.route("http://127.0.0.1:11180/**", route => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
  t.after(() => page.close());
  if (initialConfig) await page.addInitScript(config => { window.initialConfig = config; }, initialConfig);
  // マスコット以外は、各設定欄を直接操作できるよう展開済みの状態で開始する。
  if (mode !== 'mascot') {
    await page.addInitScript(([key, value]) => localStorage.setItem(key, value),
      [SETTINGS_OPEN_KEY, serializeOpenIds(SETTINGS_SECTION_IDS)]);
  }
  await page.goto(new URL('?' + mode, fixture).href, { waitUntil: mode === 'mascot' ? 'load' : 'commit' });
  page.setDefaultTimeout(5000);
  if (mode === 'mascot') await page.locator('#settings-mascot').waitFor();
  else if (!mode.endsWith('app')) await page.locator('#settings-import-json').waitFor();
  if (mode === 'settings') {
    await page.locator('details').filter({ hasText: '自分の ClientID を使う' }).locator('summary').click();
  }
  await run(page);
}

async function openCharacter(section, name) {
  const toggle = section.getByRole('button', { name: name + 'の詳細', exact: true });
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
}

const save = page => page.getByRole('button', { name: '設定を保存', exact: true });
const importButton = page => page.locator('.portability').filter({ has: page.locator('#settings-import-json') }).getByRole('button', { name: 'テキストから読込' });
const services = [
  { name: 'ツイキャス', key: 'twitcasting', prefix: 'twitcasting', id: 'twitcastingClientId', connect: 'ログイン', cancel: '取り消す', cancelCommand: 'cancel_twitcasting_login', ready: { state: 'ready', screenId: 'current-tc' } },
  { name: 'X', key: 'xPost', prefix: 'xpost', id: 'xPostClientId', connect: 'X に接続', cancel: 'ログインを取り消す', cancelCommand: 'cancel_x_post_login', ready: { connected: true, username: 'current-x' } },
];

async function importConfig(page, bundle) {
  await page.locator('#settings-import-json').fill(JSON.stringify(bundle));
  await importButton(page).click();
}

const saved = page => page.evaluate(() => window.mock.saved);
const initial = page => page.evaluate(() => window.mock.initial);
const reloadSettings = page => page.getByRole('button', { name: '設定を再読み込み', exact: true });
const moderationImport = page => page.locator('.portability').filter({ has: page.locator('#moderation-import-json') });

test('mascot setup checks VOICEVOX and preserves the global speaker with the config revision', async t => withSettings(t, async page => {
  const section = page.locator('#settings-mascot');
  await section.getByRole('button', { name: 'マスコット（Live2D・PSD）' }).click();
  // 設定画面の自動確認と、マスコットの初回確認・再確認を区別する。
  const beforeSetup = await page.evaluate(() => window.mock.voicevoxRequests.length);
  await openCharacter(section, 'ずんだもん');
  const row = section.getByRole('group', { name: 'ずんだもん' });
  const show = row.getByRole('button', { name: '表示する' });
  assert.equal(await show.isDisabled(), true);
  await section.getByLabel('ずんだもんを有効にする').check();
  assert.equal(await show.isEnabled(), true);
  assert.equal((await saved(page)).mascot.characters.zundamon.enabled, true);
  await show.click();
  await row.getByRole('button', { name: '非表示にする' }).click();
  await section.getByRole('button', { name: 'ずんだもん セットアップ' }).click();
  await section.getByText('未起動・未導入', { exact: true }).waitFor();
  const download = section.getByRole('link', { name: 'VOICEVOX 公式ダウンロード' });
  assert.equal(await download.getAttribute('href'), 'https://voicevox.hiroshiba.jp/');
  await download.click();
  assert.equal(await page.evaluate(() => window.mock.openedUrl), 'https://voicevox.hiroshiba.jp/');

  const retry = section.getByRole('button', { name: '再確認' });
  await page.evaluate(() => {
    window.mock.voicevoxProbe = { version: 'test', speakers: [{ id: 1, name: '四国めたん', style: 'ノーマル' }] };
  });
  await retry.click();
  await section.getByText('接続OK（ずんだもん話者ID=3なし）', { exact: true }).waitFor();
  await page.evaluate(() => {
    window.mock.voicevoxProbe.speakers.push({ id: 3, name: 'ずんだもん', style: 'ノーマル' });
  });
  await retry.click();
  await section.getByText('接続OK（ずんだもん話者ID=3あり）', { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(start => window.mock.voicevoxRequests.slice(start), beforeSetup), Array.from({ length: 3 }, () => ({
    engine: 'voicevox', url: 'http://127.0.0.1:50021'
  })));

  await row.getByLabel('起動時に表示').check();
  await section.getByLabel('読み上げ順').selectOption('avoidConsecutive');
  const expressions = section.getByRole('checkbox', { name: '表情の変化を有効にする' });
  assert.equal(await expressions.isChecked(), true);
  await expressions.press('Space');
  await page.waitForFunction(() => mock.patch.mascot?.expressionsEnabled === false);
  assert.equal((await saved(page)).mascot.expressionsEnabled, true);
  await section.getByLabel('リアクション対象').selectOption('speakerOnly');
  await section.getByText(/マスコットが全員 OFF、または読み上げが OFF/).waitFor();
  await section.getByRole('button', { name: 'VOICEVOX を使う' }).click();
  assert.equal((await saved(page)).tts.backend, 'none');
  const config = await saveSettings(page);
  assert.equal(config.mascot.repeatMode, 'avoidConsecutive');
  assert.equal(config.mascot.expressionsEnabled, false);
  assert.equal(config.mascot.reactionMode, 'speakerOnly');
  assert.deepEqual(config.mascot.characters.zundamon, { enabled: true, showOnStartup: true, alwaysOnTop: true, flipX: false });
  assert.equal(config.tts.backend, 'voicevox');
  assert.equal(config.tts.options.voicevoxEngine, 'voicevox');
  assert.equal(config.tts.options.voicevoxSpeaker, 1);
  assert.equal(config.tts.options.zundamonStyle, false);
  await row.getByRole('button', { name: '表示する' }).click();
  await row.getByRole('button', { name: '非表示にする' }).click();
  await row.getByRole('button', { name: '表示する' }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.mock.baseRevisions), [1]);
}, 'mascot'));

for (const [character, name, id, label, url] of [
  ['metan', '四国めたん', 2, '東北ずん子・ずんだもんプロジェクト公式サイト', 'https://zunko.jp/'],
  ['tsumugi', '春日部つむぎ', 8, 'KASUKABEproject公式BOOTH', 'https://booth.pm/items/8818575'],
]) {
  test(`mascot switches setup and applies ${character} without converting endings`, async t => withSettings(t, async page => {
    const section = page.locator('#settings-mascot');
    await section.getByRole('button', { name: 'マスコット（Live2D・PSD）' }).click();
    await section.getByLabel(name + 'を有効にする').check();
    await page.evaluate(id => {
      window.mock.voicevoxProbe = { speakers: [{ id: 3, name: 'ずんだもん' }, { id, name: '別の話者' }] };
    }, id);
    await openCharacter(section, 'ずんだもん');
    await section.getByRole('button', { name: 'ずんだもん セットアップ' }).click();
    await section.getByText('接続OK（ずんだもん話者ID=3あり）').waitFor();
    await section.getByRole('button', { name: 'VOICEVOX を使う' }).click();
    await openCharacter(section, name);
    await section.getByRole('button', { name: name + ' セットアップ' }).click();
    await section.getByText(`${name}のセットアップ`, { exact: true }).waitFor();
    await section.getByText(`接続OK（${name}話者ID=${id}なし）`).waitFor();
    assert.equal(await section.getByLabel('ずんだもん語尾に変換').count(), 0);
    assert.equal(await section.getByRole('link', { name: label }).getAttribute('href'), url);
    await page.evaluate(speaker => { window.mock.voicevoxProbe.speakers = [speaker]; }, { id, name });
    await section.getByRole('button', { name: '再確認' }).click();
    await section.getByText(`接続OK（${name}話者ID=${id}あり）`).waitFor();
    await section.getByRole('button', { name: 'VOICEVOX を使う' }).click();
    const config = await saveSettings(page);
    assert.equal(config.mascot.characters[character].enabled, true);
    assert.equal(config.tts.options.voicevoxSpeaker, 1);
    assert.equal(config.tts.options.zundamonStyle, false);
  }, 'mascot'));
}

test('mascot restores failed toggles and hides on OFF even without events', async t => withSettings(t, async page => {
  const section = page.locator('#settings-mascot');
  await section.getByRole('button', { name: 'マスコット（Live2D・PSD）' }).click();
  await openCharacter(section, '春日部つむぎ');
  const row = section.getByRole('group', { name: '春日部つむぎ' });
  const toggle = row.getByLabel('春日部つむぎを有効にする');
  const show = row.getByRole('button', { name: '表示する' });
  await page.evaluate(() => {
    window.mock.mascotListener = null;
    window.mock.mascotError = '保存エラー';
  });
  await toggle.click();
  await section.getByRole('alert').filter({ hasText: '保存エラー' }).waitFor();
  assert.equal(await toggle.isChecked(), false);
  assert.equal(await show.isDisabled(), true);
  await page.evaluate(() => { window.mock.mascotError = null; });
  await toggle.check();
  await show.click();
  await row.getByRole('button', { name: '非表示にする' }).waitFor();
  await toggle.uncheck();
  assert.equal(await show.isDisabled(), true);
  assert.equal((await saved(page)).mascot.characters.tsumugi.enabled, false);
  await saveSettings(page);
  assert.deepEqual(await page.evaluate(() => window.mock.baseRevisions), [2]);
}, 'mascot'));

test('mascot Live2D requires consent and keeps the immediate selection on save', async t => withSettings(t, async page => {
  const section = page.locator('#settings-mascot');
  await section.getByRole('button', { name: 'マスコット（Live2D・PSD）' }).click();
  await section.getByLabel('ずんだもんを有効にする').check();
  await openCharacter(section, 'ずんだもん');
  await section.getByRole('button', { name: 'ずんだもん セットアップ' }).click();
  await section.getByText('Cubism Core 5-r.5 · 未導入').waitFor();
  const install = section.getByRole('button', { name: /Cubism Core/ });
  assert.equal(await install.isDisabled(), true);
  await section.getByLabel('利用条件に同意する').check();
  await install.click();
  await section.getByText('Cubism Core 5-r.5 · 導入済み').waitFor();
  await section.getByRole('button', { name: 'このモデルを取り込む' }).click();
  await section.locator('#model-zundamon option:checked[value="550e8400-e29b-41d4-a716-446655440000"]').waitFor({ state: 'attached' });
  const id = await section.locator('#model-zundamon').inputValue();
  assert.equal(id, '550e8400-e29b-41d4-a716-446655440000');
  assert.equal((await saveSettings(page)).live2d.modelIds.zundamon, id);
  assert.deepEqual(await page.evaluate(() => window.mock.baseRevisions), [2]);
  await openCharacter(section, '四国めたん');
  await section.locator('#model-metan').selectOption(id);
  await page.waitForFunction(() => window.mock.saved.live2d.modelIds.metan !== null);
  await page.evaluate(() => { window.confirm = text => { window.confirmText = text; return true; }; });
  await section.getByRole('button', { name: '削除', exact: true }).click();
  await page.waitForFunction(() => window.mock.models.length === 0);
  assert.match(await page.evaluate(() => window.confirmText), /ずんだもん、四国めたん/);
  assert.deepEqual((await saveSettings(page, 2)).live2d.modelIds, { zundamon: null, metan: null, tsumugi: null, yukari: null, no7: null, zunko: null, mochiko: null, hau: null });
  assert.deepEqual(await page.evaluate(() => window.mock.baseRevisions), [2, 5]);
}, 'mascot'));

test('TTS のモデル取得とキャラクター別の確認・保存が 460px で使える', async t => withSettings(t, async page => {
  await page.setViewportSize({ width: 460, height: 760 });
  const section = page.locator('#settings-tts');
  await section.getByRole('button', { name: 'TTS（読み上げ）' }).click();
  const backend = section.getByLabel('バックエンド', { exact: true });
  const models = backend.locator('optgroup[label="VOICEVOX モデル"] option');
  const fetchModels = section.getByRole('button', { name: '接続・モデル取得' });
  await openCharacter(section, 'ずんだもん');
  await openCharacter(section, '四国めたん');
  const zundamon = section.getByLabel('ずんだもんのVOICEVOX話者');
  const metan = section.getByLabel('四国めたんのVOICEVOX話者');
  const checkZundamon = section.getByRole('button', { name: 'ずんだもんの接続確認' });
  const zundamonStatus = section.getByRole('status', { name: 'ずんだもんの接続結果' });
  await fetchModels.click();
  await section.getByText('エンジンに接続できません').waitFor();
  assert.equal(await zundamon.locator('option:checked').textContent(), '既定 (ID: 3)');
  assert.equal(await metan.locator('option:checked').textContent(), '既定 (ID: 2)');

  await page.evaluate(() => {
    window.mock.voicevoxProbe = { version: 'test', speakers: [
      { id: 0, name: '四国めたん', style: 'あまあま' },
      { id: 3, name: 'ずんだもん', style: 'ノーマル' },
    ] };
  });
  await backend.focus();
  await models.first().waitFor({ state: 'attached' });
  assert.equal(await backend.inputValue(), 'none');
  await fetchModels.click();
  await section.getByText('接続OK · 話者 2 件').waitFor();
  assert.equal(await models.count(), 2);

  await page.evaluate(() => { window.mock.voicevoxProbe = null; });
  await fetchModels.click();
  await section.getByText('エンジンに接続できません').waitFor();
  assert.equal(await models.count(), 0);
  await checkZundamon.click();
  await zundamonStatus.filter({ hasText: '未接続' }).waitFor();

  await page.evaluate(() => {
    window.mock.voicevoxProbe = { version: 'test', speakers: [{ id: 0, name: '四国めたん', style: 'あまあま' }] };
  });
  await checkZundamon.click();
  await zundamonStatus.filter({ hasText: '話者なし' }).waitFor();
  assert.equal(await models.count(), 1);
  await zundamon.selectOption({ label: '四国めたん(あまあま) [0]' });
  await page.waitForFunction(() => window.mock.runtime.mascot.characters.zundamon.voicevoxSpeakerId === 0);
  assert.equal((await saved(page)).mascot.characters.zundamon.voicevoxSpeakerId, undefined);
  await checkZundamon.click();
  await zundamonStatus.filter({ hasText: '接続OK' }).waitFor();
  assert.equal(await metan.locator('option:checked').textContent(), '既定 (ID: 2)');
  assert.equal((await saveSettings(page)).mascot.characters.zundamon.voicevoxSpeakerId, 0);

  for (const selector of ['.tts-backend-controls', '.tts-mascot-voices']) {
    assert.ok(await section.locator(selector).evaluate(el => el.scrollWidth <= el.clientWidth));
  }
}, 'mascot'));

test('AivisSpeech のモデル一覧を維持したままキャラの VOICEVOX 話者を確認する', async t => withSettings(t, async page => {
  const section = page.locator('#settings-tts');
  await section.getByRole('button', { name: 'TTS（読み上げ）' }).click();
  const backend = section.getByLabel('バックエンド', { exact: true });
  await backend.selectOption('voicevox');
  await page.evaluate(() => {
    window.mock.voicevoxProbe = { version: 'test', speakers: [{ id: 100, name: 'AivisSpeech', style: 'ノーマル' }] };
  });
  await section.getByLabel('エンジン種別').selectOption('aivisSpeech');
  const models = backend.locator('optgroup[label="VOICEVOX モデル"] option');
  await models.filter({ hasText: 'AivisSpeech' }).waitFor({ state: 'attached' });
  await page.evaluate(() => {
    window.mock.voicevoxProbe = { version: 'test', speakers: [{ id: 3, name: 'ずんだもん', style: 'ノーマル' }] };
  });
  await openCharacter(section, 'ずんだもん');
  await section.getByRole('button', { name: 'ずんだもんの接続確認' }).click();
  await section.getByRole('status', { name: 'ずんだもんの接続結果' }).filter({ hasText: '接続OK' }).waitFor();
  assert.deepEqual(await models.allTextContents(), ['AivisSpeech(ノーマル) [100]']);
  const zundamon = section.getByLabel('ずんだもんのVOICEVOX話者');
  assert.deepEqual(await zundamon.locator('option').allTextContents(), ['既定 (ID: 3)', 'ずんだもん(ノーマル) [3]']);
  assert.deepEqual(await page.evaluate(() => window.mock.voicevoxRequests.slice(-2)), [
    { engine: 'aivisSpeech', url: 'http://127.0.0.1:10101' },
    { engine: 'voicevox', url: 'http://127.0.0.1:50021' },
  ]);
}, 'mascot'));

test('TTS でキャラを ON にすると VOICEVOX に切り替わりマスコット設定と同期する', async t => withSettings(t, async page => {
  await page.locator('#settings-tts').getByRole('button', { name: 'TTS（読み上げ）' }).click();
  await page.locator('#settings-mascot').getByRole('button', { name: 'マスコット（Live2D・PSD）' }).click();
  const row = page.getByRole('group', { name: '読み上げキャラクター' });
  await row.getByRole('checkbox', { name: 'ずんだもん', exact: true }).check();
  await row.getByRole('checkbox', { name: '四国めたん', exact: true }).check();
  assert.equal(await page.locator('#tts-backend').inputValue(), 'voicevox');
  const immediate = await saved(page);
  assert.equal(immediate.mascot.characters.zundamon.enabled, true);
  assert.equal(immediate.mascot.characters.metan.enabled, true);
  assert.equal(immediate.tts.backend, 'none');
  const config = await saveSettings(page);
  assert.deepEqual(await page.evaluate(() => window.mock.baseRevisions), [2]);
  assert.equal(config.tts.backend, 'voicevox');
  assert.equal(config.mascot.characters.zundamon.enabled, true);
  assert.equal(config.mascot.characters.metan.enabled, true);
  assert.equal(config.mascot.characters.tsumugi.enabled, false);
  const mascot = page.locator('#settings-mascot');
  assert.equal(await mascot.getByLabel('ずんだもんを有効にする').isChecked(), true);
  assert.equal(await mascot.getByLabel('四国めたんを有効にする').isChecked(), true);
  assert.equal(await mascot.getByLabel('春日部つむぎを有効にする').isChecked(), false);
}, 'mascot'));

for (const character of ['zundamon', 'metan', 'tsumugi']) {
test(`mascot keeps a newer visibility event and exposes window actions by pointer and keyboard (${character})`, async t => {
  const page = await browser.newPage({ viewport: { width: 248, height: 240 } });
  t.after(() => page.close());
  await page.addInitScript(character => {
    const label = `mascot-${character}`;
    const callbacks = [];
    window.actions = [];
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label }, currentWebview: { label } },
      transformCallback: callback => callbacks.push(callback) - 1,
      async invoke(command, args) {
        const state = { enabled: true, visible: true, generation: 4, stateRevision: 5, character, modelId: null, alwaysOnTop: true, flipX: false, expressionEpoch: 0, expressionsEnabled: true };
        if (command === 'plugin:event|listen') {
          if (args.target.kind !== 'WebviewWindow' || args.target.label !== label) throw Error('Wrong event target');
          window.deliverState = () => callbacks[args.handler]({ event: 'mascot-state', payload: state });
          return 1;
        }
        if (command === 'mascot_snapshot') {
          window.deliverState();
          return { ...state, stateRevision: 4, alwaysOnTop: false };
        }
        if (command === 'mascot_window_action') window.actions.push(args);
      },
    };
  }, character);
  await page.goto(new URL('/mascot.html', fixture).href);
  await page.getByRole('heading', { name: 'マスコットの設定が必要です' }).waitFor();
  const pin = page.getByRole('button', { name: '最前面' });
  await pin.and(page.locator('[aria-pressed=true]')).waitFor();
  await page.mouse.move(0, 0);
  await page.keyboard.press('Tab');
  assert.equal(await pin.evaluate(el => document.activeElement === el && getComputedStyle(el.parentElement).opacity === '1'), true);
  await page.keyboard.press('Enter');
  await page.mouse.move(-10, -10);
  await page.evaluate(() => window.dispatchEvent(new Event('blur')));
  assert.equal(await pin.evaluate(el => document.activeElement === el), false);
  assert.deepEqual(await page.locator('header, .resize').evaluateAll(
    elements => elements.map(el => getComputedStyle(el).opacity)
  ), ['0', '0']);
  await page.mouse.move(10, 10);
  await page.getByTitle('ドラッグして移動').click();
  await page.getByTitle('ドラッグしてサイズ変更').click();
  await page.getByRole('button', { name: '非表示' }).click();
  assert.deepEqual(await page.evaluate(() => window.actions), [
    { action: 'toggle_pin', edge: undefined }, { action: 'drag', edge: undefined },
    { action: 'resize', edge: 'SouthEast' }, { action: 'hide', edge: undefined }
  ]);
});

}

test('mascot flip previews only one row, rejects stale events and survives a failed save', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await openCharacter(page.locator('#settings-mascot'), '四国めたん');
  const row = page.locator('#settings-mascot').getByRole('group', { name: '四国めたん' });
  const flip = row.getByLabel('左右反転');
  await row.getByLabel('四国めたんを有効にする').check();
  await row.getByRole('button', { name: '表示する' }).click();
  await row.getByText('表示中', { exact: true }).waitFor();
  const before = await page.evaluate(() => mock.mascot.windows);
  await flip.press('Space');
  await row.getByText('表示中（反転）').waitFor();
  const after = await page.evaluate(() => mock.mascot.windows);
  assert.deepEqual(after, before.map(r => r.character === 'metan'
    ? { ...r, flipX: true, stateRevision: r.stateRevision + 1 } : r));
  assert.equal((await saved(page)).mascot.characters.metan.flipX, false);
  await page.evaluate(() => {
    const row = mock.mascot.windows[1];
    for (const stateRevision of [row.stateRevision, row.stateRevision - 1]) {
      mock.callbacks.get(mock.mascotListener)({ event: 'mascot-state', payload: { ...row, stateRevision, flipX: false } });
    }
  });
  assert.equal(await row.getByRole('status').first().innerText(), '表示中（反転）');
  await draftBar(page).getByText('元に戻す').click();
  await row.getByText('表示中', { exact: true }).waitFor();
  assert.equal(await flip.isChecked(), false);
  await flip.check();
  await row.getByText('表示中（反転）').waitFor();
  await page.evaluate(() => { mock.updateError = 'io'; });
  await save(page).click();
  await draftBar(page).getByText(/設定を保存できませんでした/).waitFor();
  assert.equal(await flip.isChecked(), true);
  assert.equal((await saved(page)).mascot.characters.metan.flipX, false);
  await page.evaluate(() => { mock.updateError = null; });
  await save(page).click();
  await page.waitForFunction(() => mock.saved.mascot.characters.metan.flipX);
  assert.equal(await page.evaluate(() => mock.barriers.at(-1).seq > mock.previews.at(-1).seq), true);
  assert.equal(await page.evaluate(async () => {
    try { await window.__TAURI_INTERNALS__.invoke('preview_config', mock.previews.at(-1)); }
    catch (error) { return error; }
  }), 'staleConfig');
  assert.equal(await page.evaluate(async () => {
    const stale = { ...mock.previews.at(-1), baseRevision: mock.revision };
    try { await window.__TAURI_INTERNALS__.invoke('preview_config', stale); }
    catch (error) { return error; }
  }), 'stalePreview');
}, 'app'));

for (const [field, label] of [['alwaysOnTop', '既定で最前面'], ['flipX', '左右反転']]) {
  test(`rapid mascot ${field} ON then OFF previews both values and restores manual ON`, async t => withSettings(t, async page => {
    await openSettingsTab(page);
    await openCharacter(page.locator('#settings-mascot'), '四国めたん');
    const row = page.locator('#settings-mascot').getByRole('group', { name: '四国めたん' });
    const toggle = row.getByLabel(label);
    const windowValue = () => page.evaluate(field => mock.mascot.windows.find(row => row.character === 'metan')[field], field);
    await row.getByLabel('四国めたんを有効にする').check();
    await row.getByRole('button', { name: '表示する' }).click();
    await row.getByText('表示中', { exact: true }).waitFor();
    await page.evaluate(field => mock.toggleMascotHeader('metan', field), field);
    assert.equal(await windowValue(), true);
    assert.equal(await toggle.isChecked(), false);

    await page.clock.install();
    await page.clock.pauseAt(new Date(Date.now() + 1000));
    const previewStart = await page.evaluate(() => {
      mock.holdPreviews = true;
      return mock.previews.length;
    });
    await toggle.check();
    await page.clock.runFor(50);
    await toggle.uncheck();
    await page.clock.runFor(120);

    // OFF waits for the held ON reply, including when there is no saved diff.
    assert.deepEqual(await page.evaluate(start => mock.previews.slice(start).map(({ patch }) => patch), previewStart),
      [{ mascot: { characters: { metan: { [field]: true } } } }]);
    const bar = draftBar(page);
    const barSave = bar.getByRole('button', { name: '保存', exact: true });
    assert.equal(await barSave.isDisabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    await page.evaluate(() => {
      mock.holdPreviews = false;
      mock.heldPreviews.shift()();
    });
    await page.clock.resume();
    await page.waitForFunction(field => mock.mascot.windows.find(row => row.character === 'metan')[field] === false, field);
    assert.deepEqual(await page.evaluate(() => mock.patch), { mascot: { characters: { metan: { [field]: false } } } });
    assert.equal(await barSave.isDisabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    await bar.getByRole('button', { name: '元に戻す', exact: true }).click();
    await bar.waitFor({ state: 'hidden' });
    assert.equal(await windowValue(), true);
    assert.equal(await toggle.isChecked(), false);
    assert.equal((await saved(page)).mascot.characters.metan[field], false);
    assert.equal(await page.evaluate(() => mock.writes.length), 0);
  }, 'app', { mascot: { characters: { metan: { [field]: false } } } }));
}

test('mascot flip returning to saved OFF keeps its explicit preview behind a held sound preview', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await openCharacter(page.locator('#settings-mascot'), '四国めたん');
  const row = page.locator('#settings-mascot').getByRole('group', { name: '四国めたん' });
  const flip = row.getByLabel('左右反転');
  const notify = page.locator('#notify-sound');
  const bar = draftBar(page);
  const barSave = bar.getByRole('button', { name: '保存', exact: true });
  const discard = bar.getByRole('button', { name: '元に戻す', exact: true });
  await row.getByLabel('四国めたんを有効にする').check();
  await row.getByRole('button', { name: '表示する' }).click();
  await page.evaluate(() => mock.toggleMascotHeader('metan', 'flipX'));
  await row.getByText('表示中（反転）', { exact: true }).waitFor();
  assert.equal(await flip.isChecked(), false);

  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now() + 1000));
  const previewStart = await page.evaluate(() => {
    mock.holdPreviews = true;
    return mock.previews.length;
  });
  await notify.check();
  await page.clock.runFor(120);
  assert.equal(await page.evaluate(() => mock.heldPreviews.length), 1);
  await notify.uncheck();
  await flip.check();
  await page.clock.runFor(50);
  await flip.uncheck();
  await page.clock.runFor(120);
  assert.deepEqual(await page.evaluate(start => mock.previews.slice(start).map(({ patch }) => patch), previewStart),
    [{ ui: { notifySound: true } }]);
  await page.evaluate(() => {
    mock.holdPreviews = false;
    mock.heldPreviews.shift()();
  });
  await page.clock.resume();

  await row.getByText('表示中', { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => mock.patch), { mascot: { characters: { metan: { flipX: false } } } });
  await discard.waitFor();
  assert.equal(await barSave.isDisabled(), true);
  assert.equal(await save(page).isDisabled(), true);
  await discard.click();
  await row.getByText('表示中（反転）', { exact: true }).waitFor();
  await bar.waitFor({ state: 'hidden' });
  assert.equal(await flip.isChecked(), false);
  assert.equal((await saved(page)).mascot.characters.metan.flipX, false);
  assert.equal(await page.evaluate(() => mock.writes.length), 0);
}, 'app'));

test('mascot flip applies ON then OFF across held replies after an applied OFF and manual ON', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await openCharacter(page.locator('#settings-mascot'), '四国めたん');
  const row = page.locator('#settings-mascot').getByRole('group', { name: '四国めたん' });
  const flip = row.getByLabel('左右反転');
  const notify = page.locator('#notify-sound');
  const bar = draftBar(page);
  const barSave = bar.getByRole('button', { name: '保存', exact: true });
  const discard = bar.getByRole('button', { name: '元に戻す', exact: true });
  const normal = row.getByText('表示中', { exact: true });
  const mirrored = row.getByText('表示中（反転）', { exact: true });
  const flipPreview = () => page.evaluate(() => {
    const { preview, restore } = mock.mascotToggles.get('metan.flipX');
    return { preview, restore };
  });
  await row.getByLabel('四国めたんを有効にする').check();
  await row.getByRole('button', { name: '表示する' }).click();
  assert.equal((await saved(page)).mascot.characters.metan.flipX, false);
  await flip.check();
  await mirrored.waitFor();
  await flip.uncheck();
  await normal.waitFor();
  await page.evaluate(() => mock.flushPreview());
  assert.deepEqual(await flipPreview(), { preview: false, restore: false });
  await page.evaluate(() => mock.toggleMascotHeader('metan', 'flipX'));
  await mirrored.waitFor();
  assert.deepEqual(await flipPreview(), { preview: false, restore: true });

  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now() + 1000));
  const previewStart = await page.evaluate(() => {
    mock.holdPreviews = true;
    return mock.previews.length;
  });
  await notify.check();
  await page.clock.runFor(120);
  assert.equal(await page.evaluate(() => mock.heldPreviews.length), 1);
  assert.equal(await page.evaluate(() => mock.runtime.ui.notifySound), true);
  assert.deepEqual(await flipPreview(), { preview: false, restore: true });
  await notify.uncheck();
  await flip.check();
  await page.clock.runFor(50);
  assert.equal(await page.evaluate(start => mock.previews.length - start, previewStart), 1);

  await page.evaluate(() => mock.heldPreviews.shift()());
  await page.clock.resume();
  await page.waitForFunction(start => mock.previews.length > start + 1 && mock.heldPreviews.length === 1, previewStart);
  assert.deepEqual(await flipPreview(), { preview: true, restore: true });
  await mirrored.waitFor();
  await flip.uncheck();
  assert.equal(await barSave.isDisabled(), true);
  assert.equal(await save(page).isDisabled(), true);
  await page.evaluate(() => {
    mock.holdPreviews = false;
    mock.heldPreviews.shift()();
  });
  await normal.waitFor();
  await page.evaluate(() => mock.flushPreview());
  const previews = await page.evaluate(start => mock.previews.slice(start), previewStart);
  assert.deepEqual(previews.map(({ patch }) => patch.mascot?.characters.metan.flipX), [false, true, false]);
  assert.ok(previews[0].seq < previews[1].seq && previews[1].seq < previews[2].seq);
  assert.deepEqual(await page.evaluate(() => mock.stalePreviews), []);
  assert.deepEqual(await flipPreview(), { preview: false, restore: true });
  assert.equal(await page.evaluate(() => mock.runtime.ui.notifySound), false);
  assert.equal(await barSave.isDisabled(), true);
  assert.equal(await save(page).isDisabled(), true);

  await discard.click();
  await mirrored.waitFor();
  await bar.waitFor({ state: 'hidden' });
  assert.equal(await flip.isChecked(), false);
  assert.equal((await saved(page)).mascot.characters.metan.flipX, false);
  assert.equal(await page.evaluate(() => mock.writes.length), 0);
}, 'app'));

for (const interruption of ['volume autosave', 'invalid NG regex']) {
  test(`mascot flip reapplies OFF after coalescing ON and OFF during ${interruption}`, async t => withSettings(t, async page => {
    await openSettingsTab(page);
    await openCharacter(page.locator('#settings-mascot'), '四国めたん');
    const row = page.locator('#settings-mascot').getByRole('group', { name: '四国めたん' });
    const flip = row.getByLabel('左右反転');
    const notify = page.locator('#notify-sound');
    const bar = draftBar(page);
    const normal = row.getByText('表示中', { exact: true });
    const mirrored = row.getByText('表示中（反転）', { exact: true });
    await row.getByLabel('四国めたんを有効にする').check();
    await row.getByRole('button', { name: '表示する' }).click();
    assert.equal((await saved(page)).mascot.characters.metan.flipX, false);
    await flip.check();
    await mirrored.waitFor();
    await flip.uncheck();
    await normal.waitFor();
    await page.evaluate(() => mock.flushPreview());
    await page.evaluate(() => mock.toggleMascotHeader('metan', 'flipX'));
    await mirrored.waitFor();

    if (interruption === 'invalid NG regex') {
      await page.locator('.mod-bulk-editor summary').click();
    }
    await page.clock.install();
    await page.clock.pauseAt(new Date(Date.now() + 1000));
    const previewStart = await page.evaluate(() => {
      mock.holdPreviews = true;
      return mock.previews.length;
    });
    await notify.check();
    await page.clock.runFor(120);
    assert.equal(await page.evaluate(() => mock.heldPreviews.length), 1);
    assert.equal(await page.evaluate(() => mock.runtime.ui.notifySound), true);
    await notify.uncheck();

    if (interruption === 'volume autosave') {
      await settingsVolume(page).press('ArrowLeft');
      await page.clock.runFor(250);
      await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 0.99 &&
        !document.querySelector('#tts-master-volume').matches(':disabled'));
      assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.99]);
    } else {
      await page.evaluate(() => {
        mock.previewError = { code: 'invalidModeration', paths: ['moderation.ngWords'] };
      });
      await page.getByLabel('NGワードを一括編集').fill('(private');
    }

    await flip.check();
    await page.clock.runFor(50);
    await flip.uncheck();
    assert.equal(await page.evaluate(start => mock.previews.length - start, previewStart), 1);
    await mirrored.waitFor();
    await page.evaluate(() => {
      mock.holdPreviews = false;
      mock.heldPreviews.shift()();
    });
    await page.clock.resume();

    await normal.waitFor();
    assert.deepEqual(await page.evaluate(() => mock.patch),
      { mascot: { characters: { metan: { flipX: false } } } });
    const previews = await page.evaluate(start => mock.previews.slice(start), previewStart);
    assert.deepEqual(previews.map(({ patch }) => patch.mascot.characters.metan.flipX), [false, false]);
    const path = 'mascot.characters.metan.flipX';
    assert.ok(previews[1].mascotToggleVersions[path] > previews[0].mascotToggleVersions[path]);
    if (interruption === 'volume autosave') {
      assert.equal(await bar.getByRole('button', { name: '保存', exact: true }).isDisabled(), true);
      assert.equal(await save(page).isDisabled(), true);
    } else {
      assert.equal(await page.getByLabel('NGワードを一括編集').getAttribute('aria-invalid'), 'true');
      assert.deepEqual(await page.evaluate(() => mock.runtime.moderation), (await saved(page)).moderation);
    }
    await bar.getByRole('button', { name: '元に戻す', exact: true }).click();
    await mirrored.waitFor();
    await bar.waitFor({ state: 'hidden' });
    assert.equal(await flip.isChecked(), false);
    assert.equal((await saved(page)).mascot.characters.metan.flipX, false);
  }, 'app'));
}

for (const finish of ['discard', 'save']) {
  test(`returning mascot toggles to saved OFF restores manual ON on ${finish}`, async t => withSettings(t, async page => {
    await openSettingsTab(page);
    await openCharacter(page.locator('#settings-mascot'), '四国めたん');
    const row = page.locator('#settings-mascot').getByRole('group', { name: '四国めたん' });
    const flip = row.getByLabel('左右反転');
    const pin = row.getByLabel('既定で最前面');
    const notify = page.locator('#notify-sound');
    const bar = draftBar(page);
    const saveDraft = bar.getByRole('button', { name: '保存', exact: true });
    const discard = bar.getByRole('button', { name: '元に戻す' });
    await row.getByLabel('四国めたんを有効にする').check();
    await row.getByRole('button', { name: '表示する' }).click();
    await page.evaluate(() => {
      mock.toggleMascotHeader('metan', 'flipX');
      mock.toggleMascotHeader('metan', 'alwaysOnTop');
    });
    await row.getByText('表示中（反転）', { exact: true }).waitFor();
    assert.equal(await flip.isChecked(), false);
    assert.equal(await pin.isChecked(), false);

    await flip.check();
    await pin.check();
    await page.evaluate(() => mock.flushPreview());
    await flip.uncheck();
    await pin.uncheck();
    await page.evaluate(() => mock.flushPreview());
    await row.getByText('表示中', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => mock.mascot.windows[1].alwaysOnTop), false);
    assert.deepEqual(await page.evaluate(() => mock.patch), {
      mascot: { characters: { metan: { flipX: false, alwaysOnTop: false } } },
    });
    await discard.waitFor();
    assert.equal(await discard.isEnabled(), true);
    assert.equal(await saveDraft.isDisabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    assert.equal(await page.evaluate(() => mock.writes.length), 0);

    if (finish === 'save') {
      await notify.check();
      await saveDraft.click();
      await page.waitForFunction(() => mock.saved.ui.notifySound);
    } else {
      await discard.click();
    }
    await row.getByText('表示中（反転）', { exact: true }).waitFor();
    await bar.waitFor({ state: 'hidden' });
    assert.equal(await page.evaluate(() => mock.mascot.windows[1].alwaysOnTop), true);
    const { flipX, alwaysOnTop } = (await saved(page)).mascot.characters.metan;
    assert.deepEqual({ flipX, alwaysOnTop }, { flipX: false, alwaysOnTop: false });
    assert.equal(await page.evaluate(() => mock.writes.length), finish === 'save' ? 1 : 0);

    await page.evaluate(() => {
      mock.toggleMascotHeader('metan', 'flipX');
      mock.toggleMascotHeader('metan', 'alwaysOnTop');
    });
    await notify.press('Space');
    await discard.click();
    await bar.waitFor({ state: 'hidden' });
    await row.getByText('表示中', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => mock.mascot.windows[1].alwaysOnTop), false);
  }, 'app', { mascot: { characters: { metan: { alwaysOnTop: false } } } }));
}

test('mascot flip keeps the canvas and animation at minimum size across both renderers', async t => {
  const page = await browser.newPage({ viewport: { width: 176, height: 220 }, hasTouch: true });
  t.after(() => page.close());
  page.setDefaultTimeout(5000);
  // 素材と SDK の代わりにマウント回数とアニメーションへの参照を記録する。
  for (const [kind, mount] of [['live2d', 'mountModel'], ['psd', 'mountPsdModel']]) {
    await page.route('**/mascot/' + kind + '/runtime.ts*', route => route.fulfill({
      contentType: 'application/javascript',
      body: 'export function ' + mount + '(canvas, model, ...args) { window.mounts.push(model.kind); window.animation = args.find(arg => typeof arg === "function"); return () => {}; }',
    }));
  }
  await page.addInitScript(() => {
    const label = 'mascot-metan';
    const callbacks = [], handlers = {};
    const state = { character: 'metan', enabled: true, visible: true, modelId: 'live2d', alwaysOnTop: true,
      flipX: false, expressionsEnabled: true, expressionEpoch: 2, generation: 1, stateRevision: 1 };
    window.actions = [];
    window.mounts = [];
    window.loads = 0;
    window.emitMascot = (event, payload) => callbacks[handlers[event]]({ event, payload: structuredClone(payload) });
    window.changeModel = (modelId, visible) => {
      Object.assign(state, { modelId, visible });
      state.generation++;
      state.stateRevision++;
      window.emitMascot('mascot-state', state);
    };
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label }, currentWebview: { label } },
      transformCallback: callback => callbacks.push(callback) - 1,
      async invoke(command, args) {
        if (command === 'plugin:event|listen') return handlers[args.event] = args.handler;
        if (command === 'mascot_snapshot') return structuredClone(state);
        if (command === 'live2d_active_model') {
          window.loads++;
          return { ...state, sdkInstalled: true, model: { kind: state.modelId, id: state.modelId, name: state.modelId } };
        }
        if (command === 'mascot_window_action') {
          window.actions.push(args.action);
          if (args.action !== 'toggle_flip') return;
          state.flipX = !state.flipX;
          state.stateRevision++;
          window.emitMascot('mascot-state', state);
          for (const stateRevision of [state.stateRevision, state.stateRevision - 1])
            window.emitMascot('mascot-state', { ...state, stateRevision, flipX: !state.flipX });
        }
      },
    };
  });
  await page.goto(new URL('/mascot.html', fixture).href);
  const flip = page.getByRole('button', { name: '反転' });
  const canvas = page.locator('canvas');
  await canvas.tap();
  assert.equal(await page.locator('header').evaluate(header => {
    const rect = header.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && [...header.children].every(el => {
      const box = el.getBoundingClientRect();
      return box.left >= rect.left && box.right <= rect.right && box.top === header.firstElementChild.getBoundingClientRect().top
        && el.scrollWidth <= el.clientWidth && box.width >= 24;
    });
  }), true);
  const resize = await page.locator('.resize').boundingBox();
  assert.ok(resize.x > 140 && resize.y > 180);
  await page.getByTitle('ドラッグして移動').tap();
  await page.getByTitle('ドラッグしてサイズ変更').tap();
  await page.getByRole('button', { name: '最前面' }).tap();
  for (const kind of ['live2d', 'psd']) {
    if (kind === 'psd') await page.evaluate(() => changeModel('psd', true));
    await page.locator('canvas[aria-label="' + kind + '"]').waitFor();
    const frame = await page.evaluate(generation => {
      window.original = document.querySelector('canvas');
      emitMascot('mascot-frame', { generation, sequence: 1, reactions: ['happy'],
        lipSync: { utteranceId: 'speech', amplitudes: [30, 120], positionMs: 10 }, expressionEpoch: 2 });
      return animation();
    }, kind === 'psd' ? 2 : 1);
    assert.equal(frame.reaction.value, 'happy');
    assert.deepEqual(frame.lip.value, { utteranceId: 'speech', amplitudes: [30, 120], positionMs: 10 });
    if (kind === 'live2d') await flip.tap();
    else {
      assert.equal(await flip.getAttribute('aria-pressed'), 'true');
      await flip.press('Space');
      assert.equal(await flip.evaluate(el => el.matches(':focus-visible') && getComputedStyle(el).outlineStyle === 'solid'), true);
      assert.equal(await canvas.evaluate(el => getComputedStyle(el).transform), 'none');
      await flip.click();
    }
    assert.equal(await flip.getAttribute('aria-pressed'), 'true');
    assert.equal(await canvas.evaluate(el => el === window.original && getComputedStyle(el).transform), 'matrix(-1, 0, 0, 1, 0, 0)');
    assert.deepEqual(await page.evaluate(() => animation()), frame);
  }
  assert.deepEqual(await page.evaluate(() => [loads, mounts]), [2, ['live2d', 'psd']]);
  await page.evaluate(() => changeModel('psd', false));
  await canvas.waitFor({ state: 'detached' });
  await page.evaluate(() => changeModel('psd', true));
  assert.equal(await canvas.evaluate(el => getComputedStyle(el).transform), 'matrix(-1, 0, 0, 1, 0, 0)');
  const hide = page.getByRole('button', { name: '非表示' });
  await hide.tap();
  await hide.press('Enter');
  assert.deepEqual(await page.evaluate(() => actions), ['drag', 'resize', 'toggle_pin', 'toggle_flip', 'toggle_flip', 'toggle_flip', 'hide', 'hide']);
});

for (const revisionGap of [false, true]) {
  test('replacing the TTS dictionary clears unsaved edits' + (revisionGap ? ' across a revision gap' : ''), async t => withSettings(t, async page => {
    const dictionary = [{ from: ' 草 ', to: 'くさ', regex: false }];
    await page.evaluate(({ entries, revisionGap }) => {
      window.mock.saved.tts.options.dictionary = entries;
      window.mock.revision++;
      window.mock.configSync.reloadRequired = true;
      window.mock.importTtsDictionary = ({ raw, mode }) => {
        if (mode !== 'replace') throw new Error('expected replace');
        if (revisionGap) {
          window.mock.saved.goals.showInApp = true;
          window.mock.revision++;
        }
        const dictionary = JSON.parse(raw).entries.slice(0, 1);
        window.mock.saved.tts.options.dictionary = dictionary;
        return {
          revision: ++window.mock.revision, dictionary, added: 0, replaced: 1,
          skippedDuplicate: 0,
          rejected: Array.from({ length: 20 }, (_, i) => ({ index: i + 2, reason: 'fromが不正です' })),
          rejectedCount: 22, total: 1,
        };
      };
    }, { entries: dictionary, revisionGap });
    await reloadSettings(page).click();
    const from = page.locator('#tts-dict-from-0');
    await from.waitFor();
    await from.fill('未保存');
    await page.locator('#tts-dictionary-import-mode').selectOption('replace');
    await page.locator('#tts-dictionary-import-text').fill(JSON.stringify({
      schema: 'fast-comment-tts-dictionary', version: 1,
      entries: [...dictionary, ...Array(22).fill({ to: '' })],
    }));
    await page.getByRole('button', { name: '貼り付けて取り込む' }).click();
    await page.getByText('ほか 2 件', { exact: true }).waitFor();
    await page.getByText('2 件目 — fromが不正です', { exact: true }).waitFor();
    assert.equal(await from.inputValue(), ' 草 ');
    if (revisionGap) {
      assert.equal(await save(page).isDisabled(), true);
      await reloadSettings(page).click();
    }
    const config = await saveSettings(page);
    assert.deepEqual(config.tts.options.dictionary, dictionary);
    if (revisionGap) assert.equal(config.goals.showInApp, true);
  }));
}

test('the TTS dictionary editor limits row additions', async t => withSettings(t, async page => {
  await page.evaluate(() => {
    window.mock.saved.tts.options.dictionary = Array.from({ length: 1000 }, (_, i) => ({
      from: String(i), to: '', regex: false,
    }));
    window.mock.revision++;
    window.mock.configSync.reloadRequired = true;
  });
  await reloadSettings(page).click();
  await page.locator('#tts-dict-from-999').waitFor();
  const editor = page.getByRole('group', { name: '読み上げ辞書', exact: true });
  const add = editor.getByRole('button', { name: '行追加' });
  assert.equal(await add.isDisabled(), true);
  await editor.getByRole('button', { name: '削除', exact: true }).first().click();
  assert.equal(await add.isEnabled(), true);
}));

test('the TTS dictionary editor flags both fields at 201 Unicode characters', async t => withSettings(t, async page => {
  const editor = page.getByRole('group', { name: '読み上げ辞書', exact: true });
  await editor.getByRole('button', { name: '行追加' }).click();
  const emoji = '🍣'.repeat(200);
  for (const key of ['from', 'to']) {
    const input = editor.locator(`#tts-dict-${key}-0`);
    assert.equal(await input.getAttribute('maxlength'), null);
    await input.fill(emoji);
    assert.equal(await input.inputValue(), emoji);
    assert.equal(await input.getAttribute('aria-invalid'), 'false');
    await input.press('End');
    await page.keyboard.insertText('あ');
    assert.equal(await input.inputValue(), emoji + 'あ');
    assert.equal(await input.getAttribute('aria-invalid'), 'true');
    assert.equal(await input.evaluate(el => getComputedStyle(el).borderTopColor), 'rgb(239, 154, 154)');
    await input.press('Backspace');
    assert.equal(await input.inputValue(), emoji);
    assert.equal(await input.getAttribute('aria-invalid'), 'false');
  }
  const config = await saveSettings(page);
  assert.deepEqual(config.tts.options.dictionary, [{ from: emoji, to: emoji, regex: false }]);
}));

async function importModeration(page, moderation) {
  await page.locator('#moderation-import-json').fill(JSON.stringify({ moderation }));
  await moderationImport(page).getByRole('button', { name: 'テキストから読込' }).click();
}


async function saveSettings(page, writeCount = 1) {
  await save(page).click();
  await page.waitForFunction(n => window.mock.writes.length === n, writeCount);
  await page.getByText('保存しました', { exact: true }).waitFor();
  return saved(page);
}

for (const service of services) {
  const port = page => page.locator('#' + service.prefix + '-port');
  const id = page => page.locator('#' + service.prefix + '-client-id');

  async function start(page, nextId = 'new-client', nextPort = '40321') {
    await id(page).fill(nextId);
    await port(page).fill(nextPort);
    await page.getByRole('button', { name: service.connect, exact: true }).click();
    await page.waitForFunction(key => !!window.mock.login[key], service.key);
  }

  const accept = page => page.evaluate(key => window.mock.login[key].accept(), service.key);
  const finish = (page, result) => page.evaluate(({ key, result }) => {
    window.mock.login[key].finish(typeof result === 'string' ? new Error(result) : result);
  }, { key: service.key, result });

  test(service.name + ' preserves the caret when editing a valid port', async t => withSettings(t, async page => {
    await port(page).fill('040123');
    await port(page).evaluate(input => input.setSelectionRange(3, 3));
    await port(page).press('5');
    assert.equal(await port(page).inputValue(), '0405123');
    // Repair the out-of-range edit at the caret, preserving the leading zeros.
    await port(page).press('Delete');
    assert.equal(await port(page).inputValue(), '040523');
    assert.equal(await port(page).evaluate(el => el.selectionStart), 4);
  }));

  test(service.name + ' prevents saving an invalid port and permits correction', async t => withSettings(t, async page => {
    await port(page).fill('65536');
    assert.equal(await save(page).isDisabled(), true);
    assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
    await port(page).fill('65535');
    assert.equal((await saveSettings(page))[service.key].callbackPort, 65535);
  }));

  test(service.name + ' preserves the saved connection settings during a full import', async t => withSettings(t, async page => {
    await start(page);
    await accept(page);
    const config = await initial(page);
    config[service.key].callbackPort = 41321;
    config.credentials[service.id] = 'backup-client';
    config.ui.notifyVolume = 0.8;
    await importConfig(page, { config });
    await page.getByText(/ログイン中の.*Client ID.*待受ポート/).waitFor();
    assert.equal(await id(page).inputValue(), 'new-client');
    assert.equal(await port(page).inputValue(), '40321');
    assert.equal((await saved(page)).ui.notifyVolume, 0.8);
    await finish(page, { ...service.ready, clientId: 'new-client' });
    await page.getByText(/として(ログイン|接続)中/).waitFor();
    const next = await saveSettings(page, 2);
    assert.equal(next.credentials[service.id], 'new-client');
    assert.equal(next[service.key].callbackPort, 40321);
  }));

  for (const result of ['success', 'cancelled', 'failure before save']) {
    test(service.name + ' reads saved ClientID and port after ' + result, async t => withSettings(t, async page => {
      await start(page, 'typed-client', '040321');
      if (result !== 'failure before save') await accept(page);
      const reads = await page.evaluate(() => window.mock.reads);
      await finish(page, result === 'success' ? { ...service.ready, clientId: 'typed-client' } : result);
      await page.waitForFunction(n => window.mock.reads > n, reads);
      if (result === 'failure before save') {
        // Nothing was saved: the ClientID field shows the saved ID again (the full save does not send it),
        // and the typed port stays because the full save sends it.
        await page.waitForFunction(() => window.mock.configSync.reloading === 0);
        assert.equal(await id(page).inputValue(), (await initial(page)).credentials[service.id]);
        assert.equal(await port(page).inputValue(), '040321');
        const next = await saveSettings(page);
        assert.equal(next.credentials[service.id], (await initial(page)).credentials[service.id]);
        assert.equal(next[service.key].callbackPort, 40321);
        return;
      }
      const expected = await saved(page);
      await page.waitForFunction(({ prefix, expected }) => document.getElementById(prefix + '-port').value === String(expected), { prefix: service.prefix, expected: expected[service.key].callbackPort });
      // Inputs and the parent form must both reflect what was actually persisted.
      assert.equal(await id(page).inputValue(), expected.credentials[service.id]);
      assert.equal(await port(page).inputValue(), String(expected[service.key].callbackPort));
      const next = await saveSettings(page);
      assert.equal(next.credentials[service.id], expected.credentials[service.id]);
      assert.equal(next[service.key].callbackPort, expected[service.key].callbackPort);
    }));
  }

  test(service.name + ' ignores an older login read after a successful full import reload', async t => withSettings(t, async page => {
    await start(page);
    await accept(page);
    await page.evaluate(() => { window.mock.holdReads = true; });
    await finish(page, 'cancelled');
    await page.waitForFunction(() => window.mock.heldReads.length === 1);
    await page.evaluate(() => { window.mock.holdReads = false; });
    const config = await initial(page);
    config.credentials[service.id] = 'imported-after-login';
    config[service.key].callbackPort = 41322;
    await importConfig(page, { config });
    await page.getByText(/設定をインポートしました/).waitFor();
    await page.evaluate(() => window.mock.heldReads.shift()());
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
    assert.equal(await id(page).inputValue(), 'imported-after-login');
    assert.equal(await port(page).inputValue(), '41322');
    assert.equal(await page.evaluate(() => window.mock.configSync.reloadRequired), false);
    assert.equal(await save(page).isEnabled(), true);
  }));

  test(service.name + ' can cancel a pending login during a full reload', async t => withSettings(t, async page => {
    await start(page);
    await page.evaluate(() => { window.mock.readsToFail = 1; });
    await finish(page, 'cancelled');
    await reloadSettings(page).waitFor();
    await start(page);
    const attempt = await page.evaluate(key => window.mock.login[key].attempt, service.key);
    await page.evaluate(() => { window.mock.holdReads = true; });
    await reloadSettings(page).click();
    await page.waitForFunction(() => window.mock.heldReads.length === 1);
    assert.equal(await page.locator('#appearance-theme').isDisabled(), true);
    assert.equal(await port(page).isDisabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    const cancel = page.getByRole('button', { name: service.cancel, exact: true });
    assert.equal(await cancel.isEnabled(), true);
    await cancel.click();
    assert.deepEqual(await page.evaluate(() => window.mock.cancels), [{ command: service.cancelCommand, attempt }]);
    await page.evaluate(() => { window.mock.holdReads = false; });
    await finish(page, 'cancelled');
    await page.evaluate(() => window.mock.heldReads.shift()());
    await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  }));

  test(service.name + ' closing settings cancels login and leaves the goals toggle enabled', async t => withSettings(t, async page => {
    await page.getByRole('tab', { name: '設定', exact: true }).click();
    if (service.key === 'twitcasting') {
      await page.locator('details').filter({ hasText: '自分の ClientID を使う' }).locator('summary').click();
    }
    await start(page);
    await accept(page);
    const attempt = await page.evaluate(key => window.mock.login[key].attempt, service.key);
    await page.getByRole('tab', { name: 'コメント', exact: true }).click();
    await page.waitForFunction(() => window.mock.cancels.length === 1);
    assert.deepEqual(await page.evaluate(() => window.mock.cancels), [{ command: service.cancelCommand, attempt }]);
    await finish(page, 'cancelled');
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
    assert.equal(await page.evaluate(() => window.mock.configSync.reloadRequired), false);
    assert.equal(await page.getByRole('checkbox', { name: 'コメビュに表示' }).isEnabled(), true);
  }, 'app'));

  test(service.name + ' asks to reload when the post-login read fails', async t => withSettings(t, async page => {
    await start(page);
    await accept(page);
    await page.evaluate(() => { window.mock.readsToFail = 1; });
    await finish(page, { ...service.ready, clientId: 'new-client' });
    await page.getByText('設定を読み直してください', { exact: false }).first().waitFor();
    assert.equal(await save(page).isDisabled(), true);
    assert.equal(await id(page).isEnabled(), true);
    assert.equal(await port(page).isEnabled(), true);
    await page.getByRole('button', { name: '設定を再読み込み', exact: true }).click();
    await page.getByText(/として(ログイン|接続)中/).waitFor();
    assert.equal(await id(page).inputValue(), 'new-client');
    assert.equal(await save(page).isEnabled(), true);
  }));

  test(service.name + ' locks its ClientID and port through the post-login read', async t => withSettings(t, async page => {
    await start(page, 'new-client', '040321');
    await accept(page);
    assert.equal(await id(page).isDisabled(), true);
    assert.equal(await port(page).isDisabled(), true);
    await page.getByText('OAuth の接続処理中です').waitFor();

    await page.evaluate(() => { window.mock.holdReads = true; });
    await finish(page, { ...service.ready, clientId: 'new-client' });
    await page.waitForFunction(() => window.mock.heldReads.length === 1);
    assert.equal(await id(page).isDisabled(), true);
    assert.equal(await port(page).isDisabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    const other = services.find(candidate => candidate.key !== service.key);
    assert.equal(await page.locator('#' + other.prefix + '-client-id').isEnabled(), true);
    assert.equal(await page.locator('#' + other.prefix + '-port').isEnabled(), true);

    await page.evaluate(() => { window.mock.holdReads = false; window.mock.heldReads.shift()(); });
    await page.getByText(/として(ログイン|接続)中/).waitFor();
    assert.equal(await id(page).isEnabled(), true);
    assert.equal(await port(page).isEnabled(), true);
    assert.equal(await save(page).isEnabled(), true);
    assert.equal(await id(page).inputValue(), 'new-client');
    assert.equal(await port(page).inputValue(), '40321');
    await id(page).fill('next-client');
    await port(page).fill('40322');
    const next = await saveSettings(page);
    assert.equal(next.credentials[service.id], 'new-client');
    assert.equal(next[service.key].callbackPort, 40322);
  }));

  test(service.name + ' times out an unanswered post-login read', async t => withSettings(t, async page => {
    await start(page);
    await accept(page);
    await page.clock.install();
    await page.evaluate(() => { window.mock.holdReads = true; });
    await finish(page, { ...service.ready, clientId: 'new-client' });
    await page.waitForFunction(() => window.mock.heldReads.length === 1);
    assert.equal(await id(page).isDisabled(), true);

    await page.clock.fastForward(10_000);
    await page.getByText('設定を読み直してください', { exact: false }).first().waitFor();
    assert.equal(await id(page).isEnabled(), true);
    assert.equal(await port(page).isEnabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    assert.equal(await page.evaluate(() => window.mock.heldReads.length), 1);

    await page.evaluate(() => { window.mock.holdReads = false; });
    await page.getByRole('button', { name: '設定を再読み込み', exact: true }).click();
    const next = await saveSettings(page);
    assert.equal(next.credentials[service.id], 'new-client');
    assert.equal(next[service.key].callbackPort, 40321);
  }));

  test(service.name + ' retries a timed-out manual reload and ignores its late reply', async t => withSettings(t, async page => {
    await start(page);
    await accept(page);
    await page.evaluate(() => { window.mock.readsToFail = 1; });
    await finish(page, 'cancelled');
    const reload = page.getByRole('button', { name: '設定を再読み込み', exact: true });
    await reload.waitFor();
    await page.clock.install();
    await page.evaluate(() => { window.mock.holdReads = true; });
    await reload.click();
    await page.waitForFunction(() => window.mock.heldReads.length === 1);
    assert.equal(await page.getByRole('button', { name: '読込中...', exact: true }).isDisabled(), true);

    await page.clock.fastForward(10_000);
    await reload.waitFor();
    assert.equal(await reload.isEnabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    await page.evaluate(({ key, id }) => {
      window.mock.saved.credentials[id] = 'retry-client';
      window.mock.saved[key].callbackPort = 40322;
      window.mock.revision++;
      window.mock.holdReads = false;
    }, service);
    await reload.click();
    await page.waitForFunction(prefix => document.getElementById(prefix + '-port').value === '40322', service.prefix);
    await page.evaluate(() => {
      window.mock.heldReads.shift()();
      return new Promise(resolve => requestAnimationFrame(resolve));
    });
    assert.equal(await id(page).inputValue(), 'retry-client');
    assert.equal(await port(page).inputValue(), '40322');
    assert.equal(await save(page).isEnabled(), true);
  }));

  test(service.name + ' cancels the login attempt it started', async t => withSettings(t, async page => {
    await start(page);
    const attempt = await page.evaluate(key => window.mock.login[key].attempt, service.key);
    assert.equal(typeof attempt, 'string');
    assert.ok(attempt.length > 0);
    await page.getByRole('button', { name: service.cancel, exact: true }).click();
    await page.waitForFunction(() => window.mock.cancels.length === 1);
    assert.deepEqual(await page.evaluate(() => window.mock.cancels), [{ command: service.cancelCommand, attempt }]);
    await finish(page, 'cancelled');
    await start(page, 'new-client', '40322');
    assert.notEqual(await page.evaluate(key => window.mock.login[key].attempt, service.key), attempt);
  }));

  test(service.name + ' hides login status for a different saved ClientID', async t => withSettings(t, async page => {
    await start(page);
    await accept(page);
    await finish(page, { ...service.ready, clientId: 'new-client' });
    const account = page.getByText(/として(ログイン|接続)中/);
    await account.waitFor();
    const config = await initial(page);
    config.credentials[service.id] = 'different-client';
    await importConfig(page, { config });
    await page.getByText(/設定をインポートしました/).waitFor();
    assert.equal(await account.count(), 0);
  }));
}

test('closing untouched settings before its initial config reply leaves the goals toggle enabled', async t => withSettings(t, async page => {
  const toggle = page.getByRole('checkbox', { name: 'コメビュに表示' });
  await toggle.waitFor();
  await page.evaluate(() => { window.mock.holdReads = true; });
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await page.waitForFunction(() => window.mock.heldReads.length === 1);
  await page.getByRole('tab', { name: 'コメント', exact: true }).click();
  await page.evaluate(() => window.mock.heldReads.shift()());
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  assert.equal(await page.evaluate(() => window.mock.configSync.reloadRequired), false);
  assert.equal(await toggle.isEnabled(), true);
}, 'app'));

test('youtube_orientation_select_saves_through_full_save', async t => withSettings(t, async page => {
  const orientation = page.locator('#xpost-youtube-orientation');
  assert.equal(await orientation.inputValue(), 'horizontal');
  assert.deepEqual(await orientation.locator('option').allTextContents(), [
    '横長配信のみ（既定）', '縦型配信のみ（Shorts）', '横長・縦型の両方',
  ]);
  await orientation.selectOption('both');
  assert.equal((await saved(page)).xPost.youtubeOrientation, undefined);
  assert.equal((await saveSettings(page)).xPost.youtubeOrientation, 'both');
  await orientation.selectOption('vertical');
  assert.equal((await saveSettings(page, 2)).xPost.youtubeOrientation, 'vertical');
}));

test('twitcasting_mode_select_saves_through_full_save', async t => withSettings(t, async page => {
  const mode = page.locator('#twitcasting-mode');
  assert.equal(await mode.inputValue(), 'auto');
  assert.deepEqual(await mode.locator('option').allTextContents(), ['自動(既定)', '非公式のみ', '公式 API のみ']);
  await page.getByText(/次回の接続/).first().waitFor();
  // ログイン中(接続処理を終えた後)でも mode は変えられ、全体保存で revision 付きに保存される。
  await page.locator('#twitcasting-client-id').fill('new-client');
  await page.getByRole('button', { name: 'ログイン', exact: true }).click();
  await page.waitForFunction(() => !!window.mock.login.twitcasting);
  await page.evaluate(() => window.mock.login.twitcasting.accept());
  await page.evaluate(() => window.mock.login.twitcasting.finish({ state: 'ready', screenId: 'current-tc', clientId: 'new-client' }));
  await page.getByText(/として(ログイン|接続)中/).waitFor();
  assert.equal(await mode.isEnabled(), true);
  const revision = await page.evaluate(() => window.mock.revision);
  await mode.selectOption({ label: '公式 API のみ' });
  const next = await saveSettings(page);
  assert.equal(next.twitcasting.mode, 'official');
  assert.equal(next.credentials.twitcastingClientId, 'new-client');
  assert.deepEqual(await page.evaluate(() => window.mock.baseRevisions.at(-1)), revision);
  assert.equal(await mode.inputValue(), 'official');
}));

test('ツイキャス treats a missing connect result as a failure', async t => withSettings(t, async page => {
  await page.locator('#twitcasting-client-id').fill('new-client');
  const login = page.getByRole('button', { name: 'ログイン', exact: true });
  await login.click();
  await page.evaluate(() => window.mock.login.twitcasting.finish(null));
  await login.waitFor();
  assert.equal(await page.getByText('ツイキャスにログインしました', { exact: true }).count(), 0);
}));

test('a committed import blocks stale settings saves until reloaded', async t => withSettings(t, async page => {
  const config = await initial(page);
  config.credentials.twitcastingClientId = 'imported-client';
  config.twitcasting.callbackPort = 40222;
  await page.evaluate(() => { window.mock.readsToFail = 1; });
  await importConfig(page, { config });
  await page.getByText('設定を読み直してください', { exact: false }).first().waitFor();
  assert.equal(await save(page).isDisabled(), true);
  assert.equal((await saved(page)).credentials.twitcastingClientId, 'imported-client');
  await page.getByRole('button', { name: '設定を再読み込み', exact: true }).click();
  await page.locator('#twitcasting-client-id').evaluate(input => {
    if (input.value !== 'imported-client') throw Error('imported ClientID is missing');
  });
  assert.equal((await saveSettings(page, 2)).twitcasting.callbackPort, 40222);
}));

test('a browser import applies appearance when no persisted config exists', async t => withSettings(t, async page => {
  const appearance = { theme: 'light', fontSize: 'l', density: 'compact' };
  await importConfig(page, { config: await initial(page), appearance });
  assert.match(await page.getByRole('status').textContent(), /外観設定を反映しました/);
  assert.equal((await page.evaluate(() => window.mock.appearance())).theme, 'light');
}, 'browser'));

test('importing callbackPort "bad" shows the fixed field name without the value', async t => withSettings(t, async page => {
  await page.getByRole('button', { name: '設定JSONをエクスポート' }).click();
  const exported = page.locator('#settings-export-json');
  await page.waitForFunction(() => document.getElementById('settings-export-json').value !== '');
  const bundle = JSON.parse(await exported.inputValue());
  bundle.config.twitcasting.callbackPort = 'bad';
  await importConfig(page, bundle);
  const status = page.locator('#settings-portability').getByRole('status');
  await status.waitFor();
  assert.equal(await status.textContent(), '設定の形式が不正です (項目 twitcasting.callbackPort)');
  assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
}));

test('a config import error with a raw value shows only the generic message', async t => withSettings(t, async page => {
  await page.evaluate(() => {
    window.mock.updateError = '設定の形式が不正です (項目 twitcasting.callbackPort): private-input';
  });
  await importConfig(page, { config: await initial(page) });
  const status = page.locator('#settings-portability').getByRole('status');
  await status.waitFor();
  assert.equal(await status.textContent(), '設定のインポートに失敗しました。');
}));

test('the main window preserves OAuth settings when saving the goals toggle', async t => withSettings(t, async page => {
  const toggle = page.getByRole('checkbox', { name: 'コメビュに表示' });
  await toggle.waitFor();
  await page.evaluate(() => {
    window.mock.saved.credentials.twitcastingClientId = 'main-login';
    window.mock.saved.twitcasting.callbackPort = 43421;
    window.mock.login.twitcasting = {};
  });
  await toggle.click();
  await page.waitForFunction(() => window.mock.saved.goals.showInApp === true);
  await toggle.waitFor();
  await page.evaluate(() => { delete window.mock.login.twitcasting; });
  await toggle.click();
  await page.waitForFunction(() => window.mock.saved.goals.showInApp === false);
  const config = await saved(page);
  assert.equal(config.credentials.twitcastingClientId, 'main-login');
  assert.equal(config.twitcasting.callbackPort, 43421);
}, 'app'));

async function commitOAuthBeforeWrite(page, heldWrites, holdWrites) {
  // The old path pauses after taking a snapshot. The field-specific path pauses before writing.
  await page.waitForFunction(held => window.mock.heldReads.length + window.mock[held].length === 1, heldWrites);
  await page.evaluate(async ({ heldWrites, holdWrites }) => {
    for (const [key, command] of [['xPost', 'connect_x_post'], ['twitcasting', 'connect_twitcasting']]) {
      const login = window.__TAURI_INTERNALS__.invoke(command, {
        attempt: crypto.randomUUID(), clientId: 'new-' + key, callbackPort: 43421,
      });
      window.mock.login[key].accept();
      window.mock.login[key].finish(null);
      await login;
    }
    window.mock.holdReads = false;
    window.mock[holdWrites] = false;
    (window.mock.heldReads.shift() ?? window.mock[heldWrites].shift())();
  }, { heldWrites, holdWrites });
}

async function assertOAuthPreserved(page) {
  const config = await saved(page);
  for (const { key, id } of services) {
    assert.equal(config.credentials[id], 'new-' + key);
    assert.equal(config[key].callbackPort, 43421);
  }
}

test('the goals toggle preserves both OAuth settings committed before its save', async t => withSettings(t, async page => {
  const toggle = page.getByRole('checkbox', { name: 'コメビュに表示' });
  await toggle.waitFor();
  await page.evaluate(() => {
    window.mock.holdReads = true;
    window.mock.holdGoalsWrites = true;
  });
  await toggle.click();
  await commitOAuthBeforeWrite(page, 'heldGoalsWrites', 'holdGoalsWrites');
  await page.waitForFunction(() => window.mock.saved.goals.showInApp === true);
  assert.equal(await toggle.isChecked(), true);
  await assertOAuthPreserved(page);
}, 'app'));

test('comment NG append preserves both OAuth settings committed before its save', async t => withSettings(t, async page => {
  await page.getByRole('checkbox', { name: 'コメビュに表示' }).waitFor();
  await page.evaluate(() => window.mock.pushComment({
    id: 'ng-comment', platform: 'twitch', channel: 'test-channel', kind: 'normal',
    timestampMs: Date.now(),
    author: { id: 'test-user', name: 'Test Author', badges: [], roles: {} },
    fragments: [{ type: 'text', text: 'Test comment' }],
  }));
  await page.getByRole('button', { name: 'コメント操作メニューを開く' }).click();
  await page.evaluate(() => {
    window.mock.holdReads = true;
    window.mock.holdModerationWrites = true;
  });
  await page.getByRole('menuitem', { name: 'この人をNGユーザーに追加' }).click();
  await commitOAuthBeforeWrite(page, 'heldModerationWrites', 'holdModerationWrites');
  await page.waitForFunction(() => window.mock.saved.moderation.ngUsers.includes('Test Author'));
  await assertOAuthPreserved(page);
  assert.deepEqual((await saved(page)).moderation, { ngWords: [], ngUsers: ['Test Author'], highlights: [] });
  assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
}, 'app'));

function listenerComment(id, authorId, paid = false) {
  return {
    id, platform: 'youtube', channel: 'test-stream', kind: paid ? 'superChat' : 'normal',
    timestampMs: Date.now(),
    author: { id: authorId, name: authorId, badges: [], roles: {} },
    fragments: [{ type: 'text', text: id }],
    amount: paid ? { value: 1.5, currency: 'JPY', rawText: '¥1.5' } : undefined,
  };
}

async function openDonationCard(page, milli) {
  await page.getByRole('checkbox', { name: 'コメビュに表示' }).waitFor();
  await page.evaluate(milli => {
    window.mock.listenerDonation = {
      totals: [{ currency: 'JPY', milli }], jpyEstimateMilli: milli, unconvertible: [],
    };
  }, milli);
  await page.evaluate(msg => window.mock.pushComment(msg), listenerComment('first-comment', 'Alice'));
  await page.getByRole('button', { name: 'Alice', exact: true }).click();
  await page.locator('.uc-donation-amount').waitFor();
}

test('listener card rounds the yen estimate while keeping the currency total precise', async t => withSettings(t, async page => {
  await openDonationCard(page, 1500);
  assert.equal(await page.locator('.uc-donation-amount').textContent(), '¥1.5');
  await page.getByText('円の目安 ¥2', { exact: true }).waitFor();
}, 'app'));

test('listener card refreshes when a batch contains a gift for its listener', async t => withSettings(t, async page => {
  await openDonationCard(page, 5000);
  const reads = await page.evaluate(() => {
    window.mock.listenerDonation = {
      totals: [{ currency: 'JPY', milli: 6500 }], jpyEstimateMilli: 6500, unconvertible: [],
    };
    return window.mock.donationReads;
  });
  await page.evaluate(messages => window.mock.pushComments(messages), [
    listenerComment('other-gift', 'Bob', true),
    listenerComment('ordinary-comment', 'Alice'),
  ]);
  assert.equal(await page.evaluate(() => window.mock.donationReads), reads);

  await page.evaluate(messages => window.mock.pushComments(messages), [
    listenerComment('own-gift-1', 'Alice', true),
    listenerComment('own-gift-2', 'Alice', true),
  ]);
  await page.locator('.uc-donation-amount').filter({ hasText: /^¥6\.5$/ }).waitFor();
  assert.equal(await page.evaluate(() => window.mock.donationReads), reads + 1);
}, 'app'));

test('moderation import preserves both OAuth settings committed before its save', async t => withSettings(t, async page => {
  const moderation = { ngWords: ['spam'], ngUsers: ['bot'], highlights: ['important'] };
  await page.evaluate(() => {
    window.mock.holdReads = true;
    window.mock.holdModerationWrites = true;
  });
  await importModeration(page, moderation);
  await commitOAuthBeforeWrite(page, 'heldModerationWrites', 'holdModerationWrites');
  await page.getByText('モデレーション規則をインポートしました。', { exact: true }).waitFor();
  await assertOAuthPreserved(page);
  assert.deepEqual((await saved(page)).moderation, moderation);
  assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
}));


const twitcastingPort = page => page.locator('#twitcasting-port');
const spamRules = { ngWords: ['spam'], ngUsers: [], highlights: [] };

async function startTwitcasting(page, port) {
  await page.locator('#twitcasting-client-id').fill('client-' + port);
  await twitcastingPort(page).fill(port);
  await page.getByRole('button', { name: 'ログイン', exact: true }).click();
  await page.waitForFunction(() => !!window.mock.login.twitcasting);
}

async function commitTwitcasting(page, failRead = false) {
  const before = await page.evaluate(() => ({ reads: window.mock.reads, reloading: window.mock.configSync.reloading }));
  await page.evaluate(fail => {
    window.mock.login.twitcasting.accept();
    if (fail) window.mock.readsToFail = 1;
    window.mock.login.twitcasting.finish(new Error('cancelled'));
  }, failRead);
  await page.waitForFunction(
    ({ reads, reloading }) => window.mock.reads > reads && window.mock.configSync.reloading === reloading,
    before,
  );
}

test('manual reload uses 40322 when TwitCasting commits it before the 40321 reply', async t => withSettings(t, async page => {
  await startTwitcasting(page, '40321');
  await commitTwitcasting(page, true);

  // The login can already be pending when the manual reload locks the fields.
  await startTwitcasting(page, '40322');
  await page.evaluate(() => { window.mock.holdReads = true; });
  await reloadSettings(page).click();
  await page.waitForFunction(() => window.mock.heldReads.length === 1);
  assert.equal(await page.locator('#xpost-port').isDisabled(), true);
  assert.equal(await save(page).isDisabled(), true);

  await page.evaluate(() => { window.mock.holdReads = false; });
  await commitTwitcasting(page);
  assert.equal((await saved(page)).twitcasting.callbackPort, 40322);
  // The older reply is not newer than the base advanced by the 40322 notice, so it changes nothing.
  await page.evaluate(() => window.mock.heldReads.shift()());
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  assert.equal(await twitcastingPort(page).inputValue(), '40322');
  // The earlier failed read still asks for a reload; reading the base revision clears it.
  await reloadSettings(page).click();
  assert.equal((await saveSettings(page)).twitcasting.callbackPort, 40322);
  assert.equal(await page.evaluate(() => window.mock.rejected), 0);
}));

test('moderation reload keeps OAuth 40322 when its held reply contains 39822', async t => withSettings(t, async page => {
  await page.evaluate(() => { window.mock.holdReads = true; });
  await importModeration(page, spamRules);
  await page.waitForFunction(() => window.mock.heldReads.length === 1);
  assert.equal(await page.getByRole('textbox', { name: 'NGワードを追加', exact: true }).isDisabled(), true);
  assert.equal(await save(page).isDisabled(), true);
  assert.equal(await twitcastingPort(page).isEnabled(), true);

  await page.evaluate(() => { window.mock.holdReads = false; });
  await startTwitcasting(page, '40322');
  await commitTwitcasting(page);
  assert.equal((await saved(page)).twitcasting.callbackPort, 40322);
  assert.equal(await save(page).isDisabled(), true);
  await page.evaluate(() => window.mock.heldReads.shift()());
  await page.getByText('モデレーション規則をインポートしました。', { exact: true }).waitFor();
  const config = await saveSettings(page);
  assert.equal(config.twitcasting.callbackPort, 40322);
  assert.deepEqual(config.moderation, spamRules);
}));

test('a successful full reload supersedes the pending moderation import reload', async t => withSettings(t, async page => {
  await startTwitcasting(page, '40321');
  await commitTwitcasting(page, true);
  await reloadSettings(page).waitFor();
  await page.evaluate(() => { window.mock.holdReads = true; });
  await importModeration(page, spamRules);
  await page.waitForFunction(() => window.mock.heldReads.length === 1);

  await page.evaluate(() => { window.mock.holdReads = false; });
  assert.equal(await reloadSettings(page).isEnabled(), true);
  await reloadSettings(page).click();
  await page.waitForFunction(() => !window.mock.configSync.reloadRequired);
  await page.evaluate(() => window.mock.heldReads.shift()());
  await page.getByText('モデレーション規則をインポートしました。', { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.mock.configSync.reloadRequired), false);
  assert.deepEqual((await saveSettings(page)).moderation, spamRules);
}));

for (const outcome of ['failed', 'unanswered']) {
  test('moderation reload (' + outcome + ') releases import and blocks saving over spam', async t => withSettings(t, async page => {
    if (outcome === 'failed') {
      await page.evaluate(() => { window.mock.readsToFail = 1; });
      await importModeration(page, spamRules);
    } else {
      await page.clock.install();
      await page.evaluate(() => { window.mock.holdReads = true; });
      await importModeration(page, spamRules);
      await page.waitForFunction(() => window.mock.heldReads.length === 1);
      assert.equal(await moderationImport(page).getByRole('button', { name: '読込中...' }).isDisabled(), true);
      await page.clock.fastForward(10_000);
      await page.evaluate(() => { window.mock.holdReads = false; });
    }

    await reloadSettings(page).waitFor();
    assert.equal(await reloadSettings(page).isEnabled(), true);
    assert.equal(await moderationImport(page).getByRole('button', { name: 'テキストから読込' }).isEnabled(), true);
    assert.equal(await save(page).isDisabled(), true);
    assert.deepEqual((await saved(page)).moderation.ngWords, ['spam']);
    assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
    await reloadSettings(page).click();
    assert.deepEqual((await saveSettings(page)).moderation.ngWords, ['spam']);
  }));
}

test('an unanswered full import reload releases the form for a manual retry', async t => withSettings(t, async page => {
  const config = await initial(page);
  config.twitcasting.callbackPort = 40322;
  await page.clock.install();
  await page.evaluate(() => { window.mock.holdReads = true; });
  await importConfig(page, { config });
  await page.waitForFunction(() => window.mock.heldReads.length === 1);
  assert.equal(await twitcastingPort(page).isDisabled(), true);
  assert.equal(await save(page).isDisabled(), true);

  await page.clock.fastForward(10_000);
  await page.evaluate(() => { window.mock.holdReads = false; });
  await reloadSettings(page).waitFor();
  assert.equal(await twitcastingPort(page).isEnabled(), true);
  assert.equal(await save(page).isDisabled(), true);
  await reloadSettings(page).click();
  assert.equal((await saveSettings(page, 2)).twitcasting.callbackPort, 40322);
}));

for (const [kind, action] of [
  ['ngUsers', 'この人をNGユーザーに追加'],
  ['ngWords', 'この語をNGワードに追加'],
]) {
  test(kind + ' save failure shows a toast without leaking the value or rejecting', async t => withSettings(t, async page => {
    const pageErrors = [];
    page.on('pageerror', error => pageErrors.push(error));
    await page.getByRole('checkbox', { name: 'コメビュに表示' }).waitFor();
    await page.evaluate(() => {
      window.mock.failModerationAppend = true;
      window.mock.pushComment({
        id: 'ng-save-failure', platform: 'twitch', channel: 'test-channel', kind: 'normal',
        timestampMs: Date.now(),
        author: { id: 'test-user', name: 'Private NG user', badges: [], roles: {} },
        fragments: [{ type: 'text', text: 'Private NG word' }],
      });
    });
    await page.getByRole('button', { name: 'コメント操作メニューを開く' }).click();
    await page.getByRole('menuitem', { name: action }).click();
    const toast = page.getByRole('alert').filter({ hasText: 'NG 規則を保存できませんでした。' });
    await toast.waitFor();
    assert.equal((await toast.textContent()).trim(), 'NG 規則を保存できませんでした。');
    assert.deepEqual(pageErrors, []);
    assert.deepEqual((await saved(page)).moderation[kind], []);
  }, 'app'));
}

test('a moderation import committed after reopening settings rejects the stale form save', async t => withSettings(t, async page => {
  const settingsTab = page.getByRole('tab', { name: '設定', exact: true });
  await settingsTab.click();
  await page.locator('#moderation-import-json').waitFor();
  await page.evaluate(() => { window.mock.holdModerationWrites = true; });
  await importModeration(page, spamRules);
  await page.waitForFunction(() => window.mock.heldModerationWrites.length === 1);

  // The reopened form reads the rules from before the pending import.
  await page.getByRole('tab', { name: 'コメント', exact: true }).click();
  await settingsTab.click();
  await save(page).waitFor();
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  await page.evaluate(() => window.mock.heldModerationWrites.shift()());
  await page.waitForFunction(() => window.mock.saved.moderation.ngWords.length === 1);

  await save(page).click();
  await page.waitForFunction(() => window.mock.rejected === 1);
  await page.locator('.save-row').getByText('設定を読み直してください', { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
  assert.deepEqual((await saved(page)).moderation, spamRules);
  assert.equal(await save(page).isDisabled(), true);

  await reloadSettings(page).click();
  assert.deepEqual((await saveSettings(page)).moderation, spamRules);
}, 'app'));

test('the goals toggle waits for a fresh config after a full import from a closed settings tab', async t => withSettings(t, async page => {
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await page.locator('#settings-import-json').waitFor();
  const config = await initial(page);
  config.goals.showInApp = true;
  await page.evaluate(() => { window.mock.holdReads = true; });
  await importConfig(page, { config });
  await page.waitForFunction(() => window.mock.saved.goals.showInApp === true && window.mock.heldReads.length > 0);

  await page.getByRole('tab', { name: 'コメント', exact: true }).click();
  const toggle = page.getByRole('checkbox', { name: 'コメビュに表示' });
  await toggle.waitFor();
  assert.equal(await toggle.isDisabled(), true);
  assert.equal(await toggle.isChecked(), false);

  await page.evaluate(() => {
    window.mock.holdReads = false;
    while (window.mock.heldReads.length) window.mock.heldReads.shift()();
  });
  await page.waitForFunction(() => {
    const input = [...document.querySelectorAll('.goals-panel-toggle input')][0];
    return input && !input.disabled && input.checked;
  });
  assert.equal((await saved(page)).goals.showInApp, true);
}, 'app'));

const rejected = page => page.evaluate(() => window.mock.rejected);
const writes = page => page.evaluate(() => window.mock.writes.length);
const saveRowReload = page => page.locator('.save-row').getByText('設定を読み直してください', { exact: true });

test('an NG append whose notice is still pending rejects the stale full save', async t => withSettings(t, async page => {
  await page.evaluate(() => {
    window.mock.holdAppendNotices = true;
    void window.__TAURI_INTERNALS__.invoke('append_moderation_value', { kind: 'ngWords', value: 'spam' });
  });
  await page.waitForFunction(() => window.mock.heldAppendNotices.length === 1);
  await save(page).click();
  await page.waitForFunction(() => window.mock.rejected === 1);
  await page.evaluate(() => window.mock.heldAppendNotices.shift()());
  await saveRowReload(page).waitFor();
  assert.equal(await writes(page), 0);
  assert.deepEqual((await saved(page)).moderation.ngWords, ['spam']);
}));

test('a held goals save then an older settings read leaves the toggle matching the saved value', async t => withSettings(t, async page => {
  const toggle = page.getByRole('checkbox', { name: 'コメビュに表示' });
  await toggle.waitFor();
  await page.evaluate(() => { window.mock.holdGoalsWrites = true; });
  await toggle.click();
  await page.waitForFunction(() => window.mock.heldGoalsWrites.length === 1);
  await page.evaluate(() => { window.mock.holdReads = true; });
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await page.waitForFunction(() => window.mock.heldReads.length === 1);
  await page.evaluate(() => window.mock.heldGoalsWrites.shift()());
  await page.waitForFunction(() => window.mock.saved.goals.showInApp === true);
  await page.evaluate(() => {
    window.mock.holdReads = false;
    window.mock.heldReads.shift()();
  });
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  await page.getByRole('tab', { name: 'コメント', exact: true }).click();
  await toggle.waitFor();
  await page.waitForFunction(() => document.querySelector('.goals-panel-toggle input')?.disabled === false);
  assert.equal(await toggle.isChecked(), true);
  assert.equal((await saved(page)).goals.showInApp, true);
}, 'app'));

test('the main window backs off and stops retrying a failing config read', async t => withSettings(t, async page => {
  const toggle = page.getByRole('checkbox', { name: 'コメビュに表示' });
  await toggle.waitFor();
  await page.clock.install();
  const start = await page.evaluate(async () => {
    // Another path saves, and some screen learns the new revision.
    await window.__TAURI_INTERNALS__.invoke('set_moderation', { moderation: { ngWords: ['spam'], ngUsers: [], highlights: [] } });
    window.mock.readsToFail = 100;
    const reads = window.mock.reads;
    window.mock.configSync.revision = window.mock.revision;
    return reads;
  });
  const readsAfter = n => page.waitForFunction(n => window.mock.reads === n, start + n);
  await readsAfter(1);
  for (const [wait, total] of [[1000, 2], [2000, 3], [4000, 4]]) {
    await page.clock.fastForward(wait);
    await readsAfter(total);
  }
  await page.clock.fastForward(60_000);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
  assert.equal(await page.evaluate(() => window.mock.reads), start + 4);
  assert.equal(await toggle.isDisabled(), true);
  await page.locator('.goals-panel').getByText('設定を読み直してください', { exact: true }).waitFor();
}, 'app'));

test('a retention normalized by Rust does not reject the next save', async t => withSettings(t, async page => {
  await page.locator('#log-retention').fill('3651');
  assert.equal((await saveSettings(page)).log.retentionDays, 3650);
  await page.waitForFunction(() => document.getElementById('log-retention').value === '3650');
  await page.locator('#log-retention').fill('30');
  assert.equal((await saveSettings(page, 2)).log.retentionDays, 30);
  assert.equal(await rejected(page), 0);
}));

test('an X disconnect from another path rejects an API-mode form save as a conflict', async t => withSettings(t, async page => {
  await page.getByRole('tab', { name: '設定', exact: true }).waitFor();
  await page.evaluate(() => {
    window.mock.saved.xPost.mode = 'api';
    window.mock.status.xPost = { ...window.mock.status.xPost, connected: true, username: 'current-x' };
  });
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await save(page).waitFor();
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('disconnect_x_post', {}));
  await save(page).click();
  await page.waitForFunction(() => window.mock.rejected === 1);
  await saveRowReload(page).waitFor();
  assert.equal(await page.evaluate(() => window.mock.configSync.reloadRequired), true);
  assert.equal(await writes(page), 0);
}, 'app'));

for (const outcome of ['ok', 'fail', 'cancel']) {
  test('YouTube OAuth connect (' + outcome + ') then another edit saves without a conflict', async t => withSettings(t, async page => {
    await page.evaluate(outcome => { window.mock.youtubeConnect = outcome; }, outcome);
    await page.locator('#cred-youtube-oauth-client-id').fill('yt-client');
    await page.getByRole('button', { name: 'Googleに接続', exact: true }).click();
    await page.waitForFunction(() => window.mock.saved.credentials.youtubeOauthClientId === 'yt-client');
    await page.waitForFunction(() => !document.querySelector('.youtube-connect-btn')?.textContent.includes('接続待ち'));
    await page.locator('#log-retention').fill('10');
    const next = await saveSettings(page);
    assert.equal(next.log.retentionDays, 10);
    assert.equal(next.credentials.youtubeOauthClientId, 'yt-client');
    assert.equal(await rejected(page), 0);
  }));
}

test('disconnecting X in API mode from the form keeps the next save valid', async t => withSettings(t, async page => {
  await page.getByRole('tab', { name: '設定', exact: true }).waitFor();
  await page.evaluate(() => {
    window.mock.saved.xPost.mode = 'api';
    window.mock.status.xPost = { ...window.mock.status.xPost, connected: true, username: 'current-x' };
  });
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await save(page).waitFor();
  await page.getByRole('button', { name: '切断', exact: true }).click();
  await page.waitForFunction(() => window.mock.saved.xPost.mode === 'intent');
  await page.getByText(/X との接続を切りました/).waitFor();
  const next = await saveSettings(page);
  assert.equal(next.xPost.mode, 'intent');
  assert.equal(await rejected(page), 0);
}, 'app'));

test('the form is disabled while its full save response is pending', async t => withSettings(t, async page => {
  await page.locator('#log-retention').fill('10');
  await page.evaluate(() => { window.mock.holdUpdates = true; });
  await save(page).click();
  await page.waitForFunction(() => window.mock.heldUpdates.length === 1);
  assert.equal(await page.locator('#log-retention').isDisabled(), true);
  await page.evaluate(() => { window.mock.holdUpdates = false; window.mock.heldUpdates.shift()(); });
  await page.getByText('保存しました', { exact: true }).waitFor();
  assert.equal(await page.locator('#log-retention').isEnabled(), true);
  assert.equal(await page.locator('#log-retention').inputValue(), '10');
}));

test('a TwitCasting save notice delivered after the login settles does not overwrite a new edit', async t => withSettings(t, async page => {
  await page.evaluate(() => { window.mock.holdConfigSaved = true; });
  await startTwitcasting(page, '40322');
  await commitTwitcasting(page);
  await page.waitForFunction(() => document.getElementById('twitcasting-port').disabled === false);
  await twitcastingPort(page).fill('40323');
  await page.evaluate(() => window.mock.heldConfigSaved.shift()());
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
  assert.equal(await twitcastingPort(page).inputValue(), '40323');
}));

test('an older 39822 read after the 40322 notice keeps the form and base at 40322', async t => withSettings(t, async page => {
  await page.evaluate(() => { window.mock.readsToFail = 1; });
  await importModeration(page, spamRules);
  await reloadSettings(page).waitFor();
  await startTwitcasting(page, '40322');
  await page.evaluate(() => { window.mock.holdReads = true; });
  await reloadSettings(page).click();
  await page.waitForFunction(() => window.mock.heldReads.length === 1);
  await page.evaluate(() => window.mock.login.twitcasting.accept());
  await page.evaluate(() => {
    window.mock.holdReads = false;
    window.mock.heldReads.shift()();
  });
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  assert.equal(await twitcastingPort(page).inputValue(), '40322');
  await page.evaluate(() => window.mock.login.twitcasting.finish(new Error('cancelled')));
  await page.waitForFunction(() => window.mock.configSync.reloading === 0 && !window.mock.login.twitcasting);
  await reloadSettings(page).click();
  const next = await saveSettings(page);
  assert.equal(next.twitcasting.callbackPort, 40322);
  assert.deepEqual(next.moderation, spamRules);
  assert.equal(await rejected(page), 0);
}));

test('the main window reads again after giving up once settings reload and an OAuth save', async t => withSettings(t, async page => {
  await page.getByRole('checkbox', { name: 'コメビュに表示' }).waitFor();
  await page.clock.install();
  const start = await page.evaluate(async () => {
    await window.__TAURI_INTERNALS__.invoke('set_moderation', { moderation: { ngWords: ['spam'], ngUsers: [], highlights: [] } });
    window.mock.readsToFail = 4;
    const reads = window.mock.reads;
    window.mock.configSync.revision = window.mock.revision;
    return reads;
  });
  await page.waitForFunction(n => window.mock.reads === n, start + 1);
  for (const [wait, total] of [[1000, 2], [2000, 3], [4000, 4]]) {
    await page.clock.fastForward(wait);
    await page.waitForFunction(n => window.mock.reads === n, start + total);
  }
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await page.locator('details').filter({ hasText: '自分の ClientID を使う' }).locator('summary').click();
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  const before = await page.evaluate(() => window.mock.reads);
  await startTwitcasting(page, '40322');
  await page.evaluate(() => window.mock.login.twitcasting.accept());
  // The App learns revision 2 from the OAuth save and reads again despite the earlier failures.
  await page.waitForFunction(n => window.mock.reads > n, before);
  await page.evaluate(() => window.mock.login.twitcasting.finish(new Error('cancelled')));
  await page.getByRole('tab', { name: 'コメント', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.goals-panel-toggle input')?.disabled === false);
}, 'app'));

test('an own moderation import answered at base+2 asks for a reload', async t => withSettings(t, async page => {
  await page.evaluate(() => { window.mock.holdModerationWrites = true; });
  await importModeration(page, spamRules);
  await page.waitForFunction(() => window.mock.heldModerationWrites.length === 1);
  await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('set_goals_show_in_app', { showInApp: true }));
  await page.evaluate(() => {
    window.mock.holdModerationWrites = false;
    window.mock.heldModerationWrites.shift()();
  });
  await page.waitForFunction(() => window.mock.configSync.reloadRequired === true);
  await page.waitForFunction(() => window.mock.configSync.importing === null && window.mock.configSync.reloading === 0);
  assert.equal(await save(page).isDisabled(), true);
  await reloadSettings(page).click();
  const next = await saveSettings(page);
  assert.deepEqual(next.moderation, spamRules);
  assert.equal(next.goals.showInApp, true);
}));

test('the whole app opens and switches tabs without Tauri', async t => withSettings(t, async page => {
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await page.locator('#settings-import-json').waitFor();
  await page.getByRole('tab', { name: 'コメント', exact: true }).click();
  await page.getByRole('tab', { name: '設定', exact: true }).waitFor();
  // The main thread stays responsive (no synchronous reload loop).
  await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 0)));
}, 'browser-app'));

test('a late X disconnect notice newer than the base asks for a reload', async t => withSettings(t, async page => {
  await page.getByRole('tab', { name: '設定', exact: true }).waitFor();
  await page.evaluate(() => {
    window.mock.saved.xPost.mode = 'api';
    window.mock.status.xPost = { ...window.mock.status.xPost, connected: true, username: 'current-x' };
    window.mock.holdConfigSaved = true;
  });
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await save(page).waitFor();
  await page.waitForFunction(() => window.mock.configSync.reloading === 0);
  await page.getByRole('button', { name: '切断', exact: true }).click();
  await page.getByText(/X との接続を切りました/).waitFor();
  assert.equal(await page.evaluate(() => window.mock.configSync.reloadRequired), false);
  await page.evaluate(() => window.mock.heldConfigSaved.shift()());
  await page.waitForFunction(() => window.mock.configSync.reloadRequired === true);
  assert.equal(await save(page).isDisabled(), true);
}, 'app'));

test('startup launch approval warning stays on the main window until a save succeeds', async t => withSettings(t, async page => {
  const warning = '起動時に開く設定が変更されています。設定画面で確認してください。';
  const banner = page.locator('.tts-notice-banner').getByText(warning);
  const section = page.locator('#settings-startup-launch');
  await banner.waitFor();
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  await section.getByText(warning).waitFor();
  const review = section.getByRole('button', { name: '内容を確認して承認' });
  const approve = page.getByRole('dialog').getByRole('button', { name: '承認して保存' });

  await page.evaluate(() => { window.mock.startupLaunchSaveError = '承認情報の保存に失敗しました'; });
  await review.click();
  await approve.click();
  await section.getByText('承認情報の保存に失敗しました').waitFor();
  await banner.waitFor();
  await page.getByRole('tab', { name: 'コメント', exact: true }).click();
  await banner.waitFor();
  await page.getByRole('tab', { name: '設定', exact: true }).click();

  await page.evaluate(() => { window.mock.startupLaunchSaveError = null; });
  await review.click();
  await approve.click();
  await section.getByText('保存しました。次回の起動から適用されます。').waitFor();
  await banner.waitFor({ state: 'hidden' });
}, 'startup-launch-app'));

test('startup launch confirmation shows the pasted path and arguments that will be saved', async t => withSettings(t, async page => {
  await page.getByRole('tab', { name: '設定', exact: true }).click();
  const section = page.locator('#settings-startup-launch');
  const target = 'C:\\Program Files\\Tools\\app.exe';
  await section.getByLabel('アプリの絶対パス').fill(`"${target}"`);
  await section.getByLabel('引数（1 行に 1 つ）').fill('--first\n\n --last \n\n');
  await section.getByLabel('表示名（任意）').fill('アプリの表示名');
  await section.getByRole('button', { name: '一覧に追加' }).click();
  await section.getByRole('button', { name: '内容を確認して保存' }).click();

  const dialog = page.getByRole('dialog');
  const literals = dialog.locator('.literal');
  assert.deepEqual(await literals.allTextContents(), ['アプリの表示名', target, '--first', '（空の引数）', ' --last ']);
  assert.deepEqual(await literals.evaluateAll(nodes => nodes.map(node => getComputedStyle(node).unicodeBidi)),
    Array(5).fill('plaintext'));
  assert.deepEqual(await page.evaluate(() => window.mock.startupLaunchWrites), []);
  await dialog.getByRole('button', { name: '承認して保存' }).click();
  await section.getByText('保存しました。次回の起動から適用されます。').waitFor();
  const [{ confirmed, items: [item] }] = await page.evaluate(() => window.mock.startupLaunchWrites);
  assert.equal(confirmed, true);
  assert.equal(item.target, target);
  assert.deepEqual(item.args, ['--first', '', ' --last ']);
}, 'app'));

const openSettingsTab = (page) => page.getByRole('tab', { name: '設定', exact: true }).click();
const openCommentsTab = (page) =>
  page
    .getByRole('tab', { name: /コメント/ })
    .first()
    .click();
const draftBar = (page) => page.locator('.draft-bar.shown');

test('A08 ライブ表示と保存専用ポートをタブ間で維持し、バーで一度だけ保存する', async (t) =>
  withSettings(
    t,
    async (page) => {
      await openSettingsTab(page);
      const green = page.locator('#appearance-youtube-member-name-green');
      await green.uncheck();
      await page.locator('#notify-sound').check();
      await page.locator('.tools-trigger').click();
      await page.getByRole('menuitem', { name: '目標設定' }).click();
      await page.locator('#goals-comments').fill('123');
      await openSettingsTab(page);
      await page.locator('#obs-port').fill('11222');
      await openCommentsTab(page);
      await draftBar(page).waitFor();
      assert.equal(await page.locator('.app').getAttribute('data-youtube-member-name-green'), 'false');
      await page.waitForFunction(() => mock.runtime.goals.comments === 123 && mock.runtime.ui.notifySound);
      assert.equal((await saved(page)).ui.notifySound, false);
      assert.equal(await page.evaluate(() => mock.runtime.obs.port), 11180);
      await openSettingsTab(page);
      await page.locator('#obs-port').waitFor();
      assert.equal(await page.locator('#obs-port').inputValue(), '11222');
      await draftBar(page).getByText('保存', { exact: true }).click();
      await draftBar(page).waitFor({ state: 'hidden' });
      assert.equal((await saved(page)).obs.port, 11222);
      assert.equal(await page.evaluate(() => mock.writes.length), 1);
    },
    'app',
  ));

test('A09 遅延中のプレビューを破棄し、保存失敗後の再試行で最終値を保存', async (t) =>
  withSettings(
    t,
    async (page) => {
      await openSettingsTab(page);
      await page.evaluate(() => {
        mock.holdPreviews = true;
      });
      await page.locator('#notify-sound').check();
      await page.waitForFunction(() => mock.heldPreviews.length === 1);
      await draftBar(page).getByText('元に戻す').click();
      await page.waitForFunction(() => mock.sync.kind === 'clear');
      await page.evaluate(() => {
        mock.heldPreviews.shift()();
        mock.holdPreviews = false;
        mock.updateError = 'io';
      });
      assert.equal(await page.evaluate(() => mock.runtime.ui.notifySound), false);
      await page.locator('#notify-sound').check();
      await save(page).click();
      await draftBar(page)
        .getByText(/設定を保存できませんでした/)
        .waitFor();
      await page.evaluate(() => {
        mock.updateError = null;
      });
      await save(page).click();
      await page.waitForFunction(() => mock.writes.length === 1);
      assert.equal((await saved(page)).ui.notifySound, true);
    },
    'app',
  ));

test('A10 独立弾幕は保存時だけ永続化し、失敗した場合は弾幕だけ再試行', async (t) =>
  withSettings(
    t,
    async (page) => {
      await openSettingsTab(page);
      await page.locator('#notify-sound').check();
      await page.locator('.tools-trigger').click();
      await page.getByRole('menuitem', { name: '弾幕・OBS設定' }).click();
      await page.locator('#danmaku-show-name').check();
      await page.waitForFunction(() => mock.patch.danmaku?.showName);
      assert.equal(await page.evaluate(() => localStorage.getItem('fc.danmaku')), null);
      await page.evaluate(() => {
        mock.write = Storage.prototype.setItem;
        Storage.prototype.setItem = function (k, v) {
          if (k === 'fc.danmaku') throw Error();
          mock.write.call(this, k, v);
        };
      });
      const button = draftBar(page).getByText('保存', { exact: true });
      await button.click();
      await draftBar(page)
        .getByText(/弾幕設定を保存できませんでした/)
        .waitFor();
      await page.evaluate(() => {
        Storage.prototype.setItem = mock.write;
      });
      await button.click();
      await page.waitForFunction(() => mock.sync.kind === 'clear');
      assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem('fc.danmaku')).showName), true);
      assert.equal(await page.evaluate(() => mock.writes.length), 1);
    },
    'app',
  ));

test('A08 初期表示ではプレビューや保存が発生しない', async (t) =>
  withSettings(t, async (page) => {
    await page.clock.install();
    await page.clock.fastForward(500);
    assert.deepEqual(await page.evaluate(() => mock.previews), []);
    assert.equal(await writes(page), 0);
  }));

async function racePreviewWithGoalsCommit(page) {
  await page.waitForFunction(() => mock.configSync.reloading === 0);
  await page.evaluate(async () => {
    const volume = document.getElementById('notify-volume');
    volume.value = '0.8';
    volume.dispatchEvent(new Event('input', { bubbles: true }));
    // Deliver the commit to Rust before the debounced preview or the UI's revision notice.
    await window.__TAURI_INTERNALS__.invoke('set_goals_show_in_app', { showInApp: true });
  });
}

test('B1 stale preview rebases on the latest config before flush and save', async t => withSettings(t, async page => {
  await racePreviewWithGoalsCommit(page);
  await page.evaluate(() => mock.flushPreview());
  assert.deepEqual(await page.evaluate(() => mock.stalePreviews), [{ reason: 'staleConfig', baseRevision: 0 }]);
  assert.equal(await page.evaluate(() => mock.configSync.reloadRequired), false);
  assert.equal(await page.evaluate(() => mock.previews.at(-1).baseRevision), 1);
  assert.equal(await page.evaluate(() => mock.runtime.ui.notifyVolume), 0.8);
  const config = await saveSettings(page);
  assert.equal(config.ui.notifyVolume, 0.8);
  assert.equal(config.goals.showInApp, true);
  assert.deepEqual(await page.evaluate(() => mock.baseRevisions), [1]);
}));

test('B1 a failed preview resync blocks save until a newer full snapshot arrives', async t => withSettings(t, async page => {
  await page.waitForFunction(() => mock.configSync.reloading === 0);
  await page.evaluate(() => { mock.readsToFail = 1; });
  await racePreviewWithGoalsCommit(page);
  await assert.rejects(page.evaluate(() => mock.flushPreview()), /設定を確認してください/);
  assert.deepEqual(await page.evaluate(() => mock.stalePreviews), [{ reason: 'staleConfig', baseRevision: 0 }]);
  assert.equal(await page.evaluate(() => mock.readsToFail), 0);
  assert.equal(await page.evaluate(() => mock.configSync.reloadRequired), true);
  assert.equal(await save(page).isDisabled(), true);
  assert.equal(await writes(page), 0);

  await page.evaluate(async () => {
    const { config, revision } = await window.__TAURI_INTERNALS__.invoke('get_config');
    mock.receiveSnapshot({ config, revision });
    await mock.flushPreview();
  });
  assert.equal(await page.evaluate(() => mock.configSync.reloadRequired), false);
  assert.equal(await page.evaluate(() => mock.previews.at(-1).baseRevision), 1);
  const config = await saveSettings(page);
  assert.equal(config.ui.notifyVolume, 0.8);
  assert.equal(config.goals.showInApp, true);
}));

test('B1 a stale preview sequence is retried at the same config revision', async t => withSettings(t, async page => {
  await page.waitForFunction(() => mock.configSync.reloading === 0);
  await page.evaluate(() => { mock.sync.lastSeq = 20; });
  await page.locator('#notify-sound').check();
  await page.evaluate(() => mock.flushPreview());
  assert.deepEqual(await page.evaluate(() => mock.stalePreviews), [{ reason: 'stalePreview', baseRevision: 0 }]);
  const preview = await page.evaluate(() => mock.previews.at(-1));
  assert.equal(preview.baseRevision, 0);
  assert.ok(preview.seq > 20);
  assert.equal(await page.evaluate(() => mock.configSync.reloadRequired), false);
  assert.equal((await saveSettings(page)).ui.notifySound, true);
}));

test('B1 a second stale rejection stops automatic retries and preserves a manual reload failure', async t => withSettings(t, async page => {
  await page.waitForFunction(() => mock.configSync.reloading === 0);
  const reads = await page.evaluate(() => {
    mock.holdReads = true;
    return mock.reads;
  });
  await racePreviewWithGoalsCommit(page);
  await page.waitForFunction(() => mock.heldReads.length === 1);
  await page.evaluate(async () => {
    await window.__TAURI_INTERNALS__.invoke('set_goals_show_in_app', { showInApp: false });
    mock.holdReads = false;
    mock.heldReads.shift()();
  });
  await assert.rejects(page.evaluate(() => mock.flushPreview()), /設定を確認してください/);
  assert.deepEqual(await page.evaluate(() => mock.stalePreviews), [
    { reason: 'staleConfig', baseRevision: 0 },
    { reason: 'staleConfig', baseRevision: 1 },
  ]);
  assert.equal(await page.evaluate(() => mock.reads), reads + 1);
  assert.equal(await page.evaluate(() => mock.configSync.reloadRequired), true);

  await page.evaluate(() => { mock.readsToFail = 1; });
  await reloadSettings(page).click();
  await page.waitForFunction(() => mock.readsToFail === 0 && mock.configSync.reloading === 0);
  await page.evaluate(async () => {
    mock.receiveSnapshot(await window.__TAURI_INTERNALS__.invoke('get_config'));
  });
  assert.equal(await page.evaluate(() => mock.configSync.reloadRequired), true);
  assert.equal(await save(page).isDisabled(), true);
  assert.equal(await writes(page), 0);
}));

test('A09 保存応答の消失は同じトークンの receipt で解決する', async (t) =>
  withSettings(
    t,
    async (page) => {
      await openSettingsTab(page);
      await page.locator('#notify-sound').check();
      await page.clock.install();
      await page.evaluate(() => {
        mock.holdUpdates = true;
      });
      await draftBar(page).getByText('保存', { exact: true }).click();
      await page.waitForFunction(() => mock.heldUpdates.length === 1);
      await page.clock.fastForward(10500);
      await draftBar(page).waitFor({ state: 'hidden' });
      await page.evaluate(() => mock.heldUpdates.shift()());
      assert.equal(await writes(page), 1);
      assert.equal((await saved(page)).ui.notifySound, true);
    },
    'app',
  ));

test('A09 OBS の不正ポートと bind 競合は別の欄を巻き戻さない', async (t) =>
  withSettings(
    t,
    async (page) => {
      await openSettingsTab(page);
      const port = page.locator('#obs-port');
      await port.fill('1023');
      assert.equal(await save(page).isDisabled(), true);
      assert.equal(await port.getAttribute('aria-invalid'), 'true');
      await openCommentsTab(page);
      await openSettingsTab(page);
      assert.equal(await port.inputValue(), '1023');
      await port.fill('12000');
      await page.locator('#notify-sound').check();
      await page.evaluate(() => {
        mock.bindConflict = true;
      });
      await save(page).click();
      await draftBar(page)
        .getByText(/現在のポートを維持/)
        .waitFor();
      assert.equal(await port.inputValue(), '11180');
      assert.equal((await saved(page)).ui.notifySound, true);
      assert.equal(await writes(page), 1);
    },
    'app',
  ));

test('A10 弾幕では購読後の遅いスナップショットを無視し、破棄後に確定値を読む', async (t) =>
  withSettings(
    t,
    async (page) => {
      await page.waitForFunction(() => !!window.mock?.overlayReply);
      const opacity = () =>
        page.locator('.danmaku-root').evaluate((el) => el.style.getPropertyValue('--opacity').trim());
      await page.evaluate(() => {
        localStorage.setItem('fc.danmaku', JSON.stringify({ opacity: 0.65 }));
        mock.fire('danmaku:settings', { epoch: 4, seq: 3, settings: { opacity: 0.35 } });
        mock.overlayReply({ epoch: 4, seq: 2, settings: { opacity: 0.2 } });
      });
      assert.equal(await opacity(), '0.35');
      await page.evaluate(() => mock.fire('danmaku:settings', { epoch: 5, seq: 0, settings: null }));
      assert.equal(await opacity(), '0.65');
      await page.reload();
      await page.waitForFunction(() => !!window.mock?.overlayReply);
      await page.evaluate(() => mock.overlayReply({ epoch: 5, seq: 2, settings: { opacity: 0.25 } }));
      assert.equal(await opacity(), '0.25');
    },
    'overlay-app',
  ));

test('A11 連続入力の未送信枠は最新一つ、狭幅でもキーボードで破棄できる', async (t) =>
  withSettings(
    t,
    async (page) => {
      await openSettingsTab(page);
      await page.evaluate(() => {
        mock.holdPreviews = true;
      });
      await page.locator('#notify-sound').check();
      await page.waitForFunction(() => mock.heldPreviews.length === 1);
      await page.locator('#notify-volume').evaluate((input) => {
        for (let i = 1; i <= 9; i++) {
          input.value = String(i / 10);
          input.dispatchEvent(new Event('input', { bubbles: true }));
        }
      });
      await page.setViewportSize({ width: 360, height: 720 });
      for (const theme of ['light', 'dark']) {
        await page.locator('#appearance-theme').selectOption(theme);
        const fits = await draftBar(page).evaluate((el) =>
          [...el.querySelectorAll('button')].every((b) => {
            const r = b.getBoundingClientRect();
            return r.height >= 44 && r.left >= 0 && r.right <= innerWidth;
          }),
        );
        assert.equal(fits, true);
        const contrasts = await draftBar(page).evaluate((bar) => {
          function luminance(rgb) {
            const channels = rgb
              .match(/\d+/g)
              .slice(0, 3)
              .map((n) => Number(n) / 255)
              .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
            return channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722;
          }
          return [bar, ...bar.querySelectorAll('button')].map((el) => {
            let bg = el;
            while (bg.parentElement && getComputedStyle(bg).backgroundColor === 'rgba(0, 0, 0, 0)')
              bg = bg.parentElement;
            const a = luminance(getComputedStyle(el).color);
            const b = luminance(getComputedStyle(bg).backgroundColor);
            return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
          });
        });
        assert.ok(
          contrasts.every((value) => value >= 4.5),
          theme + ' ' + contrasts,
        );
      }
      assert.equal(await page.evaluate(() => mock.previews.length), 1);
      await page.evaluate(() => {
        mock.holdPreviews = false;
        mock.heldPreviews.shift()();
      });
      await page.waitForFunction(() => mock.runtime.ui.notifyVolume === 0.9);
      assert.equal(await page.evaluate(() => mock.previews.length), 2);
      const undo = draftBar(page).getByText('元に戻す');
      await undo.focus();
      await page.keyboard.press('Enter');
      await draftBar(page).waitFor({ state: 'hidden' });
      assert.equal(await page.evaluate(() => mock.runtime.ui.notifySound), false);
      assert.equal(await writes(page), 0);
    },
    'app',
  ));

test('A09 NG の入力エラーは該当欄に表示し、通知音の変更は適用を続ける', async (t) =>
  withSettings(t, async (page) => {
    await page.evaluate(() => {
      mock.previewError = { code: 'invalidModeration', paths: ['moderation.ngWords'] };
    });
    await page.locator('.mod-bulk-editor summary').click();
    const words = page.getByLabel('NGワードを一括編集');
    await words.fill('(private');
    await page.locator('#notify-sound').check();
    await page.waitForFunction(() => mock.runtime.ui.notifySound);
    await page.locator('.mod-area[aria-invalid="true"]').waitFor();
    assert.equal(await words.getAttribute('aria-describedby'), 'moderation-preview-error');
    assert.equal(await save(page).isDisabled(), true);
    assert.deepEqual(await page.evaluate(() => mock.runtime.moderation), (await saved(page)).moderation);
    await page.evaluate(() => { mock.previewError = null; });
    await words.fill('fixed');
    await page.waitForFunction(() => mock.runtime.moderation.ngWords.includes('fixed'));
    assert.equal(await words.getAttribute('aria-invalid'), 'false');
    assert.equal(await save(page).isEnabled(), true);
    assert.equal(await writes(page), 0);
  }));

test('PSD mascot renders and lip-syncs without Core, releases the canvas and respects the Live2D gate', async t => {
  const { writePsd } = await import('ag-psd');
  const layer = (name, color, hidden = false) => ({
    name, hidden, imageData: { width: 1, height: 1, data: new Uint8ClampedArray([...color, 255]) },
  });
  const bytes = writePsd({ width: 2, height: 2, children: [
    layer('体', [50, 50, 50]),
    { name: '!口', children: [layer('*閉じ', [255, 0, 0]), layer('*開き', [0, 255, 0], true)] },
  ] });
  // Exercise the Windows WebView HTTP asset route even on WSL. Chromium cannot fetch live2d://.
  const page = await browser.newPage({
    userAgent: devices['Desktop Chrome'].userAgent,
    viewport: { width: 248, height: 240 },
  });
  t.after(() => page.close());
  const psd = '春日部つむぎ立ち絵素材.psd';
  await page.route('**/models/dummy/**', route => {
    assert.ok(route.request().url().endsWith(encodeURIComponent(psd)));
    return route.fulfill({ body: Buffer.from(bytes), contentType: 'application/octet-stream',
      headers: { 'access-control-allow-origin': '*' } });
  });
  await page.addInitScript(psd => {
    const label = 'mascot-tsumugi';
    const callbacks = [], handlers = {};
    let kind = 'psd';
    const state = { character: 'tsumugi', generation: 1, stateRevision: 1, enabled: true, visible: true, modelId: 'dummy' };
    window.changeKind = next => {
      kind = next;
      handlers['mascot-state']({ payload: { ...state, generation: ++state.generation, stateRevision: ++state.stateRevision } });
    };
    window.speak = () => handlers['mascot-frame']({ payload: {
      sequence: 1, generation: state.generation, reactions: [],
      lipSync: { utteranceId: 'A', positionMs: 0, amplitudes: Array(100).fill(255) },
    } });
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label }, currentWebview: { label } },
      transformCallback: callback => callbacks.push(callback) - 1,
      async invoke(command, args) {
        if (command === 'plugin:event|listen') {
          handlers[args.event] = callbacks[args.handler];
          return args.handler;
        }
        if (command === 'mascot_snapshot') return { ...state };
        if (command === 'live2d_active_model') return {
          ...state, sdkInstalled: false, model: { id: 'dummy', name: 'test', kind, psd, files: { [psd]: 'dummy' } },
        };
      },
    };
  }, psd);
  await page.goto(new URL('/mascot.html', fixture).href);
  const waitColor = channel => page.waitForFunction(channel => {
    const canvas = document.querySelector('canvas');
    return canvas?.getContext('2d')?.getImageData(canvas.width / 2, canvas.height / 2, 1, 1).data[channel] === 255;
  }, channel, { timeout: 8000 });
  await waitColor(0);
  const first = await page.locator('canvas').elementHandle();
  await page.evaluate(() => window.speak());
  await waitColor(1);
  await page.evaluate(() => window.changeKind('live2d'));
  await page.getByText('設定で Cubism Core を導入してください。').waitFor({ timeout: 3000 });
  assert.ok(await first.evaluate(el => !el.isConnected && el.width === 0 && el.height === 0));
  await page.evaluate(() => window.changeKind('psd'));
  await waitColor(0);
});

const ttsMenuButton = page => page.locator('header').getByRole('button', { name: '読み上げ設定', exact: true });
const ttsPanel = page => page.getByRole('dialog', { name: '読み上げ設定', exact: true });
const headerVolume = page => page.locator('#header-tts-volume');
const settingsVolume = page => page.locator('#tts-master-volume');

async function watchDraftBar(page) {
  await page.evaluate(() => {
    const bar = document.querySelector('.draft-bar');
    mock.draftBarShown = bar.classList.contains('shown');
    new MutationObserver(records => {
      mock.draftBarShown ||= bar.classList.contains('shown') ||
        records.some(({ oldValue }) => oldValue?.split(/\s+/).includes('shown'));
    }).observe(bar, { attributeFilter: ['class'], attributeOldValue: true });
  });
}

test('mascot PSD details cache shared outfits and preview and save only the edited character', async t => {
  const { writePsd } = await import('ag-psd');
  const raster = (name, hidden = false) => ({
    name, hidden, imageData: { width: 1, height: 1, data: new Uint8ClampedArray([80, 90, 100, 255]) },
  });
  const psd = '立ち絵.psd';
  const ids = {
    clothes: '550e8400-e29b-41d4-a716-446655440000',
    delayed: '550e8400-e29b-41d4-a716-446655440001',
    empty: '550e8400-e29b-41d4-a716-446655440002',
    live2d: '550e8400-e29b-41d4-a716-446655440003',
  };
  const summer = '["服装","*夏服"]';
  const winter = '["服装","*冬服"]';
  const removed = '["服装","*廃止された衣装"]';
  const clothes = writePsd({ width: 2, height: 2, children: [
    raster('体'), { name: '服装', children: [raster('*夏服'), raster('*冬服', true)] },
  ] });
  const obsolete = writePsd({ width: 2, height: 2, children: [
    raster('体'), { name: '服装', children: [raster('*旧衣装'), raster('*予備', true)] },
  ] });
  const empty = writePsd({ width: 2, height: 2, children: [raster('体')] });

  await withSettings(t, async page => {
    await page.getByRole('tab', { name: '設定', exact: true }).waitFor();
    await page.evaluate(() => {
      const original = navigator.userAgent;
      Object.defineProperty(navigator, 'userAgent', { get: () => original + ' Windows' });
    });
    const models = Object.entries(ids).map(([name, id]) => ({
      id, name, kind: name === 'live2d' ? 'live2d' : 'psd', psd, files: { [psd]: 'registered-digest' },
    }));
    await page.evaluate(models => { mock.models = models; }, models);
    const requests = [];
    let releaseDelayed;
    const delayed = new Promise(resolve => { releaseDelayed = resolve; });
    t.after(releaseDelayed);
    const sendPsd = (route, bytes) => route.fulfill({
      body: Buffer.from(bytes), contentType: 'application/octet-stream',
      headers: { 'access-control-allow-origin': '*' },
    });
    await page.route('http://live2d.localhost/models/**', async route => {
      const [, , model, file] = new URL(route.request().url()).pathname.split('/');
      assert.equal(decodeURIComponent(file), psd);
      requests.push(model);
      if (model === ids.delayed) {
        await delayed;
        await sendPsd(route, obsolete).catch(() => {});
      } else if (model === ids.empty && requests.filter(id => id === model).length === 1) {
        await route.fulfill({ status: 503, headers: { 'access-control-allow-origin': '*' } });
      } else {
        assert.ok(model === ids.clothes || model === ids.empty);
        await sendPsd(route, model === ids.clothes ? clothes : empty);
      }
    });

    await openSettingsTab(page);
    const section = page.locator('#settings-mascot');
    const row = id => section.locator(`[data-mascot-character="${id}"]`);
    const toggle = id => row(id).locator('#mascot-toggle-' + id);
    const outfit = id => row(id).locator('#psd-outfit-' + id);
    const outfitStatus = id => row(id).locator('#outfit-status-' + id);
    const waitForChoices = id => outfit(id).locator('option').filter({ hasText: '冬服' }).waitFor({ state: 'attached' });
    assert.equal(await section.locator('[data-mascot-character]').count(), 8);
    assert.equal(await section.locator('[id^=mascot-detail-][hidden]').count(), 8);
    assert.deepEqual(requests, []);

    await toggle('zundamon').press('Enter');
    await toggle('metan').press('Space');
    await waitForChoices('zundamon');
    await waitForChoices('metan');
    assert.deepEqual(requests, [ids.clothes]);
    assert.deepEqual(await outfit('zundamon').locator('option').allTextContents(), ['PSD の既定', '夏服', '冬服']);
    assert.equal(await outfit('zundamon').inputValue(), summer);
    await outfitStatus('metan').filter({ hasText: '設定済みの衣装が見つかりません' }).waitFor();
    assert.equal(await outfit('metan').isEnabled(), true);
    assert.equal(await outfit('metan').inputValue(), 'missing');
    await toggle('zundamon').press('Space');
    await toggle('zundamon').press('Enter');
    assert.equal(await outfit('zundamon').inputValue(), summer);
    assert.deepEqual(requests, [ids.clothes]);

    await toggle('no7').click();
    await outfitStatus('no7').filter({ hasText: '現在のモデルでは未適用' }).waitFor();
    assert.equal(await outfit('no7').isDisabled(), true);
    const delayedRequest = page.waitForRequest(request => request.url().includes(`/models/${ids.delayed}/`));
    await toggle('tsumugi').click();
    await delayedRequest;
    await outfitStatus('tsumugi').filter({ hasText: '衣装候補を読み込み中' }).waitFor();
    await toggle('yukari').click();
    assert.deepEqual(requests, [ids.clothes, ids.delayed]);
    await row('tsumugi').locator('#model-tsumugi').selectOption(ids.clothes);
    releaseDelayed();
    await waitForChoices('tsumugi');
    assert.deepEqual(await outfit('tsumugi').locator('option').allTextContents(), ['PSD の既定', '夏服', '冬服']);

    await outfitStatus('yukari').filter({ hasText: '衣装候補を読み込めませんでした' }).waitFor();
    assert.doesNotMatch(await outfitStatus('yukari').innerText(), /見つかりません/);
    assert.equal(await row('yukari').getByRole('button', { name: '既定に戻す' }).isEnabled(), true);
    await row('yukari').getByRole('button', { name: '再試行' }).click();
    await outfitStatus('yukari').filter({ hasText: '選べる衣装がありません' }).waitFor();
    assert.match(await outfitStatus('yukari').innerText(), /設定済みの衣装が見つかりません/);
    assert.equal(await outfit('yukari').isDisabled(), true);
    assert.equal(await toggle('yukari').evaluate(el => el === document.activeElement), true);
    await toggle('yukari').click();
    await toggle('yukari').click();
    assert.equal(requests.filter(id => id === ids.empty).length, 2);
    assert.equal(await page.evaluate(() => mock.previews.length), 0);
    assert.equal(await page.evaluate(() => mock.writes.length), 0);

    const expression = row('zundamon').locator('#default-expression-zundamon');
    assert.equal(await expression.inputValue(), 'neutral');
    assert.deepEqual(await expression.locator('option').allTextContents(),
      ['通常', '喜び', '考え中', '笑い', '驚き', '悲しみ', '困り', '怒り', '照れ']);
    assert.equal(await row('zundamon').getByText(/適用には.*表情の変化を有効にする/).count(), 0);
    await expression.selectOption('shy');
    await outfit('zundamon').selectOption(winter);
    await page.evaluate(() => mock.flushPreview());
    assert.deepEqual(await page.evaluate(() => mock.patch), {
      mascot: { characters: { zundamon: { defaultExpression: 'shy', psdOutfit: winter } } },
    });

    await draftBar(page).getByRole('button', { name: '元に戻す' }).click();
    await page.waitForFunction(() => mock.sync.kind === 'clear');
    assert.equal(await expression.inputValue(), 'neutral');
    assert.equal(await outfit('zundamon').inputValue(), summer);
    assert.equal((await saved(page)).live2d.modelIds.tsumugi, ids.clothes);

    await expression.selectOption('angry');
    await outfit('zundamon').selectOption('');
    await page.evaluate(() => mock.flushPreview());
    assert.deepEqual(await page.evaluate(() => mock.patch), {
      mascot: { characters: { zundamon: { defaultExpression: 'angry', psdOutfit: null } } },
    });
    await row('yukari').getByRole('button', { name: '既定に戻す' }).click();
    assert.equal(await toggle('yukari').evaluate(el => el === document.activeElement), true);
    await page.evaluate(() => mock.flushPreview());
    assert.deepEqual(await page.evaluate(() => mock.patch.mascot.characters.yukari), { psdOutfit: null });
    await outfit('metan').selectOption(winter);
    await page.evaluate(() => { mock.updateError = 'io'; });
    await save(page).click();
    await draftBar(page).getByText(/設定を保存できませんでした/).waitFor();
    assert.equal(await expression.inputValue(), 'angry');
    assert.equal(await outfit('zundamon').inputValue(), '');
    assert.equal((await saved(page)).mascot.characters.zundamon.psdOutfit, summer);
    await page.evaluate(() => { mock.updateError = null; });
    const config = await saveSettings(page);
    assert.equal(config.mascot.characters.zundamon.defaultExpression, 'angry');
    assert.equal(config.mascot.characters.zundamon.psdOutfit, null);
    assert.equal(config.mascot.characters.yukari.psdOutfit, null);
    assert.equal(config.mascot.characters.metan.psdOutfit, winter);
    assert.equal(config.mascot.characters.no7.psdOutfit, removed);

    const beforeRedetect = requests.filter(id => id === ids.clothes).length;
    await row('zundamon').locator('#setup-zundamon').click();
    await section.getByRole('button', { name: '再検出', exact: true }).click();
    await waitForChoices('zundamon');
    assert.equal(requests.filter(id => id === ids.clothes).length, beforeRedetect + 1);
    await section.getByRole('dialog').getByRole('button', { name: '閉じる', exact: true }).click();

    await page.getByRole('tab', { name: /コメント/ }).first().click();
    await openSettingsTab(page);
    await toggle('zundamon').click();
    await waitForChoices('zundamon');
    assert.equal(await expression.inputValue(), 'angry');
    assert.equal(await outfit('zundamon').inputValue(), '');
    await row('zundamon').locator('#setup-zundamon').click();
    await section.getByRole('dialog').getByText('clothes [PSD]', { exact: false }).locator('..')
      .getByRole('button', { name: '削除', exact: true }).click();
    await row('zundamon').locator('#model-zundamon option:checked[value=""]').waitFor({ state: 'attached' });
    assert.equal(await outfit('zundamon').isDisabled(), true);
    assert.equal(await outfit('zundamon').locator('option').count(), 1);
    assert.equal((await saved(page)).live2d.modelIds.metan, null);
  }, 'app', {
    live2d: { modelIds: { zundamon: ids.clothes, metan: ids.clothes, tsumugi: ids.delayed, yukari: ids.empty, no7: ids.live2d } },
    mascot: { expressionsEnabled: false, characters: {
      zundamon: { psdOutfit: summer }, metan: { psdOutfit: removed },
      yukari: { psdOutfit: removed }, no7: { psdOutfit: removed },
    } },
  });
});

test('One header speaker opens both the TTS toggle and volume slider', async t => withSettings(t, async page => {
  const header = page.locator('header.app-header');
  const button = ttsMenuButton(page);
  const panel = ttsPanel(page);
  const reading = panel.getByRole('button', { name: '読み上げ', exact: true });
  const slider = panel.getByRole('slider', { name: '読み上げ音量', exact: true });
  await button.waitFor();
  assert.equal(await header.locator('.tts-toggle-btn').count(), 1);
  assert.deepEqual((await header.getByRole('button').allTextContents()).map(text => text.trim()), ['', '📌', 'ツール ▾']);
  assert.equal(await button.getAttribute('aria-expanded'), 'false');
  await page.evaluate(() => {
    const tauri = window.__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    mock.ttsPausedCalls = [];
    tauri.invoke = (command, args) => {
      if (command === 'set_tts_paused') mock.ttsPausedCalls.push(args.paused);
      return invoke(command, args);
    };
  });

  await button.click();
  assert.equal(await button.getAttribute('aria-expanded'), 'true');
  assert.equal(await button.getAttribute('title'), '読み上げ ON（音量 100%）');
  assert.equal(await button.locator('.speaker-waves').count(), 1);
  assert.ok((await panel.boundingBox()).width >= 320);
  assert.equal(await slider.evaluate(el => el === document.activeElement), true);
  await slider.press('Shift+Tab');
  assert.equal(await reading.evaluate(el => el === document.activeElement), true);
  await reading.press('Space');
  assert.equal(await reading.innerText(), 'OFF');
  assert.equal(await reading.getAttribute('aria-pressed'), 'false');
  assert.equal(await button.getAttribute('title'), '読み上げ OFF（音量 100%）');
  assert.equal(await button.locator('.speaker-slash').count(), 1);
  assert.equal(await button.getAttribute('aria-expanded'), 'true');
  assert.equal(await slider.isEnabled(), true);

  await reading.click();
  assert.equal(await reading.innerText(), 'ON');
  assert.equal(await reading.getAttribute('aria-pressed'), 'true');
  await slider.press('Home');
  assert.equal(await slider.getAttribute('aria-valuetext'), '0%');
  assert.equal(await button.getAttribute('title'), '読み上げ ON（音量 0%）');
  assert.equal(await button.locator('.speaker-slash').count(), 1);
  assert.equal(await reading.getAttribute('aria-pressed'), 'true');
  await button.click();
  await panel.waitFor({ state: 'hidden' });
  await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 0);
  assert.deepEqual(await page.evaluate(() => mock.ttsPausedCalls), [true, false]);
}, 'app', { tts: { backend: 'voicevox' } }));

test('TTS volume before opening settings, keyboard debounce, focus and 320px themes', async t => withSettings(t, async page => {
  await page.setViewportSize({ width: 320, height: 720 });
  const button = ttsMenuButton(page);
  const slider = headerVolume(page);
  await button.click();
  await watchDraftBar(page);
  const reading = ttsPanel(page).getByRole('button', { name: '読み上げ', exact: true });
  assert.equal(await reading.isDisabled(), true);
  assert.equal(await reading.innerText(), '未設定');
  assert.equal(await button.getAttribute('title'), '読み上げ 未設定（音量 100%）');
  assert.equal(await button.locator('.speaker-slash').count(), 1);
  assert.equal(await slider.getAttribute('aria-valuetext'), '100%');
  assert.equal(await slider.evaluate(el => el === document.activeElement), true);
  await slider.press('Home');
  await slider.press('ArrowRight');
  await slider.press('ArrowRight');
  assert.equal(await slider.getAttribute('aria-valuetext'), '2%');
  assert.equal(await page.evaluate(() => mock.volumeWrites.length), 0);
  await page.evaluate(() => { mock.holdVolume = true; });
  await page.waitForFunction(() => !!mock.releaseVolume);
  assert.equal(await slider.isDisabled(), true);
  assert.equal(await draftBar(page).count(), 0);
  await page.evaluate(() => {
    mock.holdVolume = false;
    mock.releaseVolume();
  });
  await page.waitForFunction(() => document.querySelector('#header-tts-volume').getAttribute('aria-disabled') === 'false');
  assert.equal((await saved(page)).tts.options.masterVolume, 0.02);
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.02]);
  await slider.press('End');
  await slider.press('Escape');
  assert.equal(await button.evaluate(el => el === document.activeElement), true);
  await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 1 && mock.configSync.reloading === 0);
  assert.equal(await page.evaluate(() => mock.draftBarShown), false);
  await openSettingsTab(page);
  for (const mode of ['light', 'dark']) {
    await page.locator('#appearance-theme').selectOption(mode);
    await page.locator(`.app[data-theme="${mode}"]`).waitFor();
    await button.click();
    const rect = await page.locator('#tts-volume-panel').boundingBox();
    assert.ok(rect.x >= 0 && rect.x + rect.width <= 320);
    assert.equal(await slider.inputValue(), '1');
    await page.locator('.window-pin-btn').click();
    assert.equal(await button.getAttribute('aria-expanded'), 'false');
    assert.equal(await page.locator('.window-pin-btn').evaluate(el => el === document.activeElement), true);
  }
  assert.equal((await saved(page)).tts.backend, 'none');
}, 'app'));

test('TTS settings volume previews during drag and autosaves without showing the draft bar', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  const slider = settingsVolume(page);
  await slider.scrollIntoViewIfNeeded();
  await watchDraftBar(page);
  await page.clock.install();
  const box = await slider.boundingBox();
  await page.mouse.move(box.x + box.width - 10, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 6 });
  assert.equal(await slider.getAttribute('aria-valuetext'), '50%');
  await page.clock.runFor(500);
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.masterVolume), 0.5);
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), []);
  await page.evaluate(() => { mock.holdVolume = true; });
  await page.mouse.up();
  await page.waitForFunction(() => !!mock.releaseVolume);
  assert.equal(await slider.isDisabled(), true);
  assert.equal(await save(page).isDisabled(), true);
  assert.equal(await draftBar(page).count(), 0);
  await page.evaluate(() => {
    mock.holdVolume = false;
    mock.releaseVolume();
  });
  await page.waitForFunction(() => !document.querySelector('#tts-master-volume').matches(':disabled'));
  assert.equal((await saved(page)).tts.options.masterVolume, 0.5);

  await slider.press('ArrowRight');
  await slider.press('ArrowRight');
  assert.equal(await slider.getAttribute('aria-valuetext'), '52%');
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5]);
  await page.clock.runFor(250);
  await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 0.52 &&
    !document.querySelector('#tts-master-volume').matches(':disabled'));
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5, 0.52]);

  const nextBox = await slider.boundingBox();
  await page.mouse.move(nextBox.x + nextBox.width - 10, nextBox.y + nextBox.height / 2);
  await page.mouse.down();
  await page.mouse.move(nextBox.x + nextBox.width / 2, nextBox.y + nextBox.height / 2);
  assert.equal(await slider.getAttribute('aria-valuetext'), '50%');
  await slider.evaluate(el => el.blur());
  await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 0.5 &&
    !document.querySelector('#tts-master-volume').matches(':disabled'));
  await page.mouse.up();
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5, 0.52, 0.5]);
  assert.equal(await page.evaluate(() => mock.draftBarShown), false);
}, 'app'));

test('TTS volume settings preview, invalid sibling fallback, discard and full save', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now() + 1000));
  const slider = settingsVolume(page);
  assert.equal(await slider.inputValue(), '1');
  await slider.fill('0.5');
  await ttsMenuButton(page).click();
  assert.equal(await headerVolume(page).getAttribute('aria-valuetext'), '50%');
  await ttsMenuButton(page).click();
  await page.evaluate(() => { mock.invalidTts = mock.failVolume = true; });
  await page.locator('#read-name').uncheck();
  await slider.fill('0');
  await assert.rejects(page.evaluate(() => mock.flushPreview()), /設定を確認してください/);
  await page.waitForFunction(() => mock.runtime.tts.options.masterVolume === 0);
  await page.clock.runFor(250);
  await draftBar(page).getByText('音量のみ再試行', { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => mock.revision), 0);
  assert.equal((await saved(page)).tts.options.masterVolume, undefined);
  await draftBar(page).getByText('元に戻す').click();
  await draftBar(page).waitFor({ state: 'hidden' });
  assert.equal(await slider.inputValue(), '1');
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.masterVolume), undefined);
  await slider.fill('0.5');
  await page.locator('#notify-sound').check();
  await page.clock.runFor(250);
  await draftBar(page).getByText('音量のみ再試行', { exact: true }).waitFor();
  await draftBar(page).getByText('保存', { exact: true }).click();
  await draftBar(page).waitFor({ state: 'hidden' });
  assert.equal((await saved(page)).tts.options.masterVolume, 0.5);
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0, 0.5]);
}, 'app'));

test('TTS volume drag commits once, merges newer commits and retries only volume', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.locator('#notify-sound').check();
  await ttsMenuButton(page).click();
  const slider = headerVolume(page);
  const box = await slider.boundingBox();
  await page.mouse.move(box.x + box.width - 10, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 6 });
  await page.waitForFunction(() => mock.runtime.tts.options.masterVolume === 0.5);
  assert.equal(await settingsVolume(page).inputValue(), '0.5');
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), []);
  await page.evaluate(() => { mock.holdVolume = true; });
  await page.mouse.up();
  await page.waitForFunction(() => !!mock.releaseVolume);
  assert.equal(await settingsVolume(page).isDisabled(), true);
  await draftBar(page).getByText(/未保存の設定変更があります/).waitFor();
  for (const name of ['保存', '元に戻す']) {
    assert.equal(await draftBar(page).getByText(name, { exact: true }).isDisabled(), true);
  }
  await page.evaluate(async () => {
    await window.__TAURI_INTERNALS__.invoke('set_goals_show_in_app', { showInApp: true });
    mock.fire('config-revision-changed', { revision: mock.revision });
    mock.holdVolume = false;
    mock.releaseVolume();
  });
  await page.waitForFunction(() => !document.querySelector('#tts-master-volume').disabled);
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5]);
  assert.equal((await saved(page)).ui.notifySound, false);
  assert.equal(await page.locator('#notify-sound').isChecked(), true);
  await page.evaluate(() => { mock.failVolume = true; });
  await slider.press('Home');
  await slider.press('Escape');
  const retry = page.getByText('音量のみ再試行', { exact: true });
  await retry.waitFor();
  assert.equal(await page.evaluate(() => mock.revision), 2);
  assert.equal((await saved(page)).tts.options.masterVolume, 0.5);
  await page.evaluate(() => { mock.failVolume = false; });
  await retry.click();
  await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 0);
  assert.equal((await saved(page)).ui.notifySound, false);
  await draftBar(page).getByText('保存', { exact: true }).click();
  await draftBar(page).waitFor({ state: 'hidden' });
  const cfg = await saved(page);
  assert.equal(cfg.goals.showInApp, true);
  assert.equal(cfg.ui.notifySound, true);
  assert.equal(cfg.tts.options.masterVolume, 0);
}, 'app'));

test('TTS volume discard clears the failure before reloading legacy settings at the same revision', async t => withSettings(t, async page => {
  await ttsMenuButton(page).click({ timeout: 15_000 });
  const slider = headerVolume(page);
  assert.equal(await slider.inputValue(), '1');
  await page.evaluate(() => { mock.failVolume = true; });
  await slider.press('Home');
  await slider.press('Escape');
  const unsavedVolume = page.getByText('読み上げ音量は未保存です。', { exact: false });
  await unsavedVolume.waitFor();
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0]);

  await page.evaluate(() => { mock.readsToFail = 1; });
  await draftBar(page).getByRole('button', { name: '元に戻す', exact: true }).click();
  const reload = reloadSettings(page);
  await reload.waitFor();
  assert.equal(await page.evaluate(() => mock.readsToFail), 0);
  assert.equal(await page.evaluate(() => mock.sync.kind), 'clear');
  assert.equal(await unsavedVolume.count(), 0);
  await reload.click();
  await reload.waitFor({ state: 'hidden' });
  await draftBar(page).waitFor({ state: 'hidden' });

  await ttsMenuButton(page).click();
  assert.equal(await slider.getAttribute('aria-valuetext'), '100%');
  assert.equal(await page.evaluate(() => mock.revision), 0);
  assert.deepEqual(await page.evaluate(() => mock.runtime.tts.options), { bouyomiVolume: -1 });
  assert.deepEqual((await saved(page)).tts.options, { bouyomiVolume: -1 });
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0]);
}, 'app', { tts: { backend: 'bouyomi', options: { bouyomiVolume: -1 } } }));

test('TTS volume failure clears when saving only danmaku after returning to the saved volume', async t => withSettings(t, async page => {
  await ttsMenuButton(page).click();
  const slider = headerVolume(page);
  assert.equal(await slider.inputValue(), '0.5');
  await page.evaluate(() => { mock.failVolume = true; });
  // 途中の 20% は確定せず、保存済みの 50% に戻してから確定する。
  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now() + 1000));
  await slider.fill('0.2');
  assert.equal(await slider.getAttribute('aria-valuetext'), '20%');
  await slider.fill('0.5');
  await slider.press('Escape');
  await page.clock.resume();
  await page.getByText('読み上げ音量は未保存です。', { exact: false }).waitFor();
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5]);

  await page.locator('.tools-trigger').click();
  await page.getByRole('menuitem', { name: '弾幕・OBS設定' }).click();
  await page.locator('#danmaku-show-name').check();
  await page.evaluate(() => mock.flushPreview());
  assert.equal(await page.evaluate(() => mock.patch.danmaku?.showName), true);
  await draftBar(page).getByRole('button', { name: '保存', exact: true }).click();
  await page.getByText('設定を保存しました', { exact: true }).waitFor();
  await draftBar(page).waitFor({ state: 'hidden' });
  assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem('fc.danmaku')).showName), true);
  assert.equal(await page.evaluate(() => mock.sync.kind), 'clear');
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.masterVolume), 0.5);
  assert.equal((await saved(page)).tts.options.masterVolume, 0.5);
  assert.equal(await page.evaluate(() => mock.revision), 0);
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5]);
}, 'app', {
  tts: { options: { masterVolume: 0.5 } },
  // 設定画面を開く際に補われる既定値も保存済みにしておく。
  ui: { showDonationPanel: false, showFirstCommentPanel: false },
}));

test('TTS volume updates current Audio, restores on discard and cancels old epoch keyboard saves', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.waitForFunction(() => mock.events['tts-audio'] != null);
  await page.evaluate(() => {
    window.Audio = class {
      play() { mock.currentAudio = this; }
      pause() {}
    };
    mock.fire('tts-audio', 'first');
  });
  const slider = settingsVolume(page);
  await page.evaluate(() => { mock.failVolume = true; });
  await slider.fill('0.5');
  assert.equal(await page.evaluate(() => mock.currentAudio.volume), 0.5);
  await draftBar(page).getByText('音量のみ再試行', { exact: true }).waitFor();
  await draftBar(page).getByText('元に戻す').click();
  await draftBar(page).waitFor({ state: 'hidden' });
  assert.equal(await page.evaluate(() => mock.currentAudio.volume), 1);
  await ttsMenuButton(page).click();
  await headerVolume(page).press('Home');
  await page.evaluate(() => {
    mock.sync.epoch++;
    mock.sync.lastSeq = 0;
    mock.saved.tts.options.masterVolume = 0.75;
    mock.receiveSnapshot({ config: mock.saved, revision: ++mock.revision, previewSync: mock.sync });
  });
  await page.waitForTimeout(320);
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5]);
  assert.equal(await slider.inputValue(), '0.75');
  assert.equal(await headerVolume(page).getAttribute('aria-valuetext'), '75%');
  assert.equal(await page.evaluate(() => mock.currentAudio.volume), 0.75);
}, 'app'));

test('TTS volume resolves a missing reply from the receipt and rejects a delayed preview', async t => withSettings(t, async page => {
  await ttsMenuButton(page).click();
  await page.evaluate(() => { mock.holdPreviews = mock.loseVolumeReply = true; });
  await headerVolume(page).press('Home');
  await page.waitForFunction(() => mock.heldPreviews.length === 1);
  await page.waitForFunction(() => mock.revision === 1);
  await draftBar(page).waitFor({ state: 'hidden' });
  await page.evaluate(async () => {
    mock.holdPreviews = false;
    mock.heldPreviews.shift()();
    await mock.flushPreview();
  });
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0]);
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.masterVolume), 0);
  assert.equal(await headerVolume(page).inputValue(), '0');
  assert.equal(await page.getByText('音量のみ再試行').count(), 0);
}, 'app'));

test('TTS volume unlocks and can discard again after a failed clear with no reply or receipt', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.clock.install();
  await page.evaluate(() => { mock.failVolume = true; });
  await settingsVolume(page).fill('0.5');
  await page.clock.runFor(300);
  await draftBar(page).getByText('音量のみ再試行', { exact: true }).waitFor();
  await page.evaluate(() => mock.flushPreview());
  const before = await page.evaluate(() => {
    mock.loseNextPreviewReply = 'clear_config_preview';
    return { reads: mock.reads, seq: mock.sync.lastSeq };
  });
  const discard = draftBar(page).getByText('元に戻す', { exact: true });
  await discard.click();
  await ttsMenuButton(page).click();
  assert.ok(await page.evaluate(() => mock.lostPreviewArgs.seq) > before.seq);
  assert.equal(await headerVolume(page).isDisabled(), true);
  assert.equal(await settingsVolume(page).isDisabled(), true);

  await page.clock.runFor(13_000);
  assert.equal(await page.evaluate(() => mock.reads), before.reads + 2);
  assert.equal(await settingsVolume(page).isDisabled(), true);
  await page.clock.runFor(2_000);
  assert.equal(await page.evaluate(() => mock.reads), before.reads + 3);
  assert.equal(await page.evaluate(() => mock.sync.lastSeq), before.seq);
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.masterVolume), 0.5);
  assert.equal(await headerVolume(page).isEnabled(), true);
  assert.equal(await settingsVolume(page).isEnabled(), true);
  assert.equal(await settingsVolume(page).inputValue(), '0.5');
  assert.equal(await discard.isEnabled(), true);

  await discard.click();
  await draftBar(page).waitFor({ state: 'hidden' });
  await ttsMenuButton(page).click();
  assert.equal(await headerVolume(page).inputValue(), '1');
  assert.equal(await settingsVolume(page).inputValue(), '1');
  assert.deepEqual(await page.evaluate(() => mock.patch), {});
}, 'app'));

test('TTS volume sends the queued 0% preview and finishes flush after the 50% reply and receipt are lost', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.clock.install();
  const slider = settingsVolume(page);
  await slider.scrollIntoViewIfNeeded();
  const box = await slider.boundingBox();
  await page.mouse.move(box.x + box.width - 8, box.y + box.height / 2);
  await page.mouse.down();
  const reads = await page.evaluate(() => {
    mock.loseNextPreviewReply = 'preview_config';
    return mock.reads;
  });
  await slider.fill('0.5');
  await page.clock.runFor(150);
  assert.equal(await page.evaluate(() => mock.lostPreviewArgs.patch.tts.options.masterVolume), 0.5);
  await slider.fill('0');
  await page.evaluate(() => {
    mock.previewFlushed = false;
    void mock.flushPreview().then(
      () => { mock.previewFlushed = true; },
      error => { mock.previewFlushed = String(error); },
    );
  });

  await page.clock.runFor(13_000);
  assert.equal(await page.evaluate(() => mock.reads), reads + 2);
  assert.deepEqual(await page.evaluate(() => mock.previews), []);
  assert.equal(await page.evaluate(() => mock.previewFlushed), false);
  await page.clock.runFor(2_000);
  assert.equal(await page.evaluate(() => mock.reads), reads + 3);
  assert.equal(await page.evaluate(() => mock.previewFlushed), true);
  assert.deepEqual(await page.evaluate(() => mock.previews.map(({ patch }) => patch.tts.options.masterVolume)), [0]);
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.masterVolume), 0);
  await page.mouse.up();
  await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 0);
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0]);
}, 'app'));

test('TTS volume clears a reverted preview across an unrelated commit before debounce', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.evaluate(async () => {
    mock.saved.tts.options.masterVolume = 1;
    mock.revision++;
    mock.receiveSnapshot(await window.__TAURI_INTERNALS__.invoke('get_config'));
  });
  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now() + 1000));
  await settingsVolume(page).fill('0.5');
  await page.clock.runFor(120);
  await page.waitForFunction(() => mock.runtime.tts.options.masterVolume === 0.5);
  await page.evaluate(async () => {
    const slider = document.querySelector('#tts-master-volume');
    slider.value = '1';
    slider.dispatchEvent(new Event('input', { bubbles: true }));
    await window.__TAURI_INTERNALS__.invoke('set_goals_show_in_app', { showInApp: true });
    mock.receiveSnapshot(await window.__TAURI_INTERNALS__.invoke('get_config'));
    await mock.flushPreview();
  });
  assert.deepEqual(await page.evaluate(() => mock.patch), {});
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.masterVolume), 1);
  assert.equal(await page.evaluate(() => mock.runtime.goals.showInApp), true);
}, 'app'));

test('TTS volume unlocks and retries after a failed write with no reply or receipt', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await ttsMenuButton(page).click();
  await watchDraftBar(page);
  await page.clock.install();
  await page.evaluate(() => { mock.failVolume = mock.loseVolumeReply = true; });
  await headerVolume(page).press('Home');
  await page.clock.runFor(300);
  assert.equal(await settingsVolume(page).isDisabled(), true);
  await page.clock.runFor(13_000);
  assert.equal(await page.evaluate(() => mock.draftBarShown), false);
  assert.equal(await draftBar(page).count(), 0);
  await page.clock.runFor(2_000);
  await draftBar(page).getByText('読み上げ音量は未保存です。', { exact: false }).waitFor();
  assert.equal(await headerVolume(page).isEnabled(), true);
  assert.equal(await settingsVolume(page).isEnabled(), true);
  assert.equal(await settingsVolume(page).inputValue(), '0');
  assert.equal((await saved(page)).tts.options.masterVolume, undefined);
  for (const name of ['保存', '元に戻す']) {
    assert.equal(await draftBar(page).getByText(name, { exact: true }).isEnabled(), true);
  }
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0]);
  await headerVolume(page).press('Escape');
  await page.evaluate(() => { mock.failVolume = mock.loseVolumeReply = false; });
  await draftBar(page).getByText('音量のみ再試行', { exact: true }).click();
  await page.waitForFunction(() => mock.saved.tts.options.masterVolume === 0);
  await draftBar(page).waitFor({ state: 'hidden' });
  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0, 0]);
}, 'app'));

test('TTS header volume commit sends the pending empty preview for a reverted readName', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.evaluate(async () => {
    mock.saved.tts.options.readName = true;
    mock.revision++;
    mock.receiveSnapshot(await window.__TAURI_INTERNALS__.invoke('get_config'));
  });
  const readName = page.locator('#read-name');
  assert.equal(await readName.isChecked(), true);
  await readName.uncheck();
  await page.evaluate(() => mock.flushPreview());
  assert.equal(await page.evaluate(() => mock.runtime.tts.options.readName), false);
  await ttsMenuButton(page).click();

  // Revert and commit in the same task so the 120 ms debounce cannot fire.
  await page.evaluate(async () => {
    const slider = document.querySelector('#header-tts-volume');
    slider.value = '0.5';
    slider.dispatchEvent(new Event('input', { bubbles: true }));
    const readName = document.querySelector('#read-name');
    readName.checked = true;
    readName.dispatchEvent(new Event('change', { bubbles: true }));
    await Promise.resolve(); // Let the form effect queue the reverted preview.
    document.querySelector('button[aria-controls="tts-volume-panel"]').click();
  });
  await page.waitForFunction(() => !document.querySelector('#tts-master-volume').disabled);

  assert.deepEqual(await page.evaluate(() => mock.volumeWrites), [0.5]);
  assert.equal((await saved(page)).tts.options.masterVolume, 0.5);
  assert.equal(await readName.isChecked(), true);
  await page.waitForFunction(() => mock.runtime.tts.options.readName === true);
  assert.deepEqual(await page.evaluate(() => mock.previews.at(-1).patch), {});
}, 'app'));

test('TTS settings full save unlocks and can retry after three missing receipt checks', async t => withSettings(t, async page => {
  await openSettingsTab(page);
  await page.clock.install();
  await page.evaluate(() => { mock.failVolume = true; });
  await settingsVolume(page).fill('0.5');
  await page.clock.runFor(300);
  await draftBar(page).getByText('音量のみ再試行', { exact: true }).waitFor();
  await page.evaluate(() => mock.flushPreview());
  const before = await page.evaluate(() => {
    mock.updateError = 'saveFailed';
    mock.loseFailedUpdateReply = true;
    return { reads: mock.reads, seq: mock.sync.lastSeq };
  });
  const saveButton = draftBar(page).getByText('保存', { exact: true });
  const discardButton = draftBar(page).getByText('元に戻す', { exact: true });
  await saveButton.click();
  await ttsMenuButton(page).click();
  for (const control of [headerVolume(page), settingsVolume(page), saveButton, discardButton]) {
    assert.equal(await control.isDisabled(), true);
  }
  await page.clock.runFor(13_000);
  assert.equal(await page.evaluate(() => mock.reads), before.reads + 2);
  assert.equal(await page.evaluate(() => mock.sync.lastSeq), before.seq);
  assert.equal(await settingsVolume(page).isDisabled(), true);
  await page.clock.runFor(2_000);
  assert.equal(await page.evaluate(() => mock.reads), before.reads + 3);
  for (const control of [headerVolume(page), settingsVolume(page), saveButton, discardButton]) {
    assert.equal(await control.isEnabled(), true);
  }
  await draftBar(page).getByText(/未保存の設定変更があります.*設定を保存できませんでした/).waitFor();
  assert.equal(await headerVolume(page).inputValue(), '0.5');
  assert.equal(await settingsVolume(page).inputValue(), '0.5');
  assert.equal((await saved(page)).tts.options.masterVolume, undefined);
  assert.equal(await writes(page), 0);

  await ttsMenuButton(page).click();
  await page.evaluate(() => { mock.updateError = null; });
  await saveButton.click();
  await draftBar(page).waitFor({ state: 'hidden' });
  assert.equal((await saved(page)).tts.options.masterVolume, 0.5);
  assert.equal(await writes(page), 1);
}, 'app'));

test('new mascots recognize VOICEVOX style IDs with different speaker names', async t => withSettings(t, async page => {
  const section = page.locator('#settings-mascot');
  await section.getByRole('button', { name: 'マスコット（Live2D・PSD）' }).click();
  for (const [name, id] of [['No.7', 29], ['東北ずん子', 107], ['もち子さん', 20], ['雨晴はう', 10]]) {
    await page.evaluate(id => {
      window.mock.voicevoxProbe = { speakers: [{ id, name: 'エンジン側の表記' }] };
    }, id);
    await openCharacter(section, name);
    await section.getByRole('button', { name: name + ' セットアップ' }).click();
    await section.getByText(`接続OK（${name}話者ID=${id}あり）`).waitFor();
  }
}, 'mascot'));
