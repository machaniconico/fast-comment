//! 複数マスコットの受け入れ基準（承認済み SPEC §7）。

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use fast_comment_lib::config::{
    commit_config, AppConfig, ChannelTtsVoice, ConfigCommitError, MascotConfig, MascotId,
    MascotReactionMode, MascotRepeatMode, TtsBackendKind, VoicevoxEngineKind,
};
use fast_comment_lib::listeners::TtsVoiceOverride;
use fast_comment_lib::mascot::{
    allowed_from_mascot, classify_reaction, clear_model_references, mascot_id_from_label,
    voicevox_profile_speaker_id, window_label, MascotFrame, MascotFrameRouter, MascotPlayback,
    MascotReaction, MascotSnapshot,
};
use fast_comment_lib::model::{ChatMessage, Fragment, ListenerInfo, MessageKind, Platform};
use fast_comment_lib::moderation::Verdict;
use fast_comment_lib::tts::queue::PushResult;
use fast_comment_lib::tts::worker::{run_tts_worker, TtsMascotRouter, TtsShared, TtsWorkerConfig};
use fast_comment_lib::tts::{
    channel_allows_tts, format_tts_test, select_mascot_speaker, should_speak, AssignedSpeech,
    AudioPayload, SpeakContext, SpeechOutput, TtsDispatcher, TtsQueueStatePayload,
    TtsSink, WebSpeechPayload,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use MascotId::{Metan, Tsumugi, Zundamon};
use MascotReaction::{Happy, Laugh, Nod, Surprised, Thinking};
use MascotReactionMode::{AllVisible, SpeakerOnly};
use MascotRepeatMode::{AvoidConsecutive, Random};

const IDS: [MascotId; 3] = [Zundamon, Metan, Tsumugi];
const KEYS: [&str; 3] = ["zundamon", "metan", "tsumugi"];
const MODEL_A: &str = "550e8400-e29b-41d4-a716-446655440000";
const MODEL_B: &str = "550e8400-e29b-41d4-a716-446655440001";
const MODEL_C: &str = "550e8400-e29b-41d4-a716-446655440002";

fn config(value: Value) -> AppConfig {
    serde_json::from_value(value).expect("有効な設定")
}

fn json_config(config: &AppConfig) -> Value {
    serde_json::to_value(config).unwrap()
}

fn slot(enabled: bool, show_on_startup: bool, always_on_top: bool) -> Value {
    json!({
        "enabled": enabled,
        "showOnStartup": show_on_startup,
        "alwaysOnTop": always_on_top,
        "flipX": false,
        "defaultExpression": "neutral",
    })
}

fn assert_canonical(value: &Value) {
    let mascot = value["mascot"].as_object().unwrap();
    assert_eq!(mascot.len(), 4);
    assert!(mascot.contains_key("repeatMode"));
    assert!(mascot.contains_key("reactionMode"));
    assert_eq!(mascot["expressionsEnabled"], true);
    let rows = mascot["characters"].as_object().unwrap();
    let models = value["live2d"]["modelIds"].as_object().unwrap();
    assert_eq!(rows.len(), MascotId::ALL.len());
    assert_eq!(models.len(), MascotId::ALL.len());
    for key in super::assistant_seika::CHARACTERS {
        let row = rows[key].as_object().unwrap();
        assert_eq!(row.len(), 5);
        assert_eq!(row["defaultExpression"], "neutral");
        for flag in ["enabled", "showOnStartup", "alwaysOnTop", "flipX"] {
            assert!(row[flag].is_boolean(), "{key}.{flag}");
        }
        assert!(models.contains_key(key), "{key}");
    }
    assert!(value["live2d"].get("modelId").is_none());
}

fn with_new_defaults(mut config: Value) -> Value {
    for id in &super::assistant_seika::CHARACTERS[4..] {
        config["mascot"]["characters"][*id] = slot(false, false, true);
        config["live2d"]["modelIds"][*id] = Value::Null;
    }
    config
}

fn different_rows() -> Value {
    json!({
        "mascot": {
            "characters": {
                "zundamon": slot(true, true, false),
                "metan": slot(true, false, true),
                "tsumugi": slot(false, true, true),
                "yukari": slot(false, false, true),
            },
            "repeatMode": "avoidConsecutive",
            "reactionMode": "speakerOnly",
            "expressionsEnabled": true,
        },
        "live2d": {"modelIds": {"zundamon": MODEL_A, "metan": MODEL_B, "tsumugi": MODEL_C, "yukari": null}},
        "tts": {"options": {"voicevoxSpeaker": 41, "zundamonStyle": true}},
    })
}

#[test]
fn multi_mascot_config_defaults_are_off_and_keep_voicevox_speaker_one() {
    let dir = tempdir().unwrap();
    let from_json = config(json!({}));
    let fresh = AppConfig::load(dir.path()).unwrap();
    assert_eq!(fresh, AppConfig::default());
    assert_eq!(fresh.mascot.reaction_mode, SpeakerOnly);
    assert!(!fresh.mascot.expressions_enabled);
    assert_eq!(fresh.mascot.characters, from_json.mascot.characters);
    assert_eq!(fresh.tts.options.voicevox_speaker, 1);
    assert!(fresh.tts.options.zundamon_style);
    fs::write(AppConfig::path_in(dir.path()), "{}").unwrap();
    assert_eq!(AppConfig::load(dir.path()).unwrap(), from_json);
    assert_eq!(from_json.mascot.repeat_mode, Random);
    assert_eq!(from_json.mascot.reaction_mode, AllVisible);
    let value = json_config(&from_json);
    assert_canonical(&value);
    for key in KEYS {
        assert_eq!(value["mascot"]["characters"][key], slot(false, false, true));
        assert!(value["live2d"]["modelIds"][key].is_null());
    }
    assert_eq!(value["tts"]["options"]["voicevoxSpeaker"], 1);
    assert_eq!(value["tts"]["options"]["zundamonStyle"], false);
}

#[test]
fn multi_mascot_config_migrates_each_legacy_character_and_normalizes_model_id() {
    for selected in KEYS {
        let dir = tempdir().unwrap();
        let legacy = json!({
            "mascot": {"character": selected, "showOnStartup": true, "alwaysOnTop": false},
            "live2d": {"modelId": format!("  {}  ", MODEL_A.to_uppercase())},
            "tts": {
                "backend": "voicevox", "options": {"voicevoxSpeaker": 42, "zundamonStyle": true}
            },
        });
        let path = dir.path().join("config.json");
        let bytes = serde_json::to_vec(&legacy).unwrap();
        fs::write(&path, &bytes).unwrap();
        let migrated = AppConfig::load(dir.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        migrated.save(dir.path()).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_canonical(&saved);
        for key in KEYS {
            let chosen = key == selected;
            assert_eq!(saved["mascot"]["characters"][key], slot(chosen, chosen, !chosen));
            assert_eq!(saved["live2d"]["modelIds"][key], json!(chosen.then_some(MODEL_A)));
        }
        assert_eq!(saved["tts"]["backend"], "voicevox");
        assert_eq!(saved["tts"]["options"]["voicevoxSpeaker"], 42);
        assert_eq!(saved["tts"]["options"]["zundamonStyle"], true);
        assert_eq!(AppConfig::load(dir.path()).unwrap(), migrated);
    }
}

#[test]
fn multi_mascot_config_migrates_legacy_off_without_enabling_character() {
    for mascot in [
        json!({"character": "off", "showOnStartup": true, "alwaysOnTop": false}),
        json!({"showOnStartup": true, "alwaysOnTop": false}),
    ] {
        let value = json_config(&config(json!({
            "mascot": mascot,
            "live2d": {"modelId": MODEL_A},
        })));
        for key in KEYS {
            assert_eq!(value["mascot"]["characters"][key], slot(false, key == "zundamon", key != "zundamon"));
            assert_eq!(
                value["live2d"]["modelIds"][key],
                json!((key == "zundamon").then_some(MODEL_A))
            );
        }
    }
}

#[test]
fn multi_mascot_config_prefers_present_canonical_maps_independently() {
    let legacy = json!({
        "mascot": {"character": "metan", "showOnStartup": true, "alwaysOnTop": false},
        "live2d": {"modelId": MODEL_A},
    });
    let defaults = slot(false, false, true);
    let canonical_slots = json!({
        "zundamon": {"enabled": true},
        "metan": {"enabled": false},
        "tsumugi": {"alwaysOnTop": false},
    });
    let canonical_models = json!({"metan": null, "tsumugi": MODEL_B});
    for (slots, models, expected_slots, expected_models) in [
        (
            Some(canonical_slots.clone()),
            None,
            [slot(true, false, true), defaults.clone(), slot(false, false, false)],
            [None, Some(MODEL_A), None],
        ),
        (
            None,
            Some(canonical_models.clone()),
            [defaults.clone(), slot(true, true, false), defaults.clone()],
            [None, None, Some(MODEL_B)],
        ),
        (
            Some(canonical_slots),
            Some(canonical_models),
            [slot(true, false, true), defaults.clone(), slot(false, false, false)],
            [None, None, Some(MODEL_B)],
        ),
        (
            Some(json!({})),
            Some(json!({})),
            [defaults.clone(), defaults.clone(), defaults],
            [None, None, None],
        ),
    ] {
        let mut input = legacy.clone();
        if let Some(slots) = slots {
            input["mascot"]["characters"] = slots;
        }
        if let Some(models) = models {
            input["live2d"]["modelIds"] = models;
        }
        let value = json_config(&config(input));
        for (index, key) in KEYS.into_iter().enumerate() {
            assert_eq!(value["mascot"]["characters"][key], expected_slots[index]);
            assert_eq!(value["live2d"]["modelIds"][key], json!(expected_models[index]));
        }
    }
}

#[test]
fn multi_mascot_config_saves_only_canonical_fields_and_round_trips() {
    let dir = tempdir().unwrap();
    let original = different_rows();
    let mut draft = config(original.clone());
    for (zundamon, metan) in [(true, true), (false, true), (false, false)] {
        draft.mascot.characters.zundamon.enabled = zundamon;
        draft.mascot.characters.metan.enabled = metan;
        draft.mascot.characters.metan.flip_x = zundamon;
        draft.mascot.characters.tsumugi.flip_x = !zundamon;
        draft.save(dir.path()).unwrap();
        let stored: Value =
            serde_json::from_slice(&fs::read(dir.path().join("config.json")).unwrap()).unwrap();
        assert_canonical(&stored);
        let mut expected = with_new_defaults(original.clone());
        expected["mascot"]["characters"]["zundamon"]["enabled"] = json!(zundamon);
        expected["mascot"]["characters"]["metan"]["enabled"] = json!(metan);
        expected["mascot"]["characters"]["metan"]["flipX"] = json!(zundamon);
        expected["mascot"]["characters"]["tsumugi"]["flipX"] = json!(!zundamon);
        assert_eq!(stored["mascot"], expected["mascot"]);
        assert_eq!(stored["live2d"]["modelIds"], expected["live2d"]["modelIds"]);
        assert_eq!(AppConfig::load(dir.path()).unwrap(), draft);
    }

    let migrated = config(json!({
        "mascot": {
            "character": "tsumugi", "showOnStartup": true, "alwaysOnTop": false,
            "visible": true, "previousWinner": "metan",
        },
        "live2d": {"modelId": MODEL_B},
    }));
    let returned = json_config(&migrated);
    assert_canonical(&returned);
    migrated.save(dir.path()).unwrap();
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(saved, returned);
    assert_eq!(AppConfig::load(dir.path()).unwrap(), migrated);
}

#[test]
fn multi_mascot_config_ignores_unknown_keys_and_isolates_bad_model_ids() {
    for invalid in [json!("invalid-uuid"), json!(7), json!(""), json!("  ")] {
        let mut input = different_rows();
        input["mascot"]["characters"]["fourth"] = json!(["ignored"]);
        input["mascot"]["characters"]["metan"]["extra"] = json!("ignored");
        input["live2d"]["modelIds"]["fourth"] = json!(MODEL_B);
        input["live2d"]["modelIds"]["metan"] = invalid;
        let result = json_config(&config(input));
        assert_canonical(&result);
        assert_eq!(result["mascot"], with_new_defaults(different_rows())["mascot"]);
        assert_eq!(
            result["live2d"]["modelIds"],
            json!({"zundamon": MODEL_A, "metan": null, "tsumugi": MODEL_C, "yukari": null, "no7": null, "zunko": null, "mochiko": null, "hau": null})
        );
        assert_eq!(result["tts"]["options"]["voicevoxSpeaker"], 41);
        assert_eq!(result["tts"]["options"]["zundamonStyle"], true);
    }
}

#[test]
fn multi_mascot_config_rejects_malformed_known_fields() {
    let dir = tempdir().unwrap();
    for invalid in [
        json!({"mascot": {"characters": []}}),
        json!({"live2d": {"modelIds": "bad-map"}}),
        json!({"mascot": {"characters": {"metan": []}}}),
        json!({"mascot": {"characters": {"metan": {"enabled": "yes"}}}}),
        json!({"mascot": {"characters": {"metan": {"showOnStartup": 1}}}}),
        json!({"mascot": {"characters": {"metan": {"alwaysOnTop": []}}}}),
        json!({"mascot": {"repeatMode": "unknown"}}),
        json!({"mascot": {"reactionMode": "unknown"}}),
        json!({"mascot": {"repeatMode": false}}),
        json!({"mascot": {"reactionMode": 1}}),
        json!({"mascot": {"showOnStartup": 1}}),
        json!({"mascot": {"alwaysOnTop": "yes"}}),
    ] {
        assert!(serde_json::from_value::<AppConfig>(invalid.clone()).is_err(), "{invalid}");
        fs::write(dir.path().join("config.json"), serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(AppConfig::load(dir.path()).is_err(), "{invalid}");
    }
    let value = json_config(&config(json!({"live2d": {"modelIds": {"metan": []}}})));
    assert!(value["live2d"]["modelIds"]["metan"].is_null());
}

#[test]
fn multi_mascot_config_rejects_null_maps_and_defines_legacy_character_requirement() {
    for invalid in [
        json!({"mascot": {"characters": null}}),
        json!({"live2d": {"modelIds": null}}),
        json!({"mascot": {"characters": {"metan": null}}}),
        json!({"mascot": {"characters": {"metan": {"enabled": null}}}}),
        json!({"mascot": {"characters": {"metan": {"showOnStartup": null}}}}),
        json!({"mascot": {"characters": {"metan": {"alwaysOnTop": null}}}}),
        json!({"mascot": {"repeatMode": null}}),
        json!({"mascot": {"reactionMode": null}}),
        json!({"mascot": {"showOnStartup": null}}),
        json!({"mascot": {"alwaysOnTop": null}}),
    ] {
        assert!(serde_json::from_value::<AppConfig>(invalid.clone()).is_err(), "{invalid}");
    }
    for old_character in [json!(123), json!("fourth"), Value::Null] {
        assert!(serde_json::from_value::<AppConfig>(json!({
            "mascot": {"character": old_character},
            "live2d": {"modelIds": {}},
        })).is_err());
        let mut input = json!({
            "mascot": {"characters": {}, "character": old_character},
            "live2d": {"modelId": format!(" {} ", MODEL_A.to_uppercase())},
        });
        assert!(serde_json::from_value::<AppConfig>(input.clone()).is_err());
        for invalid in [Value::Null, json!("invalid"), json!(321), json!("")] {
            input["live2d"]["modelId"] = invalid;
            assert_eq!(json_config(&config(input.clone()))["live2d"]["modelIds"],
                json!({"zundamon": null, "metan": null, "tsumugi": null, "yukari": null, "no7": null, "zunko": null, "mochiko": null, "hau": null}));
        }
        input["live2d"] = json!({});
        assert_canonical(&json_config(&config(input)));
    }
    let value = json_config(&config(json!({"live2d": {"modelIds": {"metan": null}}})));
    assert!(value["live2d"]["modelIds"]["metan"].is_null());
}

#[test]
fn multi_mascot_config_ignores_invalid_legacy_fields_when_canonical_present() {
    let mut input = different_rows();
    input["mascot"]["character"] = json!(123);
    input["mascot"]["showOnStartup"] = json!("yes");
    input["mascot"]["alwaysOnTop"] = Value::Null;
    input["live2d"]["modelId"] = json!(MODEL_C);
    let canonical = json_config(&config(input.clone()));
    assert_eq!(canonical, json_config(&config(different_rows())));
    input["live2d"].as_object_mut().unwrap().remove("modelIds");
    assert!(serde_json::from_value::<AppConfig>(input.clone()).is_err());
    input["mascot"]["character"] = json!("tsumugi");
    let migrated = json_config(&config(input));
    assert_eq!(migrated["mascot"], canonical["mascot"]);
    assert_eq!(
        migrated["live2d"]["modelIds"],
        json!({"zundamon": null, "metan": null, "tsumugi": MODEL_C, "yukari": null, "no7": null, "zunko": null, "mochiko": null, "hau": null})
    );
}

#[test]
fn multi_mascot_config_serialization_is_a_fixed_point() {
    for input in [
        json!({
            "mascot": {"character": "metan", "showOnStartup": true, "alwaysOnTop": false},
            "live2d": {"modelId": format!(" {} ", MODEL_B.to_uppercase())},
            "tts": {"options": {"voicevoxSpeaker": 41, "zundamonStyle": true}},
        }),
        different_rows(),
    ] {
        let mut normalized = config(input);
        normalized.normalize_all();
        let expected = normalized.clone();
        normalized.normalize_all();
        assert_eq!(normalized, expected);
        let canonical = json_config(&normalized);
        assert_canonical(&canonical);
        for _ in 0..2 {
            normalized = config(json_config(&normalized));
            assert_eq!(normalized, expected);
            let round_trip = json_config(&normalized);
            assert_canonical(&round_trip);
            assert_eq!(round_trip, canonical);
            assert_eq!(round_trip["tts"]["options"]["voicevoxSpeaker"], 41);
            assert_eq!(round_trip["tts"]["options"]["zundamonStyle"], true);
        }
    }
}

#[test]
fn multi_mascot_labels_and_guard_enforce_exact_window_scope() {
    let labels = super::yukari_mascot::ORDER;
    let permissions = ["core:event:allow-listen", "core:event:allow-unlisten"];
    let allowed = ["mascot_snapshot", "mascot_window_action", "live2d_active_model"];
    let denied = [
        "mascot_set_visible", "mascot_tts_playback", "get_config", "set_config", "live2d_status",
        "live2d_select_model", "live2d_delete_model", "live2d_import_model",
        "Mascot_snapshot", " mascot_snapshot", "mascot_snapshot ", "mascot_snapshot_extra",
        "mascot_window_actions", "live2d_active_model2", "create_webview_window", "",
    ];
    for (id, label) in MascotId::ALL.into_iter().zip(labels) {
        assert_eq!(window_label(id), label);
        assert_eq!(mascot_id_from_label(label), Some(id));
        for command in allowed {
            assert!(allowed_from_mascot(label, command), "{label} {command}");
        }
        for command in denied {
            assert!(!allowed_from_mascot(label, command), "{label} {command}");
        }
    }
    for label in ["mascot", "mascot-", "mascot-fourth", "mascot-Metan", "mascot-metan "] {
        assert_eq!(mascot_id_from_label(label), None);
        for command in allowed.into_iter().chain(denied) {
            assert!(!allowed_from_mascot(label, command), "{label} {command}");
        }
    }
    for label in ["main", "danmaku", "Mascot-metan", " mascot-metan"] {
        assert_eq!(mascot_id_from_label(label), None);
        for command in allowed.into_iter().chain(denied) {
            assert!(allowed_from_mascot(label, command), "{label} {command}");
        }
    }

    let capability: Value =
        serde_json::from_str(include_str!("../../capabilities/mascot.json")).unwrap();
    let mut windows = capability["windows"].as_array().unwrap().clone();
    windows.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
    let mut expected_windows = labels;
    expected_windows.sort_unstable();
    assert_eq!(windows, expected_windows.map(|label| json!(label)));
    let mut actual_permissions = capability["permissions"].as_array().unwrap().clone();
    actual_permissions.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
    assert_eq!(actual_permissions, permissions.map(|permission| json!(permission)));
}

fn revisions(snapshot: &MascotSnapshot) -> (u64, u64) {
    (snapshot.state_revision, snapshot.generation)
}

#[test]
fn multi_mascot_snapshot_revisions_are_per_window_and_pin_keeps_generation() {
    let saved = config(different_rows());
    let [mut zundamon, metan, tsumugi] = IDS.map(|id| MascotSnapshot::from_config(id, &saved));
    for (snapshot, id, enabled, pin, model) in [
        (&zundamon, Zundamon, true, false, MODEL_A),
        (&metan, Metan, true, true, MODEL_B),
        (&tsumugi, Tsumugi, false, true, MODEL_C),
    ] {
        assert_eq!((snapshot.character, snapshot.enabled, snapshot.visible), (id, enabled, false));
        assert_eq!((snapshot.always_on_top, snapshot.model_id.as_deref()), (pin, Some(model)));
        assert_eq!(revisions(snapshot), (0, 0));
    }

    assert!(zundamon.update(true, true, false, true, Some(MODEL_A.into()), false));
    assert_eq!(revisions(&zundamon), (1, 1));
    assert!(zundamon.update(true, true, true, true, Some(MODEL_A.into()), false));
    assert_eq!(revisions(&zundamon), (2, 1));
    assert!(!zundamon.update(true, true, true, true, Some(MODEL_A.into()), false));
    assert_eq!(revisions(&zundamon), (2, 1));
    assert!(zundamon.update(true, true, true, true, Some(MODEL_B.into()), false));
    assert_eq!(revisions(&zundamon), (3, 2));
    assert!(!zundamon.update(true, true, true, true, Some(MODEL_B.into()), false));
    assert_eq!(revisions(&zundamon), (3, 2));
    assert!(zundamon.update(true, true, true, true, Some(MODEL_B.into()), true));
    assert_eq!(revisions(&zundamon), (4, 3));
    assert!(zundamon.update(true, false, true, true, Some(MODEL_B.into()), false));
    assert_eq!(revisions(&zundamon), (5, 4));
    assert!(zundamon.update(true, false, true, true, Some(MODEL_B.into()), true));
    assert_eq!(revisions(&zundamon), (6, 5));
    assert!(zundamon.update(false, false, true, true, Some(MODEL_B.into()), false));
    assert_eq!(revisions(&zundamon), (7, 6));
    assert_eq!(revisions(&metan), (0, 0));
    assert_eq!(revisions(&tsumugi), (0, 0));
}

fn with_enabled(enabled: [bool; 3]) -> AppConfig {
    let mut input = different_rows();
    for (key, flag) in KEYS.into_iter().zip(enabled) {
        input["mascot"]["characters"][key]["enabled"] = json!(flag);
    }
    config(input)
}

#[test]
fn multi_mascot_draw_handles_zero_one_two_and_three_enabled() {
    for mask in 0u8..8 {
        let flags = [1, 2, 4].map(|bit| mask & bit != 0);
        let candidates: Vec<_> = IDS.into_iter().zip(flags)
            .filter_map(|(id, enabled)| enabled.then_some(id))
            .collect();
        let mut cfg = with_enabled(flags).mascot;
        cfg.repeat_mode = Random;
        let assert_draws = |cfg: &MascotConfig| {
            if candidates.len() < 2 {
                assert_eq!(
                    select_mascot_speaker(cfg, None, |_| panic!("添字不要")),
                    candidates.first().copied()
                );
            } else {
                for (index, id) in candidates.iter().copied().enumerate() {
                    assert_eq!(select_mascot_speaker(cfg, None, |n| {
                        assert_eq!(n, candidates.len());
                        index
                    }), Some(id));
                }
            }
        };
        assert_draws(&cfg);
        for row in [
            &mut cfg.characters.zundamon,
            &mut cfg.characters.metan,
            &mut cfg.characters.tsumugi,
        ] {
            row.show_on_startup = !row.show_on_startup;
            row.always_on_top = !row.always_on_top;
        }
        assert_draws(&cfg);
    }
    assert_eq!(MascotId::ALL.map(voicevox_profile_speaker_id), [Some(3), Some(2), Some(8), None, Some(29), Some(107), Some(20), Some(10)]);
}

#[test]
fn multi_mascot_draw_avoids_only_the_previous_eligible_winner() {
    let mut cfg = with_enabled([true, true, false]).mascot;
    cfg.repeat_mode = Random;
    assert_eq!(select_mascot_speaker(&cfg, Some(Zundamon), |n| {
        assert_eq!(n, 2);
        0
    }), Some(Zundamon));
    cfg.repeat_mode = AvoidConsecutive;
    let mut previous = None;
    for expected in [Zundamon, Metan, Zundamon, Metan] {
        previous = select_mascot_speaker(&cfg, previous, |n| {
            assert!(previous.is_none());
            assert_eq!(n, 2);
            0
        });
        assert_eq!(previous, Some(expected));
    }
    cfg.characters.tsumugi.enabled = true;
    for (previous, remaining) in [
        (Zundamon, [Metan, Tsumugi]),
        (Metan, [Zundamon, Tsumugi]),
        (Tsumugi, [Zundamon, Metan]),
    ] {
        for (index, expected) in remaining.into_iter().enumerate() {
            assert_eq!(select_mascot_speaker(&cfg, Some(previous), |n| {
                assert_eq!(n, 2);
                index
            }), Some(expected));
        }
    }
    cfg.characters.metan.enabled = false;
    for (index, expected) in [Zundamon, Tsumugi].into_iter().enumerate() {
        assert_eq!(select_mascot_speaker(&cfg, Some(Metan), |n| {
            assert_eq!(n, 2);
            index
        }), Some(expected));
    }
    assert_eq!(select_mascot_speaker(&cfg, Some(Metan), |n| n), Some(Zundamon));
    assert_eq!(select_mascot_speaker(&cfg, Some(Zundamon), |_| panic!("添字不要")), Some(Tsumugi));
    cfg.characters.zundamon.enabled = false;
    assert_eq!(select_mascot_speaker(&cfg, Some(Tsumugi), |_| panic!("添字不要")), Some(Tsumugi));
}

fn shown_router(visible: [bool; 3]) -> (MascotFrameRouter, [MascotSnapshot; 3]) {
    let cfg = with_enabled([true; 3]);
    let mut router = MascotFrameRouter::default();
    let mut snapshots = IDS.map(|id| MascotSnapshot::from_config(id, &cfg));
    for (index, snapshot) in snapshots.iter_mut().enumerate() {
        snapshot.update(
            snapshot.enabled,
            visible[index],
            snapshot.always_on_top,
            snapshot.expressions_enabled,
            snapshot.model_id.clone(),
            false,
        );
        router.update_window(snapshot);
    }
    (router, snapshots)
}

fn event(id: Uuid, status: &str, position: u32) -> MascotPlayback {
    serde_json::from_value(json!({
        "utteranceId": id.to_string(), "status": status, "positionMs": position,
    })).unwrap()
}

fn playback(router: &mut MascotFrameRouter, id: Uuid, status: &str, position: u32, now: Instant) {
    router.playback(event(id, status, position), now).unwrap();
}

fn only_frame(router: &mut MascotFrameRouter, id: MascotId, now: Instant) -> MascotFrame {
    let frames = router.take_frames(now);
    assert_eq!(frames.len(), 1, "{frames:?}");
    let (recipient, frame) = frames.into_iter().next().unwrap();
    assert_eq!(recipient, id);
    frame
}

fn assert_open(frame: &MascotFrame, id: Uuid, amplitudes: &[u8], position: u32) {
    let lip = frame.lip_sync.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(lip.utterance_id, id.to_string());
    assert_eq!(lip.amplitudes, amplitudes);
    assert_eq!(lip.position_ms, position);
}

fn assert_closed(frame: &MascotFrame) {
    assert_eq!(frame.lip_sync, Some(None));
    assert!(frame.reactions.is_empty());
    assert_eq!(serde_json::to_value(frame).unwrap().get("lipSync"), Some(&Value::Null));
}

#[test]
fn multi_mascot_reactions_fan_out_to_all_visible_or_only_the_speaker() {
    let (mut router, _) = shown_router([true, false, true]);
    let t = Instant::now();
    for (tick, mode, speaker, expected) in [
        (0, AllVisible, Some(Metan), vec![Zundamon, Tsumugi]),
        (1, AllVisible, None, vec![Zundamon, Tsumugi]),
        (2, SpeakerOnly, Some(Tsumugi), vec![Tsumugi]),
        (3, SpeakerOnly, Some(Metan), vec![]),
        (4, SpeakerOnly, None, vec![]),
    ] {
        router.push_reaction(mode, speaker, Happy);
        let frames = router.take_frames(t + Duration::from_millis(tick * 16));
        assert_eq!(frames.iter().map(|(id, _)| *id).collect::<Vec<_>>(), expected);
        for (_, frame) in frames {
            assert_eq!(frame.reactions, vec![Happy]);
            assert!(frame.lip_sync.is_none());
            assert!(serde_json::to_value(frame).unwrap().get("lipSync").is_none());
        }
    }

    let mut off_with_model = MascotSnapshot::from_config(Tsumugi, &with_enabled([true, true, false]));
    off_with_model.update(false, true, true, true, Some(MODEL_C.into()), false);
    router.update_window(&off_with_model);
    let mut on_without_model = MascotSnapshot::from_config(
        Zundamon, &with_enabled([true, true, false]),
    );
    on_without_model.update(true, true, false, true, None, false);
    router.update_window(&on_without_model);
    router.push_reaction(AllVisible, None, Nod);
    assert!(router.take_frames(t + Duration::from_millis(80)).is_empty());
}

#[test]
fn multi_mascot_frames_coalesce_by_window_with_priority_and_no_empty_emit() {
    let (mut router, snapshots) = shown_router([true, true, true]);
    let t = Instant::now();
    assert!(router.take_frames(t).is_empty());
    for reaction in [Nod, Thinking, Laugh, Happy, Happy, Surprised, Laugh] {
        router.push_reaction(AllVisible, None, reaction);
    }
    let frames = router.take_frames(t + Duration::from_millis(16));
    assert_eq!(frames.iter().map(|(id, _)| *id).collect::<Vec<_>>(), IDS);
    for ((_, frame), snapshot) in frames.iter().zip(snapshots) {
        assert_eq!(frame.generation, snapshot.generation);
        assert_eq!(frame.reactions, vec![Surprised, Happy, Laugh]);
        assert_eq!(frame.lip_sync, None);
    }
    assert!(router.take_frames(t + Duration::from_millis(16)).is_empty());
    router.push_reaction(SpeakerOnly, Some(Metan), Thinking);
    let next = only_frame(&mut router, Metan, t + Duration::from_millis(32));
    assert_eq!(next.reactions, vec![Thinking]);
    assert!(next.sequence > frames[1].1.sequence);
    assert!(router.take_frames(t + Duration::from_millis(48)).is_empty());
}

#[test]
fn multi_mascot_flip_preserves_playback_and_only_previews_the_selected_character() {
    use fast_comment_lib::config_preview::{prepare, Barrier, PreviewState};

    let saved = with_enabled([true; 3]);
    let patch = json!({"mascot":{"characters":{"metan":{"flipX":true}}}});
    let (live, normalized) = prepare(&saved, patch.clone()).unwrap();
    assert_eq!(normalized, patch);
    assert_eq!(IDS.map(|id| live.mascot.characters[id].flip_x), [false, true, false]);
    let mut preview = PreviewState::default();
    let token = Barrier { epoch: 0, seq: 1 };
    preview.install(token, patch, normalized, "preview").unwrap();
    preview.install(Barrier { epoch: 0, seq: 2 }, json!({}), json!({}), "save").unwrap();
    assert!(preview.check(token).is_err());
    assert_eq!(preview.effective(&live), live);

    let (mut router, mut rows) = shown_router([true; 3]);
    let id = Uuid::from_u128(42);
    let now = Instant::now();
    assert!(router.register_audio(id, Metan, vec![30, 120], Some(Happy)));
    playback(&mut router, id, "waiting", 0, now);
    playback(&mut router, id, "playing", 0, now);
    let before = rows.clone();
    rows[1].toggle_flip();
    router.update_window(&rows[1]);
    assert!(rows[1].flip_x);
    assert_eq!(rows[1].state_revision, before[1].state_revision + 1);
    assert_eq!(rows[1].expression_epoch, before[1].expression_epoch);
    assert_eq!(rows[0], before[0]);
    assert_eq!(rows[2], before[2]);
    let frame = only_frame(&mut router, Metan, now);
    assert_eq!(frame.generation, before[1].generation);
    assert_eq!(frame.reactions, vec![Happy]);
    assert_open(&frame, id, &[30, 120], 0);
}

#[test]
fn multi_mascot_playback_routes_wait_resume_and_terminal_to_assigned_window() {
    let (mut router, snapshots) = shown_router([true, true, true]);
    let id = Uuid::from_u128(1);
    let amplitudes = [30, 120, 190];
    let t = Instant::now();
    let at = |ms| t + Duration::from_millis(ms);
    assert!(router.register_audio(id, Metan, amplitudes.to_vec(), Some(Laugh)));
    playback(&mut router, id, "waiting", 0, at(0));
    assert!(router.take_frames(at(0)).is_empty());
    playback(&mut router, id, "playing", 0, at(16));
    let first = only_frame(&mut router, Metan, at(16));
    assert_open(&first, id, &amplitudes, 0);
    assert_eq!(first.reactions, vec![Laugh]);
    assert_eq!(first.generation, snapshots[1].generation);
    playback(&mut router, id, "waiting", 20, at(32));
    assert_closed(&only_frame(&mut router, Metan, at(32)));
    playback(&mut router, id, "playing", 39, at(48));
    let resumed = only_frame(&mut router, Metan, at(48));
    assert_open(&resumed, id, &amplitudes, 39);
    assert!(resumed.reactions.is_empty());
    assert!(resumed.sequence > first.sequence);
    playback(&mut router, id, "ended", 60, at(64));
    assert_closed(&only_frame(&mut router, Metan, at(64)));
    playback(&mut router, id, "waiting", 0, at(80));
    playback(&mut router, id, "playing", 0, at(80));
    assert!(router.take_frames(at(80)).is_empty());
}

#[test]
fn multi_mascot_playback_discards_old_generation_unknown_ids_and_stale_terminal() {
    let (mut router, mut snapshots) = shown_router([true, true, true]);
    let t = Instant::now();
    let at = |step: u64| t + Duration::from_millis(step * 16);
    for step in 0..3 {
        let old = Uuid::from_u128(u128::from(step) + 1);
        assert!(router.register_audio(old, Zundamon, vec![200], Some(Nod)));
        playback(&mut router, old, "waiting", 0, at(step));
        playback(&mut router, old, "playing", 0, at(step));
        if step == 0 {
            assert!(snapshots[0].update(true, false, false, true, Some(MODEL_A.into()), false));
            router.update_window(&snapshots[0]);
            assert!(snapshots[0].update(true, true, false, true, Some(MODEL_A.into()), false));
        } else {
            assert!(snapshots[0].update(true, true, false, true, Some(MODEL_B.into()), step == 2));
        }
        router.update_window(&snapshots[0]);
        playback(&mut router, old, "waiting", 0, at(step));
        playback(&mut router, old, "playing", 0, at(step));
        playback(&mut router, old, "ended", 0, at(step));
        assert!(router.take_frames(at(step)).is_empty());
    }

    let current = Uuid::from_u128(4);
    let prefetched = Uuid::from_u128(5);
    let unknown = Uuid::from_u128(6);
    assert!(router.register_audio(current, Metan, vec![50; 10], None));
    assert!(router.register_audio(prefetched, Tsumugi, vec![70; 10], Some(Happy)));
    playback(&mut router, current, "waiting", 0, at(3));
    playback(&mut router, current, "playing", 0, at(3));
    playback(&mut router, prefetched, "playing", 0, at(3));
    playback(&mut router, unknown, "waiting", 0, at(3));
    playback(&mut router, unknown, "playing", 0, at(3));
    playback(&mut router, Uuid::from_u128(3), "ended", 0, at(3));
    assert_open(&only_frame(&mut router, Metan, at(3)), current, &[50; 10], 0);
    assert!(snapshots[1].update(true, true, false, true, Some(MODEL_B.into()), false));
    router.update_window(&snapshots[1]);
    playback(&mut router, current, "waiting", 16, at(4));
    assert_closed(&only_frame(&mut router, Metan, at(4)));
    playback(&mut router, current, "playing", 32, at(5));
    assert_open(&only_frame(&mut router, Metan, at(5)), current, &[50; 10], 32);
}

#[tokio::test]
async fn multi_mascot_playback_rejects_invalid_input_and_bounds_pending_state() {
    let (mut router, _) = shown_router([true, true, true]);
    let id = Uuid::from_u128(0xab);
    let t = Instant::now();
    let at = |step| t + Duration::from_millis(step * 16);
    let amplitudes = vec![98; 1500];
    assert!(router.register_audio(id, Metan, amplitudes.clone(), None));
    assert!(!router.register_audio(id, Zundamon, vec![7], None));
    assert!(!router.register_audio(Uuid::from_u128(0xff), Metan, vec![0; 1501], Some(Happy)));
    let payload = json!({"utteranceId": id.to_string(), "status": "waiting"});
    let legacy: MascotPlayback = serde_json::from_value(payload.clone()).unwrap();
    assert!(legacy.amplitudes.is_empty());
    assert_eq!(legacy.position_ms, 0);

    for (key, invalid) in [
        ("status", json!("unknown")),
        ("positionMs", json!(-1)),
        ("positionMs", json!(4_294_967_296u64)),
        ("amplitudes", json!([-1])),
        ("amplitudes", json!([256])),
    ] {
        let mut data = payload.clone();
        data[key] = invalid;
        assert!(serde_json::from_value::<MascotPlayback>(data.clone()).is_err(), "{data}");
    }
    router.playback(legacy, at(0)).unwrap();

    for (utterance_id, size) in [("not-a-uuid".to_owned(), 0), (id.to_string(), 1501)] {
        let invalid = serde_json::from_value(json!({
            "utteranceId": utterance_id, "status": "playing", "amplitudes": vec![42u8; size],
        })).unwrap();
        assert!(router.playback(invalid, at(0)).is_err());
        assert!(router.take_frames(at(0)).is_empty());
    }
    let uppercase = serde_json::from_value(json!({
        "utteranceId": id.to_string().to_uppercase(), "status": "playing",
        "amplitudes": vec![42u8; 1500],
    })).unwrap();
    router.playback(uppercase, at(1)).unwrap();
    assert_open(&only_frame(&mut router, Metan, at(1)), id, &amplitudes, 0);
    assert!(!router.register_audio(id, Tsumugi, vec![1], None));

    for n in 1..=51 {
        assert!(router.register_audio(Uuid::from_u128(n), Tsumugi, vec![n as u8], None));
    }
    playback(&mut router, Uuid::from_u128(1), "waiting", 0, at(2));
    playback(&mut router, Uuid::from_u128(1), "playing", 0, at(2));
    assert!(router.take_frames(at(2)).is_empty());
    playback(&mut router, id, "ended", 0, at(3));
    assert_closed(&only_frame(&mut router, Metan, at(3)));
    for n in 2..=51 {
        let pending = Uuid::from_u128(n);
        playback(&mut router, pending, "waiting", 0, at(n as u64 * 2));
        playback(&mut router, pending, "playing", 0, at(n as u64 * 2));
        assert_open(&only_frame(&mut router, Tsumugi, at(n as u64 * 2)), pending, &[n as u8], 0);
        playback(&mut router, pending, "ended", 0, at(n as u64 * 2 + 1));
        assert_closed(&only_frame(&mut router, Tsumugi, at(n as u64 * 2 + 1)));
    }

    assert!(router.register_audio(id, Zundamon, vec![], Some(Thinking)));
    assert!(!router.register_audio(Uuid::from_u128(100), Metan, vec![], None));
    playback(&mut router, id, "waiting", 0, at(104));
    playback(&mut router, id, "playing", 0, at(104));
    let frame = only_frame(&mut router, Zundamon, at(104));
    assert_eq!(frame.reactions, vec![Thinking]);
    assert!(frame.lip_sync.is_none());
    playback(&mut router, id, "ended", 0, at(105));
    assert!(router.take_frames(at(105)).is_empty());

    let mut engine = FakeEngine::with_wav(b"unsupported WAV".to_vec()).await;
    let cfg = voicevox_config(&engine, [true, false, false]);
    let mut worker = WorkerHarness::new();
    worker.enqueue(comment("reaction-only", "反応のみ"), Some(Thinking));
    worker.enqueue(comment("audio-only", "音声のみ"), None);
    worker.start_fixed(&cfg, no_draw);
    assert_eq!(engine.next_query().await, (3, "反応のみ".into()));
    let (id, amplitudes, _) = worker.audio(Zundamon, Some(Thinking)).await;
    assert!(amplitudes.is_empty());
    let now = Instant::now();
    start_playback(&worker.bridge, id, now);
    assert_reactions(&worker.bridge, &[(Zundamon, Thinking)]);
    worker.bridge.playback(id, "ended", 0, now);
    assert!(worker.bridge.take_frames(now).is_empty());

    assert_eq!(engine.next_query().await, (3, "音声のみ".into()));
    let mut delivery = receive(&mut worker.events).await;
    let rejected_id = if let TtsEvent::Register {
        id, speaker: Zundamon, ref amplitudes, reaction: None, core_locked: true, registered: false,
    } = delivery {
        assert!(amplitudes.is_empty());
        delivery = receive(&mut worker.events).await;
        Some(id)
    } else {
        None
    };
    let (id, _) = assert_audio_delivery(delivery);
    if let Some(rejected_id) = rejected_id {
        assert_eq!(id, rejected_id);
    }
    let now = Instant::now();
    start_playback(&worker.bridge, id, now);
    assert!(worker.bridge.take_frames(now).is_empty());
    worker.finish().await;
}

#[test]
fn multi_mascot_playback_cancel_clears_pending_and_never_reopens_hidden_speaker() {
    let (mut router, mut snapshots) = shown_router([true, true, true]);
    let t = Instant::now();
    let at = |step| t + Duration::from_millis(step * 16);
    for (index, status) in ["cancel", "error"].into_iter().enumerate() {
        let current = Uuid::from_u128(2 * index as u128 + 1);
        let pending = Uuid::from_u128(2 * index as u128 + 2);
        let step = index as u64 * 4;
        assert!(router.register_audio(current, Zundamon, vec![7], None));
        assert!(router.register_audio(pending, Metan, vec![8], Some(Thinking)));
        playback(&mut router, current, "waiting", 0, at(step));
        playback(&mut router, current, "playing", 0, at(step));
        assert_open(&only_frame(&mut router, Zundamon, at(step)), current, &[7], 0);
        if status == "error" {
            playback(&mut router, current, status, 0, at(step + 1));
            router.discard_audio(pending);
        } else {
            router.cancel();
        }
        assert_closed(&only_frame(&mut router, Zundamon, at(step + 1)));
        for id in [current, pending] {
            for status in ["canceled", "waiting", "playing"] {
                playback(&mut router, id, status, 0, at(step + 2));
            }
        }
        assert!(router.take_frames(at(step + 2)).is_empty(), "{status}");
    }

    let id = Uuid::from_u128(9);
    assert!(router.register_audio(id, Zundamon, vec![7], Some(Happy)));
    playback(&mut router, id, "waiting", 0, at(16));
    playback(&mut router, id, "playing", 0, at(16));
    assert_open(&only_frame(&mut router, Zundamon, at(16)), id, &[7], 0);
    for (step, visible) in [(17, false), (18, true)] {
        assert!(snapshots[0].update(true, visible, false, true, Some(MODEL_A.into()), false));
        router.update_window(&snapshots[0]);
        for status in ["waiting", "playing", "canceled"] {
            playback(&mut router, id, status, 0, at(step));
        }
        assert!(router.take_frames(at(step)).is_empty());
    }
}

#[test]
fn multi_mascot_playback_promotion_purges_older_pending() {
    let (mut router, _) = shown_router([true, true, true]);
    let [active, older_a, older_b, selected, later] = [1, 2, 3, 4, 5].map(Uuid::from_u128);
    let t = Instant::now();
    let at = |step: u64| t + Duration::from_millis(step * 16);
    assert!(router.register_audio(active, Zundamon, vec![1], None));
    playback(&mut router, active, "waiting", 0, at(0));
    playback(&mut router, active, "playing", 0, at(0));
    assert_open(&only_frame(&mut router, Zundamon, at(0)), active, &[1], 0);
    for (id, character, strength) in [
        (older_a, Zundamon, 2), (older_b, Metan, 3), (selected, Metan, 4), (later, Tsumugi, 5),
    ] {
        assert!(router.register_audio(id, character, vec![strength], None));
    }
    playback(&mut router, selected, "waiting", 0, at(1));
    assert_closed(&only_frame(&mut router, Zundamon, at(1)));
    for id in [active, older_a, older_b] {
        for status in ["waiting", "playing", "ended"] {
            playback(&mut router, id, status, 0, at(2));
        }
    }
    assert!(router.take_frames(at(2)).is_empty());
    playback(&mut router, selected, "playing", 0, at(3));
    assert_open(&only_frame(&mut router, Metan, at(3)), selected, &[4], 0);
    playback(&mut router, selected, "ended", 0, at(4));
    assert_closed(&only_frame(&mut router, Metan, at(4)));
    playback(&mut router, later, "waiting", 0, at(5));
    playback(&mut router, later, "playing", 0, at(5));
    assert_open(&only_frame(&mut router, Tsumugi, at(5)), later, &[5], 0);
}

fn comment(id: &str, text: &str) -> ChatMessage {
    let mut msg = super::common::msg(id);
    msg.fragments = vec![Fragment::text(text.to_owned())];
    msg
}

fn dedicated(id: &str, text: &str) -> ChatMessage {
    let mut msg = comment(id, text);
    msg.kind = MessageKind::System;
    msg.platform = Platform::Youtube;
    msg.channel = "system".into();
    msg.native_id = false;
    msg
}

#[derive(Debug, PartialEq)]
struct EngineRequest {
    endpoint: &'static str,
    speaker: u32,
    text: Option<String>,
}

struct QueryResponse {
    status: StatusCode,
    gate: Option<oneshot::Receiver<()>>,
}

impl QueryResponse {
    fn immediate(status: StatusCode) -> Self {
        Self { status, gate: None }
    }

    fn gated(status: StatusCode) -> (Self, oneshot::Sender<()>) {
        let (release, wait) = oneshot::channel();
        (Self { status, gate: Some(wait) }, release)
    }
}

#[derive(Clone)]
struct EngineState {
    log: Arc<Mutex<Vec<EngineRequest>>>,
    responses: Arc<Mutex<VecDeque<QueryResponse>>>,
    synthesis_gates: Arc<Mutex<VecDeque<oneshot::Receiver<()>>>>,
    queries: mpsc::UnboundedSender<(u32, String)>,
    wav: Arc<Vec<u8>>,
}

#[derive(serde::Deserialize)]
struct EngineQuery {
    speaker: u32,
    text: String,
}

async fn audio_query(
    State(state): State<EngineState>,
    Query(query): Query<EngineQuery>,
) -> Response {
    state.log.lock().unwrap().push(EngineRequest {
        endpoint: "audio_query",
        speaker: query.speaker,
        text: Some(query.text.clone()),
    });
    let _ = state.queries.send((query.speaker, query.text));
    let response = state.responses.lock().unwrap().pop_front();
    if let Some(response) = response {
        if let Some(gate) = response.gate {
            gate.await.expect("偽エンジンの応答ゲート");
        }
        if !response.status.is_success() {
            return response.status.into_response();
        }
    }
    Json(json!({
        "accent_phrases": [], "speedScale": 1.0, "pitchScale": 0.0,
        "intonationScale": 1.0, "volumeScale": 1.0, "prePhonemeLength": 0.1,
        "postPhonemeLength": 0.1, "outputSamplingRate": 16000,
        "outputStereo": false, "kana": "",
    })).into_response()
}

async fn synthesis(
    State(state): State<EngineState>,
    Query(query): Query<BTreeMap<String, String>>,
    Json(_body): Json<Value>,
) -> Response {
    state.log.lock().unwrap().push(EngineRequest {
        endpoint: "synthesis",
        speaker: query["speaker"].parse().unwrap(),
        text: None,
    });
    let gate = state.synthesis_gates.lock().unwrap().pop_front();
    if let Some(gate) = gate {
        gate.await.expect("偽エンジンの合成ゲート");
    }
    ([("content-type", "audio/wav")], state.wav.as_ref().clone()).into_response()
}

struct FakeEngine {
    url: String,
    state: EngineState,
    queries: mpsc::UnboundedReceiver<(u32, String)>,
    server: JoinHandle<()>,
}

impl FakeEngine {
    async fn start() -> Self {
        Self::with_wav(pcm_wav(1_600)).await
    }

    async fn with_wav(wav: Vec<u8>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, queries) = mpsc::unbounded_channel();
        let state = EngineState {
            log: Arc::default(),
            responses: Arc::default(),
            synthesis_gates: Arc::default(),
            queries: sender,
            wav: Arc::new(wav),
        };
        let router = Router::new()
            .route("/audio_query", post(audio_query))
            .route("/synthesis", post(synthesis))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { url, state, queries, server }
    }

    fn respond(&self, responses: impl IntoIterator<Item = QueryResponse>) {
        let mut queue = self.state.responses.lock().unwrap();
        assert!(queue.is_empty());
        queue.extend(responses);
    }

    async fn next_query(&mut self) -> (u32, String) {
        receive(&mut self.queries).await
    }

    fn take_requests(&self) -> Vec<EngineRequest> {
        std::mem::take(&mut *self.state.log.lock().unwrap())
    }

    fn assert_wav_request(&self, speaker: u32, text: &str) {
        assert_eq!(self.take_requests(), vec![
            EngineRequest { endpoint: "audio_query", speaker, text: Some(text.into()) },
            EngineRequest { endpoint: "synthesis", speaker, text: None },
        ]);
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn receive<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await.expect("観測イベントが届く").expect("観測チャネルが開いている")
}

fn pcm_wav(samples: u32) -> Vec<u8> {
    let data_size = samples * 2;
    let mut wav = Vec::with_capacity(44 + data_size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    for index in 0..samples {
        let sample: i16 = if index % 2 == 0 { 12_000 } else { -12_000 };
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[test]
fn multi_mascot_config_error_reports_path_without_value_and_keeps_existing_paths() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let marker = "audit-input-value-7a274";
    for (bad, expected_path) in [
        (
            json!({"mascot": {"characters": {"metan": {"enabled": marker}}}}),
            "mascot.characters.metan.enabled",
        ),
        (json!({"mascot": {"characters": marker}}), "mascot.characters"),
        (json!({"live2d": {"modelIds": marker}}), "live2d.modelIds"),
        (json!({"mascot": {"character": marker}}), "mascot.character"),
        (json!({"tts": {"options": {"readKinds": {"system": marker}}}}),
            "tts.options.readKinds.system"),
    ] {
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        let details = AppConfig::load(dir.path()).unwrap_err().to_string();
        assert!(details.contains(expected_path), "{details}");
        assert!(!details.contains(marker), "{details}");
        assert!(!details.contains("invalid type"), "{details}");
        assert!(!details.contains("unknown variant"), "{details}");
    }

    let bad = json!({
        "mascot": {"characters": {"metan": {"enabled": {"input-key-7a274": marker}}}},
        "tts": {"options": {"voicevoxSpeaker": 71, "zundamonStyle": true}},
    });
    let bytes = serde_json::to_vec_pretty(&bad).unwrap();
    fs::write(&path, &bytes).unwrap();
    let details = AppConfig::load(dir.path()).unwrap_err().to_string();
    assert!(details.contains("mascot.characters.metan.enabled"), "{details}");
    assert!(!details.contains("input-key-7a274"), "{details}");
    assert!(!details.contains(marker), "{details}");
    assert_eq!(AppConfig::load_or_preserve(dir.path()), AppConfig::default());
    assert!(!path.exists());
    let entries: Vec<_> = fs::read_dir(dir.path()).unwrap()
        .map(|entry| entry.unwrap()).collect();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].file_name().to_string_lossy().starts_with("config.json.broken-"));
    assert_eq!(fs::read(entries[0].path()).unwrap(), bytes);
}

#[test]
fn multi_mascot_reactions_preserve_kind_and_moderation_rules() {
    for (kind, text, expected) in [
        (MessageKind::Normal, "草", Laugh),
        (MessageKind::Normal, "笑った w", Laugh),
        (MessageKind::Normal, "笑った ｗ", Laugh),
        (MessageKind::Normal, "本当?", Thinking),
        (MessageKind::Normal, "本当？", Thinking),
        (MessageKind::Normal, "こんにちは", Nod),
        (MessageKind::Normal, "new", Nod),
        (MessageKind::Normal, "https://example.invalid/w", Nod),
        (MessageKind::SuperChat, "草", Surprised),
        (MessageKind::Bits, "本当？", Surprised),
        (MessageKind::Gift, "本当？", Happy),
        (MessageKind::Membership, "草", Happy),
    ] {
        let mut msg = comment("classify", text);
        msg.kind = kind;
        assert_eq!(classify_reaction(&msg, &Verdict::Highlight), Some(expected), "{text}");
        assert_eq!(classify_reaction(&msg, &Verdict::Hide), None, "{text}");
        msg.route.uncounted = true;
        assert_eq!(classify_reaction(&msg, &Verdict::Highlight), None, "{text}");
    }
    let mut system = comment("system", "草");
    system.kind = MessageKind::System;
    assert_eq!(classify_reaction(&system, &Verdict::Highlight), None);
}

#[derive(Debug, PartialEq)]
enum TtsEvent {
    Register {
        id: Uuid,
        speaker: MascotId,
        amplitudes: Vec<u8>,
        reaction: Option<MascotReaction>,
        core_locked: bool,
        registered: bool,
    },
    Discard { id: Uuid, core_locked: bool },
    RouterCancel { core_locked: bool },
    SpeakerReaction { speaker: MascotId, reaction: MascotReaction, core_locked: bool },
    Arrived,
    Audio { payload: Value, core_locked: bool, router_unlocked: bool },
    LegacyAudio(String),
    WebSpeech(Value),
    SinkCancel { router_unlocked: bool },
}

struct TestRouter {
    router: Mutex<MascotFrameRouter>,
    events: mpsc::UnboundedSender<TtsEvent>,
    core_locked: Box<dyn Fn() -> bool + Send + Sync>,
}

impl TestRouter {
    fn record(&self, event: TtsEvent) {
        self.events.send(event).expect("テストの観測チャネル");
    }

    fn take_frames(&self, now: Instant) -> Vec<(MascotId, MascotFrame)> {
        self.router.lock().unwrap().take_frames(now)
    }

    fn playback(&self, id: Uuid, status: &str, position: u32, now: Instant) {
        playback(&mut self.router.lock().unwrap(), id, status, position, now);
    }
}

impl TtsMascotRouter for TestRouter {
    fn react_to_visible_comment(&self, msg: &ChatMessage, verdict: &Verdict) {
        self.record(TtsEvent::Arrived);
        if let Some(reaction) = classify_reaction(msg, verdict) {
            self.router.lock().unwrap().push_reaction(AllVisible, None, reaction);
        }
    }

    fn push_speaker_reaction(&self, speaker: MascotId, reaction: MascotReaction) {
        let core_locked = (self.core_locked)();
        self.router.lock().unwrap().push_reaction(SpeakerOnly, Some(speaker), reaction);
        self.record(TtsEvent::SpeakerReaction { speaker, reaction, core_locked });
    }

    fn register_audio(
        &self,
        id: Uuid,
        speaker: MascotId,
        amplitudes: Vec<u8>,
        reaction: Option<MascotReaction>,
    ) -> bool {
        let core_locked = (self.core_locked)();
        let registered = self.router.lock().unwrap()
            .register_audio(id, speaker, amplitudes.clone(), reaction);
        self.record(TtsEvent::Register { id, speaker, amplitudes, reaction, core_locked, registered });
        registered
    }

    fn discard_audio(&self, id: Uuid) {
        let core_locked = (self.core_locked)();
        self.router.lock().unwrap().discard_audio(id);
        self.record(TtsEvent::Discard { id, core_locked });
    }

    fn cancel(&self) {
        let core_locked = (self.core_locked)();
        self.router.lock().unwrap().cancel();
        self.record(TtsEvent::RouterCancel { core_locked });
    }
}

struct RecordingSink {
    bridge: Arc<TestRouter>,
    fail_audio: AtomicBool,
    fail_web: AtomicBool,
    notices: Mutex<Vec<(&'static str, String)>>,
    queue_states: Mutex<Vec<Value>>,
}

impl TtsSink for RecordingSink {
    fn audio(&self, wav_base64: String) {
        self.bridge.record(TtsEvent::LegacyAudio(wav_base64));
    }

    fn audio_with_envelope(&self, payload: AudioPayload) -> Result<(), String> {
        self.bridge.record(TtsEvent::Audio {
            payload: serde_json::to_value(payload).unwrap(),
            core_locked: (self.bridge.core_locked)(),
            router_unlocked: self.bridge.router.try_lock().is_ok(),
        });
        if self.fail_audio.load(Ordering::SeqCst) {
            return Err("test WAV delivery failure".into());
        }
        Ok(())
    }

    fn web_speech(&self, payload: WebSpeechPayload) -> Result<(), String> {
        self.bridge.record(TtsEvent::WebSpeech(serde_json::to_value(payload).unwrap()));
        if self.fail_web.load(Ordering::SeqCst) {
            return Err("test Web Speech delivery failure".into());
        }
        Ok(())
    }

    fn cancel(&self) {
        self.bridge.record(TtsEvent::SinkCancel {
            router_unlocked: self.bridge.router.try_lock().is_ok(),
        });
    }

    fn notice(&self, level: &'static str, message: String) {
        self.notices.lock().unwrap().push((level, message));
    }

    fn queue_state(&self, payload: TtsQueueStatePayload) {
        self.queue_states.lock().unwrap().push(serde_json::to_value(payload).unwrap());
    }
}

struct WorkerHarness {
    shared: Arc<TtsShared>,
    sink: Arc<RecordingSink>,
    bridge: Arc<TestRouter>,
    events: mpsc::UnboundedReceiver<TtsEvent>,
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl WorkerHarness {
    fn new() -> Self {
        let (send, events) = mpsc::unbounded_channel();
        let (router, _) = shown_router([true; 3]);
        let shared_ref = Arc::new(Mutex::new(std::sync::Weak::<TtsShared>::new()));
        let bridge = Arc::new(TestRouter {
            router: Mutex::new(router),
            events: send,
            core_locked: Box::new({
                let shared_ref = shared_ref.clone();
                move || {
                    let shared = shared_ref.lock().unwrap().upgrade().unwrap();
                    let locked = shared.core.try_lock().is_err();
                    locked
                }
            }),
        });
        let shared = Arc::new(TtsShared::with_mascot_router(bridge.clone()));
        *shared_ref.lock().unwrap() = Arc::downgrade(&shared);
        let sink = Arc::new(RecordingSink {
            bridge: bridge.clone(),
            fail_audio: AtomicBool::new(false),
            fail_web: AtomicBool::new(false),
            notices: Mutex::default(),
            queue_states: Mutex::default(),
        });
        Self { shared, sink, bridge, events, cancel: CancellationToken::new(), task: None }
    }

    fn start(
        &mut self,
        initial: &AppConfig,
        config_fn: impl Fn() -> TtsWorkerConfig + Send + Sync + 'static,
        uniform_index: impl FnMut(usize) -> usize + Send + 'static,
    ) {
        assert!(self.task.is_none());
        self.task = Some(tokio::spawn(run_tts_worker(
            self.shared.clone(), self.sink.clone(), TtsDispatcher::new(initial.tts.clone()),
            config_fn, uniform_index, self.cancel.clone(),
        )));
    }

    fn start_fixed(&mut self, initial: &AppConfig, draw: impl FnMut(usize) -> usize + Send + 'static) {
        let fixed = worker_config(initial);
        self.start(initial, move || fixed.clone(), draw);
    }

    fn enqueue(&self, msg: ChatMessage, reaction: Option<MascotReaction>) {
        assert!(matches!(
            self.shared.enqueue_silent_with_reaction(msg, 16, reaction),
            PushResult::Queued { dropped_oldest: 0 }
        ));
    }

    async fn audio(&mut self, speaker: MascotId, reaction: Option<MascotReaction>) -> (Uuid, Vec<u8>, Value) {
        let registration = receive(&mut self.events).await;
        let TtsEvent::Register {
            id, speaker: assigned, amplitudes, reaction: stored, core_locked: true, registered: true,
        } = registration else {
            panic!("送出前に core ロック内で登録されるはず: {registration:?}");
        };
        assert_eq!(assigned, speaker);
        assert_eq!(stored, reaction);
        let (sent_id, payload) = assert_audio_delivery(receive(&mut self.events).await);
        assert_eq!(sent_id, id);
        (id, amplitudes, payload)
    }

    async fn canceled(&mut self) {
        assert_eq!(receive(&mut self.events).await, TtsEvent::RouterCancel { core_locked: true });
        assert_eq!(receive(&mut self.events).await, TtsEvent::SinkCancel { router_unlocked: true });
    }

    async fn finish(mut self) {
        self.cancel.cancel();
        let task = self.task.take().expect("稼働中のワーカー");
        tokio::time::timeout(Duration::from_secs(5), task).await
            .expect("停止通知に応答する").expect("ワーカーが正常終了する");
        assert!(self.events.try_recv().is_err(), "未確認の TTS イベントが残った");
    }
}

impl Drop for WorkerHarness {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn worker_config(cfg: &AppConfig) -> TtsWorkerConfig {
    TtsWorkerConfig { tts: cfg.tts.clone(), mascot: cfg.mascot.clone() }
}

fn assert_audio_delivery(delivery: TtsEvent) -> (Uuid, Value) {
    let TtsEvent::Audio { payload, core_locked: true, router_unlocked: true } = delivery else {
        panic!("router ロックを解放して core ロック内で送出するはず: {delivery:?}");
    };
    let id = Uuid::parse_str(payload["utteranceId"].as_str().unwrap()).unwrap();
    assert!(!payload["wavBase64"].as_str().unwrap().is_empty());
    assert_eq!(payload.as_object().unwrap().len(), 2);
    (id, payload)
}

fn start_playback(bridge: &TestRouter, id: Uuid, now: Instant) {
    bridge.playback(id, "waiting", 0, now);
    bridge.playback(id, "playing", 0, now);
}

#[tokio::test]
async fn multi_mascot_worker_registers_audio_inside_epoch_gate_before_emit() {
    let mut engine = FakeEngine::start().await;
    let cfg = voicevox_config(&engine, [true; 3]);
    let mut worker = WorkerHarness::new();
    let msg = comment("valid-epoch", "本当？");
    let reaction = worker.shared.comment_reaction_at_arrival(SpeakerOnly, &msg, &Verdict::Highlight);
    assert_eq!(reaction, Some(Thinking));
    worker.enqueue(msg, reaction);
    worker.start_fixed(&cfg, |_| 1);
    assert_eq!(engine.next_query().await, (2, "本当？".into()));
    let (id, amplitudes, _) = worker.audio(Metan, Some(Thinking)).await;
    assert_eq!(amplitudes.len(), 5);
    assert!(amplitudes.iter().all(|&point| point > 0));
    let now = Instant::now();
    start_playback(&worker.bridge, id, now);
    let mut router = worker.bridge.router.lock().unwrap();
    let frame = only_frame(&mut router, Metan, now);
    assert_open(&frame, id, &amplitudes, 0);
    assert_eq!(frame.reactions, vec![Thinking]);
    drop(router);
    worker.finish().await;

    let (gate, release) = QueryResponse::gated(StatusCode::OK);
    engine.respond([gate]);
    let mut worker = WorkerHarness::new();
    worker.enqueue(comment("stale-epoch", "抑止する"), Some(Laugh));
    worker.start_fixed(&cfg, |_| 1);
    assert_eq!(engine.next_query().await, (2, "抑止する".into()));
    worker.shared.clear(worker.sink.as_ref());
    worker.canceled().await;
    let _ = release.send(());

    worker.enqueue(comment("current-epoch", "送出する"), Some(Nod));
    assert_eq!(engine.next_query().await, (2, "送出する".into()));
    let (id, _, _) = worker.audio(Metan, Some(Nod)).await;
    let now = Instant::now();
    start_playback(&worker.bridge, id, now);
    assert_eq!(worker.bridge.take_frames(now)[0].1.reactions, vec![Nod]);
    worker.finish().await;
}

#[tokio::test]
async fn multi_mascot_worker_releases_router_on_skip_pause_clear_and_send_failure() {
    let mut engine = FakeEngine::with_wav(pcm_wav(30 * 16_000)).await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.mascot.repeat_mode = AvoidConsecutive;
    let (gate, release) = QueryResponse::gated(StatusCode::OK);
    engine.respond([gate]);
    let mut worker = WorkerHarness::new();
    worker.enqueue(comment("skip-synthesis", "合成中"), Some(Laugh));
    worker.start_fixed(&cfg, |_| 0);
    assert_eq!(engine.next_query().await, (3, "合成中".into()));
    worker.shared.skip_current(worker.sink.as_ref());
    worker.canceled().await;
    assert!(worker.bridge.take_frames(Instant::now()).is_empty());
    let _ = release.send(());

    worker.enqueue(comment("playing", "再生中"), Some(Thinking));
    assert_eq!(engine.next_query().await, (2, "再生中".into()), "合成中の当選も履歴に残る");
    let (playing, _, _) = worker.audio(Metan, Some(Thinking)).await;
    let now = Instant::now();
    start_playback(&worker.bridge, playing, now);
    assert_eq!(worker.bridge.take_frames(now)[0].1.reactions, vec![Thinking]);

    let (gate, release) = QueryResponse::gated(StatusCode::OK);
    engine.respond([gate]);
    worker.enqueue(comment("prefetch", "先読み"), Some(Happy));
    assert_eq!(engine.next_query().await, (3, "先読み".into()));
    worker.shared.skip_current(worker.sink.as_ref());
    worker.canceled().await;
    assert_playback_canceled(&worker.bridge, playing, Metan, now);
    release.send(()).expect("再生中のスキップでは先読みの応答を待つ");
    let (prefetched, _, _) = worker.audio(Zundamon, Some(Happy)).await;
    assert_ne!(prefetched, playing);
    start_playback(&worker.bridge, prefetched, now);
    let frames = worker.bridge.take_frames(now);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].0, Zundamon);
    assert_eq!(frames[0].1.reactions, vec![Happy]);
    assert!(engine.queries.try_recv().is_err(), "先読みを再抽選・再合成しない");
    worker.finish().await;

    cfg.mascot = with_enabled([false, true, false]).mascot;
    for pause in [true, false] {
        let mut worker = WorkerHarness::new();
        worker.enqueue(comment("playing", "再生中"), Some(Nod));
        worker.start_fixed(&cfg, no_draw);
        assert_eq!(engine.next_query().await, (2, "再生中".into()));
        let (playing, _, _) = worker.audio(Metan, Some(Nod)).await;
        let now = Instant::now();
        start_playback(&worker.bridge, playing, now);
        assert_eq!(worker.bridge.take_frames(now).len(), 1);

        let (gate, release) = QueryResponse::gated(StatusCode::OK);
        engine.respond([gate]);
        worker.enqueue(comment("prefetch", "取消の先読み"), Some(Happy));
        assert_eq!(engine.next_query().await, (2, "取消の先読み".into()));
        worker.enqueue(comment("pending", "取消の待機"), Some(Laugh));
        if pause {
            worker.shared.set_paused(worker.sink.as_ref(), true);
        } else {
            worker.shared.clear(worker.sink.as_ref());
        }
        worker.canceled().await;
        assert_playback_canceled(&worker.bridge, playing, Metan, now);
        let _ = release.send(());
        if pause {
            worker.shared.set_paused(worker.sink.as_ref(), false);
            assert!(worker.events.try_recv().is_err(), "解除は取消を送らない");
        }
        worker.enqueue(comment("after-cancel", "取消後"), Some(Thinking));
        assert_eq!(engine.next_query().await, (2, "取消後".into()));
        let (fresh, _, _) = worker.audio(Metan, Some(Thinking)).await;
        assert_ne!(fresh, playing);
        start_playback(&worker.bridge, fresh, now);
        assert_eq!(worker.bridge.take_frames(now)[0].1.reactions, vec![Thinking]);
        worker.finish().await;
    }

    let mut worker = WorkerHarness::new();
    let other = Uuid::new_v4();
    assert!(worker.bridge.router.lock().unwrap().register_audio(other, Tsumugi, vec![90], Some(Happy)));
    worker.sink.fail_audio.store(true, Ordering::SeqCst);
    worker.enqueue(comment("failed-audio", "送出失敗"), Some(Laugh));
    worker.start_fixed(&cfg, no_draw);
    assert_eq!(engine.next_query().await, (2, "送出失敗".into()));
    let (failed, _, _) = worker.audio(Metan, Some(Laugh)).await;
    assert_eq!(receive(&mut worker.events).await, TtsEvent::Discard { id: failed, core_locked: true });
    let now = Instant::now();
    start_playback(&worker.bridge, failed, now);
    assert!(worker.bridge.take_frames(now).is_empty());
    start_playback(&worker.bridge, other, now);
    let frames = worker.bridge.take_frames(now);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].0, Tsumugi);
    assert_open(&frames[0].1, other, &[90], 0);
    assert_eq!(frames[0].1.reactions, vec![Happy]);
    worker.finish().await;

    let mut cfg = speech_config([false, true, false], TtsBackendKind::WebSpeech);
    let mut worker = WorkerHarness::new();
    worker.sink.fail_web.store(true, Ordering::SeqCst);
    worker.enqueue(comment("failed-web", "失敗する"), Some(Laugh));
    worker.start_fixed(&cfg, no_draw);
    let TtsEvent::WebSpeech(payload) = receive(&mut worker.events).await else {
        panic!("Web Speech 送出を試みるはず");
    };
    assert_eq!(payload["text"], "失敗する");
    assert!(worker.bridge.take_frames(Instant::now()).is_empty());
    worker.sink.fail_web.store(false, Ordering::SeqCst);
    worker.enqueue(comment("ok-web", "成功する"), Some(Thinking));
    let TtsEvent::WebSpeech(payload) = receive(&mut worker.events).await else {
        panic!("失敗した発話には担当反応を配送しない");
    };
    assert_eq!(payload["text"], "成功する");
    assert_eq!(receive(&mut worker.events).await, TtsEvent::SpeakerReaction {
        speaker: Metan, reaction: Thinking, core_locked: true,
    });
    assert_reactions(&worker.bridge, &[(Metan, Thinking)]);
    worker.finish().await;

    cfg.tts.backend = TtsBackendKind::Bouyomi;
    let bouyomi = FakeBouyomi::start(&mut cfg).await;
    let mut worker = WorkerHarness::new();
    worker.enqueue(comment("ok-bouyomi", "送信する"), Some(Happy));
    worker.start_fixed(&cfg, no_draw);
    assert_eq!(bouyomi.packet().await, (13, "送信する".into()));
    assert_eq!(receive(&mut worker.events).await, TtsEvent::SpeakerReaction {
        speaker: Metan, reaction: Happy, core_locked: true,
    });
    assert_reactions(&worker.bridge, &[(Metan, Happy)]);
    worker.finish().await;
}

fn assert_playback_canceled(bridge: &TestRouter, id: Uuid, speaker: MascotId, now: Instant) {
    let frames = bridge.take_frames(now);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].0, speaker);
    assert_closed(&frames[0].1);
    for status in ["canceled", "waiting", "playing", "ended"] {
        bridge.playback(id, status, 0, now);
        assert!(bridge.take_frames(now).is_empty(), "遅着通知 {status}");
    }
}

