import test from 'node:test';
import assert from 'node:assert/strict';
import {
  applyPatch,
  buildSettingsCandidate,
  diffSettings,
  hydrateForm,
  masterVolumePatch,
  projectPreview,
  ttlMsFromSeconds,
  validObsPort,
} from './settingsForm.ts';
import { clampDanmakuSettings } from './danmaku.ts';
import type { AppConfig } from './ipc';

test('A07 defaults, zero, nullable templates and Unicode survive form conversion', () => {
  const legacy = {
    obs: { ttlMs: 1500 },
    xPost: { youtubeOrientation: 'both' },
    moderation: { ngWords: [], ngUsers: [], highlights: [] },
    timer: { defaultDurationSec: 0 },
    tts: { options: { templates: { normal: '', bits: null }, webSpeechVolume: 0 } },
  } as AppConfig;
  const form = hydrateForm(legacy);
  assert.equal(form.obsTtlSeconds, 1.5);
  assert.equal(form.voicevoxSpeaker, 1);
  assert.equal(form.voicevoxAutoLaunch, true);
  form.voicevoxAutoLaunch = false;
  form.ttsDictionary.push({ from: '🌸'.repeat(200), to: '', regex: false });
  const cfg = buildSettingsCandidate(legacy, form);
  assert.equal(cfg.tts.options.webSpeechVolume, 0);
  assert.equal('masterVolume' in cfg.tts.options, false);
  assert.equal(cfg.tts.options.voicevoxAutoLaunch, false);
  assert.equal(hydrateForm(cfg).voicevoxAutoLaunch, false);
  assert.equal(cfg.tts.options.templates?.normal, '');
  assert.equal(cfg.tts.options.templates?.bits, null);
  assert.equal(cfg.timer.defaultDurationSec, 1);
  assert.equal(cfg.obs.ttlMs, 1500);
  assert.equal(cfg.xPost?.youtubeOrientation, 'both');
  assert.equal([...cfg.tts.options.dictionary![0].from].length, 200);
  assert.equal(legacy.tts.options.dictionary, undefined);
});

test('A07 only live leaves cross IPC, including explicit null and false', () => {
  const delta = diffSettings(
    {},
    {
      credentials: { xAuthToken: 'private' },
      channels: [],
      xPost: { youtubeOrientation: 'vertical' },
      ui: { maxBuffer: 20, notifySound: false },
      obs: { port: 11180 },
      goals: { showInApp: true, comments: 0 },
      mascot: { characters: { zundamon: { flipX: true }, metan: { enabled: true, alwaysOnTop: false, flipX: false }, tsumugi: { flipX: true } } },
      tts: { options: { assistantSeikaPath: 'local.exe', voiceroid2Path: '', bouyomiPath: 'private', voicevoxAutoLaunch: false, templates: { bits: null, gift: undefined } } },
    },
  );
  assert.deepEqual(projectPreview(delta), {
    ui: { notifySound: false },
    goals: { comments: 0 },
    mascot: { characters: { zundamon: { flipX: true }, metan: { alwaysOnTop: false, flipX: false }, tsumugi: { flipX: true } } },
    tts: { options: { voicevoxAutoLaunch: false, templates: { bits: null } } },
  });
  const newer = { goals: { showInApp: true, comments: 2 }, channels: [1] };
  assert.deepEqual(applyPatch(newer, { goals: { comments: 3 } }), {
    goals: { showInApp: true, comments: 3 },
    channels: [1],
  });
});

test('A07 OBS and independent overlay boundaries', () => {
  assert.deepEqual([1023, 1024, 65535, 65536, 1500.5].map(validObsPort), [false, true, true, false, false]);
  assert.deepEqual([undefined, 0, 0.1, 610].map(ttlMsFromSeconds), [12000, 12000, 500, 600000]);
  const d = clampDanmakuSettings({ maxActive: 1001, fontSize: 11, opacity: 0, durationSec: 31 });
  assert.deepEqual([d.maxActive, d.fontSize, d.opacity, d.durationSec], [1000, 12, 0.1, 30]);
});

