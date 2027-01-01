import assert from 'node:assert/strict'
import test from 'node:test'
import { fromFormState, reapplyPendingForm, toFormState } from './channelOverrides.ts'
import type { AppConfig } from './ipc'
import { applyPatch, buildSettingsCandidate, diffSettings, hydrateForm, projectPreview } from './settingsForm.ts'

const ids = ['zundamon', 'metan', 'tsumugi', 'yukari', 'no7', 'zunko', 'mochiko', 'hau'] as const
const engines = ['voicevox', 'bouyomi', 'assistantSeika', 'webSpeech'] as const

test('tts_visible_engines_include_default_enabled_slots_and_yukari_inheritance', async () => {
  const { slotBackend, usedEngines } = await import('./ttsEngines.ts')
  const inheritance = [
    ['voicevox', 'assistantSeika'],
    ['bouyomi', 'assistantSeika'],
    ['assistantSeika', 'assistantSeika'],
    ['webSpeech', 'webSpeech'],
    ['none', 'none'],
  ] as const

  // Fable D2. Enumerate every assignment for every row and parent backend.
  for (const [parent, inheritedYukari] of inheritance) {
    for (const id of ids) {
      for (const assignment of [undefined, null, ...engines]) {
        const resolved = assignment ?? (id === 'yukari' ? inheritedYukari : parent)
        for (const enabled of [false, true]) {
          const row = assignment === undefined ? { enabled } : { enabled, ttsBackend: assignment }
          const rows = Object.fromEntries(ids.map(key => [key, key === id ? row : { enabled: false }]))
          const expected = [...new Set([parent, ...(enabled ? [resolved] : [])])]
            .filter(backend => backend !== 'none')
          assert.equal(slotBackend(parent, id, row), resolved, JSON.stringify({ parent, id, row }))
          assert.deepEqual([...usedEngines(parent, rows)].sort(), expected.sort(),
            JSON.stringify({ parent, id, row }))
        }
      }
    }
  }

  const shared = {
    zundamon: { enabled: true, ttsBackend: 'bouyomi' as const },
    metan: { enabled: true, ttsBackend: 'bouyomi' as const },
    tsumugi: { enabled: false, ttsBackend: 'webSpeech' as const },
    yukari: { enabled: true },
  }
  assert.deepEqual([...usedEngines('voicevox', shared)].sort(), ['assistantSeika', 'bouyomi', 'voicevox'])
  assert.deepEqual([...usedEngines('none', shared)], ['bouyomi'])
  assert.deepEqual([...usedEngines('voicevox', {
    yukari: { enabled: true, ttsBackend: 'voicevox' },
  })], ['voicevox'])
})

test('tts_assignment_form_projects_null_clear_and_preserves_inactive_options', async () => {
  const saved = {
    obs: {},
    moderation: { ngWords: [], ngUsers: [], highlights: [] },
    tts: { enabled: true, backend: 'voicevox', options: {
      voicevoxEngine: 'aivisSpeech', voicevoxSpeaker: 42,
      bouyomiHost: '127.0.0.7', bouyomiPort: 50101, bouyomiVoice: 3,
      assistantSeikaCid: 0, assistantSeikaEffects: { volume: 0 },
      webSpeechVoice: 'hidden-web',
    } },
    mascot: { characters: {
      zundamon: { enabled: true, ttsBackend: 'bouyomi' },
      metan: { enabled: false, ttsBackend: 'assistantSeika' },
      tsumugi: { enabled: false },
      yukari: { enabled: true, ttsBackend: 'voicevox' },
    } },
  } as AppConfig
  const original = structuredClone(saved)
  const change = { mascot: { characters: { zundamon: { ttsBackend: null } } } }
  const draft = applyPatch(saved, change)
  const candidate = buildSettingsCandidate(saved, hydrateForm(draft))
  const patch = projectPreview(diffSettings(saved, candidate))

  assert.deepEqual(patch.mascot?.characters, change.mascot.characters)
  assert.equal(candidate.mascot?.characters?.zundamon?.ttsBackend ?? null, null)
  assert.deepEqual(candidate.mascot?.characters?.metan, saved.mascot?.characters?.metan)
  assert.equal(candidate.mascot?.characters?.yukari?.ttsBackend, 'voicevox')
  assert.equal(candidate.tts.backend, 'voicevox')
  for (const [key, value] of Object.entries(original.tts.options)) {
    assert.deepEqual(candidate.tts.options[key as keyof typeof candidate.tts.options], value, key)
  }
  const { usedEngines } = await import('./ttsEngines.ts')
  assert.deepEqual([...usedEngines(candidate.tts.backend, candidate.mascot!.characters!)], ['voicevox'])
  assert.deepEqual(saved, original)

  for (const selected of [null, ...engines]) {
    const edited = applyPatch(saved, { mascot: { characters: { zundamon: { ttsBackend: selected } } } })
    const rebuilt = buildSettingsCandidate(saved, hydrateForm(edited))
    assert.equal(rebuilt.mascot?.characters?.zundamon?.ttsBackend ?? null, selected)
    for (const row of Object.values(rebuilt.mascot!.characters!)) {
      assert.notEqual(row.ttsBackend, 'none')
    }
  }
})

