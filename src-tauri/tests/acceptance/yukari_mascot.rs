use super::assistant_seika::{
    audio, comment, config, get, ipc, load, pcm, playback, reactions, save, FakeHttp, CHARACTERS,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::{fs, time::Duration};

const MODEL: &str = "b5e82452-27a2-4a0e-8c2a-0452831793aa";
const OTHER: &str = "e965d07b-3775-45ee-ab47-78670d6e5f75";
const CHANNEL: &str = "youtube:test-channel";
pub(super) const ORDER: [&str; 8] = [
    "mascot-zundamon",
    "mascot-metan",
    "mascot-tsumugi",
    "mascot-yukari",
    "mascot-no7",
    "mascot-zunko",
    "mascot-mochiko",
    "mascot-hau",
];

fn default_row() -> Value {
    json!({"enabled":false,"showOnStartup":false,"alwaysOnTop":true,"flipX":false,"defaultExpression":"neutral"})
}

#[tokio::test]
async fn new_profile_uses_localhost_without_credentials_or_enabled_characters() {
    let dir = tempfile::tempdir().unwrap();
    let app = fast_comment_lib::acceptance::AppHarness::open(dir.path()).await.unwrap();
    let state = get(&app).await;
    let cfg = &state["config"];
    for id in CHARACTERS {
        assert_eq!(cfg["mascot"]["characters"][id], default_row());
    }
    assert_eq!(cfg["mascot"]["expressionsEnabled"], false);
    assert_eq!(cfg["mascot"]["reactionMode"], "speakerOnly");
    assert_eq!(cfg["tts"]["enabled"], true);
    assert_eq!(cfg["tts"]["backend"], "webSpeech");
    let options = &cfg["tts"]["options"];
    assert_eq!(options["assistantSeikaUrl"], "http://localhost:7180");
    assert_eq!(options["assistantSeikaEffects"], json!({"speed":0.85,"volume":1.2,"intonation":1.5}));
    assert_eq!(options["masterVolume"], json!(0.7_f32));
    assert_eq!(options["readName"], false);
    assert_eq!(options["zundamonStyle"], true);
    assert_eq!(options["assistantSeikaPath"], "");
    assert_eq!(options["voiceroid2Path"], "");
    assert!(options["assistantSeikaCid"].is_null());
    assert_eq!(state["assistantSeikaPasswordConfigured"], false);
}

#[tokio::test]
async fn legacy_empty_config_keeps_previous_defaults() {
    let (_dir, app) = load(&json!({})).await;
    let state = get(&app).await;
    let cfg = &state["config"];
    assert_eq!(cfg["mascot"]["characters"].as_object().unwrap().len(), CHARACTERS.len());
    assert_eq!(cfg["live2d"]["modelIds"].as_object().unwrap().len(), CHARACTERS.len());
    for id in CHARACTERS {
        assert_eq!(cfg["mascot"]["characters"][id]["enabled"], false);
        assert_eq!(cfg["live2d"]["modelIds"].get(id), Some(&Value::Null));
    }
    let options = &cfg["tts"]["options"];
    assert_eq!(cfg["mascot"]["expressionsEnabled"], true);
    assert_eq!(cfg["mascot"]["reactionMode"], "allVisible");
    assert_eq!(options["readName"], true);
    assert_eq!(options["zundamonStyle"], false);
    assert!(options.get("masterVolume").is_none());
    assert_eq!(options["voicevoxSpeaker"], 1);
    assert_eq!(options["assistantSeikaUrl"], "http://127.0.0.1:7180");
    assert_eq!(options["assistantSeikaUsername"], "SeikaServerUser");
    assert!(options["assistantSeikaCid"].is_null());
    assert_eq!(options["assistantSeikaEffects"], json!({}));
    assert_eq!(state["assistantSeikaPasswordConfigured"], false);
    assert_eq!(app.disk_bytes().await, b"{}");
}

#[tokio::test]
async fn multi_mascot_config_keeps_three_slot_files_and_adds_default_yukari() {
    let old = json!({
        "mascot":{"characters":{
            "zundamon":{"enabled":true,"showOnStartup":false,"alwaysOnTop":false,"flipX":true,"voicevoxSpeakerId":0},
            "metan":{"enabled":false,"showOnStartup":true,"alwaysOnTop":true,"flipX":false,"voicevoxSpeakerId":9},
            "tsumugi":{"enabled":true,"showOnStartup":true,"alwaysOnTop":false,"flipX":false,"voicevoxSpeakerId":11}
        }},
        "live2d":{"modelIds":{"zundamon":MODEL,"metan":OTHER,"tsumugi":null}},
        "tts":{"enabled":true,"backend":"voicevox","options":{"voicevoxSpeaker":17,"zundamonStyle":true}},
        "channels":[{"platform":"youtube","url":"https://www.youtube.com/watch?v=test-channel",
            "channelId":"test-channel","overrides":{"ttsEnabled":false,"ttsVoice":{"voicevoxSpeaker":0}}}]
    });
    let (dir, app) = load(&old).await;
    assert_eq!(app.disk_bytes().await, serde_json::to_vec(&old).unwrap());
    let saved = save(&app, |_| {}).await;
    let reopened = fast_comment_lib::acceptance::AppHarness::open(dir.path())
        .await
        .unwrap();
    let cfg = get(&reopened).await["config"].clone();
    assert_eq!(cfg, saved["config"]);
    for id in &CHARACTERS[..3] {
        let mut expected = old["mascot"]["characters"][*id].clone();
        expected["defaultExpression"] = json!("neutral");
        assert_eq!(cfg["mascot"]["characters"][*id], expected);
        assert_eq!(
            cfg["live2d"]["modelIds"][*id],
            old["live2d"]["modelIds"][*id]
        );
    }
    assert_eq!(cfg["mascot"]["characters"].as_object().unwrap().len(), CHARACTERS.len());
    assert_eq!(cfg["mascot"]["characters"]["yukari"], default_row());
    assert_eq!(
        cfg["live2d"]["modelIds"],
        json!({"zundamon":MODEL,"metan":OTHER,"tsumugi":null,"yukari":null,"no7":null,"zunko":null,"mochiko":null,"hau":null})
    );
    assert_eq!(cfg["tts"]["backend"], "voicevox");
    assert_eq!(cfg["tts"]["options"]["voicevoxSpeaker"], 17);
    assert_eq!(cfg["tts"]["options"]["zundamonStyle"], true);
    assert_eq!(
        cfg["channels"][0]["overrides"],
        old["channels"][0]["overrides"]
    );
    let canonical = app.disk_bytes().await;
    save(&reopened, |_| {}).await;
    assert_eq!(reopened.disk_bytes().await, canonical);
}

#[tokio::test]
async fn multi_mascot_config_migrates_single_slot_without_populating_yukari() {
    for old in ["zundamon", "metan", "tsumugi", "off"] {
        for canonical in [None, Some("characters"), Some("modelIds")] {
            let mut cfg = json!({
                "mascot":{"character":old,"showOnStartup":true,"alwaysOnTop":false},
                "live2d":{"modelId":format!("  {}  ", MODEL.to_uppercase())}
            });
            if canonical == Some("characters") {
                cfg["mascot"]["characters"] = json!({"metan":{"enabled":true,"flipX":true}});
            }
            if canonical == Some("modelIds") {
                cfg["live2d"]["modelIds"] = json!({"tsumugi":OTHER});
            }
            let (_dir, app) = load(&cfg).await;
            let state = get(&app).await;
            let loaded = &state["config"];
            assert_eq!(loaded["mascot"]["characters"]["yukari"], default_row());
            assert_eq!(
                loaded["live2d"]["modelIds"].get("yukari"),
                Some(&Value::Null)
            );
            let target = if old == "off" { "zundamon" } else { old };
            for id in &CHARACTERS[..3] {
                let row = &loaded["mascot"]["characters"][*id];
                let migrated = canonical != Some("characters") && *id == target;
                if canonical == Some("characters") {
                    assert_eq!(row["enabled"], *id == "metan");
                    assert_eq!(row["flipX"], *id == "metan");
                    assert_eq!(row["showOnStartup"], false);
                    assert_eq!(row["alwaysOnTop"], true);
                } else {
                    assert_eq!(row["enabled"], old != "off" && *id == old);
                    assert_eq!(row["showOnStartup"], migrated);
                    assert_eq!(row["alwaysOnTop"], !migrated);
                }
                let model = if canonical == Some("modelIds") {
                    if *id == "tsumugi" {
                        json!(OTHER)
                    } else {
                        Value::Null
                    }
                } else if *id == target {
                    json!(MODEL)
                } else {
                    Value::Null
                };
                assert_eq!(loaded["live2d"]["modelIds"][*id], model);
            }
        }
    }
}

#[tokio::test]
async fn multi_mascot_config_rejects_bad_yukari_shape_and_isolates_bad_uuid() {
    let (dir, app) = load(&json!({"live2d":{"modelIds":{"metan":MODEL,"yukari":OTHER}}})).await;
    let state = get(&app).await;
    let bytes = app.disk_bytes().await;
    for (row, shape, path) in [
        ("yukari", json!([]), "mascot.characters.yukari"),
        (
            "yukari",
            json!({"enabled":"true"}),
            "mascot.characters.yukari.enabled",
        ),
        (
            "yukari",
            json!({"voicevoxSpeakerId":3}),
            "mascot.characters.yukari.voicevoxSpeakerId",
        ),
        (
            "zundamon",
            json!({"assistantSeikaCid":1}),
            "mascot.characters.zundamon.assistantSeikaCid",
        ),
    ] {
        let mut cfg = state["config"].clone();
        cfg["mascot"]["characters"][row] = shape.clone();
        let error = app
            .invoke(
                "main",
                "update_config",
                json!({
                    "newConfig":cfg,"baseRevision":state["revision"]
                }),
            )
            .await
            .unwrap_err();
        let error = error.to_string();
        assert!(error.contains(path), "{error}");
        assert!(!error.contains(&shape.to_string()), "{error}");
        assert_eq!(get(&app).await["revision"], state["revision"]);
        assert_eq!(app.disk_bytes().await, bytes);
    }
    let saved = save(&app, |cfg| cfg["live2d"]["modelIds"]["yukari"] = json!(123)).await;
    assert_eq!(
        saved["config"]["live2d"]["modelIds"],
        json!({
            "zundamon":null,"metan":MODEL,"tsumugi":null,"yukari":null,
            "no7":null,"zunko":null,"mochiko":null,"hau":null
        })
    );
    let on_disk = json!({"mascot":{"characters":{
        "zundamon":{"assistantSeikaCid":1,"enabled":true,"voicevoxSpeakerId":0},
        "yukari":{"voicevoxSpeakerId":3,"assistantSeikaCid":0,"flipX":true}
    }},"live2d":{"modelIds":{"metan":MODEL,"yukari":123}}});
    let bytes = serde_json::to_vec(&on_disk).unwrap();
    fs::write(dir.path().join("config.json"), &bytes).unwrap();
    let entries = || {
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let before = entries();
    let reopened = fast_comment_lib::acceptance::AppHarness::open(dir.path())
        .await
        .unwrap();
    let cfg = get(&reopened).await["config"].clone();
    assert_eq!(reopened.disk_bytes().await, bytes);
    assert_eq!(entries(), before);
    assert!(reopened.take_events("config-warning").is_empty());
    assert_eq!(cfg["mascot"]["characters"]["zundamon"]["enabled"], true);
    assert_eq!(
        cfg["mascot"]["characters"]["zundamon"]["voicevoxSpeakerId"],
        0
    );
    assert!(cfg["mascot"]["characters"]["zundamon"]["assistantSeikaCid"].is_null());
    assert_eq!(
        cfg["mascot"]["characters"]["yukari"]["assistantSeikaCid"],
        0
    );
    assert_eq!(cfg["mascot"]["characters"]["yukari"]["flipX"], true);
    assert!(cfg["mascot"]["characters"]["yukari"]["voicevoxSpeakerId"].is_null());
    assert_eq!(
        cfg["live2d"]["modelIds"],
        saved["config"]["live2d"]["modelIds"]
    );
}

#[tokio::test]
async fn multi_mascot_draw_handles_zero_one_two_three_four_and_eight_enabled() {
    for (enabled, indices) in [
        (vec![], vec![0]),
        (vec!["yukari"], vec![0]),
        (vec!["zundamon", "tsumugi"], vec![0, 1]),
        (vec!["zundamon", "metan", "tsumugi"], vec![0, 1, 2]),
        (CHARACTERS[..4].to_vec(), vec![0, 1, 2, 3]),
        (CHARACTERS.to_vec(), (0..CHARACTERS.len()).collect()),
    ] {
        let characters: serde_json::Map<_, _> = enabled
            .iter()
            .map(|id| (id.to_string(), json!({"enabled":true})))
            .collect();
        let (_dir, app) = load(&json!({"mascot":{"characters":characters}})).await;
        for index in indices {
            assert_eq!(
                app.draw_mascot(index, None).await.as_deref(),
                enabled.get(index).copied()
            );
        }
        for (index, label) in ORDER.into_iter().enumerate() {
            let snapshot = app
                .invoke(label, "mascot_snapshot", json!({}))
                .await
                .unwrap();
            assert_eq!(snapshot["character"], CHARACTERS[index]);
            assert_eq!(snapshot["visible"], false);
            assert!(snapshot["modelId"].is_null());
        }
    }
    let (_dir, app) = load(&json!({"mascot":{"repeatMode":"avoidConsecutive","characters":{
        "zundamon":{"enabled":true},"metan":{"enabled":true},"tsumugi":{"enabled":true},"yukari":{"enabled":true}
    }}})).await;
    for (index, id) in CHARACTERS[..3].iter().enumerate() {
        assert_eq!(
            app.draw_mascot(index, Some("yukari")).await.as_deref(),
            Some(*id)
        );
    }
    for id in &CHARACTERS[..3] {
        ipc(
            &app,
            "mascot_set_enabled",
            json!({"character":id,"enabled":false}),
        )
        .await;
    }
    assert_eq!(
        app.draw_mascot(0, Some("yukari")).await.as_deref(),
        Some("yukari")
    );
}

#[tokio::test]
async fn multi_mascot_labels_and_guard_enforce_exact_window_scope() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let capability: Value =
        serde_json::from_slice(&fs::read(root.join("capabilities/mascot.json")).unwrap()).unwrap();
    assert_eq!(capability["windows"], json!(ORDER));
    let mut permissions = capability["permissions"].as_array().unwrap().clone();
    permissions.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    assert_eq!(
        permissions,
        [
            json!("core:event:allow-listen"),
            json!("core:event:allow-unlisten")
        ]
    );
    let (_dir, app) = load(&json!({})).await;
    assert_eq!(app.mascot_window_labels(), ORDER);
    let main = ipc(&app, "mascot_snapshot", json!({})).await;
    assert_eq!(
        main["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["character"].as_str().unwrap())
            .collect::<Vec<_>>(),
        CHARACTERS
    );
    assert_eq!(
        main["voicevoxSpeakerIds"],
        json!({"zundamon":3,"metan":2,"tsumugi":8,"no7":29,"zunko":107,"mochiko":20,"hau":10})
    );
    let allowed = [
        "mascot_snapshot",
        "mascot_window_action",
        "live2d_active_model",
    ];
    let privileged = [
        "get_config",
        "update_config",
        "preview_config",
        "clear_config_preview",
        "import_config",
        "export_config",
        "probe_assistant_seika",
        "probe_tts_engine",
        "test_tts",
        "tts_speak_text",
        "set_listener_voice",
        "set_channel_overrides",
        "mascot_set_enabled",
        "mascot_set_visible",
        "mascot_tts_playback",
        "live2d_status",
        "live2d_import_model",
        "live2d_select_model",
        "live2d_delete_model",
        "live2d_install_sdk",
    ];
    for (index, label) in ORDER.into_iter().enumerate() {
        let id = CHARACTERS[index];
        let actual: std::collections::BTreeSet<_> =
            app.allowed_commands(label).into_iter().collect();
        let expected: std::collections::BTreeSet<_> = allowed.into_iter().collect();
        assert_eq!(actual, expected);
        assert_eq!(
            app.invoke(label, "mascot_snapshot", json!({}))
                .await
                .unwrap()["character"],
            id
        );
        assert_eq!(
            app.invoke(label, "live2d_active_model", json!({}))
                .await
                .unwrap()["character"],
            id
        );
        assert_eq!(
            app.invoke(
                label,
                "mascot_window_action",
                json!({"action":"toggle_flip"})
            )
            .await
            .unwrap(),
            Value::Null
        );
        for character in [id, CHARACTERS[(index + 1) % CHARACTERS.len()]] {
            app.invoke(
                label,
                "mascot_window_action",
                json!({"action":"toggle_pin","character":character}),
            )
            .await
            .unwrap_err();
            app.invoke(label, "live2d_active_model", json!({"character":character}))
                .await
                .unwrap_err();
        }
        for cmd in privileged {
            assert!(!app.command_allowed(label, cmd), "{label}: {cmd}");
            app.invoke(label, cmd, json!({})).await.unwrap_err();
        }
    }
    for label in ["mascot", "mascot-unknown", "mascot-yukari-copy"] {
        for cmd in allowed.into_iter().chain(privileged) {
            assert!(!app.command_allowed(label, cmd), "{label}: {cmd}");
            app.invoke(label, cmd, json!({})).await.unwrap_err();
        }
    }
    assert_eq!(
        ipc(&app, "live2d_active_model", json!({"character":"yukari"})).await["character"],
        "yukari"
    );
    app.invoke("main", "live2d_active_model", json!({}))
        .await
        .unwrap_err();
}

#[tokio::test]
async fn multi_mascot_yukari_window_state_is_isolated() {
    for enabled in [false, true] {
        for startup in [false, true] {
            let (_dir, app) = load(&json!({"mascot":{"characters":{"yukari":{"enabled":enabled,"showOnStartup":startup}}}})).await;
            let snap = ipc(&app, "mascot_snapshot", json!({})).await;
            assert_eq!(snap["windows"][3]["visible"], enabled && startup);
            assert_eq!(
                app.window_instance("mascot-yukari").await.is_some(),
                enabled && startup
            );
        }
    }
    let (_dir, app) = load(&json!({"mascot":{"characters":{
        "metan":{"enabled":true,"showOnStartup":true},"yukari":{"enabled":true,"showOnStartup":true}
    }}}))
    .await;
    let old = app.window_instance("mascot-yukari").await.unwrap();
    let metan = app.window_instance("mascot-metan").await.unwrap();
    let before = ipc(&app, "mascot_snapshot", json!({})).await;
    app.take_events("mascot-state");
    let after_close = app.close_window("mascot-yukari", &old).await;
    assert_eq!(after_close["visible"], false);
    assert_eq!(
        app.window_instance("mascot-metan").await.as_ref(),
        Some(&metan)
    );
    let shown = ipc(
        &app,
        "mascot_set_visible",
        json!({"character":"yukari","visible":true}),
    )
    .await;
    let instance = app.window_instance("mascot-yukari").await.unwrap();
    assert_ne!(old, instance);
    assert!(
        shown["generation"].as_u64().unwrap()
            > before["windows"][3]["generation"].as_u64().unwrap()
    );
    for (action, field, value) in [
        ("toggle_pin", "alwaysOnTop", false),
        ("toggle_flip", "flipX", true),
    ] {
        let before_action = app
            .invoke("mascot-yukari", "mascot_snapshot", json!({}))
            .await
            .unwrap();
        app.invoke(
            "mascot-yukari",
            "mascot_window_action",
            json!({"action":action}),
        )
        .await
        .unwrap();
        let after_action = app
            .invoke("mascot-yukari", "mascot_snapshot", json!({}))
            .await
            .unwrap();
        assert_eq!(after_action[field], value);
        assert_eq!(after_action["generation"], shown["generation"]);
        assert!(
            after_action["stateRevision"].as_u64().unwrap()
                > before_action["stateRevision"].as_u64().unwrap()
        );
    }
    app.destroyed_window("mascot-yukari", &old).await;
    assert_eq!(
        app.window_instance("mascot-yukari").await.as_ref(),
        Some(&instance)
    );
    let final_state = ipc(&app, "mascot_snapshot", json!({})).await;
    assert_eq!(final_state["windows"][3]["visible"], true);
    assert_eq!(final_state["windows"][1], before["windows"][1]);
    let notifications = app.take_events("mascot-state");
    assert!(notifications.iter().any(|event| event["target"] == "main"));
    assert!(notifications
        .iter()
        .any(|event| event["target"] == "mascot-yukari"));
    assert!(notifications.iter().all(|event| matches!(
        event["target"].as_str(),
        Some("main" | "mascot-yukari")
    ) && event["payload"]["character"] == "yukari"));
}

#[tokio::test]
async fn multi_mascot_model_delete_clears_all_eight_references_in_one_commit() {
    let (_dir, app) = load(&json!({"live2d":{"modelIds":{
        "zundamon":MODEL,"metan":MODEL,"tsumugi":MODEL,"yukari":MODEL,
        "no7":MODEL,"zunko":MODEL,"mochiko":MODEL,"hau":MODEL
    }}}))
    .await;
    app.register_test_model(MODEL).await.unwrap();
    app.register_test_model(OTHER).await.unwrap();
    let before = get(&app).await["revision"].as_u64().unwrap();
    let deleted = ipc(&app, "live2d_delete_model", json!({"modelId":MODEL})).await;
    let expected = json!({"zundamon":null,"metan":null,"tsumugi":null,"yukari":null,"no7":null,"zunko":null,"mochiko":null,"hau":null});
    assert_eq!(deleted["revision"], before + 1);
    assert_eq!(deleted["modelIds"], expected);
    assert_eq!(app.disk_config().await["live2d"]["modelIds"], expected);
    assert_eq!(app.take_config_commits().await, [before + 1]);
    let unreferenced = ipc(&app, "live2d_delete_model", json!({"modelId":OTHER})).await;
    assert!(unreferenced["revision"].is_null());
    assert_eq!(unreferenced["modelIds"], expected);
    assert_eq!(get(&app).await["revision"], before + 1);
    assert!(app.take_config_commits().await.is_empty());
}

#[tokio::test]
async fn multi_mascot_mixed_wav_uses_one_fifo_and_yukari_lip_sync() {
    let seika_wav = pcm(&[0, i16::MAX, 0, 0]);
    let vox_wav = pcm(&[0, i16::MIN, 0, 0]);
    let seika = FakeHttp::start(seika_wav.clone()).await;
    let vox = FakeHttp::start(vox_wav.clone()).await;
    let (_dir, app) = load(&config("voicevox", &seika.url, &vox.url, 1)).await;
    app.draw_indices([3, 2]);
    app.admit(comment(CHANNEL, "先にゆかり")).await;
    app.admit(comment(CHANNEL, "次につむぎ")).await;
    app.settle_io().await;
    let first = audio(&app);
    assert_eq!(
        STANDARD
            .decode(first["wavBase64"].as_str().unwrap())
            .unwrap(),
        seika_wav
    );
    assert!(reactions(&app).is_empty());
    playback(&app, &first, "waiting", 0).await;
    assert_closed_only(&app.take_events("mascot-frame"), "mascot-yukari");
    assert!(app.take_events("tts-audio").is_empty());
    playback(&app, &first, "playing", 20).await;
    let frames = app.take_events("mascot-frame");
    assert_playing_frame(&frames, "mascot-yukari", 1);
    playback(&app, &first, "playing", 20).await;
    assert!(reactions(&app).is_empty());
    playback(&app, &first, "ended", 80).await;
    assert_closed_only(&app.take_events("mascot-frame"), "mascot-yukari");
    app.advance(Duration::from_millis(100)).await;
    app.settle().await;
    let second = audio(&app);
    assert_ne!(first["utteranceId"], second["utteranceId"]);
    assert_eq!(
        STANDARD
            .decode(second["wavBase64"].as_str().unwrap())
            .unwrap(),
        vox_wav
    );
    playback(&app, &second, "playing", 20).await;
    assert_playing_frame(&app.take_events("mascot-frame"), "mascot-tsumugi", 1);
    playback(&app, &second, "ended", 80).await;
    assert_closed_only(&app.take_events("mascot-frame"), "mascot-tsumugi");
    assert_eq!(seika.take().len(), 1);
    assert_eq!(vox.take().len(), 2);
}

fn assert_closed_only(frames: &[Value], target: &str) {
    assert!(
        frames.iter().any(|event| event["target"] == target
            && event["payload"].get("lipSync") == Some(&Value::Null)),
        "{frames:?}"
    );
    assert!(frames
        .iter()
        .all(|event| !event["payload"]["lipSync"].is_object()));
}

fn assert_playing_frame(frames: &[Value], target: &str, reactions: usize) {
    let relevant: Vec<_> = frames
        .iter()
        .filter(|event| event["payload"]["lipSync"].is_object())
        .collect();
    assert!(!relevant.is_empty(), "{frames:?}");
    assert!(relevant.iter().all(|event| event["target"] == target));
    assert_eq!(
        frames
            .iter()
            .map(|event| event["payload"]["reactions"].as_array().unwrap().len())
            .sum::<usize>(),
        reactions
    );
}

#[tokio::test]
async fn multi_mascot_seika_cancellation_discards_late_wav_and_reactions() {
    let wav = pcm(&[0, 16000, 0, 0]);
    for case in ["pause", "clear", "queued-expiry", "skip", "model-switch"] {
        let server = FakeHttp::start(wav.clone()).await;
        let mut cfg = config("assistantSeika", &server.url, &server.url, 1);
        cfg["live2d"]["modelIds"] = json!({"yukari":MODEL});
        let (_dir, app) = load(&cfg).await;
        app.draw_index(3);
        match case {
            "pause" | "clear" => {
                let release = server.hold(wav.clone());
                app.admit(comment(CHANNEL, "late result")).await;
                release.entered().await;
                if case == "pause" {
                    ipc(&app, "set_tts_paused", json!({"paused":true})).await;
                } else {
                    app.clear_tts().await;
                }
                release.release();
                app.settle().await;
                assert_eq!(server.take().len(), 1);
                assert!(app.take_events("tts-audio").is_empty());
                assert!(app.take_events("mascot-frame").is_empty());
            }
            "queued-expiry" => {
                app.hold_worker();
                app.admit(comment(CHANNEL, "old epoch")).await;
                app.clear_tts().await;
                app.release_worker();
                app.settle().await;
                assert!(server.take().is_empty());
                assert!(app.take_events("tts-audio").is_empty());
                assert!(app.take_events("mascot-frame").is_empty());
            }
            "skip" => {
                app.admit(comment(CHANNEL, "playing")).await;
                app.settle_io().await;
                let first = audio(&app);
                playback(&app, &first, "playing", 20).await;
                app.take_events("mascot-frame");
                app.draw_index(2);
                app.admit(comment(CHANNEL, "prefetched")).await;
                app.settle_io().await;
                assert_eq!(
                    server.take().len(),
                    2,
                    "next WAV must already be synthesized before skip"
                );
                assert!(app.take_events("tts-audio").is_empty());
                app.skip_tts(&first["utteranceId"]).await;
                app.settle().await;
                let second = audio(&app);
                assert_ne!(first["utteranceId"], second["utteranceId"]);
                assert_eq!(
                    server.take(),
                    [],
                    "prefetched WAV must not be synthesized twice"
                );
                playback(&app, &second, "playing", 20).await;
                assert_playing_frame(&app.take_events("mascot-frame"), "mascot-tsumugi", 1);
            }
            "model-switch" => {
                app.register_test_model(MODEL).await.unwrap();
                app.register_test_model(OTHER).await.unwrap();
                app.admit(comment(CHANNEL, "old generation")).await;
                app.settle().await;
                let old = audio(&app);
                let before = ipc(&app, "mascot_snapshot", json!({})).await["windows"][3]
                    ["generation"]
                    .as_u64()
                    .unwrap();
                ipc(
                    &app,
                    "live2d_select_model",
                    json!({"character":"yukari","modelId":OTHER}),
                )
                .await;
                let after = ipc(&app, "mascot_snapshot", json!({})).await["windows"][3]
                    ["generation"]
                    .as_u64()
                    .unwrap();
                assert!(after > before);
                app.take_events("mascot-frame");
                playback(&app, &old, "playing", 20).await;
                assert!(app.take_events("mascot-frame").iter().all(|event| {
                    !event["payload"]["lipSync"].is_object()
                        && event["payload"]["reactions"].as_array().unwrap().is_empty()
                }));
                assert!(app.take_events("tts-audio").is_empty());
            }
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
async fn multi_mascot_yukari_sprite_search_keeps_existing_bounds() {
    let (_dir, app) = load(&json!({})).await;
    let downloads = tempfile::tempdir().unwrap();
    let root = downloads.path();
    let expected_paths = [
        "NO.7.ZIP",
        "ずん子/portrait.zip",
        "MOCHIKO/portrait.psd",
        "雨晴はう.PSD",
        "ゆかり.PSD",
        "yukari/portrait.psd",
        "zundamon/ずんだもん.psd",
        "tsumugi/つむぎ.psd",
        "metan/めたん.psd",
    ];
    for path in expected_paths.into_iter().chain([
        "no70.zip",
        "haunted.psd",
        "HAU.psd.bak",
        "yukari/nested/deep.psd",
        "unrelated/portrait.psd",
    ]) {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"8BPS\x00\x01").unwrap();
    }
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("linked.psd"), b"8BPS\x00\x01").unwrap();
    app.create_search_link(outside.path(), &root.join("yukari-linked"))
        .unwrap();
    app.set_downloads_for_test(root);
    let status = ipc(&app, "live2d_status", json!({})).await;
    let paths = |status: &Value| {
        status["knownModels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().replace('\\', "/"))
            .collect::<Vec<_>>()
    };
    let found = paths(&status);
    for expected in expected_paths {
        assert!(
            found.iter().any(|path| path.ends_with(expected)),
            "missing {expected}: {found:?}"
        );
    }
    assert!(
        found.iter().all(|path| ![
            "deep.psd",
            "linked.psd",
            "unrelated/portrait.psd",
            "no70.zip",
            "haunted.psd",
            "HAU.psd.bak"
        ]
        .iter()
        .any(|suffix| path.ends_with(suffix))),
        "{found:?}"
    );
    for index in 0..40 {
        fs::write(root.join(format!("yukari-{index}.psd")), b"8BPS\x00\x01").unwrap();
    }
    let bounded = paths(&ipc(&app, "live2d_status", json!({})).await);
    assert_eq!(bounded.len(), 32);
    for expected in expected_paths
        .into_iter()
        .filter(|path| !path.contains("yukari") && !path.contains("ゆかり"))
    {
        assert!(
            bounded.iter().any(|path| path.ends_with(expected)),
            "{expected}: {bounded:?}"
        );
    }
    assert!(bounded.iter().any(|path| path.contains("yukari-")));
}

#[tokio::test]
async fn added_windows_isolate_instances_preview_and_playback_across_eight_rows() {
    let vox = FakeHttp::start(pcm(&[0, i16::MAX, 0, 0])).await;
    let mut input = config("voicevox", &vox.url, &vox.url, 1);
    input["mascot"]["repeatMode"] = json!("avoidConsecutive");
    let (_dir, app) = load(&input).await;
    let before = get(&app).await;
    let disk = app.disk_bytes().await;
    for previous in CHARACTERS {
        for (i, id) in CHARACTERS
            .into_iter()
            .filter(|id| *id != previous)
            .enumerate()
        {
            assert_eq!(
                app.draw_mascot(i, Some(previous)).await.as_deref(),
                Some(id)
            );
        }
    }
    for (i, &label) in ORDER.iter().enumerate().skip(4) {
        let id = CHARACTERS[i];
        let old = app.window_instance(label).await.unwrap();
        assert_eq!(app.close_window(label, &old).await["visible"], false);
        let shown = ipc(
            &app,
            "mascot_set_visible",
            json!({"character":id,"visible":true}),
        )
        .await;
        assert_eq!(shown["visible"], true);
        let current = app.window_instance(label).await.unwrap();
        assert_ne!(current, old);
        app.destroyed_window(label, &old).await;
        assert_eq!(app.window_instance(label).await, Some(current));

        let seq = (i * 2) as u64;
        let patch = json!({
            "baseRevision":before["revision"], "epoch":before["previewSync"]["epoch"], "seq":seq,
            "patch":{"mascot":{"characters":{(id):{
                "alwaysOnTop":false,"flipX":true,"showOnStartup":false,
                "voicevoxSpeakerId":0,"ttsBackend":"webSpeech"
            }}}}
        });
        ipc(&app, "preview_config", patch.clone()).await;
        let effective = app.effective_config().await;
        let row = &effective["mascot"]["characters"][id];
        assert_eq!(row["showOnStartup"], false);
        assert_eq!(row["voicevoxSpeakerId"], 0);
        assert_eq!(row["ttsBackend"], "webSpeech");
        let snap = ipc(&app, "mascot_snapshot", json!({})).await;
        for j in 0..ORDER.len() {
            assert_eq!(snap["windows"][j]["visible"], true);
            assert_eq!(snap["windows"][j]["flipX"], j == i);
            assert_eq!(snap["windows"][j]["alwaysOnTop"], j != i);
        }
        ipc(
            &app,
            "clear_config_preview",
            json!({
                "epoch":before["previewSync"]["epoch"],"seq":seq+1
            }),
        )
        .await;
        if let Ok(stale) = app.invoke("main", "preview_config", patch).await {
            assert_eq!(stale["appliedPatch"], json!({}));
        }
        let restored = app
            .invoke(label, "mascot_snapshot", json!({}))
            .await
            .unwrap();
        assert_eq!(restored["flipX"], false);
        assert_eq!(restored["alwaysOnTop"], true);
        assert_eq!(app.disk_bytes().await, disk);
    }

    // The previous speaker is removed from the draw after the first utterance.
    for (i, &label) in ORDER.iter().enumerate().skip(4) {
        app.draw_index(if i == 4 { i } else { i - 1 });
        app.admit(comment(CHANNEL, "担当の窓だけ")).await;
        app.settle().await;
        let wav = audio(&app);
        playback(&app, &wav, "playing", 20).await;
        assert_playing_frame(&app.take_events("mascot-frame"), label, 1);
        playback(&app, &wav, "ended", 80).await;
        assert_closed_only(&app.take_events("mascot-frame"), label);
        app.advance(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn added_rows_reject_invalid_shapes_and_scope_uuid_normalization() {
    let (_dir, app) = load(&json!({})).await;
    let state = get(&app).await;
    for &id in &CHARACTERS[4..] {
        for bad in [json!([]), json!({"assistantSeikaCid":0})] {
            let mut candidate = state["config"].clone();
            candidate["mascot"]["characters"][id] = bad;
            let error = app
                .invoke(
                    "main",
                    "update_config",
                    json!({
                        "baseRevision":state["revision"], "newConfig":candidate
                    }),
                )
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("mascot.characters.{id}")),
                "{error}"
            );
            assert_eq!(app.disk_bytes().await, b"{}");
        }
    }
    for &invalid in &CHARACTERS[4..] {
        let saved = save(&app, |cfg| {
            for id in CHARACTERS {
                cfg["live2d"]["modelIds"][id] = json!(if id == invalid { "bad" } else { MODEL });
            }
        })
        .await;
        for id in CHARACTERS {
            assert_eq!(
                saved["config"]["live2d"]["modelIds"][id],
                json!((id != invalid).then_some(MODEL))
            );
        }
    }
}