test('mascot speaker choices survive the settings form and preview independently', () => {
  const saved = {
    obs: {},
    moderation: { ngWords: [], ngUsers: [], highlights: [] },
    tts: { options: {} },
    mascot: { characters: {
      zundamon: { enabled: true },
      metan: { enabled: false, voicevoxSpeakerId: 2 },
      tsumugi: { enabled: false, voicevoxSpeakerId: 8 },
    } },
  } as AppConfig;
  const draft = applyPatch(saved, { mascot: { characters: {
    zundamon: { voicevoxSpeakerId: 0 },
    metan: { voicevoxSpeakerId: null },
  } } });
  const candidate = buildSettingsCandidate(draft, hydrateForm(saved));

  assert.deepEqual(candidate.mascot, draft.mascot);
  assert.deepEqual(projectPreview(diffSettings(saved, candidate)).mascot, {
    characters: { zundamon: { voicevoxSpeakerId: 0 }, metan: { voicevoxSpeakerId: null } },
  });
  assert.equal(saved.mascot.characters.zundamon.voicevoxSpeakerId, undefined);
});

test('A07 preview rows cannot carry unknown fields', () => {
  assert.deepEqual(
    projectPreview({
      tts: { options: { dictionary: [{ from: '花', to: 'はな', regex: false, other: 'private' }] } },
    }),
    { tts: { options: { dictionary: [{ from: '花', to: 'はな', regex: false }] } } },
  );
});

test('A07 volumes, timer and OBS bounds are normalized without mutating the source', () => {
  const saved = {
    ui: { notifyVolume: -0.25 },
    soundEffects: { volume: 1.1 },
    timer: { defaultDurationSec: 2 ** 32 },
    obs: { ttlMs: 500, fontScalePct: 201, danmakuFontSize: 11, maxRows: 1001, bgOpacityPct: -1 },
    moderation: { ngWords: [], ngUsers: [], highlights: [] },
    tts: { options: {} },
  } as AppConfig;
  const before = structuredClone(saved);
  const cfg = buildSettingsCandidate(saved, hydrateForm(saved));
  assert.deepEqual(saved, before);
  assert.deepEqual([cfg.ui.notifyVolume, cfg.soundEffects.volume], [0, 1]);
  assert.equal(cfg.timer.defaultDurationSec, 4294967295);
  assert.deepEqual(cfg.obs, {
    ttlMs: 500,
    fontScalePct: 200,
    danmakuFontSize: 12,
    maxRows: 1000,
    bgOpacityPct: 0,
  });
});

test('master volume is a single live leaf and preserves legacy backend settings', () => {
  const legacy = { tts: { options: { webSpeechVolume: 0.6, bouyomiVolume: -1 } } };
  for (const input of [NaN, Infinity, '0', null]) assert.deepEqual(masterVolumePatch(input as number), {});
  for (const [input, masterVolume] of [[-0.2, 0], [0.5, 0.5], [1.2, 1]]) {
    const next = applyPatch(legacy, masterVolumePatch(input));
    assert.deepEqual(next.tts.options, { ...legacy.tts.options, masterVolume });
    assert.deepEqual(projectPreview(diffSettings(legacy, next)), { tts: { options: { masterVolume } } });
  }
});

test('SEIKA-PATHS keeps raw local paths in the full candidate only', () => {
  const saved = {
    obs: {}, moderation: { ngWords: [], ngUsers: [], highlights: [] },
    tts: { options: {} },
  } as AppConfig;
  const paths = { assistantSeikaPath: '  C:\\音 声\\AssistantSeika.exe ', voiceroid2Path: '  ', seikaCtlPath: ' C:\\音 声\\ctl.exe ' };
  const draft = applyPatch(saved, { tts: { options: paths } });
  const candidate = buildSettingsCandidate(draft, hydrateForm(saved));
  assert.equal(candidate.tts.options.assistantSeikaPath, paths.assistantSeikaPath);
  assert.equal(candidate.tts.options.seikaCtlPath, paths.seikaCtlPath);
  assert.equal(candidate.tts.options.voiceroid2Path, paths.voiceroid2Path);
  assert.deepEqual(projectPreview({ tts: { options: paths } }), {});
  assert.equal(saved.tts.options.assistantSeikaPath, undefined);
});

test('all mascot rows project a changed expression and explicit outfit removal', () => {
  for (const id of ['zundamon', 'metan', 'tsumugi', 'yukari', 'no7', 'zunko', 'mochiko', 'hau']) {
    const patch = { mascot: { characters: { [id]: { defaultExpression: 'shy', psdOutfit: null } } } };
    assert.deepEqual(projectPreview(diffSettings({ mascot: { characters: { [id]: { psdOutfit: 'A' } } } }, patch)), patch);
  }
});