// An ordered list represents the visible engines. Form edits are keyed by engine.
test('channel_override_form_roundtrips_multiple_engine_voices_independently', () => {
  const visible = ['voicevox', 'bouyomi', 'assistantSeika'] as const
  const original = { ttsEnabled: false as const, ttsVoice: {
    voicevoxSpeaker: 0, bouyomiVoice: 3, assistantSeikaCid: 0, webSpeechVoice: 'saved-hidden',
  } }
  const form = toFormState(original, visible)
  assert.deepEqual(visible.map(engine => form.voices?.[engine]), ['0', '3', '0'])
  assert.deepEqual(fromFormState(form, visible, original), original)
  const edited = { ...form, voices: { ...form.voices, voicevox: '', bouyomi: '0', assistantSeika: '12' } }
  assert.deepEqual(fromFormState(edited, visible, original), {
    ttsEnabled: false,
    ttsVoice: { bouyomiVoice: 0, assistantSeikaCid: 12, webSpeechVoice: 'saved-hidden' },
  })
  const webVisible = ['webSpeech', 'assistantSeika'] as const
  const web = toFormState(original, webVisible)
  assert.deepEqual(fromFormState({
    ...web, voices: { ...web.voices, webSpeech: 'new-web', assistantSeika: '' },
  }, webVisible, original), {
    ttsEnabled: false, ttsVoice: { voicevoxSpeaker: 0, bouyomiVoice: 3, webSpeechVoice: 'new-web' },
  })
})

test('channel_override_rebase_keeps_applicable_edits_by_engine', () => {
  const previousEngines = ['bouyomi', 'voicevox', 'assistantSeika'] as const
  const nextEngines = ['assistantSeika', 'webSpeech', 'bouyomi'] as const
  const previous = toFormState({ ttsVoice: {
    voicevoxSpeaker: 1, bouyomiVoice: 2, assistantSeikaCid: 3,
  } }, previousEngines)
  const pending = { ...previous, voices: { ...previous.voices, voicevox: '19', bouyomi: '' } }
  const latest = { ttsEnabled: false as const, ttsVoice: {
    voicevoxSpeaker: 21, bouyomiVoice: 22, assistantSeikaCid: 0, webSpeechVoice: 'new-base',
  } }
  const next = toFormState(latest, nextEngines)
  const rebased = reapplyPendingForm(previous, pending, next, previousEngines, nextEngines)
  assert.deepEqual(nextEngines.map(engine => rebased.voices?.[engine]), ['0', 'new-base', ''])
  assert.deepEqual(fromFormState(rebased, nextEngines, latest), {
    ttsEnabled: false, ttsVoice: { voicevoxSpeaker: 21, assistantSeikaCid: 0, webSpeechVoice: 'new-base' },
  })

  const moved = ['assistantSeika', 'voicevox', 'bouyomi'] as const
  const reordered = reapplyPendingForm(previous, pending, toFormState(latest, moved), previousEngines, moved)
  assert.deepEqual(fromFormState(reordered, moved, latest), {
    ttsEnabled: false, ttsVoice: { voicevoxSpeaker: 19, assistantSeikaCid: 0, webSpeechVoice: 'new-base' },
  })
})

test('fixed mascot order and VOICEVOX defaults agree with the snapshot contract', async () => {
  const { characters } = await import('./ttsEngines.ts')
  assert.deepEqual(characters.map(c => c.id), ids)
  assert.deepEqual(characters.map(c => c.id === 'yukari' ? null : c.defaultSpeakerId),
    [3, 2, 8, null, 29, 107, 20, 10])
})