fn assert_reactions(bridge: &TestRouter, expected: &[(MascotId, MascotReaction)]) {
    let frames = bridge.take_frames(Instant::now());
    assert_eq!(frames.len(), expected.len());
    for ((id, frame), (speaker, reaction)) in frames.iter().zip(expected) {
        assert_eq!(id, speaker);
        assert_eq!(frame.reactions, vec![*reaction]);
        assert_eq!(frame.lip_sync, None);
    }
    assert!(bridge.take_frames(Instant::now()).is_empty());
}

#[tokio::test]
async fn multi_mascot_worker_reads_tts_and_mascot_config_from_one_snapshot() {
    let mut first_engine = FakeEngine::start().await;
    let mut second_engine = FakeEngine::start().await;
    let mut first = voicevox_config(&first_engine, [true, false, false]);
    first.tts.options.voicevox_speaker = 61;
    first.tts.options.voicevox_engine = VoicevoxEngineKind::AivisSpeech;
    let mut second = voicevox_config(&second_engine, [false, true, false]);
    second.tts.options.voicevox_speaker = 72;
    second.tts.options.voicevox_engine = VoicevoxEngineKind::AivisSpeech;
    let saved = Arc::new(Mutex::new(worker_config(&first)));
    let reads = Arc::new(Mutex::new(Vec::new()));
    let (first_gate, release_first) = QueryResponse::gated(StatusCode::OK);
    let (second_gate, release_second) = QueryResponse::gated(StatusCode::OK);
    first_engine.respond([first_gate]);
    second_engine.respond([second_gate]);

    let mut worker = WorkerHarness::new();
    worker.enqueue(comment("first", "古い設定"), Some(Nod));
    worker.enqueue(comment("second", "新しい設定"), Some(Thinking));
    worker.start(&first, {
        let saved = saved.clone();
        let reads = reads.clone();
        move || {
            let snapshot = saved.lock().unwrap().clone();
            reads.lock().unwrap().push(snapshot.clone());
            snapshot
        }
    }, no_draw);
    assert_eq!(first_engine.next_query().await, (61, "古い設定".into()));
    assert_eq!(*reads.lock().unwrap(), vec![worker_config(&first)]);
    *saved.lock().unwrap() = worker_config(&second);
    release_first.send(()).unwrap();
    worker.audio(Zundamon, Some(Nod)).await;
    first_engine.assert_wav_request(61, "古い設定");

    assert_eq!(second_engine.next_query().await, (72, "新しい設定".into()));
    assert_eq!(*reads.lock().unwrap(), vec![worker_config(&first), worker_config(&second)]);
    release_second.send(()).unwrap();
    worker.audio(Metan, Some(Thinking)).await;
    second_engine.assert_wav_request(72, "新しい設定");
    worker.finish().await;
}

