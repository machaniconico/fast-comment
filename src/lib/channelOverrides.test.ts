import assert from 'node:assert/strict';
import test from 'node:test';
import {
  applyChannelsSaved,
  chipBadge,
  replacedChannelKeys,
  fromFormState,
  reapplyPendingForm,
  toFormState,
  validCid,
  voiceOptions,
} from './channelOverrides.ts';

test('toFormState_maps_absent_overrides_to_follow_global', () => {
  assert.deepEqual(toFormState(undefined, 'voicevox'), { ttsDisabled: false, soundDisabled: false, voice: '' });
  assert.deepEqual(toFormState({}, 'webSpeech'), { ttsDisabled: false, soundDisabled: false, voice: '' });
  assert.deepEqual(toFormState({ ttsEnabled: false, ttsVoice: { voicevoxSpeaker: 3 } }, 'voicevox'), {
    ttsDisabled: true, soundDisabled: false,
    voice: '3',
  });
  assert.equal(toFormState({ ttsVoice: { voicevoxSpeaker: 3 } }, 'bouyomi').voice, '');
});

test('fromFormState_omits_empty_voice_and_true_flag', () => {
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: '' }, 'voicevox'), {});
  assert.deepEqual(fromFormState({ ttsDisabled: true, soundDisabled: false, voice: '' }, 'voicevox'), { ttsEnabled: false });
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: '2' }, 'voicevox'), {
    ttsVoice: { voicevoxSpeaker: 2 },
  });
  // 他 backend の声は残し、今の backend の声だけ「全体に従う」で消える
  assert.deepEqual(
    fromFormState({ ttsDisabled: false, soundDisabled: false, voice: '' }, 'voicevox', {
      ttsVoice: { voicevoxSpeaker: 2, bouyomiVoice: 4 },
    }),
    { ttsVoice: { bouyomiVoice: 4 } },
  );
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: 'abc' }, 'bouyomi'), {});
});

test('voiceOptions_for_current_backend_has_follow_global_first', () => {
  const speakers = [{ id: 1, name: 'ずんだもん', style: 'ノーマル' }];
  const vv = voiceOptions('voicevox', { speakers });
  assert.deepEqual(vv[0], { value: '', label: '全体に従う' });
  assert.deepEqual(vv[1], { value: '1', label: 'ずんだもん(ノーマル)' });
  const ws = voiceOptions('webSpeech', { webVoices: ['Haruka'] });
  assert.equal(ws[0].value, '');
  assert.deepEqual(ws[1], { value: 'Haruka', label: 'Haruka' });
  assert.deepEqual(voiceOptions('bouyomi'), [{ value: '', label: '全体に従う' }]);
  // 重複は 1 件、保存済みの値は一覧に無くても残る
  assert.equal(voiceOptions('webSpeech', { webVoices: ['A', 'A'] }).length, 2);
  assert.deepEqual(voiceOptions('voicevox', { speakers: [], saved: '7' })[1].value, '7');
  assert.deepEqual(voiceOptions('webSpeech', { webVoices: [], saved: 'Gone' })[1].value, 'Gone');
  assert.deepEqual(voiceOptions('none'), [{ value: '', label: '全体に従う' }]);
});

test('chipBadge_shows_tts_off_only_when_disabled', () => {
  const base = { platform: 'twitch', identifier: 'a', enabled: true } as const;
  assert.equal(chipBadge({ ...base }), null);
  assert.equal(chipBadge({ ...base, overrides: {} }), null);
  assert.equal(chipBadge({ ...base, overrides: { ttsVoice: { bouyomiVoice: 2 } } }), null);
  assert.equal(chipBadge({ ...base, overrides: { ttsEnabled: false } }), '読まない');
});

test('applyChannelsSaved_replaces_local_channels_from_response', () => {
  const local = [{ platform: 'x', identifier: '1', enabled: true, ownStream: false }] as const;
  const saved = {
    revision: 5,
    channels: [{ platform: 'x', identifier: '1', enabled: true, ownStream: true, overrides: { ttsEnabled: false } }],
  } as const;
  const next = applyChannelsSaved([...local], { channels: [...saved.channels] });
  assert.equal(next.length, 1);
  assert.equal(next[0].ownStream, true);
  assert.deepEqual(next[0].overrides, { ttsEnabled: false });
});

test('bouyomi_voice_zero_is_distinct_from_follow_global', () => {
  assert.equal(toFormState({ ttsVoice: { bouyomiVoice: 0 } }, 'bouyomi').voice, '0');
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: '0' }, 'bouyomi'), { ttsVoice: { bouyomiVoice: 0 } });
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: '10001' }, 'bouyomi'), {
    ttsVoice: { bouyomiVoice: 10001 },
  });
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: '' }, 'bouyomi'), {});
});

test('replacedChannelKeys_lists_every_old_row_of_same_platform_for_x_and_niconico', () => {
  const channels = [
    { platform: 'niconico', identifier: 'lv1', enabled: true },
    { platform: 'twitch', identifier: 'alice', enabled: true },
    { platform: 'niconico', identifier: 'lv2', enabled: true },
    { platform: 'niconico', identifier: 'lv3', enabled: true },
  ] as const;
  assert.deepEqual(
    replacedChannelKeys([...channels], { platform: 'niconico', identifier: 'lv3', enabled: true }),
    ['niconico:lv1', 'niconico:lv2'],
  );
  assert.deepEqual(replacedChannelKeys([...channels], { platform: 'twitch', identifier: 'bob', enabled: true }), []);
});

