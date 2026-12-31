import assert from 'node:assert/strict'
import test from 'node:test'
import { fromFormState, reapplyPendingForm, toFormState } from './channelOverrides.ts'

test('channel_overrides_form_keeps_backend_voice_and_seika_cid_independent', () => {
  const original = {
    ttsVoice: { bouyomiVoice: 3, assistantSeikaCid: 0, voicevoxSpeaker: 8 }
  }
  const form = toFormState(original, 'bouyomi')
  assert.equal(form.voice, '3')
  assert.equal(form.seikaCid, '0')
  assert.deepEqual(fromFormState(form, 'bouyomi', original).ttsVoice, original.ttsVoice)

  const changes = [
    { form: { ...form, voice: '5' }, voice: { bouyomiVoice: 5, assistantSeikaCid: 0, voicevoxSpeaker: 8 } },
    { form: { ...form, voice: '' }, voice: { assistantSeikaCid: 0, voicevoxSpeaker: 8 } },
    { form: { ...form, seikaCid: '12' }, voice: { bouyomiVoice: 3, assistantSeikaCid: 12, voicevoxSpeaker: 8 } },
    { form: { ...form, seikaCid: '' }, voice: { bouyomiVoice: 3, voicevoxSpeaker: 8 } },
  ]
  for (const { form: edited, voice } of changes) {
    assert.deepEqual(fromFormState(edited, 'bouyomi', original).ttsVoice, voice)
  }

  const pending = { ...form, voice: '5', seikaCid: '14' }
  const newBase = toFormState(original, 'voicevox')
  assert.equal(newBase.voice, '8')
  const rebased = reapplyPendingForm(form, pending, newBase, 'bouyomi', 'voicevox')
  assert.equal(rebased.voice, '8')
  assert.equal(rebased.seikaCid, '14')
  assert.deepEqual(fromFormState(rebased, 'voicevox', original).ttsVoice, {
    bouyomiVoice: 3,
    voicevoxSpeaker: 8,
    assistantSeikaCid: 14,
  })
  assert.deepEqual(original.ttsVoice, { bouyomiVoice: 3, assistantSeikaCid: 0, voicevoxSpeaker: 8 })
})