#[tokio::test]
async fn multi_mascot_worker_drops_speaker_reaction_for_full_expired_and_purged_jobs() {
    let mut engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.tts.options.queue.max_wait_sec = 60;
    let disabled = "twitch:blocked";
    cfg.channels.push(super::channel_overrides_common::chan_with(
        "twitch", "blocked", json!({"ttsEnabled": false}),
    ));

    let mut worker = WorkerHarness::new();
    worker.enqueue(comment("expired", "期限切れ"), Some(Happy));
    let now = Instant::now();
    let (popped, dropped) = worker.shared.core.lock().unwrap().pop_fresh(now, None);
    assert_eq!(dropped, 0);
    let mut expired = popped.unwrap().job;
    expired.enqueued_at = now - Duration::from_secs(120);
    assert!(matches!(
        worker.shared.enqueue_silent_with_reaction(comment("full", "満杯"), 3, Some(Laugh)),
        PushResult::Queued { dropped_oldest: 0 }
    ));
    assert!(matches!(
        worker.shared.core.lock().unwrap().push(expired, 3),
        PushResult::Queued { dropped_oldest: 0 }
    ));
    let mut purged = comment("purged", "枠 OFF");
    purged.route.origin_key = Some(disabled.into());
    assert!(matches!(
        worker.shared.enqueue_silent_with_reaction(purged, 3, Some(Surprised)),
        PushResult::Queued { dropped_oldest: 0 }
    ));
    assert!(matches!(
        worker.shared.enqueue_silent_with_reaction(comment("kept", "保持"), 3, Some(Thinking)),
        PushResult::Queued { dropped_oldest: 1 }
    ));
    assert_eq!(worker.shared.remove_disabled_channels(&cfg), 1);
    let state = serde_json::to_value(worker.shared.core.lock().unwrap().snapshot()).unwrap();
    assert_eq!(state["depth"], 2);

    let draws = Arc::new(Mutex::new(Vec::new()));
    worker.start_fixed(&cfg, {
        let draws = draws.clone();
        move |n| {
            draws.lock().unwrap().push(n);
            1
        }
    });
    assert_eq!(engine.next_query().await, (2, "保持".into()));
    let (id, _, _) = worker.audio(Metan, Some(Thinking)).await;
    let now = Instant::now();
    assert!(worker.bridge.take_frames(now).is_empty());
    start_playback(&worker.bridge, id, now);
    let frames = worker.bridge.take_frames(now);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].0, Metan);
    assert_eq!(frames[0].1.reactions, vec![Thinking]);
    worker.bridge.playback(id, "playing", 0, now);
    assert!(worker.bridge.take_frames(now).iter().all(|(_, frame)| frame.reactions.is_empty()));
    worker.finish().await;
    assert_eq!(*draws.lock().unwrap(), vec![3]);
    engine.assert_wav_request(2, "保持");
}