test('fromFormState_treats_cleared_bouyomi_number_input_as_follow_global', () => {
  // <input type="number" bind:value> は消すと null になる。0(棒読みちゃん既定)として保存しない。
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: null }, 'bouyomi'), {});
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: undefined }, 'bouyomi'), {});
  assert.deepEqual(
    fromFormState({ ttsDisabled: false, soundDisabled: false, voice: null }, 'bouyomi', { ttsVoice: { bouyomiVoice: 3, voicevoxSpeaker: 2 } }),
    { ttsVoice: { voicevoxSpeaker: 2 } },
  );
  // 明示の 0 は保存する
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: 0 }, 'bouyomi'), { ttsVoice: { bouyomiVoice: 0 } });
});

test('reapplyPendingForm_keeps_user_input_after_stale_reload', () => {
  const previousBase = { ttsDisabled: false, soundDisabled: false, voice: '1' };
  const pending = { ttsDisabled: true, soundDisabled: false, voice: '7' };
  const nextBase = { ttsDisabled: false, soundDisabled: false, voice: '2' };
  assert.deepEqual(reapplyPendingForm(previousBase, pending, nextBase, false), { ttsDisabled: true, soundDisabled: false, voice: '7' });
  // backend が変わったら声だけ新しい基準に戻す
  assert.deepEqual(reapplyPendingForm(previousBase, pending, nextBase, true), { ttsDisabled: true, soundDisabled: false, voice: '2' });
});

test('reapplyPendingForm_keeps_the_latest_voice_when_only_tts_was_edited', () => {
  const previousBase = toFormState({ ttsVoice: { voicevoxSpeaker: 1 } }, 'voicevox');
  const nextOverrides = { ttsVoice: { voicevoxSpeaker: 2 } };
  const nextBase = toFormState(nextOverrides, 'voicevox');
  const pending = { ...previousBase, ttsDisabled: true };
  const reapplied = reapplyPendingForm(previousBase, pending, nextBase, false);
  assert.deepEqual(fromFormState(reapplied, 'voicevox', nextOverrides), {
    ttsEnabled: false,
    ttsVoice: { voicevoxSpeaker: 2 },
  });
});

test('reapplyPendingForm_preserves_latest_tts_flag_and_handles_number_input_values', () => {
  const previousBase = { ttsDisabled: false, soundDisabled: false, voice: '0' };
  const nextBase = { ttsDisabled: true, soundDisabled: false, voice: '2' };
  assert.deepEqual(reapplyPendingForm(previousBase, { ...previousBase, voice: 0 }, nextBase, false), nextBase);
  assert.deepEqual(reapplyPendingForm(previousBase, { ...previousBase, voice: null }, nextBase, false), {
    ttsDisabled: true, soundDisabled: false,
    voice: null,
  });
});

test('sound_disabled_roundtrips_and_only_false_is_sent', () => {
  assert.equal(toFormState({ soundEnabled: false }, 'none').soundDisabled, true);
  assert.equal(toFormState({ soundEnabled: true }, 'none').soundDisabled, false);
  assert.equal(toFormState(undefined, 'none').soundDisabled, false);
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: true, voice: '' }, 'none'), { soundEnabled: false });
  assert.deepEqual(fromFormState({ ttsDisabled: false, soundDisabled: false, voice: '' }, 'none'), {});
});

test('chipBadge_marks_sound_off_alone_and_with_tts_off', () => {
  const base = { platform: 'twitch', identifier: 'a', enabled: true, ownStream: false } as const;
  assert.equal(chipBadge({ ...base, overrides: { soundEnabled: false } }), '効果音なし');
  assert.equal(chipBadge({ ...base, overrides: { ttsEnabled: false, soundEnabled: false } }), '読まない・効果音なし');
  assert.equal(chipBadge({ ...base, overrides: { soundEnabled: true } }), null);
});

test('reapply_keeps_a_pending_sound_choice_over_a_new_base', () => {
  const prev = { ttsDisabled: false, soundDisabled: false, voice: '' };
  const next = { ttsDisabled: false, soundDisabled: true, voice: '' };
  assert.equal(reapplyPendingForm(prev, { ...prev, soundDisabled: true }, { ...prev }, false).soundDisabled, true);
  assert.equal(reapplyPendingForm(prev, { ...prev }, next, false).soundDisabled, true);
});

test('seika_cid_accepts_only_ascii_u32_strings', () => {
  const form = (seikaCid: string) => ({ ttsDisabled: false, soundDisabled: false, voice: '', seikaCid });
  for (const bad of ['4294967295.0000001', '-1e-400', '1e2', '-0', '4294967296', '+1', '1.0', '0x10', '1 2', '１２']) {
    assert.equal(validCid(bad), false, bad);
    assert.throws(() => fromFormState(form(bad), 'voicevox'), RangeError, bad);
  }
  for (const [ok, cid] of [['0', 0], ['4294967295', 4294967295], [' 12 ', 12]] as const) {
    assert.equal(validCid(ok), true, ok);
    assert.deepEqual(fromFormState(form(ok), 'voicevox'), { ttsVoice: { assistantSeikaCid: cid } });
  }
  for (const empty of ['', '  ', null, undefined]) assert.equal(validCid(empty), true);
  assert.equal(validCid(Number.NaN), false);
});