fn assert_no_reaction_metadata(value: &Value) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields {
                let normalized = name.replace('_', "").to_ascii_lowercase();
                assert!(!normalized.contains("reaction"), "分類用フィールド {name}: {value}");
                assert_no_reaction_metadata(field);
            }
        }
        Value::Array(items) => items.iter().for_each(assert_no_reaction_metadata),
        _ => {}
    }
}

#[tokio::test]
async fn multi_mascot_comment_reaction_mode_is_decided_once_at_arrival() {
    let mut engine = FakeEngine::start().await;
    for (before, after) in [(AllVisible, SpeakerOnly), (SpeakerOnly, AllVisible)] {
        let mut cfg = voicevox_config(&engine, [false, true, false]);
        cfg.mascot.reaction_mode = before;
        let mut worker = WorkerHarness::new();
        for (id, text, classified, mode) in [
            ("before", "本当？", Thinking, before),
            ("after", "草", Laugh, after),
        ] {
            cfg.mascot.reaction_mode = mode;
            let msg = comment(id, text);
            let reaction = worker.shared.comment_reaction_at_arrival(
                cfg.mascot.reaction_mode, &msg, &Verdict::Highlight,
            );
            assert_eq!(reaction, (mode == SpeakerOnly).then_some(classified));
            assert_no_reaction_metadata(&serde_json::to_value(&msg).unwrap());
            if mode == AllVisible {
                assert_eq!(receive(&mut worker.events).await, TtsEvent::Arrived);
                assert_reactions(&worker.bridge, &IDS.map(|id| (id, classified)));
            } else {
                assert!(worker.events.try_recv().is_err());
                assert_reactions(&worker.bridge, &[]);
            }
            worker.enqueue(msg, reaction);
        }

        // 読み上げ対象外でも到着時に allVisible の配送は完了する。
        let mut excluded = comment("excluded", "対象外？");
        excluded.listener = Some(listener(true, None));
        assert!(!should_speak(&excluded, &cfg.tts.options));
        let reaction = worker.shared.comment_reaction_at_arrival(after, &excluded, &Verdict::Highlight);
        if after == AllVisible {
            assert_eq!(reaction, None);
            assert_eq!(receive(&mut worker.events).await, TtsEvent::Arrived);
            assert_reactions(&worker.bridge, &IDS.map(|id| (id, Thinking)));
        } else {
            assert_eq!(reaction, Some(Thinking));
            assert_reactions(&worker.bridge, &[]);
        }

        let queued = serde_json::to_value(worker.shared.core.lock().unwrap().snapshot()).unwrap();
        assert_eq!(queued["depth"], 2);
        assert_no_reaction_metadata(&queued);
        worker.start_fixed(&cfg, no_draw);
        for (arrival, text, classified) in [(before, "本当？", Thinking), (after, "草", Laugh)] {
            assert_eq!(engine.next_query().await, (2, text.into()));
            let expected = (arrival == SpeakerOnly).then_some(classified);
            let (id, amplitudes, payload) = worker.audio(Metan, expected).await;
            assert_no_reaction_metadata(&payload);
            let now = Instant::now();
            assert!(worker.bridge.take_frames(now).is_empty());
            start_playback(&worker.bridge, id, now);
            let first = worker.bridge.take_frames(now);
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].0, Metan);
            assert_open(&first[0].1, id, &amplitudes, 0);
            assert_eq!(first[0].1.reactions, expected.into_iter().collect::<Vec<_>>());
            worker.bridge.playback(id, "waiting", 0, now);
            let waiting = worker.bridge.take_frames(now);
            assert_eq!(waiting.len(), 1);
            assert_eq!(waiting[0].0, Metan);
            assert_closed(&waiting[0].1);
            worker.bridge.playback(id, "playing", 20, now);
            let resumed = worker.bridge.take_frames(now);
            assert_eq!(resumed.len(), 1);
            assert_eq!(resumed[0].0, Metan);
            assert_open(&resumed[0].1, id, &amplitudes, 20);
            assert!(resumed[0].1.reactions.is_empty());
            worker.bridge.playback(id, "ended", 0, now);
            let ended = worker.bridge.take_frames(now);
            assert_eq!(ended.len(), 1);
            assert_eq!(ended[0].0, Metan);
            assert_closed(&ended[0].1);
        }
        let states = worker.sink.queue_states.lock().unwrap();
        assert!(!states.is_empty(), "実際のキュー通知を確認する");
        states.iter().for_each(assert_no_reaction_metadata);
        drop(states);
        worker.finish().await;
    }
}

#[tokio::test]
async fn multi_mascot_dispatch_handles_platform_system_messages() {
    let mut engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.tts.options.templates.system = Some("配信:{text}".into());
    let mut system = dedicated("platform-system", "配信通知");
    system.platform = Platform::Twitch;
    system.channel = "live-channel".into();
    system.native_id = true;
    let mut messages = vec![system.clone()];
    for id in ["tts-text-1234", "tts-text-achievement-a", "tts-connection-test"] {
        let mut spoof = system.clone();
        spoof.id = id.into();
        messages.push(spoof);
    }
    let mut wrong_platform = dedicated("tts-text-1111", "配信通知");
    wrong_platform.platform = Platform::Twitch;
    let mut wrong_channel = dedicated("tts-text-2222", "配信通知");
    wrong_channel.channel = "live-channel".into();
    let mut native = dedicated("tts-connection-test", "配信通知");
    native.native_id = true;
    messages.extend([wrong_platform, wrong_channel, native]);

    cfg.tts.options.read_kinds.system = false;
    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    for msg in &messages {
        assert!(!should_speak(msg, &cfg.tts.options));
        assert_nothing(dispatch(&mut dispatcher, msg, &cfg, no_draw).await);
    }
    assert!(engine.take_requests().is_empty());

    cfg.tts.options.read_kinds.system = true;
    dispatcher.update_config(cfg.tts.clone());
    for msg in &messages {
        assert!(should_speak(msg, &cfg.tts.options));
        let speech = dispatch(&mut dispatcher, msg, &cfg, |n| {
            assert_eq!(n, 3);
            1
        }).await;
        assert_eq!(speech.character, Some(Metan), "{}", msg.id);
        assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
        engine.assert_wav_request(2, "配信:配信通知");
        // 同じエンジンを下のワーカーテストでも使うので、問い合わせ通知を消費する。
        assert_eq!(engine.next_query().await, (2, "配信:配信通知".into()));
    }

    for mode in [AllVisible, SpeakerOnly] {
        cfg.mascot.reaction_mode = mode;
        let mut worker = WorkerHarness::new();
        let reaction = worker.shared.comment_reaction_at_arrival(mode, &system, &Verdict::Highlight);
        assert_eq!(reaction, None);
        if mode == AllVisible {
            assert_eq!(receive(&mut worker.events).await, TtsEvent::Arrived);
        }
        assert_reactions(&worker.bridge, &[]);
        worker.enqueue(system.clone(), reaction);
        worker.start_fixed(&cfg, |_| 1);
        assert_eq!(engine.next_query().await, (2, "配信:配信通知".into()));
        let (id, amplitudes, _) = worker.audio(Metan, None).await;
        let now = Instant::now();
        start_playback(&worker.bridge, id, now);
        let frames = worker.bridge.take_frames(now);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, Metan);
        assert_open(&frames[0].1, id, &amplitudes, 0);
        assert!(frames[0].1.reactions.is_empty());
        engine.assert_wav_request(2, "配信:配信通知");
        worker.finish().await;
    }

    let connection_text = format_tts_test(&cfg.tts.options);
    for (id, text) in [
        ("tts-text-1234", "手動通知"),
        ("tts-text-achievement-a", "実績通知"),
        ("tts-connection-test", connection_text.as_str()),
    ] {
        let speech = dispatch(&mut dispatcher, &dedicated(id, text), &cfg, no_draw).await;
        assert_eq!(speech.character, None);
        assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
        engine.assert_wav_request(41, text);
    }
}

#[test]
fn multi_mascot_commit_keeps_disk_watch_and_revision_in_sync() {
    let dir = tempdir().unwrap();
    let path = AppConfig::path_in(dir.path());
    let mut current = AppConfig::default();
    current.save(dir.path()).unwrap();
    let (tx, mut rx) = watch::channel(current.clone());
    let revision = AtomicU64::new(7);
    let mut expected = config(different_rows());
    expected.normalize_all();
    let mut draft = expected.clone();
    draft.live2d.model_ids.metan = Some(format!(" {} ", MODEL_B.to_uppercase()));

    let saved = commit_config(dir.path(), &revision, &tx, &mut current, draft, Some(7))
        .expect("正しい revision で保存する");
    assert_eq!(saved, 8);
    assert_eq!(revision.load(Ordering::SeqCst), saved);
    assert_eq!(current, expected);
    assert!(rx.has_changed().unwrap());
    assert_eq!(*rx.borrow_and_update(), expected);
    assert_eq!(AppConfig::load(dir.path()).unwrap(), expected);
    let bytes = fs::read(&path).unwrap();
    let disk: Value = serde_json::from_slice(&bytes).unwrap();
    let watched = json_config(&rx.borrow());
    assert_canonical(&disk);
    assert_canonical(&watched);
    assert_eq!(disk, watched);

    let mut rejected = expected.clone();
    rejected.mascot.characters.metan.enabled = false;
    rejected.live2d.model_ids.tsumugi = None;
    assert!(matches!(
        commit_config(dir.path(), &revision, &tx, &mut current, rejected.clone(), Some(7)),
        Err(ConfigCommitError::Stale)
    ));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(current, expected);
    assert_eq!(revision.load(Ordering::SeqCst), 8);
    assert!(!rx.has_changed().unwrap());

    let blocked = dir.path().join("not-a-directory");
    fs::write(&blocked, b"block config save").unwrap();
    assert!(matches!(
        commit_config(&blocked, &revision, &tx, &mut current, rejected, Some(8)),
        Err(ConfigCommitError::Save(_))
    ));
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(current, expected);
    assert_eq!(*rx.borrow(), expected);
    assert_eq!(revision.load(Ordering::SeqCst), 8);
    assert!(!rx.has_changed().unwrap());
}

#[test]
fn multi_mascot_model_delete_clears_all_referencing_rows_in_one_commit() {
    let dir = tempdir().unwrap();
    let mut current = config(different_rows());
    current.live2d.model_ids.tsumugi = Some(MODEL_A.into());
    current.normalize_all();
    current.save(dir.path()).unwrap();
    let original = current.clone();
    let revision = AtomicU64::new(9);
    let (tx, mut rx) = watch::channel(current.clone());
    let id = Uuid::parse_str(MODEL_A).unwrap();
    assert!(current.mascot.characters.zundamon.enabled);
    assert!(!current.mascot.characters.tsumugi.enabled);

    let mut draft = current.clone();
    assert!(clear_model_references(&mut draft.live2d, id));
    assert_eq!(draft.live2d.model_ids.zundamon, None);
    assert_eq!(draft.live2d.model_ids.metan.as_deref(), Some(MODEL_B));
    assert_eq!(draft.live2d.model_ids.tsumugi, None);
    assert_eq!(draft.mascot, original.mascot);
    assert!(!clear_model_references(&mut draft.live2d, id));
    assert_eq!(AppConfig::load(dir.path()).unwrap(), original);

    let blocked = dir.path().join("not-a-directory");
    fs::write(&blocked, b"block selection save").unwrap();
    assert!(matches!(
        commit_config(&blocked, &revision, &tx, &mut current, draft.clone(), Some(9)),
        Err(ConfigCommitError::Save(_))
    ));
    assert_eq!(current, original);
    assert_eq!(*rx.borrow(), original);
    assert!(!rx.has_changed().unwrap());
    assert_eq!(AppConfig::load(dir.path()).unwrap(), original);
    assert_eq!(revision.load(Ordering::SeqCst), 9);

    let saved = commit_config(dir.path(), &revision, &tx, &mut current, draft.clone(), Some(9))
        .expect("参照解除を一括保存する");
    assert_eq!(saved, 10);
    assert_eq!(revision.load(Ordering::SeqCst), 10);
    assert_eq!(current, draft);
    assert_eq!(AppConfig::load(dir.path()).unwrap(), draft);
    assert!(rx.has_changed().unwrap());
    assert_eq!(*rx.borrow_and_update(), draft);
    assert!(!clear_model_references(&mut draft.live2d, id));
    assert_eq!(draft, current);
    assert_eq!(revision.load(Ordering::SeqCst), 10);
    assert!(!rx.has_changed().unwrap());
}

fn speech_config(enabled: [bool; 3], backend: TtsBackendKind) -> AppConfig {
    let mut cfg = with_enabled(enabled);
    cfg.mascot.repeat_mode = Random;
    cfg.tts.backend = backend;
    let opt = &mut cfg.tts.options;
    opt.voicevox_speaker = 41;
    opt.web_speech_voice = "Global".into();
    opt.bouyomi_voice = 13;
    opt.read_name = false;
    opt.read_kinds.normal = true;
    opt.zundamon_style = false;
    opt.templates.all = "{text}".into();
    cfg
}

fn voicevox_config(engine: &FakeEngine, enabled: [bool; 3]) -> AppConfig {
    let mut cfg = speech_config(enabled, TtsBackendKind::Voicevox);
    cfg.tts.options.voicevox_url = engine.url.clone();
    cfg
}

fn listener(muted: bool, voice: Option<TtsVoiceOverride>) -> ListenerInfo {
    ListenerInfo {
        comment_count: 1,
        gift_count: 0,
        first_seen_ms: 0,
        prev_seen_ms: None,
        is_first_ever: true,
        label: None,
        tts_muted: muted,
        tts_voice: voice,
    }
}

fn voiced_comment(has_listener: bool, has_channel: bool) -> ChatMessage {
    let mut msg = comment("voices", "確認です");
    if has_listener {
        msg.listener = Some(listener(false, Some(TtsVoiceOverride {
            voicevox_speaker: Some(0),
            bouyomi_voice: Some(11),
            web_speech_voice: Some("Listener".into()),
            ..Default::default()
        })));
    }
    if has_channel {
        msg.route.channel_tts_voice = Some(ChannelTtsVoice {
            assistant_seika_cid: None,
            voicevox_speaker: Some(23),
            bouyomi_voice: Some(12),
            web_speech_voice: Some("Channel".into()),
        });
    }
    msg
}

async fn dispatch(
    dispatcher: &mut TtsDispatcher,
    msg: &ChatMessage,
    cfg: &AppConfig,
    draw: impl FnOnce(usize) -> usize + Send,
) -> AssignedSpeech {
    dispatcher.speak_for_mascots(msg, SpeakContext { pending: 0 }, &cfg.mascot, draw).await
}

fn no_draw(_: usize) -> usize {
    panic!("この入力では乱数添字を要求しない")
}

fn assert_nothing(speech: AssignedSpeech) {
    assert_eq!(speech.character, None);
    assert!(matches!(speech.output, SpeechOutput::Nothing), "{speech:?}");
}

fn assert_web(speech: AssignedSpeech, character: Option<MascotId>, voice: &str, text: &str) {
    assert_eq!(speech.character, character);
    let SpeechOutput::WebSpeech(payload) = speech.output else {
        panic!("Web Speech のはず: {speech:?}");
    };
    assert_eq!(payload.voice, voice);
    assert_eq!(payload.text, text);
}

struct FakeBouyomi(TcpListener);

impl FakeBouyomi {
    async fn start(cfg: &mut AppConfig) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        cfg.tts.options.bouyomi_host = "127.0.0.1".into();
        cfg.tts.options.bouyomi_port = listener.local_addr().unwrap().port();
        Self(listener)
    }

    async fn packet(&self) -> (i16, String) {
        use tokio::io::AsyncReadExt;

        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut stream, _) = self.0.accept().await.unwrap();
            assert_eq!(stream.read_u16_le().await.unwrap(), 1);
            let _speed = stream.read_i16_le().await.unwrap();
            let _tone = stream.read_i16_le().await.unwrap();
            let _volume = stream.read_i16_le().await.unwrap();
            let voice = stream.read_i16_le().await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), 0, "UTF-8");
            let size = stream.read_u32_le().await.unwrap() as usize;
            assert!(size <= 1_024);
            let mut text = vec![0; size];
            stream.read_exact(&mut text).await.unwrap();
            (voice, String::from_utf8(text).unwrap())
        }).await.expect("棒読みちゃんのコマンドが届く")
    }
}

#[tokio::test]
async fn multi_mascot_dispatch_draws_with_all_windows_hidden_and_no_models() {
    let engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.live2d.model_ids = Default::default();
    for id in IDS {
        let row = MascotSnapshot::from_config(id, &cfg);
        assert!(!row.visible);
        assert_eq!(row.model_id, None);
    }

    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    let msg = comment("hidden", "確認です");
    for (index, (character, speaker)) in [(Zundamon, 3), (Metan, 2), (Tsumugi, 8)].into_iter().enumerate() {
        let speech = dispatch(&mut dispatcher, &msg, &cfg, |n| {
            assert_eq!(n, 3);
            index
        }).await;
        assert_eq!(speech.character, Some(character));
        assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
        engine.assert_wav_request(speaker, "確認です");
    }
}

#[tokio::test]
async fn multi_mascot_dispatch_keeps_voice_override_priority_and_assigned_character() {
    let engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [false, true, false]);
    for (engine_kind, base_voice) in [
        (VoicevoxEngineKind::Voicevox, 2),
        (VoicevoxEngineKind::AivisSpeech, 41),
    ] {
        cfg.tts.options.voicevox_engine = engine_kind;
        let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
        for (has_listener, has_channel, voice) in [(true, true, 0), (false, true, 23), (false, false, base_voice)] {
            let msg = voiced_comment(has_listener, has_channel);
            let speech = dispatch(&mut dispatcher, &msg, &cfg, no_draw).await;
            assert_eq!(speech.character, Some(Metan));
            assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
            engine.assert_wav_request(voice, "確認です");
        }
    }
    cfg.mascot.characters.metan.enabled = false;
    cfg.tts.options.voicevox_engine = VoicevoxEngineKind::Voicevox;
    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    let speech = dispatch(&mut dispatcher, &voiced_comment(false, false), &cfg, no_draw).await;
    assert_eq!(speech.character, None);
    assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
    engine.assert_wav_request(41, "確認です");

    let mut cfg = speech_config([false, true, false], TtsBackendKind::Bouyomi);
    let bouyomi = FakeBouyomi::start(&mut cfg).await;
    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    for (has_listener, has_channel, voice) in [(true, true, 11), (false, true, 12), (false, false, 13)] {
        let speech = dispatch(&mut dispatcher, &voiced_comment(has_listener, has_channel), &cfg, no_draw).await;
        assert_eq!(speech.character, Some(Metan));
        assert!(matches!(speech.output, SpeechOutput::Sent));
        assert_eq!(bouyomi.packet().await, (voice, "確認です".into()));
    }

    cfg.tts.backend = TtsBackendKind::WebSpeech;
    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    for (has_listener, has_channel, voice) in [(true, true, "Listener"), (false, true, "Channel"), (false, false, "Global")] {
        let speech = dispatch(&mut dispatcher, &voiced_comment(has_listener, has_channel), &cfg, no_draw).await;
        assert_web(speech, Some(Metan), voice, "確認です");
    }
}

#[tokio::test]
async fn multi_mascot_dispatch_applies_zundamon_style_only_to_eligible_assigned_text() {
    let engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.tts.options.read_name = true;
    cfg.tts.options.name_format = "名前です".into();
    cfg.tts.options.templates.all = "固定です|{name}|{text}".into();
    let mut msg = voiced_comment(true, true);
    msg.listener.as_mut().unwrap().tts_voice.as_mut().unwrap().voicevox_speaker = Some(3);
    for style in [false, true] {
        cfg.tts.options.zundamon_style = style;
        let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
        for (index, id) in IDS.into_iter().enumerate() {
            let speech = dispatch(&mut dispatcher, &msg, &cfg, |_| index).await;
            let text = if style && id == Zundamon { "確認なのだ" } else { "確認です" };
            assert_eq!(speech.character, Some(id));
            assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
            engine.assert_wav_request(3, &format!("固定です|名前です|{text}"));
        }
    }

    let mut input = json_config(&cfg);
    input["tts"]["options"]["dictionary"] = json!([{ "from": "照合", "to": "確認です", "regex": false }]);
    let mut cfg = config(input);
    cfg.tts.backend = TtsBackendKind::WebSpeech;
    let msg = comment("dictionary", "照合");
    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    assert_web(
        dispatch(&mut dispatcher, &msg, &cfg, |_| 0).await,
        Some(Zundamon), "Global", "固定です|名前です|確認なのだ",
    );

    let prefix = "固定です|名前です|確認な";
    cfg.tts.options.max_length = prefix.chars().count() + 1;
    dispatcher.update_config(cfg.tts.clone());
    let speech = dispatch(&mut dispatcher, &msg, &cfg, |_| 0).await;
    assert_eq!(speech.character, Some(Zundamon));
    let SpeechOutput::WebSpeech(payload) = speech.output else { panic!("Web Speech のはず") };
    assert!(payload.text.starts_with(prefix), "{}", payload.text);
    assert!(!payload.text.contains("なのだ"), "{}", payload.text);
}

#[tokio::test]
async fn multi_mascot_dispatch_preserves_zero_enabled_legacy_tts() {
    let engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.mascot.repeat_mode = AvoidConsecutive;
    cfg.tts.options.templates.all = "本文:{text}".into();
    let msg = comment("legacy", "確認です");
    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    assert_eq!(dispatch(&mut dispatcher, &msg, &cfg, |_| 0).await.character, Some(Zundamon));
    engine.assert_wav_request(3, "本文:確認です");

    let enabled = cfg.mascot.clone();
    cfg.mascot = with_enabled([false; 3]).mascot;
    for (style, text) in [(false, "本文:確認です"), (true, "本文:確認なのだ")] {
        cfg.tts.options.zundamon_style = style;
        dispatcher.update_config(cfg.tts.clone());
        let speech = dispatch(&mut dispatcher, &msg, &cfg, no_draw).await;
        assert_eq!(speech.character, None);
        assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
        engine.assert_wav_request(41, text);
    }

    cfg.mascot = enabled;
    let speech = dispatch(&mut dispatcher, &msg, &cfg, |n| {
        assert_eq!(n, 2);
        0
    }).await;
    assert_eq!(speech.character, Some(Metan));
    engine.assert_wav_request(2, "本文:確認です");
}

#[tokio::test]
async fn multi_mascot_dispatch_preserves_filters_manual_speech_and_connection_test() {
    let engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.mascot.repeat_mode = AvoidConsecutive;
    cfg.tts.options.zundamon_style = true;
    cfg.tts.options.templates.all = "通常:{text}".into();
    cfg.tts.options.read_kinds.system = false;
    let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
    let msg = comment("normal", "確認です");
    assert_eq!(dispatch(&mut dispatcher, &msg, &cfg, |_| 0).await.character, Some(Zundamon));
    engine.assert_wav_request(3, "通常:確認なのだ");

    let mut muted = msg.clone();
    muted.listener = Some(listener(true, None));
    assert!(!should_speak(&muted, &cfg.tts.options));
    assert_nothing(dispatch(&mut dispatcher, &muted, &cfg, no_draw).await);
    let mut skipped = msg.clone();
    skipped.skip_tts = true;
    assert_nothing(dispatch(&mut dispatcher, &skipped, &cfg, no_draw).await);

    let mut blocked = cfg.clone();
    blocked.channels.push(super::channel_overrides_common::chan_with(
        "twitch", "blocked", json!({"ttsEnabled": false}),
    ));
    let mut off_channel = msg.clone();
    off_channel.route.origin_key = Some("twitch:blocked".into());
    assert!(!channel_allows_tts(&blocked, &off_channel));

    for excluded_by in ["kind", "author", "blank", "backend"] {
        let mut blocked = cfg.clone();
        match excluded_by {
            "kind" => blocked.tts.options.read_kinds.normal = false,
            "author" => blocked.tts.options.exclude_users.extend([msg.author.name.clone(), msg.author.id.clone()]),
            "blank" => blocked.tts.options.templates.normal = Some(" \t ".into()),
            "backend" => blocked.tts.backend = TtsBackendKind::None,
            _ => unreachable!(),
        }
        if excluded_by == "blank" {
            assert!(should_speak(&msg, &blocked.tts.options));
        }
        dispatcher.update_config(blocked.tts.clone());
        assert_nothing(dispatch(&mut dispatcher, &msg, &blocked, no_draw).await);
    }
    assert!(engine.take_requests().is_empty());

    dispatcher.update_config(cfg.tts.clone());
    for (id, text) in [
        ("tts-text-1001", "手動です"),
        ("tts-text-1002", "抽選です"),
        ("tts-text-1003", "歓迎です"),
        ("tts-text-achievement-event-1", "実績です"),
    ] {
        let speech = dispatch(&mut dispatcher, &dedicated(id, text), &cfg, no_draw).await;
        assert_eq!(speech.character, None);
        assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
        engine.assert_wav_request(41, text);
    }

    let settings = tempdir().unwrap();
    cfg.save(settings.path()).unwrap();
    let saved = AppConfig::load(settings.path()).unwrap();
    let formatted = format_tts_test(&saved.tts.options);
    assert_eq!(formatted, "読み上げテストなのだ");
    let mut plain = saved.tts.options.clone();
    plain.zundamon_style = false;
    assert_eq!(format_tts_test(&plain), "読み上げテストです");
    let speech = dispatch(
        &mut dispatcher, &dedicated("tts-connection-test", &formatted), &cfg, no_draw,
    ).await;
    assert_eq!(speech.character, None);
    assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
    engine.assert_wav_request(41, &formatted);

    let speech = dispatch(&mut dispatcher, &msg, &cfg, |n| {
        assert_eq!(n, 2);
        0
    }).await;
    assert_eq!(speech.character, Some(Metan));
    engine.assert_wav_request(2, "通常:確認です");
}

#[tokio::test]
async fn multi_mascot_dispatch_retries_without_redrawing_or_reformatting() {
    use axum::http::StatusCode as Status;

    let engine = FakeEngine::start().await;
    let mut cfg = voicevox_config(&engine, [true; 3]);
    cfg.tts.options.zundamon_style = true;
    cfg.tts.options.templates.all = "固定:{text}".into();
    let mut input = json_config(&cfg);
    input["tts"]["options"]["dictionary"] = json!([{ "from": "確認", "to": "再確認", "regex": false }]);
    let cfg = config(input);
    let text = "固定:再確認なのだ";

    for (selected, statuses, speakers, fallback) in [
        (23, vec![Status::BAD_REQUEST, Status::OK], vec![23, 41], None),
        (3, vec![Status::BAD_REQUEST, Status::OK], vec![3, 41], None),
        (41, vec![Status::BAD_REQUEST], vec![41], Some("Listener")),
        (23, vec![Status::INTERNAL_SERVER_ERROR], vec![23], Some("Global")),
        (23, vec![Status::BAD_REQUEST, Status::BAD_REQUEST], vec![23, 41], Some("Listener")),
    ] {
        engine.respond(statuses.into_iter().map(QueryResponse::immediate));
        let mut msg = voiced_comment(fallback == Some("Listener"), true);
        let channel_voice = msg.route.channel_tts_voice.as_mut().unwrap();
        channel_voice.voicevox_speaker = (selected == 23).then_some(23);
        if let Some(info) = msg.listener.as_mut() {
            info.tts_voice.as_mut().unwrap().voicevox_speaker = (selected == 41).then_some(41);
        }
        let mut dispatcher = TtsDispatcher::new(cfg.tts.clone());
        let mut draws = 0;
        let speech = dispatch(&mut dispatcher, &msg, &cfg, |n| {
            assert_eq!(n, 3);
            draws += 1;
            0
        }).await;
        assert_eq!(draws, 1);
        let last = *speakers.last().unwrap();
        let mut expected: Vec<_> = speakers.into_iter().map(|speaker| EngineRequest {
            endpoint: "audio_query", speaker, text: Some(text.into()),
        }).collect();
        if let Some(voice) = fallback {
            assert_web(speech, Some(Zundamon), voice, text);
        } else {
            assert_eq!(speech.character, Some(Zundamon));
            assert!(matches!(speech.output, SpeechOutput::Audio { .. }));
            expected.push(EngineRequest { endpoint: "synthesis", speaker: last, text: None });
        }
        assert_eq!(engine.take_requests(), expected, "選択 ID {selected}");
    }
}

#[tokio::test]
async fn multi_mascot_appearance_preview_cancel_save_and_restart() {
    use fast_comment_lib::acceptance::AppHarness;
    async fn snapshot(app: &AppHarness, id: MascotId) -> Value {
        app.invoke(window_label(id), "mascot_snapshot", json!({}))
            .await
            .unwrap()
    }
    let dir = tempdir().unwrap();
    let app = AppHarness::open(dir.path()).await.unwrap();
    let saved = app.invoke("main", "get_config", json!({})).await.unwrap();
    let epoch = &saved["previewSync"]["epoch"];
    let other = snapshot(&app, Zundamon).await;
    let original = snapshot(&app, Metan).await;
    assert_eq!(original.get("psdOutfit"), Some(&Value::Null));
    let preview = |seq, row: Value| {
        json!({
            "epoch":epoch,"seq":seq,"baseRevision":saved["revision"],
            "patch":{"mascot":{"characters":{"metan":row}}}
        })
    };
    let face = json!({"defaultExpression":"worried"});
    let both = json!({"defaultExpression":"worried","psdOutfit":" A "});
    for (seq, row, revision) in [(1, face, 1), (2, both.clone(), 2), (3, both.clone(), 2)] {
        app.invoke("main", "preview_config", preview(seq, row))
            .await
            .unwrap();
        let state = snapshot(&app, Metan).await;
        assert_eq!(state["stateRevision"], revision);
        assert_eq!(state["defaultExpression"], "worried");
        assert_eq!(state["generation"], original["generation"]);
        assert_eq!(state["expressionEpoch"], original["expressionEpoch"]);
        assert_eq!(snapshot(&app, Zundamon).await, other);
    }
    assert_eq!(snapshot(&app, Metan).await["psdOutfit"], "A");
    app.invoke(
        "main",
        "clear_config_preview",
        json!({"epoch":epoch,"seq":4}),
    )
    .await
    .unwrap();
    let cleared = snapshot(&app, Metan).await;
    assert_eq!(cleared["defaultExpression"], "neutral");
    assert_eq!(cleared.get("psdOutfit"), Some(&Value::Null));
    let mut candidate = saved["config"].clone();
    candidate["mascot"]["characters"]["metan"] = both;
    app.invoke("main", "update_config", json!({
        "newConfig":candidate,"baseRevision":saved["revision"],"previewBarrier":{"epoch":epoch,"seq":5}
    })).await.unwrap();
    assert!(app
        .invoke(
            "main",
            "preview_config",
            preview(3, json!({"psdOutfit":null}))
        )
        .await
        .is_err());
    let reopened = AppHarness::open(dir.path()).await.unwrap();
    let state = snapshot(&reopened, Metan).await;
    assert_eq!(state["psdOutfit"], "A");
    assert_eq!(state["defaultExpression"], "worried");

    let mut saved = reopened.invoke("main", "get_config", json!({})).await.unwrap();
    saved["config"]["mascot"]["characters"]["metan"]["psdOutfit"] = Value::Null;
    reopened.invoke("main", "update_config", json!({
        "newConfig":saved["config"], "baseRevision":saved["revision"],
        "previewBarrier":{"epoch":saved["previewSync"]["epoch"],"seq":1}
    })).await.unwrap();
    let disk: Value = serde_json::from_slice(&reopened.disk_bytes().await).unwrap();
    assert!(disk["mascot"]["characters"]["metan"].get("psdOutfit").is_none());
    assert_eq!(snapshot(&reopened, Metan).await.get("psdOutfit"), Some(&Value::Null));
}
